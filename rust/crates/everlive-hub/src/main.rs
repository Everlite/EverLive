// SPDX-License-Identifier: GPL-2.0-only
//! everlive-hub: native Rust desktop Hub for EverLive (Phase 4).
//!
//! Port of the Python/PySide6 Hub (`tools/everlive/everlive_viewer.py`)
//! onto eframe/egui with X11 windowing. Slice 1 provides the app shell:
//! card selector, engine launcher/process manager and IPC telemetry.

mod app;
mod cardmedia;
mod cards;
mod engine;
mod hero;
mod ipc;
mod onboarding;
mod recorder;
mod service;
mod settings;
mod telemetry;
mod theme;
mod widgets;
mod x11_stage;

fn main() {
    // Force the X11 backend like the Python Hub forces QT_QPA_PLATFORM=xcb
    // (everlive_viewer.py:24). On KDE Wayland winit would otherwise pick
    // native Wayland, raw-window-handle would expose no X11 Window XID,
    // and --parent-winid embedding (XReparentWindow) could not work.
    // XWayland still provides a real X11 window for the SDL2 child.
    //
    // NOTE: winit 0.30 removed the WINIT_UNIX_BACKEND env var (it now
    // prefers Wayland whenever WAYLAND_DISPLAY/WAYLAND_SOCKET is set), so
    // the backend is forced through eframe's event_loop_builder hook
    // instead of the environment.
    use winit::platform::x11::EventLoopBuilderExtX11;

    let native_options = eframe::NativeOptions {
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11();
        })),
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1440.0, 860.0])
            .with_min_inner_size([1180.0, 720.0])
            .with_title("EverLive")
            .with_icon(std::sync::Arc::new(theme::window_icon())),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "EverLive",
        native_options,
        Box::new(|cc| Ok(Box::new(app::HubApp::new(cc)))),
    ) {
        eprintln!("everlive-hub: failed to start: {}", e);
        std::process::exit(1);
    }
}
