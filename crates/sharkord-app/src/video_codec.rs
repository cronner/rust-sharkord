//! Screen capture and H.264 encode/decode with Windows Media Foundation.
//!
//! Screen capture uses GDI (BitBlt into a top-down 32-bit DIB). Encoding and
//! decoding use Media Foundation MFTs, hardware first and software as fallback.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use windows::core::{GUID, Interface, VARIANT};
use windows::Win32::Foundation::{BOOL, HMODULE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
    D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, GetWindowDC, MonitorFromWindow,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, SetProcessDPIAware, GWL_EXSTYLE, MONITORINFOF_PRIMARY, PW_RENDERFULLCONTENT,
    SM_CXSCREEN, SM_CYSCREEN, WS_EX_TOOLWINDOW,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, ICodecAPI, IMFActivate, IMFMediaBuffer,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup,
    MFTEnum2, MFTEnumEx, MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SYNCMFT, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,     MFT_REGISTER_TYPE_INFO, MF_TRANSFORM_ASYNC, MF_TRANSFORM_ASYNC_UNLOCK, MFMediaType_Video,
    MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoFormat_RGB32,
    MEError, METransformHaveOutput, METransformNeedInput, MF_EVENT_FLAG_NO_WAIT,
    MF_E_NO_EVENTS_AVAILABLE,
    MFVideoInterlace_Progressive,
    MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MFSampleExtension_CleanPoint,
    MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MF_MT_MPEG2_PROFILE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SAMPLE_SIZE, MF_MT_SUBTYPE, MFSTARTUP_FULL, MF_VERSION,
    CODECAPI_AVEncCommonLowLatency, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount,
    CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    CODECAPI_AVScenarioInfo, eAVScenarioInfo_DisplayRemoting,
};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaSource, IMFSourceReader, MFCreateAttributes,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READERF_STREAMTICK,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};

static MF_INIT: Once = Once::new();

fn init_mf() {
    // SAFETY: COM and Media Foundation are initialized once per process before
    // any MFT is created; both calls take no pointers.
    MF_INIT.call_once(|| unsafe {
        let _ = CoInitializeEx(None::<*const c_void>, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
    });
}

/// Video codec used for screen sharing (camera always uses H.264).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum VideoCodec {
    H264,
    Av1,
}

impl VideoCodec {
    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Av1 => "AV1",
        }
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        if mime.eq_ignore_ascii_case("video/H264") {
            Some(VideoCodec::H264)
        } else if mime.eq_ignore_ascii_case("video/AV1") {
            Some(VideoCodec::Av1)
        } else {
            None
        }
    }

    /// Maps the saved preference string to a codec. Unknown values use H.264.
    pub fn from_pref(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("av1") {
            VideoCodec::Av1
        } else {
            VideoCodec::H264
        }
    }
}

pub struct EncodedAu {
    /// H.264: Annex-B byte stream of one access unit (may contain SPS/PPS and
    /// slices). AV1: low-overhead OBU stream for one temporal unit.
    pub data: Vec<u8>,
    pub keyframe: bool,
}

/// One captured screen frame ready for the encoder plus an optional small
/// preview for the UI. Keeping the preview small avoids copying a full 4K RGBA
/// frame through the UI channel and GPU texture every frame.
pub struct CapturedVideo {
    pub nv12: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub preview: Option<(Arc<Vec<u8>>, u32, u32)>,
}

pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    /// RGBA, top-down, tightly packed.
    pub rgba: Vec<u8>,
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

// ---------------------------------------------------------------------------
// NAL helpers
// ---------------------------------------------------------------------------

/// Split an Annex-B stream into NAL units (without start codes).
pub fn nals_from_annexb(annexb: &[u8]) -> Vec<Vec<u8>> {
    let mut nals = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 2 < annexb.len() {
        let sc_len = if annexb[i] == 0 && annexb[i + 1] == 0 && annexb[i + 2] == 1 {
            Some(3)
        } else if i + 3 < annexb.len()
            && annexb[i] == 0
            && annexb[i + 1] == 0
            && annexb[i + 2] == 0
            && annexb[i + 3] == 1
        {
            Some(4)
        } else {
            None
        };
        if let Some(n) = sc_len {
            if let Some(s) = start {
                if i > s {
                    nals.push(annexb[s..i].to_vec());
                }
            }
            start = Some(i + n);
            i += n;
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        if s < annexb.len() {
            nals.push(annexb[s..].to_vec());
        }
    }
    nals
}

/// Join NAL units into an Annex-B byte stream (4-byte start codes).
pub fn annexb_from_nals(nals: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in nals {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
    }
    out
}

/// True when the NAL units contain an IDR slice (type 5) or SPS (type 7).
pub fn is_keyframe(nals: &[Vec<u8>]) -> bool {
    nals.iter().any(|n| {
        n.first()
            .map(|b| (b & 0x1f) == 5 || (b & 0x1f) == 7)
            .unwrap_or(false)
    })
}

fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map(|b| b & 0x1f).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// AV1 OBU helpers (low-overhead bitstream format, obu_has_size_field = 1)
// ---------------------------------------------------------------------------

pub const AV1_TEMPORAL_DELIMITER: [u8; 2] = [0x12, 0x00];

pub fn av1_obu_type(obu: &[u8]) -> u8 {
    obu.first().map(|b| (b >> 3) & 0x0f).unwrap_or(0)
}

fn read_leb128(data: &[u8], pos: &mut usize) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        value |= ((b & 0x7f) as usize) << shift;
        if b & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

/// Writes a leb128 value.
pub fn av1_write_leb128(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let mut b = (value & 0x7f) as u8;
        value >>= 7;
        if value > 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
}

/// Splits a low-overhead OBU stream (with size fields) into complete OBUs.
/// Stops at the first OBU that cannot be parsed. Returns byte slices into `data`.
pub fn av1_parse_obus(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let start = pos;
        let header = data[pos];
        pos += 1;
        let has_ext = header & 0x04 != 0;
        let has_size = header & 0x02 != 0;
        if has_ext {
            if pos >= data.len() {
                break;
            }
            pos += 1;
        }
        if !has_size {
            break;
        }
        let Some(size) = read_leb128(data, &mut pos) else {
            break;
        };
        if pos + size > data.len() {
            break;
        }
        pos += size;
        out.push(&data[start..pos]);
    }
    out
}

fn av1_obu_payload_range(obu: &[u8]) -> Option<(usize, usize)> {
    let header = *obu.first()?;
    let has_ext = header & 0x04 != 0;
    let has_size = header & 0x02 != 0;
    let header_len = if has_ext { 2 } else { 1 };
    if obu.len() < header_len || !has_size {
        return None;
    }
    let mut pos = header_len;
    let size = read_leb128(obu, &mut pos)?;
    if pos + size > obu.len() {
        return None;
    }
    Some((pos, size))
}

/// Converts an OBU into the RTP OBU element form used by the AV1 RTP payload
/// format: the OBU header with its size bit cleared (plus extension header if
/// present) followed by the payload, without the leb128 size field.
pub fn av1_obu_to_rtp_element(obu: &[u8]) -> Option<Vec<u8>> {
    let header = *obu.first()?;
    let has_ext = header & 0x04 != 0;
    let header_len = if has_ext { 2 } else { 1 };
    let (payload_start, size) = av1_obu_payload_range(obu)?;
    let mut out = Vec::with_capacity(header_len + size);
    out.push(header & !0x02);
    if has_ext {
        out.push(obu[1]);
    }
    out.extend_from_slice(&obu[payload_start..payload_start + size]);
    Some(out)
}

/// Reads the maximum frame dimensions from an AV1 sequence header OBU.
pub fn av1_seq_header_dims(obu: &[u8]) -> Option<(u32, u32)> {
    let (start, size) = av1_obu_payload_range(obu)?;
    let payload = &obu[start..start + size];
    let mut br = BitReader::new(payload);
    let _seq_profile = br.read_bits(3)?;
    let _still_picture = br.read_bit()?;
    let reduced = br.read_bit()?;
    if reduced != 0 {
        let _seq_level_idx = br.read_bits(5)?;
    } else {
        let timing_present = br.read_bit()?;
        let mut decoder_model_info_present = 0u32;
        let mut buffer_delay_length_minus_1 = 0u32;
        if timing_present != 0 {
            let _num_units_in_display_tick = br.read_bits(32)?;
            let _time_scale = br.read_bits(32)?;
            let equal_picture_interval = br.read_bit()?;
            if equal_picture_interval != 0 {
                let _ = br.read_uvlc()?;
            }
            decoder_model_info_present = br.read_bit()?;
            if decoder_model_info_present != 0 {
                buffer_delay_length_minus_1 = br.read_bits(5)?;
                let _num_units_in_decoding_tick = br.read_bits(32)?;
                let _buffer_removal_time_length = br.read_bits(5)?;
                let _frame_presentation_time_length = br.read_bits(5)?;
            }
        }
        let initial_display_delay_present = br.read_bit()?;
        let operating_points_cnt_minus_1 = br.read_bits(5)?;
        for _ in 0..=operating_points_cnt_minus_1 {
            let _operating_point_idc = br.read_bits(12)?;
            let seq_level_idx = br.read_bits(5)?;
            if seq_level_idx > 7 {
                let _seq_tier = br.read_bit()?;
            }
            if decoder_model_info_present != 0 {
                let present = br.read_bit()?;
                if present != 0 {
                    let n = buffer_delay_length_minus_1 + 1;
                    let _decoder_buffer_delay = br.read_bits(n)?;
                    let _encoder_buffer_delay = br.read_bits(n)?;
                    let _low_delay_mode_flag = br.read_bit()?;
                }
            }
            if initial_display_delay_present != 0 {
                let present = br.read_bit()?;
                if present != 0 && seq_level_idx <= 8 {
                    let _initial_display_delay_minus_1 = br.read_bits(4)?;
                }
            }
        }
    }
    let frame_width_bits_minus_1 = br.read_bits(4)?;
    let frame_height_bits_minus_1 = br.read_bits(4)?;
    let width = br.read_bits(frame_width_bits_minus_1 + 1)? + 1;
    let height = br.read_bits(frame_height_bits_minus_1 + 1)? + 1;
    Some((width, height))
}

/// Rebuilds a complete OBU (with size field) from an RTP OBU element.
pub fn av1_rtp_element_to_obu(element: &[u8]) -> Option<Vec<u8>> {
    let header = *element.first()?;
    let has_ext = header & 0x04 != 0;
    let header_len = if has_ext { 2 } else { 1 };
    if element.len() < header_len {
        return None;
    }
    let payload = &element[header_len..];
    let mut out = Vec::with_capacity(element.len() + 4);
    out.push(header | 0x02);
    if has_ext {
        out.push(element[1]);
    }
    av1_write_leb128(&mut out, payload.len());
    out.extend_from_slice(payload);
    Some(out)
}

/// Parse an AVCDecoderConfigurationRecord into Annex-B SPS/PPS bytes.
fn avcc_config_to_annexb(rec: &[u8]) -> Vec<u8> {
    let mut nals: Vec<Vec<u8>> = Vec::new();
    if rec.len() >= 4 && rec[0] == 0 && rec[1] == 0 && rec[2] == 0 && rec[3] == 1 {
        return rec.to_vec();
    }
    if rec.len() >= 3 && rec[0] == 0 && rec[1] == 0 && rec[2] == 1 {
        return rec.to_vec();
    }
    if rec.len() < 7 {
        return Vec::new();
    }
    let mut pos = 5usize;
    let num_sps = (rec[pos] & 0x1f) as usize;
    pos += 1;
    for _ in 0..num_sps {
        if pos + 2 > rec.len() {
            break;
        }
        let len = u16::from_be_bytes([rec[pos], rec[pos + 1]]) as usize;
        pos += 2;
        if pos + len > rec.len() {
            break;
        }
        nals.push(rec[pos..pos + len].to_vec());
        pos += len;
    }
    if pos < rec.len() {
        let num_pps = rec[pos] as usize;
        pos += 1;
        for _ in 0..num_pps {
            if pos + 2 > rec.len() {
                break;
            }
            let len = u16::from_be_bytes([rec[pos], rec[pos + 1]]) as usize;
            pos += 2;
            if pos + len > rec.len() {
                break;
            }
            nals.push(rec[pos..pos + len].to_vec());
            pos += len;
        }
    }
    annexb_from_nals(&nals)
}

/// Convert an AVCC sample (4-byte length prefixes) to NAL units. If the data
/// already starts with an Annex-B start code it is parsed as Annex-B.
fn avcc_sample_to_nals(data: &[u8]) -> Vec<Vec<u8>> {
    if data.len() >= 4 && data[0] == 0 && data[1] == 0 && data[2] == 0 && data[3] == 1 {
        return nals_from_annexb(data);
    }
    if data.len() >= 3 && data[0] == 0 && data[1] == 0 && data[2] == 1 {
        return nals_from_annexb(data);
    }
    let mut nals = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]])
            as usize;
        pos += 4;
        if len == 0 || pos + len > data.len() {
            break;
        }
        nals.push(data[pos..pos + len].to_vec());
        pos += len;
    }
    nals
}

// ---------------------------------------------------------------------------
// Color conversion
// ---------------------------------------------------------------------------

fn conversion_threads(rows: usize) -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8)
        .min(rows.max(1))
        .max(1)
}

/// RGBA -> NV12 (BT.601 limited range), fixed-point and split across cores.
/// At 1440p60 a single-threaded float conversion took ~25 ms per frame, which
/// made 60 fps impossible.
fn rgba_to_nv12(rgba: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err(tr!("ugyldig video-størrelse", "invalid video size").to_string());
    }
    if rgba.len() < w * h * 4 {
        return Err(tr_fmt!(
            "RGBA-buffer for lille: {} bytes, forventede {}", "RGBA buffer too small: {} bytes, expected {}",
            rgba.len(),
            w * h * 4
        ));
    }
    let uv_stride = (w / 2) * 2;
    let pairs = h / 2;
    let mut out = vec![0u8; w * h + uv_stride * pairs];
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    if !y_plane.is_empty() {
        let threads = conversion_threads(pairs.max(1));
        let pairs_per = pairs.max(1).div_ceil(threads);
        std::thread::scope(|scope| {
            let mut y_rest: &mut [u8] = y_plane;
            let mut uv_rest: &mut [u8] = uv_plane;
            for t in 0..threads {
                let p0 = t * pairs_per;
                if p0 >= pairs {
                    break;
                }
                let p1 = (p0 + pairs_per).min(pairs);
                let row_pairs = p1 - p0;
                let (y_chunk, y_next) = y_rest.split_at_mut(row_pairs * 2 * w);
                y_rest = y_next;
                let (uv_chunk, uv_next) = uv_rest.split_at_mut(row_pairs * uv_stride);
                uv_rest = uv_next;
                scope.spawn(move || {
                    for pair in 0..row_pairs {
                        let y = (p0 + pair) * 2;
                        for r in 0..2 {
                            let src_start = (y + r) * w * 4;
                            let src = &rgba[src_start..src_start + w * 4];
                            let dst_start = (pair * 2 + r) * w;
                            let dst = &mut y_chunk[dst_start..dst_start + w];
                            for (px, d) in src.as_chunks::<4>().0.iter().zip(dst.iter_mut()) {
                                let yv = ((66 * px[0] as u32
                                    + 129 * px[1] as u32
                                    + 25 * px[2] as u32
                                    + 128)
                                    >> 8)
                                    + 16;
                                *d = yv.min(255) as u8;
                            }
                        }
                        let top_start = y * w * 4;
                        let bot_start = (y + 1) * w * 4;
                        let top = &rgba[top_start..top_start + w * 4];
                        let bot = &rgba[bot_start..bot_start + w * 4];
                        let dst_uv = &mut uv_chunk[pair * uv_stride..pair * uv_stride + uv_stride];
                        let mut x = 0usize;
                        while x < w {
                            let x1 = if x + 1 < w { x + 1 } else { x };
                            let a = x * 4;
                            let b = x1 * 4;
                            let r = top[a] as i32 + top[b] as i32 + bot[a] as i32 + bot[b] as i32;
                            let g = top[a + 1] as i32 + top[b + 1] as i32 + bot[a + 1] as i32 + bot[b + 1] as i32;
                            let bl = top[a + 2] as i32 + top[b + 2] as i32 + bot[a + 2] as i32 + bot[b + 2] as i32;
                            let u = ((-38 * r - 74 * g + 112 * bl + 512) >> 10) + 128;
                            let v = ((112 * r - 94 * g - 18 * bl + 512) >> 10) + 128;
                            let o = (x / 2) * 2;
                            dst_uv[o] = u.clamp(0, 255) as u8;
                            dst_uv[o + 1] = v.clamp(0, 255) as u8;
                            x += 2;
                        }
                    }
                });
            }
        });
    }
    if h % 2 == 1 {
        let y = h - 1;
        let src_start = y * w * 4;
        let src = &rgba[src_start..src_start + w * 4];
        let dst = &mut y_plane[y * w..y * w + w];
        for (px, d) in src.as_chunks::<4>().0.iter().zip(dst.iter_mut()) {
            let yv = ((66 * px[0] as u32 + 129 * px[1] as u32 + 25 * px[2] as u32 + 128) >> 8) + 16;
            *d = yv.min(255) as u8;
        }
    }
    Ok(out)
}

