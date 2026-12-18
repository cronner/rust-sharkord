//! Probe: does str0m (WebRTC in Rust) connect to Sharkord's mediasoup server,
//! produce an Opus audio stream and receive it on a second client?
//!
//! cargo run -p sharkord-native --example voice_probe -- http://127.0.0.1:4992

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sharkord_native::http;
use sharkord_native::session::Session;
use str0m::crypto::Fingerprint;
use str0m::format::{Codec, FormatParams};
use str0m::media::{MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{RtpWrite, SeqNo, Ssrc};
use str0m::{Candidate, Event, IceCreds, Input, Output, Rtc, RtcConfig};

struct Peer {
    rtc: Rtc,
    socket: UdpSocket,
    local_addr: SocketAddr,
    tx_packets: usize,
    rx_packets: usize,
}

fn build_peer(params: &Value) -> Result<(Peer, Value), Box<dyn std::error::Error>> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.set_nonblocking(true)?;
    let local_addr = socket.local_addr()?;
    let mut cfg = RtcConfig::new().set_rtp_mode(true).clear_codecs();
    for pt in [111u8, 112u8] {
        cfg.codec_config().add_config(
            Pt::from(pt),
            None,
            Codec::Opus,
            "48000".parse().unwrap(),
            Some(2),
            FormatParams::default(),
        );
    }
    let mut rtc = cfg.build(Instant::now());
    let local_candidate = Candidate::host(local_addr, "udp").map_err(|e| format!("candidate: {e:?}"))?;
    if rtc.add_local_candidate(local_candidate).is_none() {
        return Err("kunne ikke tilføje lokal kandidat".into());
    }

    let ice = &params["iceParameters"];
    let creds = IceCreds {
        ufrag: ice["usernameFragment"]
            .as_str()
            .ok_or("no usernameFragment")?
            .to_string(),
        pass: ice["password"]
            .as_str()
            .ok_or("no password")?
            .to_string(),
    };
    let fp = &params["dtlsParameters"]["fingerprints"][0];
    let hash_func = fp["algorithm"]
        .as_str()
        .ok_or("no fingerprint algorithm")?
        .to_lowercase();
    let value = fp["value"].as_str().ok_or("no fingerprint value")?;
    let bytes: Vec<u8> = value
        .split(':')
        .map(|h| u8::from_str_radix(h, 16))
        .collect::<Result<_, _>>()?;
    let remote_fp = Fingerprint {
        hash_func,
        bytes,
    };

    if let Some(cands) = params["iceCandidates"].as_array() {
        for c in cands {
            let ip = c["ip"].as_str().unwrap_or("");
            let port = c["port"].as_u64().unwrap_or(0) as u16;
            if let Ok(addr) = format!("{ip}:{port}").parse::<SocketAddr>() {
                if let Ok(cand) = Candidate::host(addr, "udp") {
                    let _ = rtc.add_remote_candidate(cand);
                }
            }
        }
    }

    let local_fp = {
        let mut api = rtc.direct_api();
        api.set_remote_ice_credentials(creds);
        api.set_remote_fingerprint(remote_fp);
        api.set_ice_controlling(true);
        api.local_dtls_fingerprint().clone()
    };
    rtc.direct_api().start_dtls(true)?;

    let fp_value = local_fp
        .bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    let dtls = json!({
        "role": "client",
        "fingerprints": [{ "algorithm": local_fp.hash_func, "value": fp_value }]
    });

    Ok((
        Peer {
            rtc,
            socket,
            local_addr,
            tx_packets: 0,
            rx_packets: 0,
        },
        dtls,
    ))
}

fn drain_outputs(peer: &mut Peer, events: &mut Vec<Event>) -> Result<(), String> {
    loop {
        match peer.rtc.poll_output() {
            Ok(Output::Timeout(_)) => break,
            Ok(Output::Transmit(v)) => {
                peer.tx_packets += 1;
                if let Err(e) = peer.socket.send_to(&v.contents, v.destination) {
                    eprintln!("send_to fejl: {e}");
                }
            }
            Ok(Output::Event(e)) => events.push(e),
            Err(e) => return Err(format!("poll_output: {e}")),
        }
    }
    Ok(())
}

