// A release build on Windows opens no console window next to the GUI.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use sdr_app::app::{App, Options};
#[cfg(not(target_arch = "wasm32"))]
use sdr_app::app::{INSTANCE, instance_name_ok};

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    // macOS builds the application menu (About/Hide/Quit) from the process name, which defaults to
    // the binary name ("sdr-app"). Set it so the menu reads "RustSDR" like the rest of the app.
    // `sdr-app --instance NAME [...]`: a second instance with its own settings folder.
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--instance") {
        let name = args.get(1).cloned().unwrap_or_default();
        if !instance_name_ok(&name) {
            eprintln!("--instance NAME: up to 32 letters, digits, - or _");
            std::process::exit(2);
        }
        _ = INSTANCE.set(name);
        args.drain(..2);
    }
    let title = INSTANCE.get().map_or_else(|| "RustSDR".to_string(), |n| format!("RustSDR — {n}"));
    #[cfg(target_os = "macos")]
    objc2_foundation::NSProcessInfo::processInfo()
        .setProcessName(&objc2_foundation::NSString::from_str("RustSDR"));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_title(&title)
            .with_icon(icon())
            // Linux desktops match the window to rustsdr.desktop (assets/icons/linux) by this.
            .with_app_id("rustsdr"),
        ..Default::default()
    };
    // `sdr-app <iq-file>` opens the file at start; also `demo`, `rtlsdr[:ID]` or `node://…`.
    let opts = Options {
        open: args.into_iter().next(),
        audio: true,
    };
    eframe::run_native(
        &title,
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc, opts)))),
    )
}

/// The window and taskbar icon (the .app bundle uses rustsdr.icns instead).
#[cfg(not(target_arch = "wasm32"))]
fn icon() -> eframe::egui::IconData {
    let png = include_bytes!("../../../assets/icons/linux/hicolor/256x256/apps/rustsdr.png");
    let img = image::load_from_memory(png).expect("built-in icon").into_rgba8();
    eframe::egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast;
    wasm_bindgen_futures::spawn_local(async {
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("rustsdr"))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .expect("canvas #rustsdr in index.html");
        eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(|cc| {
                    Ok(Box::new(App::new(
                        cc,
                        Options {
                            open: None,
                            audio: true,
                        },
                    )))
                }),
            )
            .await
            .expect("start eframe");
    });
}