/// NV12 -> RGBA, fixed-point and split across cores.
fn nv12_to_rgba(data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err(tr!("ugyldig video-størrelse", "invalid video size").to_string());
    }
    let y_size = w * h;
    let needed = y_size + (w / 2) * (h / 2) * 2;
    if data.len() < needed {
        return Err(tr_fmt!(
            "NV12-buffer for lille: {} bytes, forventede {needed}", "NV12 buffer too small: {} bytes, expected {needed}",
            data.len()
        ));
    }
    let mut out = vec![0u8; w * h * 4];
    let threads = conversion_threads(h);
    let rows_per = h.div_ceil(threads);
    std::thread::scope(|scope| {
        let mut out_rest: &mut [u8] = &mut out;
        for t in 0..threads {
            let y0 = t * rows_per;
            if y0 >= h {
                break;
            }
            let y1 = (y0 + rows_per).min(h);
            let (chunk, next) = out_rest.split_at_mut((y1 - y0) * w * 4);
            out_rest = next;
            scope.spawn(move || {
                for y in y0..y1 {
                    let y_row = &data[y * w..y * w + w];
                    let uv_start = y_size + (y / 2) * w;
                    let uv_row = &data[uv_start..uv_start + w];
                    let dst_start = (y - y0) * w * 4;
                    let dst = &mut chunk[dst_start..dst_start + w * 4];
                    for (x, &yv) in y_row.iter().enumerate() {
                        let c = yv as i32 - 16;
                        let uo = (x / 2) * 2;
                        let d = uv_row[uo] as i32 - 128;
                        let e = uv_row[uo + 1] as i32 - 128;
                        let yy = 298 * c;
                        let r = (yy + 409 * e + 128) >> 8;
                        let g = (yy - 100 * d - 208 * e + 128) >> 8;
                        let b = (yy + 516 * d + 128) >> 8;
                        let o = x * 4;
                        dst[o] = r.clamp(0, 255) as u8;
                        dst[o + 1] = g.clamp(0, 255) as u8;
                        dst[o + 2] = b.clamp(0, 255) as u8;
                        dst[o + 3] = 255;
                    }
                }
            });
        }
    });
    Ok(out)
}

fn rgb32_to_rgba(data: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    let needed = w * h * 4;
    if data.len() < needed {
        return Err(tr_fmt!(
            "RGB32-buffer for lille: {} bytes, forventede {needed}", "RGB32 buffer too small: {} bytes, expected {needed}",
            data.len()
        ));
    }
    let mut out = vec![0u8; needed];
    for y in 0..h {
        let src = &data[y * w * 4..y * w * 4 + w * 4];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            dst[x * 4] = src[x * 4 + 2];
            dst[x * 4 + 1] = src[x * 4 + 1];
            dst[x * 4 + 2] = src[x * 4];
            dst[x * 4 + 3] = 255;
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// MFT helpers
// ---------------------------------------------------------------------------

// SAFETY: MFTEnum2/MFTEnumEx allocate the IMFActivate array with
// CoTaskMemAlloc; it is read for `count` entries and freed with
// CoTaskMemFree, and the type descriptors are valid when present.
unsafe fn enum_mfts(
    category: GUID,
    hardware: bool,
    input: Option<MFT_REGISTER_TYPE_INFO>,
    output: Option<MFT_REGISTER_TYPE_INFO>,
    adapter_luid: Option<u64>,
) -> Vec<IMFActivate> {
    let mut flags = MFT_ENUM_FLAG_SYNCMFT;
    if hardware {
        flags |= MFT_ENUM_FLAG_HARDWARE;
    }
    let in_ptr = input.as_ref().map(|v| v as *const MFT_REGISTER_TYPE_INFO);
    let out_ptr = output.as_ref().map(|v| v as *const MFT_REGISTER_TYPE_INFO);
    let mut activates: *mut Option<IMFActivate> = ptr::null_mut();
    let mut count: u32 = 0;
    let mut queried_adapter = false;
    let mut res = Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
    if hardware {
        if let Some(luid) = adapter_luid {
            let mut attrs: Option<IMFAttributes> = None;
            if MFCreateAttributes(&mut attrs, 1).is_ok() {
                if let Some(attrs) = attrs.as_ref() {
                    if attrs
                        .SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid.to_le_bytes())
                        .is_ok()
                    {
                        queried_adapter = true;
                        res = MFTEnum2(category, flags, in_ptr, out_ptr, attrs, &mut activates, &mut count);
                    }
                }
            }
        }
    }
    if !queried_adapter {
        res = MFTEnumEx(category, flags, in_ptr, out_ptr, &mut activates, &mut count);
    }
    if res.is_err() || activates.is_null() || count == 0 {
        if !activates.is_null() {
            CoTaskMemFree(Some(activates as *const c_void));
        }
        return Vec::new();
    }
    let slice = std::slice::from_raw_parts(activates, count as usize);
    let list: Vec<IMFActivate> = slice.iter().filter_map(|a| a.clone()).collect();
    CoTaskMemFree(Some(activates as *const c_void));
    list
}

// SAFETY: Lock returns a pointer valid until Unlock; the bytes are copied
// into a Vec for the reported length and the buffer is unlocked on the
// same path.
unsafe fn read_sample_bytes(sample: &IMFSample) -> Result<Vec<u8>, String> {
    let buffer = sample
        .ConvertToContiguousBuffer()
        .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut len: u32 = 0;
    buffer
        .Lock(&mut ptr, None, Some(&mut len))
        .map_err(|e| format!("Lock: {e}"))?;
    let data = if ptr.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(ptr, len as usize).to_vec()
    };
    let _ = buffer.Unlock();
    Ok(data)
}

/// Lock a sample's buffer and run `f` on the bytes directly, without copying
/// them into a new Vec first.
// SAFETY: same lock contract as read_sample_bytes; the borrowed slice is
// only passed to `f` while the buffer is locked and unlocked before return.
unsafe fn with_sample_bytes<T>(
    sample: &IMFSample,
    f: impl FnOnce(&[u8]) -> T,
) -> Result<T, String> {
    let buffer = sample
        .ConvertToContiguousBuffer()
        .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut len: u32 = 0;
    buffer
        .Lock(&mut ptr, None, Some(&mut len))
        .map_err(|e| format!("Lock: {e}"))?;
    let data: &[u8] = if ptr.is_null() || len == 0 {
        &[]
    } else {
        std::slice::from_raw_parts(ptr, len as usize)
    };
    let result = f(data);
    let _ = buffer.Unlock();
    Ok(result)
}

// SAFETY: Media Foundation is initialized before encoder use; both factory
// calls return owned COM objects and the buffer is at least one byte.
unsafe fn make_empty_sample(cap: usize) -> Result<IMFSample, String> {
    let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(cap.max(1) as u32)
        .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
    let sample: IMFSample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
    sample
        .AddBuffer(&buffer)
        .map_err(|e| format!("AddBuffer: {e}"))?;
    Ok(sample)
}

// SAFETY: the buffer is locked for writing and the copy is bounded by
// `data.len()`, which callers keep within the sample capacity; the buffer
// is unlocked before the length and timing are set.
unsafe fn fill_sample(
    sample: &IMFSample,
    data: &[u8],
    time_100ns: Option<i64>,
    duration_100ns: Option<i64>,
) -> Result<(), String> {
    let buffer = sample
        .GetBufferByIndex(0)
        .map_err(|e| format!("GetBufferByIndex: {e}"))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    buffer
        .Lock(&mut ptr, None, None)
        .map_err(|e| format!("Lock: {e}"))?;
    if !ptr.is_null() && !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    let _ = buffer.Unlock();
    buffer
        .SetCurrentLength(data.len() as u32)
        .map_err(|e| format!("SetCurrentLength: {e}"))?;
    if let Some(t) = time_100ns {
        let _ = sample.SetSampleTime(t);
    }
    if let Some(d) = duration_100ns {
        let _ = sample.SetSampleDuration(d);
    }
    Ok(())
}

/// Return a reusable sample with room for `len` bytes, creating it once.
// SAFETY: creates or reuses Media Foundation samples like
// make_empty_sample; `cap` tracks the buffer size so callers never write
// past it.
unsafe fn ensure_cached_sample(
    slot: &mut Option<IMFSample>,
    cap: &mut usize,
    len: usize,
) -> Result<IMFSample, String> {
    if slot.is_none() || *cap < len {
        let new_cap = len.max(4096);
        *slot = Some(make_empty_sample(new_cap)?);
        *cap = new_cap;
    }
    let sample = slot.as_ref().unwrap().clone();
    // A reused output buffer must start empty; some MFTs reject stale data.
    if let Ok(buffer) = sample.GetBufferByIndex(0) {
        let _ = buffer.SetCurrentLength(0);
    }
    Ok(sample)
}

// SAFETY: Media Foundation is initialized; the buffer fits `data.len()`
// bytes, is filled and unlocked, then wrapped in an owned IMFSample.
unsafe fn make_sample(data: &[u8], time_100ns: i64, duration_100ns: i64) -> Result<IMFSample, String> {
    let buffer: IMFMediaBuffer =
        MFCreateMemoryBuffer(data.len().max(1) as u32).map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    buffer
        .Lock(&mut ptr, None, None)
        .map_err(|e| format!("Lock: {e}"))?;
    if !ptr.is_null() && !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    let _ = buffer.Unlock();
    buffer
        .SetCurrentLength(data.len() as u32)
        .map_err(|e| format!("SetCurrentLength: {e}"))?;
    let sample: IMFSample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
    sample
        .AddBuffer(&buffer)
        .map_err(|e| format!("AddBuffer: {e}"))?;
    let _ = sample.SetSampleTime(time_100ns);
    let _ = sample.SetSampleDuration(duration_100ns);
    Ok(sample)
}

// SAFETY: same contract as make_sample; the buffer is unlocked before the
// sample is handed to the decoder.
unsafe fn make_sample_dec(data: &[u8]) -> Result<IMFSample, String> {
    let buffer: IMFMediaBuffer =
        MFCreateMemoryBuffer(data.len().max(1) as u32).map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
    let mut ptr: *mut u8 = ptr::null_mut();
    buffer
        .Lock(&mut ptr, None, None)
        .map_err(|e| format!("Lock: {e}"))?;
    if !ptr.is_null() && !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    }
    let _ = buffer.Unlock();
    buffer
        .SetCurrentLength(data.len() as u32)
        .map_err(|e| format!("SetCurrentLength: {e}"))?;
    let sample: IMFSample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
    sample
        .AddBuffer(&buffer)
        .map_err(|e| format!("AddBuffer: {e}"))?;
    Ok(sample)
}

// SAFETY: `transform` is a live IMFTransform; the VARIANT lives for the
// call and ICodecAPI::SetValue only reads it.
unsafe fn set_codec_u32(transform: &IMFTransform, api: &GUID, value: u32) {
    if let Ok(codec) = transform.cast::<ICodecAPI>() {
        let v = VARIANT::from(value);
        let _ = codec.SetValue(api, &v);
    }
}

// SAFETY: same as set_codec_u32: live transform and a VARIANT that outlives
// the call.
unsafe fn set_codec_bool(transform: &IMFTransform, api: &GUID, value: bool) {
    if let Ok(codec) = transform.cast::<ICodecAPI>() {
        let v = VARIANT::from(value);
        let _ = codec.SetValue(api, &v);
    }
}

/// Asynchronous MFTs (hardware codecs and some software codecs) must be
/// unlocked before their media types can be configured. Returns true when the
/// transform is asynchronous.
// SAFETY: `transform` is a live IMFTransform; its attributes and
// asynchronous-processing flag are owned COM calls.
unsafe fn unlock_async_mft(transform: &IMFTransform) -> bool {
    if let Ok(attrs) = transform.GetAttributes() {
        if attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0 {
            let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
            return true;
        }
    }
    false
}

/// Drain available events from an asynchronous MFT and count how many events of
/// the wanted type were seen. Each such event grants one ProcessOutput call.
// SAFETY: `events` is the live event generator of the MFT owned by the
// encoder or decoder; GetEvent returns owned event objects.
unsafe fn take_async_event(
    events: &IMFMediaEventGenerator,
    wanted: u32,
) -> Result<u32, String> {
    let mut count = 0u32;
    loop {
        match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
            Ok(ev) => {
                let typ = ev.GetType().map_err(|e| tr_fmt!("hændelse: {e}", "event: {e}"))?;
                if typ == MEError.0 as u32 {
                    return Err(tr!("media-hændelse meldte fejl", "media event reported an error").to_string());
                }
                if typ == wanted {
                    count += 1;
                }
            }
            Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
            Err(e) => return Err(format!("GetEvent: {e}")),
        }
    }
    Ok(count)
}

