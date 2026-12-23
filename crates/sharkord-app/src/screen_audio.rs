//! Screen-share audio capture on Windows (WASAPI loopback).
//!
//! Two modes:
//! * whole system audio, excluding this process (Sharkord itself), through
//!   Windows process loopback with `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE`.
//!   Falls back to ordinary WASAPI loopback on the default render endpoint.
//! * audio from one process tree only (for example a game), through process
//!   loopback with `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`.
//!
//! Captured audio is downmixed to mono, resampled to 48 kHz and encoded as
//! Opus in 20 ms frames (960 samples) and sent on a channel.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{GUID, HRESULT, Interface, PROPVARIANT};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, eConsole,
    eRender, IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

const SAMPLE_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = 960; // 20 ms
const FORMAT_TAG_PCM: u16 = 1;
const FORMAT_TAG_IEEE_FLOAT: u16 = 3;
const FORMAT_TAG_EXTENSIBLE: u16 = 0xFFFE;
const VT_BLOB: u16 = 65;
// AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: lets the audio engine convert to our format.
const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;

#[derive(Clone, Debug)]
pub struct AudioApp {
    pub pid: u32,
    pub name: String,
}

pub struct ScreenAudioHandle {
    stop: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl ScreenAudioHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for ScreenAudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.join.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Process loopback activation
// ---------------------------------------------------------------------------

/// Hand-built PROPVARIANT with VT_BLOB, matching the Windows layout on x64:
/// 8-byte header, then BLOB { cbSize, pBlobData } (4 bytes padding before the pointer).
#[repr(C)]
struct BlobPropVariant {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    cb_size: u32,
    p_blob: *mut c_void,
}

type ActivateResult = Result<usize, String>;

// SAFETY: COM vtable for the hand-built activation handler. The entries
// follow the IUnknown / IActivateAudioInterfaceCompletionHandler stdcall
// ABI, and `this` must point to a live CompletionHandler while Windows
// holds a reference. handler_release frees the box on the last release.
#[repr(C)]
struct HandlerVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    activate_completed: unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT,
}

#[repr(C)]
struct CompletionHandler {
    vtbl: *const HandlerVtbl,
    refs: AtomicU32,
    result_tx: Mutex<Option<Sender<ActivateResult>>>,
}

const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_c000_000000000046);
const IID_COMPLETION_HANDLER: GUID = GUID::from_u128(0x41d949ab_9862_444a_80f6_c261334da5eb);
// Free-threaded marker interface. Without it, ActivateAudioInterfaceAsync fails
// with E_ILLEGAL_METHOD_CALL (0x8000000E).
const IID_AGILE_OBJECT: GUID = GUID::from_u128(0x94ea2b94_e9cc_49e0_c0ff_ee64ca8f5b90);

static HANDLER_VTBL: HandlerVtbl = HandlerVtbl {
    query_interface: handler_query_interface,
    add_ref: handler_add_ref,
    release: handler_release,
    activate_completed: handler_activate_completed,
};

// SAFETY: called through the COM vtable with a live CompletionHandler as
// `this`; `iid` and `out` are null-checked and `out` only receives the
// object pointer or null.
unsafe extern "system" fn handler_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    out: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null() || out.is_null() {
        return HRESULT(0x80004003u32 as i32); // E_POINTER
    }
    let wanted = *iid;
    if wanted != IID_IUNKNOWN && wanted != IID_COMPLETION_HANDLER && wanted != IID_AGILE_OBJECT {
        *out = std::ptr::null_mut();
        return HRESULT(0x80004002u32 as i32); // E_NOINTERFACE
    }
    let handler = &*(this as *const CompletionHandler);
    handler.refs.fetch_add(1, Ordering::SeqCst);
    *out = this;
    HRESULT(0)
}

// SAFETY: `this` is a live CompletionHandler; the atomic count is updated
// through the shared reference.
unsafe extern "system" fn handler_add_ref(this: *mut c_void) -> u32 {
    let handler = &*(this as *const CompletionHandler);
    handler.refs.fetch_add(1, Ordering::SeqCst) + 1
}

// SAFETY: `this` is a live CompletionHandler with at least one reference;
// the last release drops the Box allocated in activate_process_loopback.
unsafe extern "system" fn handler_release(this: *mut c_void) -> u32 {
    let handler = &*(this as *const CompletionHandler);
    let previous = handler.refs.fetch_sub(1, Ordering::SeqCst);
    if previous == 1 {
        drop(Box::from_raw(this as *mut CompletionHandler));
        0
    } else {
        previous - 1
    }
}

