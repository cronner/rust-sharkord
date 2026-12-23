//! Colour emoji rendering through Windows Direct2D and DirectWrite.
//!
//! egui's font stack can only draw monochrome glyph outlines, so the built-in
//! emoji font looks like plain white symbols. The web client draws the colour
//! emoji of Windows (Segoe UI Emoji). This module rasterises the same glyphs
//! with DirectWrite's colour font support into small RGBA textures for the
//! native emoji picker.

/// Rendered edge length of one emoji texture in pixels.
pub const TEXTURE_SIZE: u32 = 40;

/// Render one emoji glyph to premultiplied RGBA pixels (`size` x `size`).
/// Returns `None` when colour rendering is not available or the glyph is empty.
#[cfg(target_os = "windows")]
pub fn render_rgba(glyph: &str, size: u32) -> Option<Vec<u8>> {
    win::render(glyph, size)
}

/// Render one emoji glyph to premultiplied RGBA pixels (`size` x `size`).
/// Returns `None` on platforms without Direct2D.
#[cfg(not(target_os = "windows"))]
pub fn render_rgba(_glyph: &str, _size: u32) -> Option<Vec<u8>> {
    None
}

#[cfg(target_os = "windows")]
mod win {
    use std::cell::RefCell;

    use windows::core::PCWSTR;
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Factory, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
        D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
        D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
        D2D1_RENDER_TARGET_USAGE_NONE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
        DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
        WICBitmapCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };

    struct Renderer {
        d2d: ID2D1Factory,
        dwrite: IDWriteFactory,
        wic: IWICImagingFactory,
    }

    thread_local! {
        static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
    }

    fn with_renderer<T>(f: impl FnOnce(&Renderer) -> Option<T>) -> Option<T> {
        RENDERER.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                // SAFETY: CoInitializeEx takes no pointers here; an already initialized
                // apartment is harmless for this renderer.
                let _ = unsafe { CoInitializeEx(None::<*const core::ffi::c_void>, COINIT_MULTITHREADED) };
                // SAFETY: D2D1CreateFactory gets a null options pointer and returns an
                // owned COM interface used only on this thread (SINGLE_THREADED).
                let d2d: ID2D1Factory = unsafe {
                    D2D1CreateFactory(
                        D2D1_FACTORY_TYPE_SINGLE_THREADED,
                        None::<*const D2D1_FACTORY_OPTIONS>,
                    )
                }
                .ok()?;
                let dwrite: IDWriteFactory =
                    // SAFETY: Create DWrite factory with no pointers; the result is an owned
                    // COM interface.
                    unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.ok()?;
                // SAFETY: in-process WIC factory creation with no outer interface; the
                // result is an owned COM interface kept in the thread-local renderer.
                let wic: IWICImagingFactory = unsafe {
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                }
                .ok()?;
                *slot = Some(Renderer { d2d, dwrite, wic });
            }
            f(slot.as_ref()?)
        })
    }

    pub fn render(glyph: &str, size: u32) -> Option<Vec<u8>> {
        if glyph.is_empty() || size == 0 || size > 256 {
            return None;
        }
        // SAFETY: `render_inner` only uses the thread-local single-threaded
        // renderer and returns owned pixel data; no pointer outlives the call.
        with_renderer(|r| unsafe { render_inner(r, glyph, size) })
    }

    // SAFETY: `r` must come from this thread's RENDERER cell and must not be
    // borrowed again while it is used.
    unsafe fn render_inner(r: &Renderer, glyph: &str, size: u32) -> Option<Vec<u8>> {
        let format_guid = GUID_WICPixelFormat32bppPBGRA;
        let bitmap = r
            .wic
            .CreateBitmap(size, size, &format_guid, WICBitmapCacheOnLoad)
            .ok()?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let target = r.d2d.CreateWicBitmapRenderTarget(&bitmap, &props).ok()?;

        let family: Vec<u16> = "Segoe UI Emoji"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let locale: Vec<u16> = "en-US".encode_utf16().chain(std::iter::once(0)).collect();
        // The glyph fills most of the em square; a small margin keeps it inside
        // the square canvas.
        let font_size = size as f32 * 0.84;
        let text_format = r
            .dwrite
            .CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                PCWSTR(locale.as_ptr()),
            )
            .ok()?;
        text_format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER).ok()?;
        text_format
            .SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)
            .ok()?;
        text_format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok()?;

        // Light fallback colour: monochrome outline glyphs must stay visible
        // on the dark picker card.
        let fallback = D2D1_COLOR_F {
            r: 0.95,
            g: 0.95,
            b: 0.96,
            a: 1.0,
        };
        let brush = target.CreateSolidColorBrush(&fallback, None).ok()?;
        let brush_ref: &windows::Win32::Graphics::Direct2D::ID2D1Brush = &brush;

        let text: Vec<u16> = glyph.encode_utf16().collect();
        let rect = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: size as f32,
            bottom: size as f32,
        };
        let clear = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        };
        target.BeginDraw();
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        target.Clear(Some(&clear as *const D2D1_COLOR_F));
        target.DrawText(
            &text,
            &text_format,
            &rect,
            brush_ref,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            DWRITE_MEASURING_MODE_NATURAL,
        );
        target.EndDraw(None, None).ok()?;

        let stride = size * 4;
        let mut pixels = vec![0u8; (size * size * 4) as usize];
        bitmap
            .CopyPixels(std::ptr::null(), stride, &mut pixels)
            .ok()?;
        // WIC gives premultiplied BGRA; egui wants premultiplied RGBA.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(pixels)
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    #[test]
    fn renders_colour_emoji() {
        let size = super::TEXTURE_SIZE;
        let pixels = super::render_rgba("😀", size).expect("Direct2D emoji render");
        assert_eq!(pixels.len(), (size * size * 4) as usize);
        let mut covered = 0usize;
        let mut coloured = 0usize;
        for p in pixels.as_chunks::<4>().0 {
            if p[3] > 0 {
                covered += 1;
                let max = p[0].max(p[1]).max(p[2]);
                let min = p[0].min(p[1]).min(p[2]);
                if max - min > 30 {
                    coloured += 1;
                }
            }
        }
        assert!(covered > 120, "emoji should cover pixels, got {covered}");
        assert!(coloured > 80, "emoji should have colour, got {coloured}");
        // Common text-presentation, VS16 and ZWJ glyphs must also produce
        // pixels (they may fall back to a light monochrome outline).
        for glyph in ["❤️", "✈️", "🏳️", "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}", "1\u{fe0f}\u{20e3}", "\u{1f44d}", "\u{1f1e9}\u{1f1f0}"] {
            let pixels = super::render_rgba(glyph, size)
                .unwrap_or_else(|| panic!("render {glyph:?}"));
            let covered = pixels.as_chunks::<4>().0.iter().filter(|px| px[3] > 0).count();
            assert!(covered > 40, "{glyph:?} should cover pixels, got {covered}");
        }
        if let Ok(path) = std::env::var("SHARKORD_EMOJI_TEST_PNG") {
            let mut rgba = pixels.clone();
            for p in rgba.as_chunks_mut::<4>().0 {
                // Un-premultiply for the PNG preview only.
                if let Some(a) = std::num::NonZeroU32::new(p[3] as u32) {
                    let a = a.get();
                    for c in &mut p[..3] {
                        *c = (((*c as u32) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            let _ = image::save_buffer(
                path,
                &rgba,
                size,
                size,
                image::ColorType::Rgba8,
            );
        }
    }
}