// SAFETY: same contract as take_async_event; polls on the calling thread.
unsafe fn wait_async_event(
    events: &IMFMediaEventGenerator,
    wanted: u32,
    timeout: Duration,
) -> Result<u32, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let count = take_async_event(events, wanted)?;
        if count > 0 {
            return Ok(count);
        }
        if Instant::now() >= deadline {
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

// ---------------------------------------------------------------------------
// H.264 encoder
// ---------------------------------------------------------------------------

pub struct H264Encoder {
    transform: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    frame_index: u64,
    sps_pps_annexb: Vec<u8>,
    codec: VideoCodec,
    /// Latest AV1 sequence-header OBU, re-inserted on keyframes.
    av1_seq_header: Option<Vec<u8>>,
    backend: String,
    in_sample: Option<IMFSample>,
    in_cap: usize,
    out_sample: Option<IMFSample>,
    out_cap: usize,
    /// Encoder candidates, tried in order if the active encoder turns out to
    /// produce unusable video on the first real frame.
    candidates: Vec<(IMFActivate, bool)>,
    candidate_idx: usize,
    /// True once the first real keyframe passed validation.
    validated: bool,
    /// Frames encoded while waiting for the first output of an encoder.
    pending_frames: usize,
}

impl H264Encoder {
    /// `gpu_name` picks the graphics adapter for hardware encoding. `None` or
    /// an empty name lets Windows choose.
    pub fn new_with_hardware_gpu(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        allow_hardware: bool,
        gpu_name: Option<&str>,
    ) -> Result<Self, String> {
        Self::new_with_codec(
            VideoCodec::H264,
            width,
            height,
            fps,
            bitrate_bps,
            allow_hardware,
            gpu_name,
        )
    }

    /// Opens an encoder for the chosen codec (H.264 or AV1).
    pub fn new_with_codec(
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        allow_hardware: bool,
        gpu_name: Option<&str>,
    ) -> Result<Self, String> {
        init_mf();
        let adapter_luid = if allow_hardware {
            gpu_name.and_then(crate::gpu::resolve_luid)
        } else {
            None
        };
        let width = width & !1;
        let height = height & !1;
        if width < 16 || height < 16 {
            return Err(tr!("ugyldig video-størrelse", "invalid video size").to_string());
        }
        let fps = fps.max(1);
        // SAFETY: Media Foundation is initialized by init_mf above; enumeration
        // descriptors point to locals that outlive the calls, each opened encoder
        // is an owned COM interface, and the returned encoder keeps it alive.
        unsafe {
            let in_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: MFVideoFormat_NV12,
            };
            let out_subtype = match codec {
                VideoCodec::H264 => MFVideoFormat_H264,
                VideoCodec::Av1 => MFVideoFormat_AV1,
            };
            let out_info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: out_subtype,
            };
            let mut candidates: Vec<(IMFActivate, bool)> = Vec::new();
            if allow_hardware {
                for a in enum_mfts(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    true,
                    Some(in_info),
                    Some(out_info),
                    adapter_luid,
                ) {
                    candidates.push((a, true));
                }
            }
            for a in enum_mfts(
                MFT_CATEGORY_VIDEO_ENCODER,
                false,
                Some(in_info),
                Some(out_info),
                None,
            ) {
                candidates.push((a, false));
            }
            let mut last_err = tr_fmt!("ingen {}-encoder fundet", "no {} encoder found", codec.label());
            // Open the first candidate that accepts the media types. Its
            // output is validated on the first real frame (see `encode_nv12`),
            // so no synthetic frame is consumed here: encoders that only make
            // their very first frame an IDR keep that keyframe for the stream.
            for idx in 0..candidates.len() {
                let hardware = candidates[idx].1;
                let label = if hardware { "hardware" } else { "software" };
                match open_encoder_candidate(
                    &candidates[idx].0,
                    hardware,
                    idx,
                    width,
                    height,
                    fps,
                    bitrate_bps,
                    codec,
                ) {
                    Ok(mut encoder) => {
                        encoder.candidates = candidates;
                        return Ok(encoder);
                    }
                    Err(e) => last_err = format!("{label} MFT #{idx}: {e}"),
                }
            }
            Err(tr_fmt!(
                "kunne ikke åbne {}-encoder: {last_err}", "could not open {} encoder: {last_err}",
                codec.label()
            ))
        }
    }

    /// Current target bitrate of the encoder.
    pub fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    /// Change the target bitrate of a running encoder. Returns true when the
    /// encoder accepted the new value; the caller should then force a keyframe
    /// so the new bitrate starts cleanly.
    pub fn set_bitrate(&mut self, bitrate_bps: u32) -> bool {
        let bitrate_bps = bitrate_bps.max(100_000);
        if bitrate_bps == self.bitrate_bps {
            return true;
        }
        // SAFETY: `self.transform` is the live encoder MFT owned by this encoder;
        // the VARIANT lives for the call and ICodecAPI::SetValue only reads it.
        let accepted = unsafe {
            match self.transform.cast::<ICodecAPI>() {
                Ok(codec) => {
                    let v = VARIANT::from(bitrate_bps);
                    codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v).is_ok()
                }
                Err(_) => false,
            }
        };
        if accepted {
            self.bitrate_bps = bitrate_bps;
        }
        accepted
    }

    /// Check the first access units: the first AU must be a keyframe that
    /// carries everything a decoder needs to start.
    fn first_keyframe_ok(&self, aus: &[EncodedAu]) -> bool {
        let Some(first) = aus.first() else {
            return false;
        };
        if !first.keyframe {
            return false;
        }
        match self.codec {
            VideoCodec::H264 => {
                let mut sps = false;
                let mut pps = false;
                let mut idr = false;
                let first_nals = nals_from_annexb(&first.data);
                if first_nals.is_empty() {
                    return false;
                }
                for nal in &first_nals {
                    match nal_type(nal) {
                        5 => idr = true,
                        7 => sps = true,
                        8 => pps = true,
                        _ => {}
                    }
                }
                for au in &aus[1..] {
                    if nals_from_annexb(&au.data).is_empty() {
                        return false;
                    }
                }
                sps && pps && idr
            }
            VideoCodec::Av1 => {
                let mut dims_ok = false;
                let mut first_has_seq = false;
                for au in aus {
                    let obus = av1_parse_obus(&au.data);
                    if obus.is_empty() {
                        return false;
                    }
                    for obu in &obus {
                        if av1_obu_type(obu) == 1 {
                            if let Some((sw, sh)) = av1_seq_header_dims(obu) {
                                if sw == self.width && sh == self.height {
                                    dims_ok = true;
                                }
                            }
                        }
                    }
                }
                for obu in &av1_parse_obus(&first.data) {
                    if av1_obu_type(obu) == 1 {
                        first_has_seq = true;
                    }
                }
                dims_ok && first_has_seq
            }
        }
    }

    /// Encode one RGBA frame (top-down). Returns 0..n encoded access units.
    pub fn encode(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedAu>, String> {
        if width != self.width || height != self.height {
            return Err(tr_fmt!(
                "ramme er {}x{}, encoder er sat til {}x{}", "frame is {}x{}, encoder is set to {}x{}",
                width, height, self.width, self.height
            ));
        }
        let nv12 = rgba_to_nv12(rgba, width as usize, height as usize)?;
        self.encode_nv12(&nv12, force_keyframe)
    }

    /// Build the input sample for one frame. Synchronous encoders reuse the
    /// same sample buffer between frames; asynchronous (hardware) encoders get
    /// a fresh sample because they may still hold the previous one.
    // SAFETY: `nv12` is the caller's validated frame, Media Foundation was
    // initialized by the encoder constructor, and the cached sample capacity is
    // grown to fit `nv12.len()`.
    unsafe fn input_sample(
        &mut self,
        nv12: &[u8],
        pts: i64,
        dur: i64,
    ) -> Result<IMFSample, String> {
        if self.events.is_some() {
            return make_sample(nv12, pts, dur);
        }
        let sample = ensure_cached_sample(&mut self.in_sample, &mut self.in_cap, nv12.len())?;
        fill_sample(&sample, nv12, Some(pts), Some(dur))?;
        Ok(sample)
    }

    /// Encode one NV12 frame (already at the encoder's size).
    ///
    /// The first real frame is also the validation frame: if the active
    /// encoder produces no usable keyframe, the next candidate is opened and
    /// the same frame is encoded again. This keeps the first real keyframe
    /// intact for encoders that only make their very first frame an IDR.
    pub fn encode_nv12(
        &mut self,
        nv12: &[u8],
        force_keyframe: bool,
    ) -> Result<Vec<EncodedAu>, String> {
        let needed = (self.width as usize * self.height as usize * 3) / 2;
        if nv12.len() < needed {
            return Err(tr_fmt!(
                "NV12-buffer for lille: {} bytes, forventede {needed}", "NV12 buffer too small: {} bytes, expected {needed}",
                nv12.len()
            ));
        }
        loop {
            let out = self.encode_nv12_once(nv12, force_keyframe)?;
            if self.validated {
                return Ok(out);
            }
            if out.is_empty() {
                self.pending_frames += 1;
                if self.pending_frames <= 8 {
                    return Ok(out);
                }
                self.reject_active(tr!("encoderen gav ingen billeder", "the encoder produced no pictures"))?;
                continue;
            }
            if self.first_keyframe_ok(&out) {
                self.validated = true;
                return Ok(out);
            }
            // Garbage output or no keyframe: try the next candidate and
            // encode this same frame on it.
            self.reject_active(tr!("encoderen gav ugyldig video eller intet keyframe", "the encoder produced invalid video or no keyframe"))?;
        }
    }

    /// Switch to the next encoder candidate after the active one failed
    /// validation.
    fn reject_active(&mut self, reason: &str) -> Result<(), String> {
        let mut last_err = format!("{}: {reason}", self.backend);
        while self.candidate_idx + 1 < self.candidates.len() {
            self.candidate_idx += 1;
            let idx = self.candidate_idx;
            let activate = self.candidates[idx].0.clone();
            let hardware = self.candidates[idx].1;
            let label = if hardware { "hardware" } else { "software" };
            // SAFETY: the activation object comes from `self.candidates`, which keeps
            // it alive; the new encoder takes ownership of the opened transform.
            let opened = unsafe {
                open_encoder_candidate(
                    &activate,
                    hardware,
                    idx,
                    self.width,
                    self.height,
                    self.fps,
                    self.bitrate_bps,
                    self.codec,
                )
            };
            match opened {
                Ok(mut enc) => {
                    enc.candidates = std::mem::take(&mut self.candidates);
                    enc.candidate_idx = idx;
                    *self = enc;
                    return Ok(());
                }
                Err(e) => last_err = format!("{label} MFT #{idx}: {e}"),
            }
        }
        Err(tr_fmt!(
            "ingen brugbar {}-encoder ({last_err})", "no usable {} encoder ({last_err})",
            self.codec.label()
        ))
    }

    fn encode_nv12_once(
        &mut self,
        nv12: &[u8],
        force_keyframe: bool,
    ) -> Result<Vec<EncodedAu>, String> {
        let force_keyframe = force_keyframe || self.frame_index == 0;
        // SAFETY: `self` owns a live encoder MFT configured for this size; the
        // helpers follow the Media Foundation contracts above, and ProcessInput /
        // ProcessOutput receive valid samples and buffers.
        unsafe {
            if force_keyframe {
                set_codec_bool(
                    &self.transform,
                    &CODECAPI_AVEncVideoForceKeyFrame,
                    true,
                );
            }
            let frame_dur = 10_000_000i64 / self.fps as i64;
            let pts = (self.frame_index as i64) * frame_dur;
            self.frame_index += 1;
            let sample = self.input_sample(nv12, pts, frame_dur)?;
            let mut input_res = self.transform.ProcessInput(0, &sample, 0);
            if let Err(e) = &input_res {
                if e.code() == MF_E_NOTACCEPTING {
                    let _ = self.drain()?;
                    if let Some(events) = self.events.as_ref() {
                        let _ = wait_async_event(
                            events,
                            METransformNeedInput.0 as u32,
                            Duration::from_millis(30),
                        )?;
                    }
                    input_res = self.transform.ProcessInput(0, &sample, 0);
                }
            }
            input_res.map_err(|e| format!("ProcessInput: {e}"))?;
            let mut out = self.drain()?;
            // CODECAPI_AVEncVideoForceKeyFrame is a one-shot request per frame.
            // Do not reset it here: some hardware encoders ignore later force
            // requests once this property has been toggled back to false.
            if out.is_empty() {
                return Ok(out);
            }
            match self.codec {
                VideoCodec::H264 => {
                    // Make sure the first frame is always a keyframe with SPS/PPS.
                    for au in out.iter_mut() {
                        let nals = nals_from_annexb(&au.data);
                        let has_idr = nals.iter().any(|n| nal_type(n) == 5);
                        let has_sps = nals.iter().any(|n| nal_type(n) == 7);
                        if has_idr && !has_sps && !self.sps_pps_annexb.is_empty() {
                            let mut combined = self.sps_pps_annexb.clone();
                            combined.extend_from_slice(&au.data);
                            au.data = combined;
                        }
                        au.keyframe = has_idr;
                    }
                }
                VideoCodec::Av1 => {
                    for au in out.iter_mut() {
                        let obus = av1_parse_obus(&au.data);
                        if let Some(seq) = obus.iter().find(|o| av1_obu_type(o) == 1) {
                            self.av1_seq_header = Some(seq.to_vec());
                        }
                        let is_key = force_keyframe || au.keyframe;
                        au.keyframe = is_key;
                        if is_key {
                            let has_seq = obus.iter().any(|o| av1_obu_type(o) == 1);
                            if !has_seq {
                                if let Some(seq) = &self.av1_seq_header {
                                    let first_is_td = obus
                                        .first()
                                        .map(|o| av1_obu_type(o) == 2)
                                        .unwrap_or(false);
                                    let mut data =
                                        Vec::with_capacity(au.data.len() + seq.len());
                                    if first_is_td {
                                        let td_len = obus[0].len();
                                        data.extend_from_slice(&au.data[..td_len]);
                                        data.extend_from_slice(seq);
                                        data.extend_from_slice(&au.data[td_len..]);
                                    } else {
                                        data.extend_from_slice(seq);
                                        data.extend_from_slice(&au.data);
                                    }
                                    au.data = data;
                                }
                            }
                        }
                    }
                }
            }
            Ok(out)
        }
    }

    // SAFETY: the transform is a live MFT owned by this encoder; ProcessOutput
    // gets a sized MFT_OUTPUT_DATA_BUFFER whose sample and events are taken
    // and released after the call, and async credits come from its own events.
    unsafe fn drain(&mut self) -> Result<Vec<EncodedAu>, String> {
        let mut result = Vec::new();
        let info = self
            .transform
            .GetOutputStreamInfo(0)
            .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;
        let provides_samples = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        let mut credits = 0u32;
        for iter in 0..32 {
            if let Some(events) = self.events.as_ref() {
                if credits == 0 {
                    credits = if iter == 0 {
                        wait_async_event(
                            events,
                            METransformHaveOutput.0 as u32,
                            Duration::from_millis(50),
                        )?
                    } else {
                        take_async_event(events, METransformHaveOutput.0 as u32)?
                    };
                }
                if credits == 0 {
                    break;
                }
                credits -= 1;
            }
            let sample = if provides_samples {
                None
            } else {
                let size = info.cbSize.max(2_000_000) as usize;
                Some(ensure_cached_sample(
                    &mut self.out_sample,
                    &mut self.out_cap,
                    size,
                )?)
            };
            let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status: u32 = 0;
            let res = self
                .transform
                .ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status);
            let out_sample = ManuallyDrop::take(&mut out_buf.pSample);
            let _events = ManuallyDrop::take(&mut out_buf.pEvents);
            match res {
                Ok(()) => {
                    if let Some(s) = out_sample {
                        let data = read_sample_bytes(&s)?;
                        if data.is_empty() {
                            continue;
                        }
                        match self.codec {
                            VideoCodec::H264 => {
                                let nals = avcc_sample_to_nals(&data);
                                if nals.is_empty() {
                                    continue;
                                }
                                let keyframe = nals.iter().any(|n| nal_type(n) == 5);
                                result.push(EncodedAu {
                                    data: annexb_from_nals(&nals),
                                    keyframe,
                                });
                            }
                            VideoCodec::Av1 => {
                                let clean = s
                                    .GetUINT32(&MFSampleExtension_CleanPoint)
                                    .unwrap_or(0)
                                    != 0;
                                result.push(EncodedAu { data, keyframe: clean });
                            }
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    if let Ok(mt) = self.transform.GetOutputAvailableType(0, 0) {
                        if self.transform.SetOutputType(0, Some(&mt), 0).is_ok() {
                            self.out_sample = None;
                            self.out_cap = 0;
                            continue;
                        }
                    }
                    return Err(format!("ProcessOutput (streamændring): {e}"));
                }
                Err(e) => return Err(format!("ProcessOutput: {e}")),
            }
        }
        Ok(result)
    }
}

// SAFETY: `transform` must be an activated, unlocked encoder MFT owned by
// the caller; all media types and codec API calls are owned COM calls on
// the MFT's thread.
unsafe fn configure_encoder(
    transform: &IMFTransform,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    codec: VideoCodec,
) -> Result<Vec<u8>, String> {
    let in_type: IMFMediaType = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
    in_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("in major: {e}"))?;
    in_type
        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
        .map_err(|e| format!("in subtype: {e}"))?;
    in_type
        .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
        .map_err(|e| format!("in size: {e}"))?;
    in_type
        .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
        .map_err(|e| format!("in fps: {e}"))?;
    in_type
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
        .map_err(|e| format!("in par: {e}"))?;
    in_type
        .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
        .map_err(|e| format!("in interlace: {e}"))?;
    let _ = in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, width);

    let out_type: IMFMediaType = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
    out_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("out major: {e}"))?;
        let out_subtype = match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    };
    out_type
        .SetGUID(&MF_MT_SUBTYPE, &out_subtype)
        .map_err(|e| format!("out subtype: {e}"))?;
    out_type
        .SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)
        .map_err(|e| format!("out bitrate: {e}"))?;
    out_type
        .SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))
        .map_err(|e| format!("out size: {e}"))?;
    out_type
        .SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))
        .map_err(|e| format!("out fps: {e}"))?;
    out_type
        .SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1))
        .map_err(|e| format!("out par: {e}"))?;
    out_type
        .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
        .map_err(|e| format!("out interlace: {e}"))?;
    if codec == VideoCodec::H264 {
        out_type
            .SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)
            .map_err(|e| format!("out profile: {e}"))?;
    }

    // Low-latency settings before media types so the encoder does not buffer a GOP.
    set_codec_bool(transform, &CODECAPI_AVLowLatencyMode, true);
    set_codec_bool(transform, &CODECAPI_AVEncCommonLowLatency, true);
    set_codec_u32(transform, &CODECAPI_AVEncMPVDefaultBPictureCount, 0);
    set_codec_u32(transform, &CODECAPI_AVEncMPVGOPSize, fps * 2);
    set_codec_u32(transform, &CODECAPI_AVEncCommonMeanBitRate, bitrate_bps);
    set_codec_u32(
        transform,
        &CODECAPI_AVEncCommonRateControlMode,
        eAVEncCommonRateControlMode_CBR.0 as u32,
    );
    if codec == VideoCodec::Av1 {
        // Screen content tools (palette mode, intra block copy) for AV1.
        set_codec_u32(
            transform,
            &CODECAPI_AVScenarioInfo,
            eAVScenarioInfo_DisplayRemoting.0 as u32,
        );
    }

    // Encoders usually want the output type first; try both orders.
    let mut configured = false;
    let mut last_err = String::new();
    for output_first in [true, false] {
        let res = if output_first {
            transform
                .SetOutputType(0, &out_type, 0)
                .and_then(|_| transform.SetInputType(0, &in_type, 0))
        } else {
            transform
                .SetInputType(0, &in_type, 0)
                .and_then(|_| transform.SetOutputType(0, &out_type, 0))
        };
        match res {
            Ok(()) => {
                configured = true;
                break;
            }
            Err(e) => last_err = format!("{e}"),
        }
    }
    if !configured {
        return Err(tr_fmt!("kunne ikke sætte medie-typer: {last_err}", "could not set media types: {last_err}"));
    }
    let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

    let mut sps_pps = Vec::new();
    if codec != VideoCodec::H264 {
        return Ok(sps_pps);
    }
    // CODECAPI_AVEncH264VProfile (codecapi.h): baseline profile (best effort).
    const CODECAPI_AVENC_H264_VPROFILE: GUID =
        GUID::from_u128(0x2e17c350_7c4c_4b3c_a21b_0d9b2f2c8a0d);
    set_codec_u32(transform, &CODECAPI_AVENC_H264_VPROFILE, 66);

    let current = transform
        .GetOutputCurrentType(0)
        .map_err(|e| format!("GetOutputCurrentType: {e}"))?;
    if let Ok(size) = current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
        if size > 0 {
            let mut buf = vec![0u8; size as usize];
            if current
                .GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut buf, None)
                .is_ok()
            {
                sps_pps = avcc_config_to_annexb(&buf);
            }
        }
    }
    Ok(sps_pps)
}

/// Activate and configure one encoder candidate MFT.
#[allow(clippy::too_many_arguments)]
// SAFETY: `activate` must be a live IMFActivate for an encoder MFT;
// activation transfers an owned IMFTransform to the new encoder, which is
// configured on the calling thread.
unsafe fn open_encoder_candidate(
    activate: &IMFActivate,
    hardware: bool,
    idx: usize,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    codec: VideoCodec,
) -> Result<H264Encoder, String> {
    let transform: IMFTransform = activate
        .ActivateObject()
        .map_err(|e| format!("ActivateObject: {e}"))?;
    // Software AV1 codecs can be asynchronous too; unlock every asynchronous
    // MFT before configuring it.
    let is_async = unlock_async_mft(&transform);
    let sps_pps = configure_encoder(&transform, width, height, fps, bitrate_bps, codec)?;
    let events = if is_async {
        transform.cast::<IMFMediaEventGenerator>().ok()
    } else {
        None
    };
    let label = if hardware { "hardware" } else { "software" };
    Ok(H264Encoder {
        transform,
        events,
        width,
        height,
        fps,
        bitrate_bps,
        frame_index: 0,
        sps_pps_annexb: sps_pps,
        codec,
        av1_seq_header: None,
        backend: format!("{label} MFT #{idx}"),
        in_sample: None,
        in_cap: 0,
        out_sample: None,
        out_cap: 0,
        candidates: Vec::new(),
        candidate_idx: idx,
        validated: false,
        pending_frames: 0,
    })
}

// ---------------------------------------------------------------------------
// H.264 decoder
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecodeOut {
    Nv12,
    Rgb32,
}

pub struct H264Decoder {
    transform: Option<IMFTransform>,
    events: Option<IMFMediaEventGenerator>,
    out_format: DecodeOut,
    width: u32,
    height: u32,
    backend: String,
    configured: bool,
    streaming: bool,
    sample_size: u32,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    codec: VideoCodec,
    allow_hardware: bool,
    adapter_luid: Option<u64>,
    out_sample: Option<IMFSample>,
    out_cap: usize,
}

impl H264Decoder {
    /// Creates a decoder for the chosen codec (H.264 or AV1). `allow_hardware
    /// = false` forces a software decoder; `gpu_name` picks the graphics
    /// adapter for hardware decoding.
    pub fn new_with_codec(
        codec: VideoCodec,
        allow_hardware: bool,
        gpu_name: Option<&str>,
    ) -> Result<Self, String> {
        init_mf();
        let adapter_luid = if allow_hardware {
            gpu_name.and_then(crate::gpu::resolve_luid)
        } else {
            None
        };
        Ok(H264Decoder {
            transform: None,
            events: None,
            out_format: DecodeOut::Nv12,
            width: 0,
            height: 0,
            backend: String::new(),
            configured: false,
            streaming: false,
            sample_size: 0,
            sps: None,
            pps: None,
            codec,
            allow_hardware,
            adapter_luid,
            out_sample: None,
            out_cap: 0,
        })
    }

