//! Headless end-to-end test of the voice engine against a real Sharkord server.
//!
//! `sharkord-app.exe --voice-test http://127.0.0.1:4992`
//!
//! Logs in as `probea` and `probeb`, joins the first voice channel with both,
//! starts screen sharing on A and checks that B receives decoded video frames.

use std::time::{Duration, Instant};

use sharkord_native::http;
use sharkord_native::session::Session;

use crate::voice_engine::{self, EngineCommand, EngineEvent, ScreenQuality, VoiceEngine};

const PASSWORD: &str = "test-password-123";

struct Watch {
    labels: Vec<&'static str>,
    connected: Vec<bool>,
    own_screen_frames: usize,
    remote_screen_frames: usize,
    remote_frame_key: Option<String>,
    screen_closed: bool,
    errors: Vec<String>,
    statuses: Vec<String>,
    saw_state_sharing: bool,
}

impl Watch {
    fn new(labels: Vec<&'static str>) -> Self {
        let n = labels.len();
        Watch {
            labels,
            connected: vec![false; n],
            own_screen_frames: 0,
            remote_screen_frames: 0,
            remote_frame_key: None,
            screen_closed: false,
            errors: Vec::new(),
            statuses: Vec::new(),
            saw_state_sharing: false,
        }
    }
}

fn handle(idx: usize, ev: EngineEvent, w: &mut Watch) {
    match ev {
        EngineEvent::Status(s) => {
            println!("[{}] status: {s}", w.labels[idx]);
            if s == "Stemme forbundet" {
                w.connected[idx] = true;
            }
            w.statuses.push(s);
        }
        EngineEvent::Error(e) => {
            println!("[{}] FEJL: {e}", w.labels[idx]);
            w.errors.push(e);
        }
        EngineEvent::ConnectionLost => {
            println!("[{}] medieforbindelsen blev afbrudt", w.labels[idx]);
        }
        EngineEvent::State {
            sharing_screen,
            webcam,
        } => {
            println!(
                "[{}] state: sharing_screen={sharing_screen} webcam={webcam}",
                w.labels[idx]
            );
            if sharing_screen {
                w.saw_state_sharing = true;
            }
        }
        EngineEvent::VideoFrame {
            key,
            width,
            height,
            rgba,
        } => {
            if key == "own-screen" {
                w.own_screen_frames += 1;
                if w.own_screen_frames == 1 {
                    println!(
                        "[{}] egen skærm: {width}x{height}, {} bytes",
                        w.labels[idx],
                        rgba.len()
                    );
                }
            } else {
                w.remote_screen_frames += 1;
                if w.remote_frame_key.is_none() {
                    println!(
                        "[{}] fjernvideo '{key}': {width}x{height}, {} bytes",
                        w.labels[idx],
                        rgba.len()
                    );
                }
                w.remote_frame_key = Some(key);
            }
        }
        EngineEvent::Stats(_) => {}
        EngineEvent::VideoClosed { key } => {
            println!("[{}] video lukket: {key}", w.labels[idx]);
            if key.starts_with("screen:") {
                w.screen_closed = true;
            }
        }
    }
}

