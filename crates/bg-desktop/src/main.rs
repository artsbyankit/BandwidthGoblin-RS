//! BandwidthGoblin desktop app. Based on Plexo by Anmol Kapil (MIT); see the
//! About screen and the README for full credits.

// No console window behind the app on Windows (debug builds keep it, for the messages).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod app;
mod brand;
mod draw;
mod fmt;
mod hero;
mod page;
mod pet;
mod side;
mod theme;

use eframe::egui;

fn main() -> eframe::Result {
    // BG_SIZE=1280x720 opens the window at that size (for checking layouts).
    let size = std::env::var("BG_SIZE")
        .ok()
        .and_then(|v| v.split_once('x').and_then(|(w, h)| Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?])))
        .unwrap_or([1100.0, 720.0]);
    // One copy at a time: two would both run the same downloads and overwrite each other's list.
    // A second one hands its links to the first and leaves.
    let dir = app::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    // Opened for reading as well: Windows won't lock a file that is open only for appending.
    if let Ok(lock) = std::fs::File::options().create(true).read(true).append(true).open(dir.join("app.lock")) {
        if matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock)) {
            use std::io::Write;
            let links: Vec<String> = std::env::args().skip(1).filter(|a| a.starts_with("http") || a.starts_with("magnet:")).collect();
            if let Ok(mut inbox) = std::fs::File::options().create(true).append(true).open(dir.join("inbox.txt")) {
                let _ = writeln!(inbox, "{}", links.join("\n"));
            }
            return Ok(());
        }
        // Held for as long as the app runs.
        std::mem::forget(lock);
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("BandwidthGoblin")
        // Ties the window to its .desktop file on Linux, which is where Wayland takes the icon from.
        .with_app_id("bandwidthgoblin")
        .with_inner_size(size)
        .with_min_inner_size([520.0, 404.0]);
    if cfg!(target_os = "macos") {
        // The window's own red/yellow/green buttons sit on top of the hero panel, as in the design.
        viewport = viewport.with_fullsize_content_view(true).with_title_shown(false).with_titlebar_shown(false);
    }
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let start = |options| eframe::run_native("BandwidthGoblin", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)?))));
    if cfg!(target_os = "macos") {
        return start(eframe::NativeOptions { viewport, ..Default::default() });
    }
    // The best graphics card first, through DirectX 12 or Vulkan (or OpenGL, or the processor,
    // where there is neither). If its driver fails to start, once more with OpenGL alone.
    let mut result = start(graphics(viewport.clone(), None));
    if matches!(result, Err(eframe::Error::Wgpu(_))) {
        result = start(graphics(viewport, Some(eframe::wgpu::Backends::GL)));
    }
    if let Err(why) = &result {
        // Without a console, nothing else would say why no window came up.
        rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("BandwidthGoblin").set_description(format!("BandwidthGoblin couldn't start: {why}")).show();
    }
    result
}

/// Asks a graphics card for no more than it has: egui's own request is turned down whole by an
/// old card that falls short in one figure the app never comes near.
fn graphics(viewport: egui::ViewportBuilder, only: Option<eframe::wgpu::Backends>) -> eframe::NativeOptions {
    use eframe::egui_wgpu::WgpuSetup;
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    if let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        if let Some(backends) = only {
            setup.instance_descriptor.backends = backends;
        }
        let usual = setup.device_descriptor.clone();
        setup.device_descriptor = std::sync::Arc::new(move |adapter| {
            let mut wanted = usual(adapter);
            wanted.required_limits = wanted.required_limits.or_worse_values_from(&adapter.limits());
            wanted
        });
    }
    options
}