fn pump(peer: &mut Peer, now: Instant, events: &mut Vec<Event>) -> Result<(), String> {
    peer.rtc
        .handle_input(Input::Timeout(now))
        .map_err(|e| format!("timeout input: {e}"))?;
    drain_outputs(peer, events)?;
    let mut buf = [0u8; 2048];
    loop {
        match peer.socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                peer.rx_packets += 1;
                let contents = (&buf[..n])
                    .try_into()
                    .map_err(|e| format!("receive convert: {e}"))?;
                peer.rtc
                    .handle_input(Input::Receive(
                        now,
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: peer.local_addr,
                            contents,
                        },
                    ))
                    .map_err(|e| format!("receive input: {e}"))?;
                drain_outputs(peer, events)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(format!("recv: {e}")),
        }
    }
    Ok(())
}

async fn wait_connected(peer: &mut Peer, label: &str) -> Result<(), Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        pump(peer, Instant::now(), &mut events)?;
        for ev in events.drain(..) {
            match ev {
                Event::Connected => {
                    println!("{label}: DTLS connected");
                    return Ok(());
                }
                Event::IceConnectionStateChange(s) => println!("{label}: ice {s:?}"),
                _ => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    Err(format!("{label}: ikke forbundet inden 8 s").into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    str0m::crypto::from_feature_flags().install_process_default();

    let base = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:4992".to_string());
    let password = "test-password-123";
    let token_a = http::login(&base, "probea", password, None).await?;
    let token_b = http::login(&base, "probeb", password, None).await?;
    let (a, _ae, _ac) = Session::connect(&base, &token_a, None, "en").await?;
    let (b, _be, _bc) = Session::connect(&base, &token_b, None, "en").await?;
    let a_id = a.join.own_user_id;

    let voice_channel = a.join.channels.iter().find(|c| c.is_voice() && !c.is_dm);
    for c in &a.join.channels {
        println!("channel {} '{}' kind={} dm={}", c.id, c.name, c.kind, c.is_dm);
    }
    let Some(voice_channel) = voice_channel else {
        return Err("ingen stemmekanal i join-data".into());
    };
    let channel_id = voice_channel.id;
    println!("voice channel: {} ({})", voice_channel.name, channel_id);

    // A joins voice and creates the producer transport.
    let joined = a
        .trpc()
        .mutate(
            "voice.join",
            Some(json!({ "channelId": channel_id, "state": { "micMuted": false, "soundMuted": false } })),
        )
        .await?;
    println!(
        "A join ok, router codecs: {}",
        joined["routerRtpCapabilities"]["codecs"]
            .as_array()
            .map(|v| v.len())
            .unwrap_or(0)
    );
    let pparams = a.trpc().mutate("voice.createProducerTransport", None).await?;
    println!("A producer transport params: {pparams}");
    let (mut peer_a, dtls_a) = build_peer(&pparams)?;
    a.trpc()
        .mutate("voice.connectProducerTransport", Some(json!({ "dtlsParameters": dtls_a })))
        .await?;
    println!("A producer transport connect sent");

    let mid: Mid = "0".into();
    let ssrc_a: Ssrc = 1001u32.into();
    {
        let mut api = peer_a.rtc.direct_api();
        api.declare_media(mid, MediaKind::Audio);
        api.declare_stream_tx(ssrc_a, None, mid, None);
    }
    let rtp_params = json!({
        "mid": "0",
        "codecs": [{
            "mimeType": "audio/opus",
            "payloadType": 111,
            "clockRate": 48000,
            "channels": 2,
            "parameters": { "useinbandfec": 1, "usedtx": 1, "stereo": 1, "sprop-stereo": 1, "maxplaybackrate": 48000, "maxaveragebitrate": 128000 },
            "rtcpFeedback": []
        }],
        "headerExtensions": [],
        "encodings": [{ "ssrc": 1001 }],
        "rtcp": { "cname": "sharkord-rust-probe", "reducedSize": true, "mux": true }
    });
    let produced = a
        .trpc()
        .mutate(
            "voice.produce",
            Some(json!({ "transportId": pparams["id"], "kind": "audio", "rtpParameters": rtp_params })),
        )
        .await?;
    println!("A produced audio: {produced}");

    // B joins, creates consumer transport and consumes A's audio.
    b.trpc()
        .mutate(
            "voice.join",
            Some(json!({ "channelId": channel_id, "state": { "micMuted": false, "soundMuted": false } })),
        )
        .await?;
    let cparams = b.trpc().mutate("voice.createConsumerTransport", None).await?;
    let (mut peer_b, dtls_b) = build_peer(&cparams)?;
    b.trpc()
        .mutate("voice.connectConsumerTransport", Some(json!({ "dtlsParameters": dtls_b })))
        .await?;
    println!("B consumer transport connect sent");

    let caps = json!({
        "codecs": [{
            "kind": "audio",
            "mimeType": "audio/opus",
            "preferredPayloadType": 111,
            "clockRate": 48000,
            "channels": 2,
            "parameters": { "useinbandfec": 1, "usedtx": 1, "stereo": 1, "maxplaybackrate": 48000, "maxaveragebitrate": 128000 },
            "rtcpFeedback": []
        }],
        "headerExtensions": []
    });
    let cons = b
        .trpc()
        .mutate(
            "voice.consume",
            Some(json!({ "kind": "audio", "remoteId": a_id, "rtpCapabilities": caps, "paused": false })),
        )
        .await?;
    println!("B consumer params: {cons}");
    let cons_pt = cons["consumerRtpParameters"]["codecs"][0]["payloadType"]
        .as_u64()
        .unwrap_or(111) as u8;
    let cons_ssrc = cons["consumerRtpParameters"]["encodings"][0]["ssrc"]
        .as_u64()
        .ok_or("no consumer ssrc")? as u32;
    {
        let mut api = peer_b.rtc.direct_api();
        api.declare_media(mid, MediaKind::Audio);
        api.expect_stream_rx(cons_ssrc.into(), None, mid, None);
    }

    wait_connected(&mut peer_a, "A").await?;
    wait_connected(&mut peer_b, "B").await?;

    // A sends dummy Opus packets; B must receive them.
    let pt = Pt::from(111u8);
    let mut events_a = Vec::new();
    let mut events_b = Vec::new();
    let mut received = 0usize;
    let mut rx_any = 0usize;
    let mut tx_a = 0usize;
    let mut all_b = Vec::new();
    for i in 0..40u32 {
        let payload: [u8; 3] = [0xF8, 0xFF, 0xFE];
        {
            let mut api = peer_a.rtc.direct_api();
            if let Some(tx) = api.stream_tx(&ssrc_a) {
                tx.write_rtp(RtpWrite::new(
                    pt,
                    SeqNo::from(2000u64 + i as u64),
                    960 * i,
                    Instant::now(),
                    &payload[..],
                ));
            } else {
                println!("A: stream_tx None!");
            }
        }
        let deadline = Instant::now() + Duration::from_millis(20);
        while Instant::now() < deadline {
            pump(&mut peer_a, Instant::now(), &mut events_a)?;
            for ev in events_a.drain(..) {
                match ev {
                    Event::RtpPacket(_) => {}
                    Event::IceConnectionStateChange(s) => println!("A ice {s:?}"),
                    _ => {}
                }
            }
            if i == 0 && tx_a == 0 {
                // count transmits separately is noisy; skip
            }
            pump(&mut peer_b, Instant::now(), &mut events_b)?;
            for ev in events_b.drain(..) {
                match ev {
                    Event::RtpPacket(p) => {
                        rx_any += 1;
                        all_b.push(format!("ssrc={} pt={} len={}", *p.header.ssrc, *p.header.payload_type, p.payload.len()));
                        if p.header.ssrc == Ssrc::from(cons_ssrc) && !p.payload.is_empty() {
                            received += 1;
                            if received == 1 {
                                println!(
                                    "B modtog RTP: ssrc={} pt={} len={} bytes={:?}",
                                    *p.header.ssrc,
                                    *p.header.payload_type,
                                    p.payload.len(),
                                    &p.payload[..]
                                );
                            }
                        }
                    }
                    Event::IceConnectionStateChange(s) => println!("B ice {s:?}"),
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        tx_a += 1;
    }
    println!(
        "A connected? {}; A tx={} rx={}; B tx={} rx={}; B modtog {received} pakker (pt={cons_pt}), rå event-pakker={rx_any}, eksempler={:?}",
        peer_a.rtc.is_connected(),
        peer_a.tx_packets,
        peer_a.rx_packets,
        peer_b.tx_packets,
        peer_b.rx_packets,
        &all_b[..all_b.len().min(3)]
    );
    if received == 0 {
        return Err("ingen RTP-pakker modtaget på B".into());
    }
    println!("VOICE TRANSPORT OK");
    Ok(())
}