async fn pump(
    a: &mut VoiceEngine,
    b: &mut VoiceEngine,
    w: &mut Watch,
    until: Instant,
    mut done: impl FnMut(&Watch) -> bool,
) -> bool {
    while Instant::now() < until {
        if done(w) {
            return true;
        }
        let mut got = false;
        while let Ok(ev) = a.ev_rx.try_recv() {
            handle(0, ev, w);
            got = true;
        }
        while let Ok(ev) = b.ev_rx.try_recv() {
            handle(1, ev, w);
            got = true;
        }
        if done(w) {
            return true;
        }
        if !got {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    done(w)
}

/// The self-test creates fixed test accounts, so it may only talk to a
/// server on this computer.
fn is_local_base(base: &str) -> bool {
    sharkord_core::url::is_loopback_host(sharkord_core::url::host_of(base))
}

pub async fn run(base: &str) -> Result<(), String> {
    if !is_local_base(base) {
        return Err(
            "--voice-test virker kun mod localhost (brug fx http://127.0.0.1:4992)".to_string(),
        );
    }
    let token_a = http::login(base, "probea", PASSWORD, None)
        .await
        .map_err(|e| format!("login probea: {e}"))?;
    let token_b = http::login(base, "probeb", PASSWORD, None)
        .await
        .map_err(|e| format!("login probeb: {e}"))?;
    let (a, _ae, _ac) = Session::connect(base, &token_a, None, "en")
        .await
        .map_err(|e| format!("connect probea: {e}"))?;
    let (b, _be, _bc) = Session::connect(base, &token_b, None, "en")
        .await
        .map_err(|e| format!("connect probeb: {e}"))?;
    let a_id = a.join.own_user_id;
    println!("probea={a_id}, probeb={}", b.join.own_user_id);
    let channel = a
        .join
        .channels
        .iter()
        .find(|c| c.is_voice() && !c.is_dm)
        .ok_or("ingen stemmekanal fundet")?;
    let channel_id = channel.id;
    println!("stemmekanal: {} ({channel_id})", channel.name);

    a.join_voice(channel_id)
        .await
        .map_err(|e| format!("probea voice.join: {e}"))?;
    let mut eng_a = voice_engine::spawn(
        a.trpc().clone(),
        a_id,
        channel_id,
        base,
        None,
        None,
        true,
        crate::audio_engine::MicFilterConfig::default(),
    )?;
    let mut w = Watch::new(vec!["A", "B"]);

    // A must connect its transports and publish the microphone.
    let mut none_engine = dummy_engine();
    if !pump(
        &mut eng_a,
        &mut none_engine,
        &mut w,
        Instant::now() + Duration::from_secs(12),
        |w| w.connected[0],
    )
    .await
    {
        return Err(format!(
            "A blev ikke forbundet; fejl={:?}, status={:?}",
            w.errors, w.statuses
        ));
    }
    // Give the audio producer a moment to publish before B joins.
    tokio::time::sleep(Duration::from_millis(500)).await;

    b.join_voice(channel_id)
        .await
        .map_err(|e| format!("probeb voice.join: {e}"))?;
    let mut eng_b = voice_engine::spawn(
        b.trpc().clone(),
        b.join.own_user_id,
        channel_id,
        base,
        None,
        None,
        true,
        crate::audio_engine::MicFilterConfig::default(),
    )?;
    w.labels = vec!["A", "B"];

    // B must connect.
    let mut wb = Watch::new(vec!["A", "B"]);
    let mut none_engine2 = dummy_engine();
    if !pump(
        &mut none_engine2,
        &mut eng_b,
        &mut wb,
        Instant::now() + Duration::from_secs(12),
        |w| w.connected[1],
    )
    .await
    {
        return Err(format!(
            "B blev ikke forbundet; fejl={:?}, status={:?}",
            wb.errors, wb.statuses
        ));
    }
    w.errors.extend(wb.errors);
    w.statuses.extend(wb.statuses);

    // Wait for audio consumption to start: B should receive A's microphone
    // packets, and A should receive B's.
    let rx_before_b = voice_engine::rx_audio_packets();
    let audio_deadline = Instant::now() + Duration::from_secs(12);
    let mut audio_ok = false;
    while Instant::now() < audio_deadline {
        drain(&mut eng_a, &mut eng_b, &mut w);
        if voice_engine::rx_audio_packets() > rx_before_b {
            audio_ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!(
        "lyd modtaget (opus-pakker): {}",
        voice_engine::rx_audio_packets() - rx_before_b
    );

    // A starts screen sharing; B must receive and decode video frames.
    let screen_audio_before = voice_engine::rx_screen_audio_packets();
    eng_a
        .cmd_tx
        .send(EngineCommand::StartScreenShare {
            audio_pid: None,
            audio_enabled: true,
            quality: ScreenQuality::default(),
            target: Default::default(),
            codec: crate::video_codec::VideoCodec::H264,
        })
        .map_err(|e| e.to_string())?;
    let video_ok = pump(
        &mut eng_a,
        &mut eng_b,
        &mut w,
        Instant::now() + Duration::from_secs(20),
        |w| w.remote_screen_frames > 0 && w.own_screen_frames > 0,
    )
    .await;
    println!(
        "skærm: egen={} fjern={} noegle={:?} state={} video_ok={video_ok}",
        w.own_screen_frames,
        w.remote_screen_frames,
        w.remote_frame_key,
        w.saw_state_sharing
    );

    // Screen audio (system audio) must arrive at B too.
    let audio_deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < audio_deadline
        && voice_engine::rx_screen_audio_packets() <= screen_audio_before
    {
        drain(&mut eng_a, &mut eng_b, &mut w);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let screen_audio_packets = voice_engine::rx_screen_audio_packets() - screen_audio_before;
    let screen_audio_ok = screen_audio_packets > 0;
    println!("skærmlyd modtaget (opus-pakker): {screen_audio_packets}");

    // Stop sharing; B must get VideoClosed.
    eng_a
        .cmd_tx
        .send(EngineCommand::StopScreenShare)
        .map_err(|e| e.to_string())?;
    let closed_ok = pump(
        &mut eng_a,
        &mut eng_b,
        &mut w,
        Instant::now() + Duration::from_secs(10),
        |w| w.screen_closed,
    )
    .await;
    println!("skærm lukket event: {closed_ok}");

    // Share again with app-only audio (the test process itself as target) to
    // verify the per-process capture path end to end.
    let per_proc_before = voice_engine::rx_screen_audio_packets();
    let errors_before_proc = w.errors.len();
    eng_a
        .cmd_tx
        .send(EngineCommand::StartScreenShare {
            audio_pid: Some(std::process::id()),
            audio_enabled: true,
            quality: ScreenQuality::Low,
            target: Default::default(),
            codec: crate::video_codec::VideoCodec::H264,
        })
        .map_err(|e| e.to_string())?;
    let proc_deadline = Instant::now() + Duration::from_secs(15);
    let mut per_proc_ok = false;
    while Instant::now() < proc_deadline {
        drain(&mut eng_a, &mut eng_b, &mut w);
        if voice_engine::rx_screen_audio_packets() > per_proc_before {
            per_proc_ok = true;
            break;
        }
        if w.errors[errors_before_proc..]
            .iter()
            .any(|e| e.contains("skærmlyd"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let per_proc_packets = voice_engine::rx_screen_audio_packets() - per_proc_before;
    println!("skærmlyd kun fra valgt app (opus-pakker): {per_proc_packets}");
    let _ = eng_a.cmd_tx.send(EngineCommand::StopScreenShare);
    let proc_close_deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < proc_close_deadline {
        drain(&mut eng_a, &mut eng_b, &mut w);
        if w.screen_closed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    // Camera: works when a camera exists, otherwise it must fail cleanly.
    let errors_before_camera = w.errors.len();
    eng_a
        .cmd_tx
        .send(EngineCommand::StartCamera {
            device_index: 0,
            width: 640,
            height: 360,
            fps: 30,
        })
        .map_err(|e| e.to_string())?;
    let camera_deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < camera_deadline {
        drain(&mut eng_a, &mut eng_b, &mut w);
        let remote = w
            .remote_frame_key
            .as_deref()
            .map_or(false, |k| k.starts_with("video:"));
        if remote {
            break;
        }
        let camera_error = w.errors[errors_before_camera..]
            .iter()
            .any(|e| e.contains("kamera"));
        if camera_error {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let camera_errors: Vec<String> = w.errors[errors_before_camera..].to_vec();
    println!(
        "kamera: video_key={:?} fejl={:?}",
        w.remote_frame_key, camera_errors
    );
    let _ = eng_a.cmd_tx.send(EngineCommand::StopCamera);

    let _ = eng_a.cmd_tx.send(EngineCommand::Shutdown);
    let _ = eng_b.cmd_tx.send(EngineCommand::Shutdown);
    let _ = a.leave_voice().await;
    let _ = b.leave_voice().await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let unexpected: Vec<&String> = w
        .errors
        .iter()
        .filter(|e| {
            !e.contains("mikrofon") && !e.contains("højttaler") && !e.contains("kamera")
        })
        .collect();
    println!("fejl i alt: {:?}", w.errors);
    if !audio_ok {
        return Err("ingen lydpakker modtaget inden 12 s".to_string());
    }
    if !unexpected.is_empty() {
        return Err(format!("uventede fejl: {unexpected:?}"));
    }
    if w.remote_screen_frames == 0 || w.own_screen_frames == 0 {
        return Err("skærmdeling gav ikke video på begge klienter".to_string());
    }
    if !screen_audio_ok {
        return Err("skærmlyd blev ikke modtaget af den anden klient".to_string());
    }
    if !per_proc_ok {
        return Err("skærmlyd fra valgt app blev ikke modtaget".to_string());
    }
    if !closed_ok {
        return Err("VideoClosed kom ikke ved stop af skærmdeling".to_string());
    }
    println!("VOICE SELFTEST OK");
    Ok(())
}

fn drain(a: &mut VoiceEngine, b: &mut VoiceEngine, w: &mut Watch) {
    while let Ok(ev) = a.ev_rx.try_recv() {
        handle(0, ev, w);
    }
    while let Ok(ev) = b.ev_rx.try_recv() {
        handle(1, ev, w);
    }
}

fn dummy_engine() -> VoiceEngine {
    let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
    let (_tx, ev_rx) = tokio::sync::mpsc::channel(1);
    VoiceEngine {
        cmd_tx,
        ev_rx,
        cancel: None,
        task: None,
        connected: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    }
}