    /// Decode one access unit (H.264 Annex-B or an AV1 OBU temporal unit).
    /// Returns 0..n decoded RGBA frames.
    pub fn decode(
        &mut self,
        data: &[u8],
        pts_90k: u64,
    ) -> Result<Vec<DecodedFrame>, String> {
        let annexb = match self.codec {
            VideoCodec::H264 => {
                let nals = nals_from_annexb(data);
                if nals.is_empty() {
                    return Ok(Vec::new());
                }
                for nal in &nals {
                    match nal_type(nal) {
                        7 => self.sps = Some(nal.clone()),
                        8 => self.pps = Some(nal.clone()),
                        _ => {}
                    }
                }
                if !self.configured && (self.sps.is_none() || self.pps.is_none()) {
                    return Ok(Vec::new());
                }
                // Keep SPS/PPS in the byte stream: the decoder skips until it finds them.
                annexb_from_nals(&nals)
            }
            VideoCodec::Av1 => {
                let obus = av1_parse_obus(data);
                let mut dims = None;
                for obu in &obus {
                    if av1_obu_type(obu) == 1 {
                        dims = av1_seq_header_dims(obu);
                        if dims.is_some() {
                            break;
                        }
                    }
                }
                if let Some((w, h)) = dims {
                    if !self.configured {
                        self.width = w;
                        self.height = h;
                    } else if (self.width, self.height) != (w, h) {
                        // Resolution changed: build a fresh decoder for the new size.
                        self.width = w;
                        self.height = h;
                        self.configured = false;
                        self.transform = None;
                        self.events = None;
                        self.streaming = false;
                        self.sample_size = 0;
                        self.out_sample = None;
                        self.out_cap = 0;
                    }
                } else if !self.configured {
                    // Wait for a keyframe that carries the sequence header.
                    return Ok(Vec::new());
                }
                data.to_vec()
            }
        };
        if !self.configured {
            self.configure()?;
        }
        // SAFETY: configure() above ensured `self.transform` is a live decoder MFT;
        // the input sample is fresh and owned, and draining follows the same buffer
        // rules as the encoder.
        unsafe {
            let transform = self.transform.as_ref().unwrap().clone();
            let _ = pts_90k;
            // The decoder gets a fresh input sample every time: some hardware
            // decoders keep the sample until the next frame is processed.
            let sample = make_sample_dec(&annexb)?;
            let mut input_res = transform.ProcessInput(0, &sample, 0);
            if let Err(e) = &input_res {
                if e.code() == MF_E_NOTACCEPTING {
                    let _ = self.drain()?;
                    if let Some(events) = self.events.as_ref() {
                        let _ = wait_async_event(
                            events,
                            METransformNeedInput.0 as u32,
                            Duration::from_millis(30),
                        )?;
                    }
                    input_res = transform.ProcessInput(0, &sample, 0);
                }
            }
            input_res.map_err(|e| format!("ProcessInput: {e}"))?;
            self.drain()
        }
    }

    fn configure(&mut self) -> Result<(), String> {
        let codec = self.codec;
        let (width, height) = match codec {
            VideoCodec::H264 => self
                .sps
                .as_ref()
                .and_then(|s| parse_sps_dimensions(s))
                .unwrap_or((0, 0)),
            VideoCodec::Av1 => (self.width, self.height),
        };
        // SAFETY: Media Foundation is initialized by init_mf; MFT activation and
        // media-type calls use owned interfaces, and any chosen transform is stored
        // in self or dropped on error.
        unsafe {
            let allow_hardware = self.allow_hardware;
            let subtype = match codec {
                VideoCodec::H264 => MFVideoFormat_H264,
                VideoCodec::Av1 => MFVideoFormat_AV1,
            };
            let info = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: subtype,
            };
            let mut candidates: Vec<(IMFActivate, bool)> = Vec::new();
            if allow_hardware {
                for a in enum_mfts(
                    MFT_CATEGORY_VIDEO_DECODER,
                    true,
                    Some(info),
                    None,
                    self.adapter_luid,
                ) {
                    candidates.push((a, true));
                }
            }
            for a in enum_mfts(MFT_CATEGORY_VIDEO_DECODER, false, Some(info), None, None) {
                candidates.push((a, false));
            }
            let mut last_err = String::new();
            let mut chosen: Option<(IMFTransform, DecodeOut, bool, bool)> = None;
            for (act, hw) in &candidates {
                match act.ActivateObject::<IMFTransform>() {
                    Ok(t) => {
                        // Software codecs (for example AV1) can be asynchronous too.
                        let is_async = unlock_async_mft(&t);
                        match configure_decoder_transform(&t, codec, width, height) {
                            Ok(fmt) => {
                                chosen = Some((t, fmt, *hw, is_async));
                                break;
                            }
                            Err(e) => last_err = e,
                        }
                    }
                    Err(e) => last_err = format!("ActivateObject: {e}"),
                }
            }
            if chosen.is_none() && allow_hardware && codec == VideoCodec::H264 {
                let fallback: windows::core::Result<IMFTransform> =
                    windows::Win32::System::Com::CoCreateInstance(
                        &windows::Win32::Media::MediaFoundation::CLSID_MSH264DecoderMFT,
                        None::<&windows::core::IUnknown>,
                        windows::Win32::System::Com::CLSCTX_ALL,
                    );
                match fallback {
                    Ok(t) => match configure_decoder_transform(&t, codec, width, height) {
                        Ok(fmt) => chosen = Some((t, fmt, false, false)),
                        Err(e) => last_err = e,
                    },
                    Err(e) => last_err = format!("CoCreateInstance: {e}"),
                }
            }
            let (transform, fmt, hw_used, is_async) = chosen.ok_or_else(|| {
                if last_err.is_empty() {
                    tr_fmt!("kunne ikke oprette {}-decoder", "could not create {} decoder", codec.label())
                } else {
                    tr_fmt!(
                        "kunne ikke oprette {}-decoder: {last_err}", "could not create {} decoder: {last_err}",
                        codec.label()
                    )
                }
            })?;
            self.events = if is_async {
                transform.cast::<IMFMediaEventGenerator>().ok()
            } else {
                None
            };
            self.transform = Some(transform);
            self.out_format = fmt;
            self.width = width;
            self.height = height;
            self.out_sample = None;
            self.out_cap = 0;
            self.configured = true;
            self.streaming = false;
            self.sample_size = 0;
            self.backend = format!(
                "{}-decoder ({})",
                codec.label(),
                if hw_used { "hardware" } else { "software" }
            );
            Ok(())
        }
    }

    // SAFETY: the decoder transform is a live MFT owned by this decoder;
    // ProcessOutput gets a sized output buffer whose sample and events are
    // taken right after the call, and locked bytes are read via
    // with_sample_bytes.
    unsafe fn drain(&mut self) -> Result<Vec<DecodedFrame>, String> {
        let mut frames = Vec::new();
        let Some(transform) = self.transform.as_ref().cloned() else {
            return Ok(frames);
        };
        let provides = transform
            .GetOutputStreamInfo(0)
            .map(|i| (i.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0)
            .unwrap_or(false);
        let mut credits = 0u32;
        for iter in 0..16 {
            if let Some(events) = self.events.as_ref() {
                if credits == 0 {
                    credits = if iter == 0 {
                        wait_async_event(
                            events,
                            METransformHaveOutput.0 as u32,
                            Duration::from_millis(50),
                        )?
                    } else {
                        take_async_event(events, METransformHaveOutput.0 as u32)?
                    };
                }
                if credits == 0 {
                    break;
                }
                credits -= 1;
            }
            let sample = if provides {
                None
            } else {
                let size = if self.streaming && self.sample_size > 0 {
                    self.sample_size as usize
                } else {
                    transform
                        .GetOutputStreamInfo(0)
                        .map(|i| i.cbSize.max(2_000_000) as usize)
                        .unwrap_or(2_000_000)
                };
                Some(ensure_cached_sample(
                    &mut self.out_sample,
                    &mut self.out_cap,
                    size,
                )?)
            };
            let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status: u32 = 0;
            let res = transform.ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status);
            let out_sample = ManuallyDrop::take(&mut out_buf.pSample);
            let _events = ManuallyDrop::take(&mut out_buf.pEvents);
            match res {
                Ok(()) => {
                    let Some(s) = out_sample else {
                        continue;
                    };
                    let w = self.width as usize;
                    let h = self.height as usize;
                    if w == 0 || h == 0 {
                        continue;
                    }
                    let out_format = self.out_format;
                    let rgba = with_sample_bytes(&s, |data| -> Result<Option<Vec<u8>>, String> {
                        if data.is_empty() {
                            return Ok(None);
                        }
                        let rgba = match out_format {
                            DecodeOut::Nv12 => nv12_to_rgba(data, w, h)?,
                            DecodeOut::Rgb32 => rgb32_to_rgba(data, w, h)?,
                        };
                        Ok(Some(rgba))
                    })??;
                    let Some(rgba) = rgba else {
                        continue;
                    };
                    frames.push(DecodedFrame {
                        width: self.width,
                        height: self.height,
                        rgba,
                    });
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let fmt = set_decoder_output_type(&transform, self.codec)?;
                    self.out_format = fmt;
                    if let Ok(current) = transform.GetOutputCurrentType(0) {
                        if let Ok(size) = current.GetUINT32(&MF_MT_SAMPLE_SIZE) {
                            if size > 0 {
                                self.sample_size = size;
                            }
                        }
                        if let Ok(size) = current.GetUINT64(&MF_MT_FRAME_SIZE) {
                            let cw = (size >> 32) as u32;
                            let ch = (size & 0xffff_ffff) as u32;
                            if cw > 0 && ch > 0 {
                                self.width = cw;
                                self.height = ch;
                            }
                        }
                    }
                    if self.sample_size == 0 {
                        self.sample_size = (((self.width as usize) * (self.height as usize) * 3)
                            / 2)
                            .max(4096) as u32;
                    }
                    self.out_sample = None;
                    self.out_cap = 0;
                    self.streaming = true;
                    continue;
                }
                Err(e) => return Err(format!("ProcessOutput: {e}")),
            }
        }
        Ok(frames)
    }
}

// SAFETY: `transform` must be an activated, unlocked decoder MFT owned by
// the caller; media types are owned COM values and calls run on the
// decoder thread.
unsafe fn configure_decoder_transform(
    transform: &IMFTransform,
    codec: VideoCodec,
    width: u32,
    height: u32,
) -> Result<DecodeOut, String> {
    let in_type: IMFMediaType =
        MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
    in_type
        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
        .map_err(|e| format!("in major: {e}"))?;
    let subtype = match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    };
    in_type
        .SetGUID(&MF_MT_SUBTYPE, &subtype)
        .map_err(|e| format!("in subtype: {e}"))?;
    transform
        .SetInputType(0, &in_type, 0)
        .map_err(|e| format!("SetInputType: {e}"))?;
    let fmt = set_decoder_output_type_with_size(transform, codec, width, height)?;
    // The decoder only honours low-latency mode as a 32-bit value after the output type is set.
    set_codec_u32(transform, &CODECAPI_AVLowLatencyMode, 1);
    Ok(fmt)
}

// SAFETY: `transform` must be a live decoder MFT; available output types
// are owned COM media types read synchronously by SetOutputType.
unsafe fn set_decoder_output_type_with_size(
    transform: &IMFTransform,
    codec: VideoCodec,
    width: u32,
    height: u32,
) -> Result<DecodeOut, String> {
    for idx in 0..8 {
        let Ok(avail) = transform.GetOutputAvailableType(0, idx) else {
            break;
        };
        let sub = avail.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default();
        let fmt = if sub == MFVideoFormat_NV12 {
            DecodeOut::Nv12
        } else if sub == MFVideoFormat_RGB32 {
            DecodeOut::Rgb32
        } else {
            continue;
        };
        let res = if codec == VideoCodec::Av1 {
            let avail_size = avail.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            let avail_w = (avail_size >> 32) as u32;
            let avail_h = (avail_size & 0xffff_ffff) as u32;
            let (w, h) = if avail_w > 0 && avail_h > 0 {
                (avail_w, avail_h)
            } else {
                (width.max(2), height.max(2))
            };
            let mt: IMFMediaType = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
            avail
                .CopyAllItems(&mt)
                .map_err(|e| format!("CopyAllItems: {e}"))?;
            mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(w, h))
                .map_err(|e| format!("out size: {e}"))?;
            let rate = avail.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
            if (rate >> 32) == 0 || (rate & 0xffff_ffff) == 0 {
                let _ = mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(30, 1));
            }
            transform.SetOutputType(0, &mt, 0)
        } else {
            transform.SetOutputType(0, &avail, 0)
        };
        match res {
            Ok(()) => return Ok(fmt),
            Err(e) => return Err(format!("SetOutputType: {e}")),
        }
    }
    Err(tr!("ingen NV12-outputtype fra video-decoder", "no NV12 output type from video decoder").to_string())
}

// SAFETY: `transform` must be a live decoder MFT; available types are owned
// COM values read before calling set_decoder_output_type_with_size.
unsafe fn set_decoder_output_type(transform: &IMFTransform, codec: VideoCodec) -> Result<DecodeOut, String> {
    let mut width = 0u32;
    let mut height = 0u32;
    if codec == VideoCodec::Av1 {
        // After the decoder has started, the available type carries the real size.
        for idx in 0..8 {
            let Ok(avail) = transform.GetOutputAvailableType(0, idx) else {
                break;
            };
            if avail.GetGUID(&MF_MT_SUBTYPE).unwrap_or_default() == MFVideoFormat_NV12 {
                let size = avail.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                width = (size >> 32) as u32;
                height = (size & 0xffff_ffff) as u32;
                if width > 0 && height > 0 {
                    break;
                }
            }
        }
    }
    set_decoder_output_type_with_size(transform, codec, width, height)
}

// ---------------------------------------------------------------------------
// Minimal SPS parser (dimensions only)
// ---------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader { data, bit: 0 }
    }
    fn read_bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.bit / 8)?;
        let v = (byte >> (7 - (self.bit % 8))) & 1;
        self.bit += 1;
        Some(v as u32)
    }
    fn read_bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit()?;
        }
        Some(v)
    }
    fn read_ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let rest = self.read_bits(zeros)?;
        Some((1u32 << zeros) - 1 + rest)
    }
    fn read_se(&mut self) -> Option<i32> {
        let v = self.read_ue()?;
        if v % 2 == 0 {
            Some(-((v / 2) as i32))
        } else {
            Some(v.div_ceil(2) as i32)
        }
    }
    fn read_uvlc(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros >= 32 {
                return Some(0);
            }
        }
        let rest = self.read_bits(zeros)?;
        Some(((1u32 << zeros) - 1) + rest)
    }
}

fn remove_emulation_prevention(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        out.push(b);
        if b == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    out
}