// SAFETY: `this` is a live CompletionHandler kept alive by its refcount;
// `operation` is only borrowed through from_raw_borrowed when non-null.
unsafe extern "system" fn handler_activate_completed(
    this: *mut c_void,
    operation: *mut c_void,
) -> HRESULT {
    let handler = &*(this as *const CompletionHandler);
    // Keep the object alive until this callback is done, even if the waiter
    // drops its reference right after receiving the result.
    handler.refs.fetch_add(1, Ordering::SeqCst);
    let mut result: ActivateResult = Err(tr!("lyd: ActivateCompleted uden operation", "audio: ActivateCompleted without an operation").to_string());
    if !operation.is_null() {
        let op_ptr = operation;
        if let Some(op) = IActivateAudioInterfaceAsyncOperation::from_raw_borrowed(&op_ptr) {
            let mut hr = HRESULT(0);
            let mut unknown: Option<windows::core::IUnknown> = None;
            match op.GetActivateResult(&mut hr, &mut unknown) {
                Ok(()) if hr.is_ok() => {
                    if let Some(unk) = unknown {
                        match unk.cast::<IAudioClient>() {
                            Ok(client) => result = Ok(client.into_raw() as usize),
                            Err(e) => result = Err(format!("IAudioClient: {e}")),
                        }
                    } else {
                        result = Err(tr!("lyd: tom lydklient", "audio: empty audio client").to_string());
                    }
                }
                Ok(()) => {
                    result = Err(tr_fmt!(
                        "process-loopback fejlede (HRESULT 0x{:08X})", "process loopback failed (HRESULT 0x{:08X})",
                        hr.0
                    ))
                }
                Err(e) => result = Err(format!("GetActivateResult: {e}")),
            }
        }
    }
    if let Ok(mut guard) = handler.result_tx.lock() {
        if let Some(tx) = guard.take() {
            let _ = tx.send(result);
        }
    }
    handler_release(this);
    HRESULT(0)
}

