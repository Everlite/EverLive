// SPDX-License-Identifier: GPL-2.0-only
//! everlive-hub: native Rust desktop Hub for EverLive (Phase 4).
//!
//! Port of the Python/PySide6 Hub (`tools/everlive/everlive_viewer.py`)
//! onto eframe/egui with X11 windowing. Slice 1 provides the app shell:
//! card selector, engine launcher/process manager and IPC telemetry.

mod app;
mod cam;
mod cardmedia;
mod cards;
mod cli;
mod engine;
mod hero;
mod integrations;
mod ipc;
mod multi;
mod onboarding;
mod recorder;
mod service;
mod settings;
mod telemetry;
mod theme;
mod tray;
mod widgets;
mod x11_stage;

fn main() {
    let launch_args = match cli::parse_args(std::env::args()) {
        Ok(cli::CliAction::Help) => {
            print!("{}", cli::help_text());
            return;
        }
        Ok(cli::CliAction::Version) => {
            println!("{}", cli::version_text());
            return;
        }
        Ok(cli::CliAction::Run(args)) => args,
        Err(err) => {
            eprintln!("everlive-hub: {}\n\n{}", err, cli::help_text());
            std::process::exit(2);
        }
    };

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

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1440.0, 860.0])
        .with_min_inner_size([1180.0, 720.0])
        .with_title("EverLive")
        .with_icon(std::sync::Arc::new(theme::window_icon()));
    if launch_args.tray {
        viewport = viewport.with_visible(false);
    }
    if launch_args.fullscreen {
        viewport = viewport.with_fullscreen(true);
    }

    let native_options = eframe::NativeOptions {
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11();
        })),
        viewport,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "EverLive",
        native_options,
        Box::new(move |cc| Ok(Box::new(app::HubApp::new(cc, launch_args)))),
    ) {
        eprintln!("everlive-hub: failed to start: {}", e);
        std::process::exit(1);
    }
}