fn parse_sps_dimensions(sps: &[u8]) -> Option<(u32, u32)> {
    if sps.len() < 4 {
        return None;
    }
    let rbsp = remove_emulation_prevention(&sps[1..]);
    let mut br = BitReader::new(&rbsp);
    let profile_idc = br.read_bits(8)?;
    let _constraints = br.read_bits(8)?;
    let _level = br.read_bits(8)?;
    let _sps_id = br.read_ue()?;
    let mut chroma_format_idc = 1u32;
    if matches!(profile_idc, 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        chroma_format_idc = br.read_ue()?;
        if chroma_format_idc == 3 {
            let _ = br.read_bit()?;
        }
        let _ = br.read_ue()?; // bit_depth_luma_minus8
        let _ = br.read_ue()?; // bit_depth_chroma_minus8
        let _ = br.read_bit()?; // qpprime_y_zero_transform_bypass_flag
        let scaling = br.read_bit()?;
        if scaling == 1 {
            let count = if chroma_format_idc != 3 { 8 } else { 12 };
            for i in 0..count {
                if br.read_bit()? == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let mut last = 8i32;
                    let mut next = 8i32;
                    for _ in 0..size {
                        if next != 0 {
                            let delta = br.read_se()?;
                            next = (last + delta + 256) % 256;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    let _log2_max_frame_num_minus4 = br.read_ue()?;
    let pic_order_cnt_type = br.read_ue()?;
    if pic_order_cnt_type == 0 {
        let _ = br.read_ue()?;
    } else if pic_order_cnt_type == 1 {
        let _ = br.read_bit()?;
        let _ = br.read_se()?;
        let _ = br.read_se()?;
        let n = br.read_ue()?;
        for _ in 0..n {
            let _ = br.read_se()?;
        }
    }
    let _max_num_ref_frames = br.read_ue()?;
    let _gaps = br.read_bit()?;
    let width_mbs = br.read_ue()? + 1;
    let height_map_units = br.read_ue()? + 1;
    let frame_mbs_only = br.read_bit()?;
    if frame_mbs_only == 0 {
        let _ = br.read_bit()?;
    }
    let _direct_8x8 = br.read_bit()?;
    let mut crop_left = 0u32;
    let mut crop_right = 0u32;
    let mut crop_top = 0u32;
    let mut crop_bottom = 0u32;
    if br.read_bit()? == 1 {
        crop_left = br.read_ue()?;
        crop_right = br.read_ue()?;
        crop_top = br.read_ue()?;
        crop_bottom = br.read_ue()?;
    }
    let mut width = width_mbs * 16;
    let mut height = (2 - frame_mbs_only) * height_map_units * 16;
    let crop_unit_x = if chroma_format_idc == 0 { 1 } else { 2 };
    let crop_unit_y = if chroma_format_idc == 0 { 2 - frame_mbs_only } else { 2 * (2 - frame_mbs_only) };
    width = width.saturating_sub((crop_left + crop_right) * crop_unit_x);
    height = height.saturating_sub((crop_top + crop_bottom) * crop_unit_y);
    if width == 0 || height == 0 {
        None
    } else {
        Some((width, height))
    }
}

// ---------------------------------------------------------------------------
// Screen capture (GDI / PrintWindow)
// ---------------------------------------------------------------------------

/// What the screen share captures: a whole monitor or one application window.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CaptureTarget {
    /// `0` = primary screen, anything else is an `HMONITOR`.
    Monitor(isize),
    /// A top-level window (`HWND`).
    Window(isize),
}

impl Default for CaptureTarget {
    fn default() -> Self {
        CaptureTarget::Monitor(0)
    }
}

impl CaptureTarget {
    pub fn key(self) -> String {
        match self {
            CaptureTarget::Monitor(h) => format!("monitor:{h}"),
            CaptureTarget::Window(h) => format!("window:{h}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct CaptureTargetInfo {
    pub target: CaptureTarget,
    pub title: String,
    pub subtitle: String,
}

struct MonitorEntry {
    hmon: isize,
    rect: RECT,
    primary: bool,
}

// SAFETY: EnumDisplayMonitors calls this synchronously with the LPARAM from
// list_capture_targets, a valid pointer to a Vec<MonitorEntry>; `mi` is
// sized before GetMonitorInfoW writes into it.
unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<MonitorEntry>);
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(
        hmon,
        &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO,
    )
    .as_bool()
    {
        list.push(MonitorEntry {
            hmon: hmon.0 as isize,
            rect: mi.monitorInfo.rcMonitor,
            primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    BOOL(1)
}

struct WindowList {
    own_pid: u32,
    items: Vec<CaptureTargetInfo>,
}

// SAFETY: EnumWindows calls this synchronously with the LPARAM from
// list_capture_targets, a valid pointer to its WindowList; window buffers
// are sized from lengths Windows reports.
unsafe extern "system" fn enum_share_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut WindowList);
    if ctx.items.len() >= 32 {
        return BOOL(0);
    }
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return BOOL(1);
    }
    let mut class_buf = [0u16; 128];
    let n = GetClassNameW(hwnd, &mut class_buf);
    if n > 0 {
        let class = String::from_utf16_lossy(&class_buf[..n as usize]);
        if matches!(
            class.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return BOOL(1);
        }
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
    let mut cloaked = 0i32;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut i32 as *mut c_void,
        std::mem::size_of::<i32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == ctx.own_pid {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w < 160 || h < 90 {
        return BOOL(1);
    }
    let app = crate::screen_audio::process_name(pid).unwrap_or_else(|| format!("PID {pid}"));
    ctx.items.push(CaptureTargetInfo {
        target: CaptureTarget::Window(hwnd.0 as isize),
        title: title.trim().to_string(),
        subtitle: format!("{app} · {w}×{h}"),
    });
    BOOL(1)
}

/// List all monitors and shareable windows, monitors first.
pub fn list_capture_targets() -> Vec<CaptureTargetInfo> {
    // SAFETY: `monitors` and `windows` stay alive while EnumDisplayMonitors and
    // EnumWindows call their callbacks synchronously; callbacks only receive
    // pointers to these locals.
    unsafe {
        let _ = SetProcessDPIAware();
        let mut monitors: Vec<MonitorEntry> = Vec::new();
        let mctx = &mut monitors as *mut Vec<MonitorEntry> as isize;
        let _ = EnumDisplayMonitors(
            HDC(ptr::null_mut()),
            None,
            Some(enum_monitor_proc),
            LPARAM(mctx),
        );
        monitors.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
        let mut out: Vec<CaptureTargetInfo> = monitors
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let w = (m.rect.right - m.rect.left).max(0) as u32;
                let h = (m.rect.bottom - m.rect.top).max(0) as u32;
                let target = if m.primary {
                    CaptureTarget::Monitor(0)
                } else {
                    CaptureTarget::Monitor(m.hmon)
                };
                let subtitle = if m.primary {
                    tr_fmt!("Hovedskærm · {w}×{h}", "Main screen · {w}×{h}")
                } else {
                    tr_fmt!("Skærm · {w}×{h}", "Screen · {w}×{h}")
                };
                CaptureTargetInfo {
                    target,
                    title: tr_fmt!("Skærm {}", "Screen {}", i + 1),
                    subtitle,
                }
            })
            .collect();
        if out.is_empty() {
            out.push(CaptureTargetInfo {
                target: CaptureTarget::Monitor(0),
                title: tr!("Skærm 1", "Screen 1").to_string(),
                subtitle: tr!("Hovedskærm", "Main screen").to_string(),
            });
        }
        let mut windows = WindowList {
            own_pid: std::process::id(),
            items: Vec::new(),
        };
        let wctx = &mut windows as *mut WindowList as isize;
        let _ = EnumWindows(Some(enum_share_window_proc), LPARAM(wctx));
        out.extend(windows.items);
        out
    }
}

// SAFETY: `screen_dc` must be a valid DC and `bitmap` a compatible bitmap of
// at least sw x sh pixels; `bgra` holds sw*sh*4 bytes and the top-down
// 32-bit BITMAPINFO makes GetDIBits write only that buffer.
unsafe fn read_dib(screen_dc: HDC, bitmap: HBITMAP, sw: u32, sh: u32) -> Result<Vec<u8>, String> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: sw as i32,
            biHeight: -(sh as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (sw as usize) * (sh as usize) * 4];
    let lines = GetDIBits(
        screen_dc,
        bitmap,
        0,
        sh,
        Some(bgra.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    if lines == 0 {
        return Err(tr!("GetDIBits fejlede", "GetDIBits failed").to_string());
    }
    Ok(bgra)
}

fn bgra_to_rgba_scaled(
    bgra: &[u8],
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
) -> (Vec<u8>, u32, u32) {
    bgra_to_rgba_scaled_pitch(bgra, sw as usize * 4, sw, sh, max_w, max_h)
}

/// Like `bgra_to_rgba_scaled`, but the source rows can have padding (`pitch`
/// bytes between row starts, as in a DXGI mapped texture).
fn bgra_to_rgba_scaled_pitch(
    bgra: &[u8],
    pitch: usize,
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
) -> (Vec<u8>, u32, u32) {
    let max_w = max_w.max(2);
    let max_h = max_h.max(2);
    let sw_u = (sw as usize).max(1);
    let sh_u = (sh as usize).max(1);
    let row_bytes = sw_u * 4;
    let pitch = pitch.max(row_bytes);
    if bgra.len() < pitch.saturating_mul(sh_u - 1) + row_bytes {
        return (Vec::new(), 0, 0);
    }
    let scale = (max_w as f32 / sw as f32)
        .min(max_h as f32 / sh as f32)
        .min(1.0);
    let out_w = (((sw as f32 * scale) as u32).max(2)) & !1;
    let out_h = (((sh as f32 * scale) as u32).max(2)) & !1;
    let ow = out_w as usize;
    let oh = out_h as usize;
    let mut rgba = vec![0u8; ow * oh * 4];
    let threads = conversion_threads(oh);
    let rows_per = oh.div_ceil(threads);
    if ow == sw_u && oh == sh_u {
        // No scaling: just BGRA -> RGBA (swap red/blue).
        std::thread::scope(|scope| {
            let mut out_rest: &mut [u8] = &mut rgba;
            for t in 0..threads {
                let y0 = t * rows_per;
                if y0 >= oh {
                    break;
                }
                let y1 = (y0 + rows_per).min(oh);
                let (chunk, next) = out_rest.split_at_mut((y1 - y0) * ow * 4);
                out_rest = next;
                scope.spawn(move || {
                    for y in y0..y1 {
                        let src_start = y * pitch;
                        let src = &bgra[src_start..src_start + row_bytes];
                        let dst_start = (y - y0) * ow * 4;
                        let dst = &mut chunk[dst_start..dst_start + ow * 4];
                        for (s, d) in src.as_chunks::<4>().0.iter().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = 255;
                        }
                    }
                });
            }
        });
        return (rgba, out_w, out_h);
    }
    // Bilinear downscale (better detail than nearest-neighbour sampling).
    let mut xmap: Vec<(usize, usize, f32)> = Vec::with_capacity(ow);
    for x in 0..ow {
        let fx = ((x as f32 + 0.5) * sw as f32 / out_w as f32 - 0.5)
            .clamp(0.0, (sw_u - 1) as f32);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(sw_u - 1);
        xmap.push((x0, x1, fx - x0 as f32));
    }
    std::thread::scope(|scope| {
        let mut out_rest: &mut [u8] = &mut rgba;
        let xmap = &xmap;
        for t in 0..threads {
            let y0_out = t * rows_per;
            if y0_out >= oh {
                break;
            }
            let y1_out = (y0_out + rows_per).min(oh);
            let (chunk, next) = out_rest.split_at_mut((y1_out - y0_out) * ow * 4);
            out_rest = next;
            scope.spawn(move || {
                for y in y0_out..y1_out {
                    let fy = ((y as f32 + 0.5) * sh as f32 / out_h as f32 - 0.5)
                        .clamp(0.0, (sh_u - 1) as f32);
                    let sy0 = fy.floor() as usize;
                    let sy1 = (sy0 + 1).min(sh_u - 1);
                    let wy = fy - sy0 as f32;
                    let row0 = sy0 * pitch;
                    let row1 = sy1 * pitch;
                    let row_dst_start = (y - y0_out) * ow * 4;
                    let row_dst = &mut chunk[row_dst_start..row_dst_start + ow * 4];
                    for (x, &(x0, x1, wx)) in xmap.iter().enumerate() {
                        let s00 = row0 + x0 * 4;
                        let s01 = row0 + x1 * 4;
                        let s10 = row1 + x0 * 4;
                        let s11 = row1 + x1 * 4;
                        let d = x * 4;
                        for ch in 0..3 {
                            let top = bgra[s00 + ch] as f32 * (1.0 - wx)
                                + bgra[s01 + ch] as f32 * wx;
                            let bot = bgra[s10 + ch] as f32 * (1.0 - wx)
                                + bgra[s11 + ch] as f32 * wx;
                            let v = top * (1.0 - wy) + bot * wy;
                            let dst = if ch == 0 { 2 } else if ch == 2 { 0 } else { 1 };
                            row_dst[d + dst] = v.clamp(0.0, 255.0) as u8;
                        }
                        row_dst[d + 3] = 255;
                    }
                }
            });
        }
    });
    (rgba, out_w, out_h)
}

/// Output size for a capture limited to max_w x max_h (never upscaled, even
/// dimensions).
fn fit_capture_dims(sw: u32, sh: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let scale = (max_w.max(2) as f32 / sw.max(1) as f32)
        .min(max_h.max(2) as f32 / sh.max(1) as f32)
        .min(1.0);
    (
        (((sw as f32 * scale) as u32).max(2)) & !1,
        (((sh as f32 * scale) as u32).max(2)) & !1,
    )
}

/// BGRA with row pitch -> NV12 (BT.601 limited range), fixed-point and split
/// across cores. One pass straight from the captured pixels.
fn bgra_to_nv12(bgra: &[u8], pitch: usize, w: usize, h: usize) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err(tr!("ugyldig video-størrelse", "invalid video size").to_string());
    }
    if !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(tr_fmt!("NV12 kræver lige størrelse, fik {w}x{h}", "NV12 requires an even size, got {w}x{h}"));
    }
    let row_bytes = w * 4;
    let pitch = pitch.max(row_bytes);
    if bgra.len() < pitch * (h - 1) + row_bytes {
        return Err(tr_fmt!(
            "BGRA-buffer for lille: {} bytes", "BGRA buffer too small: {} bytes",
            bgra.len()
        ));
    }
    let pairs = h / 2;
    let mut out = vec![0u8; w * h + w * pairs];
    let (y_plane, uv_plane) = out.split_at_mut(w * h);
    let threads = conversion_threads(pairs.max(1));
    let pairs_per = pairs.div_ceil(threads);
    let src_all = &bgra[..pitch * (h - 1) + row_bytes];
    std::thread::scope(|scope| {
        let mut y_rest: &mut [u8] = y_plane;
        let mut uv_rest: &mut [u8] = uv_plane;
        for t in 0..threads {
            let p0 = t * pairs_per;
            if p0 >= pairs {
                break;
            }
            let p1 = (p0 + pairs_per).min(pairs);
            let row_pairs = p1 - p0;
            let (y_chunk, y_next) = y_rest.split_at_mut(row_pairs * 2 * w);
            y_rest = y_next;
            let (uv_chunk, uv_next) = uv_rest.split_at_mut(row_pairs * w);
            uv_rest = uv_next;
            scope.spawn(move || {
                for pair in 0..row_pairs {
                    let y = (p0 + pair) * 2;
                    for r in 0..2 {
                        let src_start = (y + r) * pitch;
                        let src_row = &src_all[src_start..src_start + row_bytes];
                        let dst_start = (pair * 2 + r) * w;
                        let dst = &mut y_chunk[dst_start..dst_start + w];
                        for (px, d) in src_row.as_chunks::<4>().0.iter().zip(dst.iter_mut()) {
                            let yv = ((66 * px[2] as u32
                                + 129 * px[1] as u32
                                + 25 * px[0] as u32
                                + 128)
                                >> 8)
                                + 16;
                            *d = yv.min(255) as u8;
                        }
                    }
                    let top_start = y * pitch;
                    let bot_start = (y + 1) * pitch;
                    let top = &src_all[top_start..top_start + row_bytes];
                    let bot = &src_all[bot_start..bot_start + row_bytes];
                    let dst_uv = &mut uv_chunk[pair * w..pair * w + w];
                    let mut x = 0usize;
                    while x < w {
                        let x1 = if x + 1 < w { x + 1 } else { x };
                        let a = x * 4;
                        let b = x1 * 4;
                        let r = top[a + 2] as i32
                            + top[b + 2] as i32
                            + bot[a + 2] as i32
                            + bot[b + 2] as i32;
                        let g = top[a + 1] as i32
                            + top[b + 1] as i32
                            + bot[a + 1] as i32
                            + bot[b + 1] as i32;
                        let bl = top[a] as i32
                            + top[b] as i32
                            + bot[a] as i32
                            + bot[b] as i32;
                        let u = ((-38 * r - 74 * g + 112 * bl + 512) >> 10) + 128;
                        let v = ((112 * r - 94 * g - 18 * bl + 512) >> 10) + 128;
                        let o = (x / 2) * 2;
                        dst_uv[o] = u.clamp(0, 255) as u8;
                        dst_uv[o + 1] = v.clamp(0, 255) as u8;
                        x += 2;
                    }
                }
            });
        }
    });
    Ok(out)
}

/// BGRA with row pitch -> NV12, scaled to fit max_w x max_h in one pass
/// (bilinear sample straight into Y and UV, no intermediate RGBA frame).
fn bgra_to_nv12_scaled_pitch(
    bgra: &[u8],
    pitch: usize,
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    if sw == 0 || sh == 0 {
        return Err(tr!("ugyldig video-størrelse", "invalid video size").to_string());
    }
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let row_bytes = sw_u * 4;
    let pitch = pitch.max(row_bytes);
    if bgra.len() < pitch.saturating_mul(sh_u - 1) + row_bytes {
        return Err(tr!("BGRA-buffer for lille", "BGRA buffer too small").to_string());
    }
    let (out_w, out_h) = fit_capture_dims(sw, sh, max_w, max_h);
    let ow = out_w as usize;
    let oh = out_h as usize;
    if ow == sw_u && oh == sh_u {
        return bgra_to_nv12(bgra, pitch, sw_u, sh_u).map(|v| (v, out_w, out_h));
    }
    let pairs = oh / 2;
    let mut out = vec![0u8; ow * oh + ow * pairs];
    let (y_plane, uv_plane) = out.split_at_mut(ow * oh);
    let mut xmap: Vec<(usize, usize, f32)> = Vec::with_capacity(ow);
    for x in 0..ow {
        let fx = ((x as f32 + 0.5) * sw as f32 / out_w as f32 - 0.5)
            .clamp(0.0, (sw_u - 1) as f32);
        let x0 = fx.floor() as usize;
        let x1 = (x0 + 1).min(sw_u - 1);
        xmap.push((x0, x1, fx - x0 as f32));
    }
    let threads = conversion_threads(pairs.max(1));
    let pairs_per = pairs.max(1).div_ceil(threads);
    std::thread::scope(|scope| {
        let mut y_rest: &mut [u8] = y_plane;
        let mut uv_rest: &mut [u8] = uv_plane;
        let xmap = &xmap;
        for t in 0..threads {
            let p0 = t * pairs_per;
            if p0 >= pairs {
                break;
            }
            let p1 = (p0 + pairs_per).min(pairs);
            let row_pairs = p1 - p0;
            let (y_chunk, y_next) = y_rest.split_at_mut(row_pairs * 2 * ow);
            y_rest = y_next;
            let (uv_chunk, uv_next) = uv_rest.split_at_mut(row_pairs * ow);
            uv_rest = uv_next;
            scope.spawn(move || {
                let mut top_rgb = vec![0f32; ow * 3];
                let mut bot_rgb = vec![0f32; ow * 3];
                for pair in 0..row_pairs {
                    let y = (p0 + pair) * 2;
                    for r in 0..2 {
                        let fy = (((y + r) as f32 + 0.5) * sh as f32 / out_h as f32 - 0.5)
                            .clamp(0.0, (sh_u - 1) as f32);
                        let sy0 = fy.floor() as usize;
                        let sy1 = (sy0 + 1).min(sh_u - 1);
                        let wy = fy - sy0 as f32;
                        let row0 = sy0 * pitch;
                        let row1 = sy1 * pitch;
                        let rgb = if r == 0 { &mut top_rgb } else { &mut bot_rgb };
                        let dst_start = (pair * 2 + r) * ow;
                        let dst = &mut y_chunk[dst_start..dst_start + ow];
                        for x in 0..ow {
                            let (x0, x1, wx) = xmap[x];
                            let a = row0 + x0 * 4;
                            let b = row0 + x1 * 4;
                            let c = row1 + x0 * 4;
                            let d = row1 + x1 * 4;
                            let r_top = bgra[a + 2] as f32 * (1.0 - wx) + bgra[b + 2] as f32 * wx;
                            let g_top = bgra[a + 1] as f32 * (1.0 - wx) + bgra[b + 1] as f32 * wx;
                            let b_top = bgra[a] as f32 * (1.0 - wx) + bgra[b] as f32 * wx;
                            let r_bot = bgra[c + 2] as f32 * (1.0 - wx) + bgra[d + 2] as f32 * wx;
                            let g_bot = bgra[c + 1] as f32 * (1.0 - wx) + bgra[d + 1] as f32 * wx;
                            let b_bot = bgra[c] as f32 * (1.0 - wx) + bgra[d] as f32 * wx;
                            let rv = r_top * (1.0 - wy) + r_bot * wy;
                            let gv = g_top * (1.0 - wy) + g_bot * wy;
                            let bv = b_top * (1.0 - wy) + b_bot * wy;
                            let p = x * 3;
                            rgb[p] = rv;
                            rgb[p + 1] = gv;
                            rgb[p + 2] = bv;
                            let yv =
                                ((66.0 * rv + 129.0 * gv + 25.0 * bv + 128.0) / 256.0) + 16.0;
                            dst[x] = yv.clamp(0.0, 255.0) as u8;
                        }
                    }
                    let dst_uv = &mut uv_chunk[pair * ow..pair * ow + ow];
                    let mut x = 0usize;
                    while x < ow {
                        let x1 = if x + 1 < ow { x + 1 } else { x };
                        let a = x * 3;
                        let b = x1 * 3;
                        let r = top_rgb[a] + top_rgb[b] + bot_rgb[a] + bot_rgb[b];
                        let g = top_rgb[a + 1] + top_rgb[b + 1] + bot_rgb[a + 1] + bot_rgb[b + 1];
                        let bl = top_rgb[a + 2] + top_rgb[b + 2] + bot_rgb[a + 2] + bot_rgb[b + 2];
                        let u = ((-38.0 * r - 74.0 * g + 112.0 * bl + 512.0) / 1024.0) + 128.0;
                        let v = ((112.0 * r - 94.0 * g - 18.0 * bl + 512.0) / 1024.0) + 128.0;
                        let o = (x / 2) * 2;
                        dst_uv[o] = u.clamp(0.0, 255.0) as u8;
                        dst_uv[o + 1] = v.clamp(0.0, 255.0) as u8;
                        x += 2;
                    }
                }
            });
        }
    });
    Ok((out, out_w, out_h))
}

fn downscale_rgba(rgba: &[u8], sw: u32, sh: u32, max_w: u32, max_h: u32) -> (Vec<u8>, u32, u32) {
    // Reuse the pitched BGRA path by swapping channels is not possible; do a
    // simple bilinear RGBA downscale for previews coming from RGBA sources.
    let max_w = max_w.max(2);
    let max_h = max_h.max(2);
    let sw_u = (sw as usize).max(1);
    let sh_u = (sh as usize).max(1);
    if rgba.len() < sw_u * sh_u * 4 {
        return (Vec::new(), 0, 0);
    }
    let (out_w, out_h) = fit_capture_dims(sw, sh, max_w, max_h);
    let ow = out_w as usize;
    let oh = out_h as usize;
    if ow == sw_u && oh == sh_u {
        return (rgba.to_vec(), out_w, out_h);
    }
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        let fy = ((y as f32 + 0.5) * sh as f32 / out_h as f32 - 0.5)
            .clamp(0.0, (sh_u - 1) as f32);
        let sy0 = fy.floor() as usize;
        let sy1 = (sy0 + 1).min(sh_u - 1);
        let wy = fy - sy0 as f32;
        for x in 0..ow {
            let fx = ((x as f32 + 0.5) * sw as f32 / out_w as f32 - 0.5)
                .clamp(0.0, (sw_u - 1) as f32);
            let sx0 = fx.floor() as usize;
            let sx1 = (sx0 + 1).min(sw_u - 1);
            let wx = fx - sx0 as f32;
            let s00 = (sy0 * sw_u + sx0) * 4;
            let s01 = (sy0 * sw_u + sx1) * 4;
            let s10 = (sy1 * sw_u + sx0) * 4;
            let s11 = (sy1 * sw_u + sx1) * 4;
            let d = (y * ow + x) * 4;
            for ch in 0..4 {
                let top = rgba[s00 + ch] as f32 * (1.0 - wx)
                    + rgba[s01 + ch] as f32 * wx;
                let bot = rgba[s10 + ch] as f32 * (1.0 - wx)
                    + rgba[s11 + ch] as f32 * wx;
                out[d + ch] = (top * (1.0 - wy) + bot * wy).clamp(0.0, 255.0) as u8;
            }
        }
    }
    (out, out_w, out_h)
}

/// Maximum size of the local preview frame shown in the voice view.
pub const PREVIEW_MAX_W: u32 = 960;
pub const PREVIEW_MAX_H: u32 = 540;

fn make_captured_from_bgra(
    bgra: &[u8],
    pitch: usize,
    sw: u32,
    sh: u32,
    max_w: u32,
    max_h: u32,
    preview: bool,
) -> Result<CapturedVideo, String> {
    let (out_w, out_h) = fit_capture_dims(sw, sh, max_w, max_h);
    let nv12 = if out_w == sw && out_h == sh {
        bgra_to_nv12(bgra, pitch, sw as usize, sh as usize)?
    } else {
        bgra_to_nv12_scaled_pitch(bgra, pitch, sw, sh, max_w, max_h)?.0
    };
    let preview = if preview {
        let (pv, pw, ph) = bgra_to_rgba_scaled_pitch(
            bgra,
            pitch,
            sw,
            sh,
            PREVIEW_MAX_W.min(out_w.max(2)),
            PREVIEW_MAX_H.min(out_h.max(2)),
        );
        if pv.is_empty() {
            None
        } else {
            Some((Arc::new(pv), pw, ph))
        }
    } else {
        None
    };
    Ok(CapturedVideo {
        nv12,
        width: out_w,
        height: out_h,
        preview,
    })
}

fn make_captured_from_rgba(
    rgba: &[u8],
    w: u32,
    h: u32,
    preview: bool,
) -> Result<CapturedVideo, String> {
    if w < 2 || h < 2 {
        return Err(tr_fmt!("ugyldig video-størrelse: {w}x{h}", "invalid video size: {w}x{h}"));
    }
    let (ew, eh) = (w & !1, h & !1);
    let padded = if ew != w || eh != h {
        let mut p = vec![0u8; ew as usize * eh as usize * 4];
        for y in 0..eh as usize {
            let sy = y.min(h as usize - 1);
            for x in 0..ew as usize {
                let sx = x.min(w as usize - 1);
                let s = (sy * w as usize + sx) * 4;
                if s + 4 <= rgba.len() {
                    let d = (y * ew as usize + x) * 4;
                    p[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
                }
            }
        }
        Some(p)
    } else {
        None
    };
    let src: &[u8] = padded.as_deref().unwrap_or(rgba);
    let nv12 = rgba_to_nv12(src, ew as usize, eh as usize)?;
    let preview = if preview {
        let (pv, pw, ph) =
            downscale_rgba(src, ew, eh, PREVIEW_MAX_W.min(ew), PREVIEW_MAX_H.min(eh));
        if pv.is_empty() {
            None
        } else {
            Some((Arc::new(pv), pw, ph))
        }
    } else {
        None
    };
    Ok(CapturedVideo {
        nv12,
        width: ew,
        height: eh,
        preview,
    })
}

// SAFETY: `hwnd_raw` is checked with IsWindow first; GDI resources are
// released on every path, the old bitmap is restored, and PrintWindow /
// BitBlt write only into the bitmap sized for the window rectangle.
unsafe fn capture_window(
    hwnd_raw: isize,
    max_w: u32,
    max_h: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    let hwnd = HWND(hwnd_raw as *mut c_void);
    if !IsWindow(hwnd).as_bool() {
        return Err(tr!("vinduet findes ikke længere", "the window no longer exists").to_string());
    }
    if IsIconic(hwnd).as_bool() {
        return Err(tr!("vinduet er minimeret", "the window is minimized").to_string());
    }
    let mut rect = RECT::default();
    GetWindowRect(hwnd, &mut rect).map_err(|e| tr_fmt!("GetWindowRect fejlede: {e}", "GetWindowRect failed: {e}"))?;
    let sw = (rect.right - rect.left).max(0) as u32;
    let sh = (rect.bottom - rect.top).max(0) as u32;
    if sw < 16 || sh < 16 {
        return Err(tr!("vinduet er for lille", "the window is too small").to_string());
    }
    let screen_dc = GetDC(HWND(ptr::null_mut()));
    if screen_dc.0.is_null() {
        return Err(tr!("GetDC fejlede", "GetDC failed").to_string());
    }
    let mem_dc = CreateCompatibleDC(screen_dc);
    if mem_dc.0.is_null() {
        ReleaseDC(HWND(ptr::null_mut()), screen_dc);
        return Err(tr!("CreateCompatibleDC fejlede", "CreateCompatibleDC failed").to_string());
    }
    let bitmap = CreateCompatibleBitmap(screen_dc, sw as i32, sh as i32);
    if bitmap.0.is_null() {
        let _ = DeleteDC(mem_dc);
        ReleaseDC(HWND(ptr::null_mut()), screen_dc);
        return Err(tr!("CreateCompatibleBitmap fejlede", "CreateCompatibleBitmap failed").to_string());
    }
    let old = SelectObject(mem_dc, bitmap);
    let rop = windows::Win32::Graphics::Gdi::ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0);
    let non_black = |dib: Result<Vec<u8>, String>| -> Option<Vec<u8>> {
        dib.ok().filter(|d| d.iter().any(|&b| b != 0))
    };
    let mut dib: Option<Vec<u8>> = None;
    if PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() {
        dib = non_black(read_dib(screen_dc, bitmap, sw, sh));
    }
    if dib.is_none() {
        let wdc = GetWindowDC(hwnd);
        if !wdc.0.is_null() {
            if BitBlt(mem_dc, 0, 0, sw as i32, sh as i32, wdc, 0, 0, rop).is_ok() {
                dib = non_black(read_dib(screen_dc, bitmap, sw, sh));
            }
            ReleaseDC(hwnd, wdc);
        }
    }
    if dib.is_none()
        && BitBlt(
            mem_dc,
            0,
            0,
            sw as i32,
            sh as i32,
            screen_dc,
            rect.left,
            rect.top,
            rop,
        )
        .is_ok()
    {
        dib = non_black(read_dib(screen_dc, bitmap, sw, sh));
    }
    let _ = SelectObject(mem_dc, old);
    let _ = DeleteObject(bitmap);
    let _ = DeleteDC(mem_dc);
    ReleaseDC(HWND(ptr::null_mut()), screen_dc);
    let bgra = dib.ok_or_else(|| tr!("kunne ikke fange vinduet", "could not capture the window").to_string())?;
    Ok(bgra_to_rgba_scaled(&bgra, sw, sh, max_w, max_h))
}

/// Fast monitor capture through the DXGI Desktop Duplication API (GPU copy
/// plus one staging readback). Falls back to GDI when duplication is not
/// available (for example on some remote/virtual displays).
pub struct DxgiGrabber {
    _device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging_res: ID3D11Resource,
    desktop_x: i32,
    desktop_y: i32,
    width: u32,
    height: u32,
    last_frame: Option<Arc<Vec<u8>>>,
    last_w: u32,
    last_h: u32,
}

impl DxgiGrabber {
    pub fn new_monitor(hmon: isize) -> Result<Self, String> {
        // SAFETY: DXGI and D3D11 creation use out-pointers to live locals and owned
        // COM interfaces; created objects are stored in the returned grabber or
        // dropped on error.
        unsafe {
            let _ = SetProcessDPIAware();
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| format!("DXGI-factory: {e}"))?;
            let mut chosen: Option<(IDXGIAdapter, IDXGIOutput)> = None;
            let mut first_attached: Option<(IDXGIAdapter, IDXGIOutput)> = None;
            'outer: for i in 0..16u32 {
                let adapter1: IDXGIAdapter1 = match factory.EnumAdapters1(i) {
                    Ok(a) => a,
                    Err(_) => break,
                };
                for j in 0..8u32 {
                    let output: IDXGIOutput = match adapter1.EnumOutputs(j) {
                        Ok(o) => o,
                        Err(_) => break,
                    };
                    let desc = match output.GetDesc() {
                        Ok(d) => d,
                        Err(_) => continue,
                    };
                    if !desc.AttachedToDesktop.as_bool() {
                        continue;
                    }
                    let want = if hmon != 0 {
                        desc.Monitor.0 as isize == hmon
                    } else {
                        let r = desc.DesktopCoordinates;
                        r.left <= 0 && r.top <= 0 && r.right > 0 && r.bottom > 0
                    };
                    if want {
                        let adapter: IDXGIAdapter = adapter1
                            .cast()
                            .map_err(|e| format!("DXGI-adapter: {e}"))?;
                        chosen = Some((adapter, output));
                        break 'outer;
                    }
                    if hmon == 0 && first_attached.is_none() {
                        if let Ok(adapter) = adapter1.cast::<IDXGIAdapter>() {
                            first_attached = Some((adapter, output));
                        }
                    }
                }
            }
            let (adapter, output) = chosen
                .or(first_attached)
                .ok_or_else(|| tr!("fant ingen skærm til DXGI", "found no screen for DXGI").to_string())?;
            let out_desc = output
                .GetDesc()
                .map_err(|e| format!("DXGI-skærminfo: {e}"))?;
            let width = (out_desc.DesktopCoordinates.right - out_desc.DesktopCoordinates.left)
                .max(0) as u32;
            let height = (out_desc.DesktopCoordinates.bottom - out_desc.DesktopCoordinates.top)
                .max(0) as u32;
            if width == 0 || height == 0 {
                return Err(tr!("skærmen har ingen størrelse", "the screen has no size").to_string());
            }
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE(ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[
                    D3D_FEATURE_LEVEL_11_0,
                    D3D_FEATURE_LEVEL_10_1,
                    D3D_FEATURE_LEVEL_10_0,
                ]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
            let device = device.ok_or_else(|| tr!("D3D11 gav ingen enhed", "D3D11 returned no device").to_string())?;
            let context = context.ok_or_else(|| tr!("D3D11 gav ingen context", "D3D11 returned no context").to_string())?;
            let output1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| format!("DXGI-output: {e}"))?;
            let duplication = output1
                .DuplicateOutput(&device)
                .map_err(|e| format!("DuplicateOutput: {e}"))?;
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|e| format!("CreateTexture2D: {e}"))?;
            let staging = staging.ok_or_else(|| tr!("ingen staging-tekstur", "no staging texture").to_string())?;
            let staging_res: ID3D11Resource = staging
                .cast()
                .map_err(|e| format!("staging-resource: {e}"))?;
            Ok(Self {
                _device: device,
                context,
                duplication,
                staging_res,
                desktop_x: out_desc.DesktopCoordinates.left,
                desktop_y: out_desc.DesktopCoordinates.top,
                width,
                height,
                last_frame: None,
                last_w: 0,
                last_h: 0,
            })
        }
    }

    // SAFETY: the duplication object and staging resource are owned COM values;
    // every acquired frame is released with ReleaseFrame before the next call.
    unsafe fn acquire_frame(&mut self) -> Result<bool, String> {
        let attempts = if self.last_w == 0 { 10 } else { 1 };
        for _ in 0..attempts {
            let timeout = if self.last_w == 0 { 50 } else { 0 };
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            match self
                .duplication
                .AcquireNextFrame(timeout, &mut info, &mut resource)
            {
                Ok(()) => {
                    let copied = (|| -> Result<(), String> {
                        let resource =
                            resource.ok_or_else(|| tr!("DXGI gav ingen ressource", "DXGI returned no resource").to_string())?;
                        let tex: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|e| format!("DXGI-tekstur: {e}"))?;
                        let tex_res: ID3D11Resource =
                            tex.cast().map_err(|e| format!("DXGI-resource: {e}"))?;
                        self.context.CopyResource(&self.staging_res, &tex_res);
                        Ok(())
                    })();
                    let _ = self.duplication.ReleaseFrame();
                    copied?;
                    return Ok(true);
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue,
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    return Err(tr!("skærmadgang mistet (DXGI)", "screen access lost (DXGI)").to_string())
                }
                Err(e) => return Err(format!("AcquireNextFrame: {e}")),
            }
        }
        Ok(false)
    }

    // SAFETY: Map returns a pointer to `height` rows of `RowPitch` bytes valid
    // until Unmap; the slice spans exactly that range, `f` finishes before
    // Unmap, and the staging resource is owned by self.
    unsafe fn read_mapped<R, F>(&mut self, f: F) -> Result<R, String>
    where
        F: FnOnce(&[u8], usize) -> R,
    {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        self.context
            .Map(&self.staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| format!("Map: {e}"))?;
        let pitch = mapped.RowPitch as usize;
        let height = self.height as usize;
        let src = std::slice::from_raw_parts(mapped.pData as *const u8, pitch * height);
        let result = f(src, pitch);
        self.context.Unmap(&self.staging_res, 0);
        Ok(result)
    }

    /// Captures one new frame for screen sharing: NV12 for the encoder plus an
    /// optional small RGBA preview for the UI. Returns `Ok(None)` when there is
    /// no new frame yet.
    pub fn capture_video(
        &mut self,
        max_w: u32,
        max_h: u32,
        preview: bool,
    ) -> Result<Option<CapturedVideo>, String> {
        // SAFETY: acquire_frame and read_mapped own the DXGI and mapping calls; the
        // mapped slice is only used inside the read_mapped closure.
        unsafe {
            if !self.acquire_frame()? {
                return Ok(None);
            }
            let width = self.width;
            let height = self.height;
            let result = self.read_mapped(|src, pitch| {
                make_captured_from_bgra(src, pitch, width, height, max_w, max_h, preview)
            })?;
            result.map(|cap| {
                self.last_w = width;
                self.last_h = height;
                Some(cap)
            })
        }
    }

    /// Capture a rectangle inside the monitor (used for window sharing).
    pub fn capture_region_arc(
        &mut self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        max_w: u32,
        max_h: u32,
    ) -> Result<(Arc<Vec<u8>>, u32, u32), String> {
        let x = x.min(self.width.saturating_sub(2));
        let y = y.min(self.height.saturating_sub(2));
        let w = w.min(self.width - x).max(2);
        let h = h.min(self.height - y).max(2);
        // SAFETY: coordinates are clamped to the grabber size before mapping; the
        // mapped slice is only read inside the closure for `h` rows and each copy
        // stays inside `pitch`.
        unsafe {
            if self.acquire_frame()? {
                let full_w = self.width;
                let converted = self.read_mapped(|src, pitch| {
                    let row_bytes = w as usize * 4;
                    if x == 0 && y == 0 && w == full_w && pitch == full_w as usize * 4 {
                        return bgra_to_rgba_scaled(
                            &src[..row_bytes * h as usize],
                            w,
                            h,
                            max_w,
                            max_h,
                        );
                    }
                    let mut tight = vec![0u8; row_bytes * h as usize];
                    let x_off = x as usize * 4;
                    for row in 0..h as usize {
                        let s = (y as usize + row) * pitch + x_off;
                        tight[row * row_bytes..(row + 1) * row_bytes]
                            .copy_from_slice(&src[s..s + row_bytes]);
                    }
                    bgra_to_rgba_scaled(&tight, w, h, max_w, max_h)
                })?;
                let (rgba, out_w, out_h) = converted;
                self.last_frame = Some(Arc::new(rgba));
                self.last_w = out_w;
                self.last_h = out_h;
            }
            let frame = self
                .last_frame
                .as_ref()
                .ok_or_else(|| tr!("kunne ikke hente et skærmbillede (DXGI)", "could not grab a screen picture (DXGI)").to_string())?
                .clone();
            Ok((frame, self.last_w, self.last_h))
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn desktop_origin(&self) -> (i32, i32) {
        (self.desktop_x, self.desktop_y)
    }
}

/// Window grabber: shares the window's rectangle through the fast DXGI
/// monitor capture, with the old GDI window capture as fallback.
pub enum WindowGrabber {
    Dxgi { grabber: DxgiGrabber, hwnd: isize },
    Gdi { hwnd: isize },
}

impl WindowGrabber {
    pub fn new_window(hwnd: isize) -> Result<Self, String> {
        let hwnd_w = HWND(hwnd as *mut c_void);
        // SAFETY: `hwnd` is the window handle to capture; MonitorFromWindow returns
        // a monitor handle (or the default) without dereferencing it.
        let hmon = unsafe { MonitorFromWindow(hwnd_w, MONITOR_DEFAULTTONEAREST) };
        match DxgiGrabber::new_monitor(hmon.0 as isize) {
            Ok(grabber) => Ok(Self::Dxgi { grabber, hwnd }),
            Err(_) => Ok(Self::Gdi { hwnd }),
        }
    }

    pub fn capture_arc(
        &mut self,
        max_w: u32,
        max_h: u32,
    ) -> Result<(Arc<Vec<u8>>, u32, u32), String> {
        match self {
            // SAFETY: `hwnd` belongs to the captured window and is checked with
            // IsWindow; GetWindowRect writes to a local RECT and coordinates are
            // clamped to the monitor region before capture.
            Self::Dxgi { grabber, hwnd } => unsafe {
                let hwnd_w = HWND(*hwnd as *mut c_void);
                if !IsWindow(hwnd_w).as_bool() {
                    return Err(tr!("vinduet findes ikke længere", "the window no longer exists").to_string());
                }
                if IsIconic(hwnd_w).as_bool() {
                    return Err(tr!("vinduet er minimeret", "the window is minimized").to_string());
                }
                let mut rect = RECT::default();
                GetWindowRect(hwnd_w, &mut rect)
                    .map_err(|e| tr_fmt!("GetWindowRect fejlede: {e}", "GetWindowRect failed: {e}"))?;
                let (mx, my) = grabber.desktop_origin();
                let (mw, mh) = grabber.dimensions();
                let left = rect.left.max(mx);
                let top = rect.top.max(my);
                let right = rect.right.min(mx + mw as i32);
                let bottom = rect.bottom.min(my + mh as i32);
                if right - left < 2 || bottom - top < 2 {
                    return Err(tr!("vinduet er uden for skærmen", "the window is outside the screen").to_string());
                }
                grabber.capture_region_arc(
                    (left - mx) as u32,
                    (top - my) as u32,
                    (right - left) as u32,
                    (bottom - top) as u32,
                    max_w,
                    max_h,
                )
            },
            // SAFETY: capture_window validates the HWND and releases its GDI objects;
            // see its SAFETY contract.
            Self::Gdi { hwnd } => unsafe { capture_window(*hwnd, max_w, max_h) }
                .map(|(v, w, h)| (Arc::new(v), w, h)),
        }
    }

    /// Window frames for the encoder. Windows take the RGBA crop path because
    /// they share a rectangle inside the DXGI desktop frame.
    pub fn capture_video(
        &mut self,
        max_w: u32,
        max_h: u32,
        preview: bool,
    ) -> Result<Option<CapturedVideo>, String> {
        let (rgba, w, h) = self.capture_arc(max_w, max_h)?;
        if w == 0 || h == 0 {
            return Ok(None);
        }
        make_captured_from_rgba(rgba.as_slice(), w, h, preview).map(Some)
    }
}

/// Grabber used by continuous screen sharing for both monitors and windows.
pub enum CaptureGrabber {
    Monitor(MonitorGrabber),
    Window(WindowGrabber),
}

impl CaptureGrabber {
    pub fn new_for_target(target: CaptureTarget) -> Result<Self, String> {
        match target {
            CaptureTarget::Monitor(hmon) => {
                MonitorGrabber::new_monitor(hmon).map(Self::Monitor)
            }
            CaptureTarget::Window(hwnd) => WindowGrabber::new_window(hwnd).map(Self::Window),
        }
    }

    /// Captures the next frame ready for encoding (NV12) with an optional small
    /// preview. `Ok(None)` means no new frame was available.
    pub fn capture_video(
        &mut self,
        max_w: u32,
        max_h: u32,
        preview: bool,
    ) -> Result<Option<CapturedVideo>, String> {
        match self {
            Self::Monitor(g) => g.capture_video(max_w, max_h, preview),
            Self::Window(g) => g.capture_video(max_w, max_h, preview),
        }
    }
}

/// Monitor grabber: DXGI Desktop Duplication first, GDI as fallback.
pub enum MonitorGrabber {
    Dxgi(DxgiGrabber),
    Gdi(ScreenGrabber),
}

impl MonitorGrabber {
    pub fn new_monitor(hmon: isize) -> Result<Self, String> {
        match DxgiGrabber::new_monitor(hmon) {
            Ok(g) => Ok(Self::Dxgi(g)),
            Err(_) => ScreenGrabber::new_monitor(hmon).map(Self::Gdi),
        }
    }

    pub fn capture_video(
        &mut self,
        max_w: u32,
        max_h: u32,
        preview: bool,
    ) -> Result<Option<CapturedVideo>, String> {
        match self {
            Self::Dxgi(g) => g.capture_video(max_w, max_h, preview),
            Self::Gdi(g) => g.capture_video(max_w, max_h, preview),
        }
    }
}

/// Persistent screen grabber for continuous capture. Reuses the screen DC,
/// memory DC and DIB section instead of creating them for every frame, and
/// BitBlts straight into a top-down BGRA buffer (no GetDIBits copy).
pub struct ScreenGrabber {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    screen_dc: HDC,
    mem_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    use_captureblt: bool,
}

impl ScreenGrabber {
    pub fn new_monitor(hmon: isize) -> Result<Self, String> {
        Self::new_monitor_with(hmon, true)
    }

    pub fn new_monitor_with(hmon: isize, use_captureblt: bool) -> Result<Self, String> {
        // SAFETY: screen and memory DCs, a DIB section and the selected bitmap are
        // created and checked here; all GDI objects are stored in the grabber and
        // released in Drop.
        unsafe {
            let _ = SetProcessDPIAware();
            let (x, y, sw, sh) = if hmon != 0 {
                let mut mi = MONITORINFOEXW::default();
                mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                if !GetMonitorInfoW(
                    HMONITOR(hmon as *mut c_void),
                    &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO,
                )
                .as_bool()
                {
                    return Err(tr!("kunne ikke læse skærmen", "could not read the screen").to_string());
                }
                let r = mi.monitorInfo.rcMonitor;
                (
                    r.left,
                    r.top,
                    (r.right - r.left).max(0) as u32,
                    (r.bottom - r.top).max(0) as u32,
                )
            } else {
                let sw = GetSystemMetrics(SM_CXSCREEN);
                let sh = GetSystemMetrics(SM_CYSCREEN);
                (0, 0, sw.max(0) as u32, sh.max(0) as u32)
            };
            if sw == 0 || sh == 0 {
                return Err(tr!("kunne ikke læse skærmstørrelse", "could not read the screen size").to_string());
            }
            let screen_dc = GetDC(HWND(ptr::null_mut()));
            if screen_dc.0.is_null() {
                return Err(tr!("GetDC fejlede", "GetDC failed").to_string());
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.0.is_null() {
                ReleaseDC(HWND(ptr::null_mut()), screen_dc);
                return Err(tr!("CreateCompatibleDC fejlede", "CreateCompatibleDC failed").to_string());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: sw as i32,
                    biHeight: -(sh as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = ptr::null_mut();
            let bitmap = match CreateDIBSection(
                screen_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                windows::Win32::Foundation::HANDLE::default(),
                0,
            ) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    ReleaseDC(HWND(ptr::null_mut()), screen_dc);
                    return Err(tr_fmt!("CreateDIBSection fejlede: {e}", "CreateDIBSection failed: {e}"));
                }
            };
            let old_bitmap = SelectObject(mem_dc, bitmap);
            Ok(Self {
                x,
                y,
                width: sw,
                height: sh,
                screen_dc,
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits as *mut u8,
                use_captureblt,
            })
        }
    }

    /// Capture one frame and convert BGRA -> RGBA, scaled to fit max_w x max_h.
    pub fn capture_rgba(&mut self, max_w: u32, max_h: u32) -> Result<(Vec<u8>, u32, u32), String> {
        // SAFETY: the DCs and DIB section were created together in
        // new_monitor_with and live as long as self; BitBlt writes the monitored
        // rectangle into the DIB and the slice reads width*height*4 bytes.
        unsafe {
            let base_rop = if self.use_captureblt {
                SRCCOPY.0 | CAPTUREBLT.0
            } else {
                SRCCOPY.0
            };
            let rop = windows::Win32::Graphics::Gdi::ROP_CODE(base_rop);
            let blt = BitBlt(
                self.mem_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.screen_dc,
                self.x,
                self.y,
                rop,
            );
            if blt.is_err() {
                return Err(tr_fmt!("BitBlt fejlede: {:?}", "BitBlt failed: {:?}", blt.err()));
            }
            let len = self.width as usize * self.height as usize * 4;
            let bgra = std::slice::from_raw_parts(self.bits, len);
            Ok(bgra_to_rgba_scaled(bgra, self.width, self.height, max_w, max_h))
        }
    }

    /// Captures one frame for the encoder directly from the DIB bits.
    pub fn capture_video(
        &mut self,
        max_w: u32,
        max_h: u32,
        preview: bool,
    ) -> Result<Option<CapturedVideo>, String> {
        // SAFETY: same GDI buffer contract as capture_rgba; the DIB bits stay valid
        // for the whole conversion and are read once per frame.
        unsafe {
            let base_rop = if self.use_captureblt {
                SRCCOPY.0 | CAPTUREBLT.0
            } else {
                SRCCOPY.0
            };
            let rop = windows::Win32::Graphics::Gdi::ROP_CODE(base_rop);
            let blt = BitBlt(
                self.mem_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.screen_dc,
                self.x,
                self.y,
                rop,
            );
            if blt.is_err() {
                return Err(tr_fmt!("BitBlt fejlede: {:?}", "BitBlt failed: {:?}", blt.err()));
            }
            let len = self.width as usize * self.height as usize * 4;
            let bgra = std::slice::from_raw_parts(self.bits, len);
            make_captured_from_bgra(
                bgra,
                self.width as usize * 4,
                self.width,
                self.height,
                max_w,
                max_h,
                preview,
            )
            .map(Some)
        }
    }
}

impl Drop for ScreenGrabber {
    fn drop(&mut self) {
        // SAFETY: restores the original bitmap and releases exactly the GDI
        // objects created in new_monitor_with, in reverse order.
        unsafe {
            let _ = SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.mem_dc);
            ReleaseDC(HWND(ptr::null_mut()), self.screen_dc);
        }
    }
}

/// Capture the chosen monitor or window as RGBA, scaled down to fit max_w x max_h.
pub fn capture_target_rgba(
    target: CaptureTarget,
    max_w: u32,
    max_h: u32,
) -> Result<(Vec<u8>, u32, u32), String> {
    // SAFETY: target handles come from list_capture_targets; ScreenGrabber and
    // capture_window own and release all their GDI resources.
    unsafe {
        let _ = SetProcessDPIAware();
        match target {
            // Preview thumbnails need the desktop image immediately. DXGI
            // Desktop Duplication returns a black first frame, so use GDI here;
            // continuous screen sharing still uses DXGI via CaptureGrabber.
            CaptureTarget::Monitor(hmon) => {
                let mut grabber = ScreenGrabber::new_monitor(hmon)?;
                grabber.capture_rgba(max_w, max_h)
            }
            CaptureTarget::Window(hwnd) => capture_window(hwnd, max_w, max_h),
        }
    }
}

// ---------------------------------------------------------------------------
// Camera capture (Media Foundation Source Reader)
// ---------------------------------------------------------------------------

pub struct CameraCapture {
    reader: IMFSourceReader,
    width: u32,
    height: u32,
    nv12: bool,
    _source: IMFMediaSource,
}

/// List friendly names of all connected video capture devices.
pub fn list_cameras() -> Vec<String> {
    init_mf();
    // SAFETY: Media Foundation is initialized by init_mf; MFEnumDeviceSources
    // allocates the activation array with CoTaskMemAlloc, which is read for
    // `count` entries and freed with CoTaskMemFree, and name buffers are sized
    // from the reported length.
    unsafe {
        let _ = CoInitializeEx(None::<*const c_void>, COINIT_MULTITHREADED);
        let mut attrs: Option<IMFAttributes> = None;
        if MFCreateAttributes(&mut attrs, 2).is_err() {
            return Vec::new();
        }
        let Some(attrs) = attrs else {
            return Vec::new();
        };
        if attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .is_err()
        {
            return Vec::new();
        }
        let mut devices: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count: u32 = 0;
        if MFEnumDeviceSources(&attrs, &mut devices, &mut count).is_err() {
            return Vec::new();
        }
        let mut names = Vec::new();
        if !devices.is_null() && count > 0 {
            let list = std::slice::from_raw_parts(devices, count as usize);
            for (i, act) in list.iter().enumerate() {
                let name = act
                    .as_ref()
                    .and_then(|a| {
                        let len = a
                            .GetStringLength(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                            .ok()? as usize;
                        let mut buf = vec![0u16; len + 1];
                        let mut out_len = 0u32;
                        a.GetString(
                            &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                            &mut buf,
                            Some(&mut out_len),
                        )
                        .ok()?;
                        let n = (out_len as usize).min(buf.len());
                        Some(String::from_utf16_lossy(&buf[..n]))
                    })
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| tr_fmt!("Kamera {}", "Camera {}", i + 1));
                names.push(name);
            }
        }
        if !devices.is_null() {
            CoTaskMemFree(Some(devices as *const c_void));
        }
        names
    }
}

impl CameraCapture {
    /// Opens video capture device `device_index` (falls back to the first).
    pub fn new_with_index(
        device_index: usize,
        pref_w: u32,
        pref_h: u32,
        fps: u32,
    ) -> Result<Self, String> {
        init_mf();
        // SAFETY: Media Foundation is initialized by init_mf; device enumeration
        // and source-reader creation return owned COM interfaces, the activation
        // array is freed with CoTaskMemFree, and the reader stays in CameraCapture
        // together with its source.
        unsafe {
            let _ = CoInitializeEx(None::<*const c_void>, COINIT_MULTITHREADED);
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2).map_err(|e| format!("MFCreateAttributes: {e}"))?;
            let attrs = attrs.ok_or(tr!("MFCreateAttributes gav null", "MFCreateAttributes returned null"))?;
            attrs
                .SetGUID(
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
                )
                .map_err(|e| format!("device-attr: {e}"))?;
            let mut devices: *mut Option<IMFActivate> = ptr::null_mut();
            let mut count: u32 = 0;
            MFEnumDeviceSources(&attrs, &mut devices, &mut count)
                .map_err(|e| format!("MFEnumDeviceSources: {e}"))?;
            if count == 0 || devices.is_null() {
                if !devices.is_null() {
                    CoTaskMemFree(Some(devices as *const c_void));
                }
                return Err(tr!("ingen kamera fundet", "no camera found").to_string());
            }
            let activate = {
                let list = std::slice::from_raw_parts(devices, count as usize);
                list.get(device_index)
                    .and_then(|d| d.clone())
                    .or_else(|| list.first().and_then(|d| d.clone()))
            };
            CoTaskMemFree(Some(devices as *const c_void));
            let Some(activate) = activate else {
                return Err(tr!("kamera kunne ikke åbnes", "could not open the camera").to_string());
            };
            let source: IMFMediaSource = activate
                .ActivateObject()
                .map_err(|e| tr_fmt!("aktiver kamera: {e}", "activate camera: {e}"))?;

            let mut r_attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut r_attrs, 2)
                .map_err(|e| format!("MFCreateAttributes: {e}"))?;
            let r_attrs = r_attrs.ok_or(tr!("MFCreateAttributes gav null", "MFCreateAttributes returned null"))?;
            let _ = r_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            let reader = MFCreateSourceReaderFromMediaSource(&source, &r_attrs)
                .map_err(|e| format!("MFCreateSourceReaderFromMediaSource: {e}"))?;
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            reader
                .SetStreamSelection(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, true)
                .map_err(|e| format!("SetStreamSelection: {e}"))?;

            let mut last_err = String::new();
            let mut chosen: Option<bool> = None;
            for (nv12, want_size) in [
                (true, true),
                (true, false),
                (false, true),
                (false, false),
            ] {
                let Ok(mt) = MFCreateMediaType() else {
                    continue;
                };
                let subtype = if nv12 {
                    MFVideoFormat_NV12
                } else {
                    MFVideoFormat_RGB32
                };
                if mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_err()
                    || mt.SetGUID(&MF_MT_SUBTYPE, &subtype).is_err()
                {
                    continue;
                }
                if want_size {
                    let _ = mt.SetUINT64(
                        &MF_MT_FRAME_SIZE,
                        pack_u64(pref_w.max(16) & !1, pref_h.max(16) & !1),
                    );
                    let _ = mt.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps.max(1), 1));
                }
                match reader.SetCurrentMediaType(
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                    None,
                    &mt,
                ) {
                    Ok(()) => {
                        chosen = Some(nv12);
                        break;
                    }
                    Err(e) => last_err = format!("{e}"),
                }
            }
            let Some(nv12) = chosen else {
                return Err(tr_fmt!("kunne ikke vælge kamerastream: {last_err}", "could not select camera stream: {last_err}"));
            };
            let current = reader
                .GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)
                .map_err(|e| format!("GetCurrentMediaType: {e}"))?;
            let size = current
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
            let width = (size >> 32) as u32;
            let height = (size & 0xFFFF_FFFF) as u32;
            if width < 16 || height < 16 {
                return Err(tr_fmt!("ugyldig kamerastørrelse {width}x{height}", "invalid camera size {width}x{height}"));
            }
            if width % 2 == 1 || height % 2 == 1 {
                return Err(tr_fmt!(
                    "kameraets størrelse {width}x{height} kan ikke kodes som H.264", "the camera size {width}x{height} cannot be encoded as H.264"
                ));
            }
            Ok(CameraCapture {
                reader,
                width,
                height,
                nv12,
                _source: source,
            })
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Reads the next camera frame as RGBA (blocks until a frame is ready).
    pub fn read_frame(&mut self) -> Result<Option<(Vec<u8>, u32, u32)>, String> {
        // SAFETY: the source reader is owned by self; each sample buffer is locked,
        // null or empty buffers are skipped after unlocking, non-empty data is
        // read for exactly `len` bytes and unlocked before returning, and the
        // conversion functions validate their buffer sizes.
        unsafe {
            for _ in 0..4 {
                let mut flags: u32 = 0;
                let mut ts: i64 = 0;
                let mut sample: Option<IMFSample> = None;
                self.reader
                    .ReadSample(
                        MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("ReadSample: {e}"))?;
                if flags & (MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                    continue;
                }
                if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                    return Ok(None);
                }
                let Some(sample) = sample else {
                    continue;
                };
                let buffer = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
                let mut ptr: *mut u8 = ptr::null_mut();
                let mut len: u32 = 0;
                buffer
                    .Lock(&mut ptr, None, Some(&mut len))
                    .map_err(|e| format!("Lock: {e}"))?;
                if ptr.is_null() || len == 0 {
                    let _ = buffer.Unlock();
                    continue;
                }
                let data = std::slice::from_raw_parts(ptr, len as usize);
                let w = self.width as usize;
                let h = self.height as usize;
                let converted = if self.nv12 {
                    nv12_to_rgba(data, w, h)
                } else {
                    rgb32_to_rgba(data, w, h)
                };
                let _ = buffer.Unlock();
                let rgba = converted?;
                return Ok(Some((rgba, self.width, self.height)));
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_frame(w: usize, h: usize) -> Vec<u8> {
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let o = (y * w + x) * 4;
                if x < w / 2 {
                    rgba[o] = 220;
                    rgba[o + 1] = 30;
                    rgba[o + 2] = 30;
                } else {
                    rgba[o] = 30;
                    rgba[o + 1] = 30;
                    rgba[o + 2] = 220;
                }
                rgba[o + 3] = 255;
            }
        }
        rgba
    }

    #[test]
    fn h264_software_roundtrip() {
        let (w, h) = (320u32, 240u32);
        let mut enc = H264Encoder::new_with_hardware_gpu(w, h, 15, 500_000, false, None)
            .expect("software encoder");
        assert!(
            enc.backend.contains("software"),
            "expected software backend, got {}",
            enc.backend
        );
        let frame = test_frame(w as usize, h as usize);
        let mut aus = Vec::new();
        for i in 0..10 {
            let out = enc
                .encode(&frame, w, h, i == 0)
                .expect("encode frame");
            aus.extend(out);
        }
        assert!(!aus.is_empty(), "ingen kodede access units");
        let mut dec = H264Decoder::new_with_codec(VideoCodec::H264, false, None).expect("software decoder");
        let mut frames = Vec::new();
        for (i, au) in aus.iter().enumerate() {
            let decoded = dec
                .decode(&au.data, (i as u64) * 6000)
                .expect("decode");
            frames.extend(decoded);
        }
        assert!(!frames.is_empty(), "software decoder gav ingen frames");
    }

    #[test]
    fn h264_encoder_changes_bitrate_while_running() {
        let (w, h) = (320u32, 240u32);
        let mut enc =
            H264Encoder::new_with_hardware_gpu(w, h, 15, 500_000, false, None).expect("software encoder");
        assert_eq!(enc.bitrate_bps(), 500_000);
        let frame = test_frame(w as usize, h as usize);
        let mut aus = enc.encode(&frame, w, h, true).expect("encode frame");
        assert!(
            enc.set_bitrate(1_200_000),
            "software encoderen skal acceptere en ny bitrate"
        );
        assert_eq!(enc.bitrate_bps(), 1_200_000);
        // Encoding must keep working after the change.
        for _ in 0..5 {
            let out = enc
                .encode(&frame, w, h, true)
                .expect("encode after bitrate change");
            aus.extend(out);
        }
        assert!(aus.iter().any(|au| au.keyframe));
    }

    #[test]
    fn h264_roundtrip_colors() {
        let (w, h) = (320u32, 240u32);
        let mut enc = H264Encoder::new_with_hardware_gpu(w, h, 15, 500_000, true, None).expect("encoder");
        println!("encoder backend: {}", enc.backend);
        let frame = test_frame(w as usize, h as usize);
        let mut aus = Vec::new();
        for i in 0..30 {
            let out = enc
                .encode(&frame, w, h, i == 0)
                .expect("encode frame");
            aus.extend(out);
        }
        assert!(!aus.is_empty(), "ingen kodede access units");
        assert!(aus[0].keyframe, "første AU skal være keyframe");
        let mut dec = H264Decoder::new_with_codec(VideoCodec::H264, true, None).expect("decoder");
        let mut frames = Vec::new();
        for (i, au) in aus.iter().enumerate() {
            let decoded = dec.decode(&au.data, (i as u64) * 6000).expect("decode");
            frames.extend(decoded);
        }
        println!(
            "decoder backend: {} frames={} aus={}",
            dec.backend,
            frames.len(),
            aus.len()
        );
        assert!(!frames.is_empty(), "ingen afkodede frames");
        let last = frames.last().unwrap();
        assert_eq!((last.width, last.height), (w, h));
        let px = |x: usize, y: usize| -> [u8; 4] {
            let o = (y * w as usize + x) * 4;
            [
                last.rgba[o],
                last.rgba[o + 1],
                last.rgba[o + 2],
                last.rgba[o + 3],
            ]
        };
        let left = px(40, 120);
        let right = px(280, 120);
        println!("left={left:?} right={right:?}");
        assert!(
            left[0] > 140 && left[2] < 110,
            "venstre side skal være rød: {left:?}"
        );
        assert!(
            right[2] > 140 && right[0] < 110,
            "højre side skal være blå: {right:?}"
        );
    }

    #[test]
    fn h264_selected_gpu_roundtrip() {
        init_mf();
        let gpus = crate::gpu::list_gpus();
        if gpus.is_empty() {
            println!("ingen grafikchips at teste");
            return;
        }
        let (w, h) = (320u32, 240u32);
        let frame = test_frame(w as usize, h as usize);
        let in_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        for gpu in gpus.iter().take(2) {
            // SAFETY: Media Foundation is initialized by init_mf above and the type
            // descriptors are locals that outlive the enumeration call.
            let has_hw_encoder = unsafe {
                !enum_mfts(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    true,
                    Some(in_info),
                    Some(out_info),
                    crate::gpu::resolve_luid(&gpu.name),
                )
                .is_empty()
            };
            let mut enc = H264Encoder::new_with_hardware_gpu(
                w,
                h,
                15,
                500_000,
                true,
                Some(&gpu.name),
            )
            .unwrap_or_else(|e| panic!("encoder til {}: {e}", gpu.name));
            assert!(
                !has_hw_encoder || enc.backend.contains("hardware"),
                "valgt gpu {} faldt tilbage til {}",
                gpu.name,
                enc.backend
            );
            let mut aus = Vec::new();
            for i in 0..10 {
                let out = enc
                    .encode(&frame, w, h, i == 0)
                    .unwrap_or_else(|e| panic!("encode på {}: {e}", gpu.name));
                aus.extend(out);
            }
            println!("valgt gpu: {} -> encoder {}", gpu.name, enc.backend);
            assert!(!aus.is_empty(), "ingen kodede access units for {}", gpu.name);
            let mut dec = H264Decoder::new_with_codec(VideoCodec::H264, true, Some(&gpu.name))
                .unwrap_or_else(|e| panic!("decoder til {}: {e}", gpu.name));
            let mut frames = Vec::new();
            for (i, au) in aus.iter().enumerate() {
                let decoded = dec
                    .decode(&au.data, (i as u64) * 6000)
                    .unwrap_or_else(|e| panic!("decode på {}: {e}", gpu.name));
                frames.extend(decoded);
            }
            assert!(!frames.is_empty(), "ingen afkodede frames for {}", gpu.name);
            println!("valgt gpu: {} -> decoder {}", gpu.name, dec.backend);
        }
    }

    #[test]
    fn av1_rtp_obu_roundtrip() {
        let seq = [0x0a, 0x05, 1, 2, 3, 4, 5];
        let frame = [0x32, 0x03, 9, 8, 7];
        let mut data = Vec::new();
        data.extend_from_slice(&seq);
        data.extend_from_slice(&frame);
        let obus = av1_parse_obus(&data);
        assert_eq!(obus.len(), 2);
        assert_eq!(av1_obu_type(obus[0]), 1);
        assert_eq!(av1_obu_type(obus[1]), 6);
        for obu in obus {
            let el = av1_obu_to_rtp_element(obu).expect("rtp element");
            assert_eq!(el[0] & 0x02, 0, "size-bit skal være ryddet");
            let back = av1_rtp_element_to_obu(&el).expect("obu");
            assert_eq!(back, obu);
        }
    }

    #[test]
    fn av1_roundtrip_if_available() {
        init_mf();
        let (w, h) = (320u32, 240u32);
        let mut enc = match H264Encoder::new_with_codec(
            VideoCodec::Av1,
            w,
            h,
            15,
            500_000,
            true,
            None,
        ) {
            Ok(e) => e,
            Err(e) => {
                println!("AV1-encoder ikke tilgængelig: {e}");
                return;
            }
        };
        println!("av1 encoder backend: {}", enc.backend);
        let frame = test_frame(w as usize, h as usize);
        let mut aus = Vec::new();
        for i in 0..20 {
            aus.extend(enc.encode(&frame, w, h, i == 0).expect("av1 encode"));
        }
        assert!(!aus.is_empty(), "ingen AV1 access units");
        for (i, au) in aus.iter().enumerate() {
            if i < 3 {
                println!(
                    "av1 au {i}: key={} len={} obus={}",
                    au.keyframe,
                    au.data.len(),
                    av1_parse_obus(&au.data).len()
                );
            }
        }
        assert!(aus.iter().any(|a| a.keyframe), "ingen AV1 keyframe");
        let mut dec = match H264Decoder::new_with_codec(VideoCodec::Av1, true, None) {
            Ok(d) => d,
            Err(e) => {
                println!("AV1-decoder ikke tilgængelig: {e}");
                return;
            }
        };
        let mut frames = Vec::new();
        for (i, au) in aus.iter().enumerate() {
            let decoded = dec.decode(&au.data, (i as u64) * 6000).expect("av1 decode");
            frames.extend(decoded);
        }
        println!(
            "av1 decoder backend: {} frames={} aus={}",
            dec.backend,
            frames.len(),
            aus.len()
        );
        assert!(!frames.is_empty(), "AV1-decoder gav ingen frames");
        let last = frames.last().unwrap();
        assert_eq!((last.width, last.height), (w, h));
        let px = |x: usize, y: usize| -> [u8; 4] {
            let o = (y * w as usize + x) * 4;
            [
                last.rgba[o],
                last.rgba[o + 1],
                last.rgba[o + 2],
                last.rgba[o + 3],
            ]
        };
        let left = px(40, 120);
        let right = px(280, 120);
        println!("av1 left={left:?} right={right:?}");
        assert!(
            left[0] > 140 && left[2] < 110,
            "venstre side skal være rød: {left:?}"
        );
        assert!(
            right[2] > 140 && right[0] < 110,
            "højre side skal være blå: {right:?}"
        );
    }

    #[test]
    fn bgra_to_nv12_and_preview() {
        let (w, h) = (64usize, 48usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let o = (y * w + x) * 4;
                let (r, g, b) = if x < w / 2 {
                    (220, 30, 30)
                } else {
                    (30, 30, 220)
                };
                bgra[o] = b;
                bgra[o + 1] = g;
                bgra[o + 2] = r;
                bgra[o + 3] = 255;
            }
        }
        let direct = bgra_to_nv12(&bgra, w * 4, w, h).expect("bgra_to_nv12");
        let mut rgba = vec![0u8; w * h * 4];
        for p in 0..w * h {
            rgba[p * 4] = bgra[p * 4 + 2];
            rgba[p * 4 + 1] = bgra[p * 4 + 1];
            rgba[p * 4 + 2] = bgra[p * 4];
            rgba[p * 4 + 3] = 255;
        }
        let reference = rgba_to_nv12(&rgba, w, h).expect("rgba_to_nv12");
        let max_diff = direct
            .iter()
            .zip(&reference)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 4, "NV12 afviger fra RGBA-vejen: {max_diff}");
        let cap = make_captured_from_bgra(&bgra, w * 4, w as u32, h as u32, 64, 48, true)
            .expect("captured");
        assert_eq!((cap.width, cap.height), (64, 48));
        assert_eq!(cap.nv12.len(), w * h * 3 / 2);
        let (pv, pw, ph) = cap.preview.expect("preview");
        assert_eq!(pv.len(), pw as usize * ph as usize * 4);
        assert!(pw <= PREVIEW_MAX_W && ph <= PREVIEW_MAX_H);
        let scaled = make_captured_from_bgra(&bgra, w * 4, w as u32, h as u32, 32, 24, true)
            .expect("scaled captured");
        assert_eq!((scaled.width, scaled.height), (32, 24));
        assert_eq!(scaled.nv12.len(), 32 * 24 * 3 / 2);
        let (ref_rgba, rw, rh) =
            bgra_to_rgba_scaled_pitch(&bgra, w * 4, w as u32, h as u32, 32, 24);
        let reference =
            rgba_to_nv12(&ref_rgba, rw as usize, rh as usize).expect("reference NV12");
        let max_diff = scaled
            .nv12
            .iter()
            .zip(&reference)
            .map(|(a, b)| (*a as i32 - *b as i32).abs())
            .max()
            .unwrap_or(0);
        assert!(
            max_diff <= 6,
            "skaleret NV12 afviger fra referencen: {max_diff}"
        );
    }

    #[test]
    fn capture_video_gives_nv12_and_preview() {
        let mut grabber = match CaptureGrabber::new_for_target(CaptureTarget::default()) {
            Ok(g) => g,
            Err(e) => {
                println!("skærmoptagelse ikke tilgængelig: {e}");
                return;
            }
        };
        let (max_w, max_h) = (640u32, 360u32);
        let mut got = None;
        for _ in 0..10 {
            match grabber.capture_video(max_w, max_h, true) {
                Ok(Some(c)) => {
                    got = Some(c);
                    break;
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(30)),
                Err(e) => {
                    println!("skærmoptagelse fejlede (ok i headless): {e}");
                    return;
                }
            }
        }
        let cap = got.expect("ingen skærmbillede inden for tidsgrænsen");
        assert!(cap.width <= max_w && cap.height <= max_h);
        assert_eq!((cap.width % 2, cap.height % 2), (0, 0));
        assert_eq!(
            cap.nv12.len(),
            cap.width as usize * cap.height as usize * 3 / 2
        );
        let (pv, pw, ph) = cap.preview.expect("preview");
        assert_eq!(pv.len(), pw as usize * ph as usize * 4);
    }

    #[test]
    fn camera_capture_does_not_panic() {
        match CameraCapture::new_with_index(0, 640, 360, 30) {
            Ok(mut cam) => {
                let (w, h) = cam.dimensions();
                println!("kamera: {w}x{h}");
                match cam.read_frame() {
                    Ok(Some((rgba, w, h))) => {
                        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
                    }
                    Ok(None) => println!("kamera gav ingen ramme"),
                    Err(e) => println!("kamera-læsefejl: {e}"),
                }
            }
            Err(e) => println!("kamera ikke tilgængeligt: {e}"),
        }
    }

    #[test]
    fn screen_capture_does_not_panic() {
        match capture_target_rgba(CaptureTarget::default(), 960, 540) {
            Ok((rgba, w, h)) => {
                println!("capture ok: {w}x{h} bytes={}", rgba.len());
                assert!(w > 0 && h > 0 && w <= 960 && h <= 540);
                assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
                assert!(rgba.iter().any(|&b| b != 0), "billedet er helt sort");
            }
            Err(e) => println!("capture fejlede (ok i headless): {e}"),
        }
    }
}