/// Activates the process-loopback `IAudioClient` for `pid`.
// SAFETY: COM must be initialized on the calling thread with
// COINIT_MULTITHREADED (the capture thread does this). The boxed handler is
// passed to COM with from_raw (one owned reference, kept alive by its
// refcount) and the hand-built PROPVARIANT blob stays alive for the call.
unsafe fn activate_process_loopback(pid: u32, include: bool) -> Result<IAudioClient, String> {
    let (tx, rx) = mpsc::channel::<ActivateResult>();
    let handler_ptr = Box::into_raw(Box::new(CompletionHandler {
        vtbl: &HANDLER_VTBL,
        refs: AtomicU32::new(1),
        result_tx: Mutex::new(Some(tx)),
    }));
    let handler_iface =
        IActivateAudioInterfaceCompletionHandler::from_raw(handler_ptr as *mut c_void);

    // Boxed so its address is stable while the asynchronous activation runs.
    let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: if include {
                    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                } else {
                    PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE
                },
            },
        },
    });
    let pv = BlobPropVariant {
        vt: VT_BLOB,
        reserved1: 0,
        reserved2: 0,
        reserved3: 0,
        cb_size: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        p_blob: params.as_ref() as *const AUDIOCLIENT_ACTIVATION_PARAMS as *mut c_void,
    };
    let iid = <IAudioClient as Interface>::IID;
    let call = ActivateAudioInterfaceAsync(
        VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
        &iid,
        Some(&pv as *const BlobPropVariant as *const PROPVARIANT),
        &handler_iface,
    );
    let result = match call {
        Ok(op) => {
            let received = rx.recv_timeout(Duration::from_secs(5));
            drop(op);
            match received {
                Ok(v) => v,
                Err(_) => Err(tr!("lydoptagelsen svarede ikke inden 5 s", "the audio capture did not respond within 5 s").to_string()),
            }
        }
        Err(e) => rx
            .recv_timeout(Duration::from_millis(200))
            .unwrap_or_else(|_| Err(format!("ActivateAudioInterfaceAsync: {e}"))),
    };
    drop(handler_iface);
    drop(params);
    match result {
        Ok(raw) => Ok(IAudioClient::from_raw(raw as *mut c_void)),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Audio client setup
// ---------------------------------------------------------------------------

struct FormatInfo {
    channels: usize,
    rate: u32,
    /// 1 = 16-bit PCM, 3 = 32-bit float.
    tag: u16,
}

// SAFETY: `fmt` must be null or a valid WAVEFORMATEX/WAVEFORMATEXTENSIBLE
// from WASAPI; it is null-checked and the extensible part is read only
// when wFormatTag says so.
unsafe fn read_format(fmt: *const WAVEFORMATEX) -> Result<FormatInfo, String> {
    if fmt.is_null() {
        return Err(tr!("lyd: intet lydformat", "audio: no audio format").to_string());
    }
    let w_tag = std::ptr::read_volatile(std::ptr::addr_of!((*fmt).wFormatTag));
    let channels = std::ptr::read_volatile(std::ptr::addr_of!((*fmt).nChannels)) as usize;
    let rate = std::ptr::read_volatile(std::ptr::addr_of!((*fmt).nSamplesPerSec));
    let block_align = std::ptr::read_volatile(std::ptr::addr_of!((*fmt).nBlockAlign)) as usize;
    let bits = std::ptr::read_volatile(std::ptr::addr_of!((*fmt).wBitsPerSample)) as usize;
    if channels == 0 || rate == 0 || block_align == 0 {
        return Err(tr!("lyd: ugyldigt lydformat", "audio: invalid audio format").to_string());
    }
    let tag = if w_tag == FORMAT_TAG_EXTENSIBLE {
        let ext = fmt as *const WAVEFORMATEXTENSIBLE;
        let sub = std::ptr::read_unaligned(std::ptr::addr_of!((*ext).SubFormat));
        match sub.data1 {
            1 => FORMAT_TAG_PCM,
            3 => FORMAT_TAG_IEEE_FLOAT,
            other => {
                return Err(tr_fmt!(
                    "lyd: underformat {other} understøttes ikke (kun PCM og float)", "audio: subformat {other} is not supported (PCM and float only)"
                ))
            }
        }
    } else {
        w_tag
    };
    match tag {
        FORMAT_TAG_IEEE_FLOAT if bits == 32 => {}
        FORMAT_TAG_PCM if bits == 16 => {}
        FORMAT_TAG_IEEE_FLOAT | FORMAT_TAG_PCM => {
            return Err(tr_fmt!(
                "lyd: {bits}-bit lydformat understøttes ikke", "audio: {bits}-bit audio format is not supported"
            ))
        }
        other => {
            return Err(tr_fmt!(
                "lyd: lydformat med tag {other} understøttes ikke", "audio: audio format with tag {other} is not supported"
            ))
        }
    }
    Ok(FormatInfo {
        channels,
        rate,
        tag,
    })
}

/// Opens a capture client. Returns the client and whether it is a
/// process-loopback client (which does not implement GetMixFormat).
/// `pid == Some(p)`: only process tree `p`.
/// `pid == None`: system audio without our own process, with ordinary device
/// loopback as fallback.
// SAFETY: COM must be initialized on the calling thread; all COM objects
// are owned interface values and activate_process_loopback handles its own
// raw pointers.
unsafe fn open_client(pid: Option<u32>) -> Result<(IAudioClient, bool), String> {
    match pid {
        Some(target) => activate_process_loopback(target, true).map(|c| (c, true)),
        None => {
            let own = std::process::id();
            if let Ok(client) = activate_process_loopback(own, false) {
                return Ok((client, true));
            }
            // Fallback: ordinary WASAPI loopback on the default render endpoint.
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &MMDeviceEnumerator,
                None::<&windows::core::IUnknown>,
                CLSCTX_ALL,
            )
            .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|e| tr_fmt!("standard lydenhed: {e}", "default audio device: {e}"))?;
            device
                .Activate::<IAudioClient>(CLSCTX_ALL, None)
                .map(|c| (c, false))
                .map_err(|e| format!("IAudioClient: {e}"))
        }
    }
}

// ---------------------------------------------------------------------------
// Resampling + Opus encoding
// ---------------------------------------------------------------------------

/// Linear resampler from `rate_in` to 48 kHz.
struct Resampler {
    step: f64,
    pos: f64,
    prev: f32,
    started: bool,
}

