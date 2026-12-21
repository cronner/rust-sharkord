#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod lang;
mod admin;
mod app;
mod branding;
mod color_emoji;
mod config;
mod disk_cache;
mod audio_engine;
mod emojis;
mod emojis_data;
mod file_dialog;
mod gpu;
mod icons;
mod images;
mod media;
mod plugins;
mod screen_audio;
mod tray;
mod video_codec;
mod voice_engine;
mod voice_selftest;
mod user_settings;
mod ui_sounds;
mod update;
mod widgets;
mod worker;

fn main() -> eframe::Result<()> {
    // Installer/uninstall helper: ask a running instance to quit cleanly.
    if std::env::args().nth(1).as_deref() == Some("--quit") {
        tray::quit_existing_instance(5000);
        return Ok(());
    }
    // Diagnostic: decode a local video file headlessly and print details.
    // sharkord-app.exe --decode-test <path>
    if std::env::args().nth(1).as_deref() == Some("--decode-test") {
        if let Some(path) = std::env::args().nth(2) {
            match media::decode_test(std::path::Path::new(&path)) {
                Ok(report) => println!("{report}"),
                Err(e) => {
                    eprintln!("decode-test failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        return Ok(());
    }
    // Diagnostic: end-to-end voice test against a real server.
    // sharkord-app.exe --voice-test <base_url>
    if std::env::args().nth(1).as_deref() == Some("--voice-test") {
        let base = std::env::args()
            .nth(2)
            .unwrap_or_else(|| "http://127.0.0.1:4992".to_string());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        match rt.block_on(voice_selftest::run(&base)) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("voice-test failed: {e}");
                std::process::exit(1);
            }
        }
    }
    // Keep one instance per Windows session; a second launch shows the
    // already running window (also when it is hidden in the system tray).
    if !tray::claim_single_instance() {
        tray::wake_existing_instance();
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("Sharkord")
            .with_visible(!tray::start_hidden_requested())
            .with_icon(std::sync::Arc::new(branding::app_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "Sharkord",
        options,
        Box::new(|cc| Ok(Box::new(app::SharkordApp::new(cc)))),
    )
}