impl Resampler {
    fn new(rate_in: u32) -> Self {
        Resampler {
            step: rate_in as f64 / SAMPLE_RATE as f64,
            pos: 0.0,
            prev: 0.0,
            started: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        for &sample in input {
            if !self.started {
                self.started = true;
                self.prev = sample;
                self.pos = 0.0;
            }
            while self.pos < 1.0 {
                out.push(self.prev + (sample - self.prev) * self.pos as f32);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = sample;
        }
    }
}

struct FrameEncoder {
    encoder: opus::Encoder,
    fifo: Vec<f32>,
    tx: Sender<Vec<u8>>,
}

impl FrameEncoder {
    fn new(tx: Sender<Vec<u8>>, bitrate_bps: u32) -> Result<Self, String> {
        let mut encoder = opus::Encoder::new(
            SAMPLE_RATE,
            opus::Channels::Mono,
            opus::Application::Audio,
        )
        .map_err(|e| tr_fmt!("opus-koder: {e}", "Opus encoder: {e}"))?;
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(
            bitrate_bps.clamp(16_000, 320_000) as i32,
        ));
        let _ = encoder.set_inband_fec(false);
        let _ = encoder.set_dtx(false);
        Ok(FrameEncoder {
            encoder,
            fifo: Vec::with_capacity(FRAME_SAMPLES * 2),
            tx,
        })
    }

    /// Pushes 48 kHz mono samples. Returns false when the receiver is gone.
    fn push(&mut self, mono: &[f32]) -> bool {
        self.fifo.extend_from_slice(mono);
        let mut out = [0u8; 4000];
        while self.fifo.len() >= FRAME_SAMPLES {
            let mut frame = [0f32; FRAME_SAMPLES];
            frame.copy_from_slice(&self.fifo[..FRAME_SAMPLES]);
            self.fifo.drain(..FRAME_SAMPLES);
            if let Ok(n) = self.encoder.encode_float(&frame, &mut out) {
                if n > 0 && self.tx.send(out[..n].to_vec()).is_err() {
                    return false;
                }
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Capture thread
// ---------------------------------------------------------------------------

fn capture_thread(
    pid: Option<u32>,
    stop: Arc<AtomicBool>,
    tx: Sender<Vec<u8>>,
    bitrate_bps: u32,
    ready: Sender<Result<(), String>>,
) {
    // SAFETY: this dedicated capture thread initializes COM as multithreaded;
    // WASAPI format pointers are used only while valid, GetBuffer pointers are
    // read only before ReleaseBuffer, and all COM objects stay on this thread.
    unsafe {
        let _ = CoInitializeEx(None::<*const c_void>, COINIT_MULTITHREADED);

        let (client, process_loopback) = match open_client(pid) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };

        let (info, capture): (FormatInfo, IAudioCaptureClient) = if process_loopback {
            // Process loopback clients do not implement GetMixFormat: pick the
            // capture format ourselves. The audio engine converts with
            // AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM.
            let wfx = WAVEFORMATEX {
                wFormatTag: FORMAT_TAG_PCM,
                nChannels: 2,
                nSamplesPerSec: SAMPLE_RATE,
                nAvgBytesPerSec: SAMPLE_RATE * 4,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let mut last_err = String::new();
            let mut capture = None;
            for flags in [
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
            ] {
                match client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, &wfx, None) {
                    Ok(()) => match client.GetService::<IAudioCaptureClient>() {
                        Ok(c) => {
                            capture = Some(c);
                            break;
                        }
                        Err(e) => last_err = format!("IAudioCaptureClient: {e}"),
                    },
                    Err(e) => last_err = tr_fmt!("Initialize lydoptagelse: {e}", "Initialize audio capture: {e}"),
                }
            }
            let Some(capture) = capture else {
                let _ = ready.send(Err(tr_fmt!("lyd: {last_err}", "audio: {last_err}")));
                return;
            };
            (
                FormatInfo {
                    channels: 2,
                    rate: SAMPLE_RATE,
                    tag: FORMAT_TAG_PCM,
                },
                capture,
            )
        } else {
            let fmt_ptr = match client.GetMixFormat() {
                Ok(p) => p,
                Err(e) => {
                    let _ = ready.send(Err(tr_fmt!("lyd: GetMixFormat fejlede: {e}", "audio: GetMixFormat failed: {e}")));
                    return;
                }
            };
            let info = match read_format(fmt_ptr) {
                Ok(i) => i,
                Err(e) => {
                    CoTaskMemFree(Some(fmt_ptr as *const c_void));
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let init = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                2_000_000, // 200 ms buffer in 100-ns units
                0,
                fmt_ptr,
                None,
            );
            CoTaskMemFree(Some(fmt_ptr as *const c_void));
            if let Err(e) = init {
                let _ = ready.send(Err(tr_fmt!("lyd: Initialize fejlede: {e}", "audio: Initialize failed: {e}")));
                return;
            }
            let capture: IAudioCaptureClient = match client.GetService() {
                Ok(c) => c,
                Err(e) => {
                    let _ = ready.send(Err(tr_fmt!("lyd: IAudioCaptureClient fejlede: {e}", "audio: IAudioCaptureClient failed: {e}")));
                    return;
                }
            };
            (info, capture)
        };
        if let Err(e) = client.Start() {
            let _ = ready.send(Err(tr_fmt!("lyd: kunne ikke starte optagelsen: {e}", "audio: could not start the capture: {e}")));
            return;
        }
        if ready.send(Ok(())).is_err() {
            let _ = client.Stop();
            return;
        }

        let mut encoder = match FrameEncoder::new(tx.clone(), bitrate_bps) {
            Ok(e) => e,
            Err(_) => {
                let _ = client.Stop();
                return;
            }
        };
        let mut resampler = Resampler::new(info.rate);
        let mut mono_src: Vec<f32> = Vec::new();
        let mut mono48: Vec<f32> = Vec::new();
        let mut last_data = Instant::now();
        let mut receiver_gone = false;

        while !stop.load(Ordering::Relaxed) && !receiver_gone {
            loop {
                let packet: u32 = capture.GetNextPacketSize().unwrap_or_default();
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames: u32 = 0;
                let mut flags: u32 = 0;
                if capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .is_err()
                {
                    break;
                }
                if frames > 0 {
                    let n = frames as usize;
                    mono_src.clear();
                    if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                        mono_src.resize(n, 0.0);
                    } else if info.tag == FORMAT_TAG_IEEE_FLOAT {
                        let samples =
                            std::slice::from_raw_parts(data as *const f32, n * info.channels);
                        for chunk in samples.chunks_exact(info.channels) {
                            let sum: f32 = chunk.iter().sum();
                            mono_src.push(sum / info.channels as f32);
                        }
                    } else {
                        let samples =
                            std::slice::from_raw_parts(data as *const i16, n * info.channels);
                        for chunk in samples.chunks_exact(info.channels) {
                            let sum: f32 = chunk.iter().map(|&s| s as f32 / 32768.0).sum();
                            mono_src.push(sum / info.channels as f32);
                        }
                    }
                    let _ = capture.ReleaseBuffer(frames);
                    mono48.clear();
                    resampler.process(&mono_src, &mut mono48);
                    if !encoder.push(&mono48) {
                        receiver_gone = true;
                        break;
                    }
                    last_data = Instant::now();
                } else {
                    let _ = capture.ReleaseBuffer(0);
                }
            }

            // Keep the stream alive with silence when the loopback source is idle.
            if !receiver_gone && last_data.elapsed() >= Duration::from_millis(20) {
                let ms = (last_data.elapsed().as_millis() as usize).clamp(20, 60);
                mono48.clear();
                mono48.resize(48 * ms, 0.0);
                if !encoder.push(&mono48) {
                    receiver_gone = true;
                    last_data = Instant::now();
                    // Receiver is gone: leave the loop via the while condition.
                    continue;
                }
                last_data = Instant::now();
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = client.Stop();
    }
}

/// Starts capturing audio on a dedicated thread.
///
/// * `pid == None`: all system audio except this process (Sharkord itself).
/// * `pid == Some(p)`: only the process tree of `p`.
///
/// Encoded Opus packets (20 ms, 48 kHz mono) are sent on `tx`.
/// `bitrate_bps` is the Opus target bitrate for the stream.
pub fn start_screen_audio(
    pid: Option<u32>,
    tx: Sender<Vec<u8>>,
    bitrate_bps: u32,
) -> Result<ScreenAudioHandle, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let stop_thread = stop.clone();
    let join = thread::Builder::new()
        .name("sharkord-screen-audio".to_string())
        .spawn(move || capture_thread(pid, stop_thread, tx, bitrate_bps, ready_tx))
        .map_err(|e| tr_fmt!("kunne ikke starte lydoptagelsestråd: {e}", "could not start audio capture thread: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(())) => Ok(ScreenAudioHandle {
            stop,
            join: Mutex::new(Some(join)),
        }),
        Ok(Err(e)) => {
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            // Do not block forever on a stuck activation; the thread exits on its own timeout.
            Err(tr!("lydoptagelsen svarede ikke", "the audio capture did not respond").to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// App list (audio sessions + visible windows)
// ---------------------------------------------------------------------------

// SAFETY: EnumWindows calls this synchronously with the LPARAM from
// list_audio_apps, a valid pointer to a Vec<(u32, String)>; window text
// buffers are sized from lengths Windows reports.
unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    let len = GetWindowTextLengthW(hwnd);
    if len <= 0 {
        return BOOL(1);
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let n = GetWindowTextW(hwnd, &mut buf);
    if n <= 0 {
        return BOOL(1);
    }
    let title = String::from_utf16_lossy(&buf[..n as usize]);
    if title.trim().is_empty() {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != 0 {
        let list = &mut *(lparam.0 as *mut Vec<(u32, String)>);
        list.push((pid, title));
    }
    BOOL(1)
}

pub(crate) fn process_name(pid: u32) -> Option<String> {
    // SAFETY: OpenProcess returns an owned handle that is closed before
    // returning on every path; QueryFullProcessImageNameW writes at most `size`
    // UTF-16 units into `buf`.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        let stem = file
            .strip_suffix(".exe")
            .or_else(|| file.strip_suffix(".EXE"))
            .unwrap_or(file);
        if stem.is_empty() {
            return None;
        }
        let mut chars = stem.chars();
        let first = chars.next()?.to_uppercase().collect::<String>();
        Some(format!("{first}{}", chars.as_str()))
    }
}

/// Processes that currently have an audio session on the default render device,
/// plus processes that own visible top-level windows. Excludes this process.
pub fn list_audio_apps() -> Vec<AudioApp> {
    let own = std::process::id();
    let mut pids: Vec<u32> = Vec::new();
    // SAFETY: COM is initialized as multithreaded for session enumeration; the
    // `windows` vector stays alive while EnumWindows runs its callback
    // synchronously, and all COM objects are owned interface values.
    unsafe {
        let _ = CoInitializeEx(None::<*const c_void>, COINIT_MULTITHREADED);

        let session_pids: Result<(), ()> = (|| {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(
                &MMDeviceEnumerator,
                None::<&windows::core::IUnknown>,
                CLSCTX_ALL,
            )
            .map_err(|_| ())?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .map_err(|_| ())?;
            let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).map_err(|_| ())?;
            let sessions = manager.GetSessionEnumerator().map_err(|_| ())?;
            let count = sessions.GetCount().map_err(|_| ())?;
            for i in 0..count {
                let Ok(control) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if let Ok(pid) = control2.GetProcessId() {
                    if pid != 0 && pid != own && !pids.contains(&pid) {
                        pids.push(pid);
                    }
                }
            }
            Ok(())
        })();
        let _ = session_pids;

        let mut windows: Vec<(u32, String)> = Vec::new();
        let ctx = &mut windows as *mut Vec<(u32, String)> as isize;
        let _ = EnumWindows(Some(enum_window_proc), LPARAM(ctx));
        for (pid, _title) in windows {
            if pid != 0 && pid != own && !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }

    let mut apps: Vec<AudioApp> = pids
        .into_iter()
        .map(|pid| {
            let name = process_name(pid).unwrap_or_else(|| format!("PID {pid}"));
            AudioApp { pid, name }
        })
        .collect();
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.pid.cmp(&b.pid))
    });
    apps.dedup_by(|a, b| a.pid == b.pid);
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays a 440 Hz tone through the default output for `duration`.
    fn spawn_tone(duration: Duration) -> Option<JoinHandle<()>> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let handle = thread::spawn(move || {
            let host = cpal::default_host();
            let Some(device) = host.default_output_device() else {
                return;
            };
            let Ok(def) = device.default_output_config() else {
                return;
            };
            let rate = def.sample_rate().0;
            let channels = def.channels() as usize;
            let config = cpal::StreamConfig {
                channels: def.channels(),
                sample_rate: def.sample_rate(),
                buffer_size: cpal::BufferSize::Default,
            };
            let mut phase = 0.0f32;
            let mut next = move || {
                let v = (phase * std::f32::consts::TAU).sin() * 0.3;
                phase += 440.0 / rate as f32;
                if phase >= 1.0 {
                    phase -= 1.0;
                }
                v
            };
            let stream = match def.sample_format() {
                cpal::SampleFormat::F32 => device.build_output_stream(
                    &config,
                    move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                        for frame in data.chunks_mut(channels) {
                            let v = next();
                            for s in frame.iter_mut() {
                                *s = v;
                            }
                        }
                    },
                    |_| {},
                    None,
                ),
                cpal::SampleFormat::I16 => device.build_output_stream(
                    &config,
                    move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        for frame in data.chunks_mut(channels) {
                            let v = (next().clamp(-1.0, 1.0) * 32767.0) as i16;
                            for s in frame.iter_mut() {
                                *s = v;
                            }
                        }
                    },
                    |_| {},
                    None,
                ),
                _ => return,
            };
            let Ok(stream) = stream else {
                return;
            };
            if stream.play().is_err() {
                return;
            }
            thread::sleep(duration);
            drop(stream);
        });
        // Give the audio device a moment to start rendering.
        thread::sleep(Duration::from_millis(150));
        Some(handle)
    }

    fn collect_packets(
        handle: &ScreenAudioHandle,
        rx: &mpsc::Receiver<Vec<u8>>,
        ms: u64,
    ) -> (usize, f64) {
        let deadline = Instant::now() + Duration::from_millis(ms);
        let mut count = 0usize;
        let mut decoder = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono).ok();
        let mut pcm = vec![0f32; 5760];
        let mut sum_sq = 0.0f64;
        let mut total = 0usize;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(packet) => {
                    assert!(!packet.is_empty(), "tom opus-pakke");
                    count += 1;
                    if let Some(dec) = decoder.as_mut() {
                        if let Ok(n) = dec.decode_float(&packet, &mut pcm, false) {
                            for &s in &pcm[..n] {
                                sum_sq += (s as f64) * (s as f64);
                            }
                            total += n;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        handle.stop();
        let rms = if total > 0 {
            (sum_sq / total as f64).sqrt()
        } else {
            0.0
        };
        (count, rms)
    }

    #[test]
    fn list_audio_apps_does_not_panic() {
        let apps = list_audio_apps();
        println!("lydapps fundet: {}", apps.len());
        for app in apps.iter().take(15) {
            println!("  {} (pid {})", app.name, app.pid);
        }
        assert!(apps.iter().all(|a| a.pid != std::process::id()));
    }

    #[test]
    fn system_capture_produces_packets() {
        let tone = spawn_tone(Duration::from_secs(2));
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let handle = match start_screen_audio(None, tx, 128_000) {
            Ok(h) => h,
            Err(e) => {
                println!("systemlyd ikke tilgængelig i test: {e}");
                if let Some(t) = tone {
                    let _ = t.join();
                }
                return;
            }
        };
        let (count, rms) = collect_packets(&handle, &rx, 1200);
        drop(handle);
        if let Some(t) = tone {
            let _ = t.join();
        }
        println!("systemlyd-pakker: {count} (rms {rms:.4})");
        assert!(count >= 5, "for få systemlyd-pakker: {count}");
    }

    #[test]
    fn process_capture_produces_packets() {
        let tone = spawn_tone(Duration::from_millis(2500));
        if tone.is_none() {
            println!("ingen højttaler til proces-lydtest");
            return;
        }
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let handle = match start_screen_audio(Some(std::process::id()), tx, 128_000) {
            Ok(h) => h,
            Err(e) => {
                println!("proces-loopback ikke tilgængelig i test: {e}");
                if let Some(t) = tone {
                    let _ = t.join();
                }
                return;
            }
        };
        let (count, rms) = collect_packets(&handle, &rx, 1400);
        drop(handle);
        if let Some(t) = tone {
            let _ = t.join();
        }
        println!("proceslyd-pakker: {count} (rms {rms:.4})");
        assert!(count >= 5, "for få proceslyd-pakker: {count}");
        assert!(
            rms > 0.02,
            "lyden fra den valgte proces blev ikke fanget (rms {rms:.4})"
        );
    }
}
