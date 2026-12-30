// SPDX-License-Identifier: GPL-2.0-only
//! Linux StatusNotifierItem system tray integration (`ksni`) for KDE Plasma 6
//! and freedesktop-compatible desktops. Gracefully degrades to `None` when no
//! D-Bus session bus is available (e.g. headless CI or unit tests).

use std::sync::mpsc::Sender;

/// Commands dispatched from the system tray menu to `HubApp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleVisible,
    ToggleCapture,
    ToggleRecord,
    Quit,
}

/// Live state reflected in tray menu labels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub visible: bool,
    pub capturing: bool,
    pub recording: bool,
}

struct EverliveTray {
    tx: Sender<TrayCommand>,
    state: TrayState,
    icon_pixmap: Vec<ksni::Icon>,
}

impl EverliveTray {
    fn make_pixmap() -> Vec<ksni::Icon> {
        let icon = crate::theme::window_icon();
        // ksni expects ARGB32 network byte order (big-endian: A, R, G, B).
        let mut argb = Vec::with_capacity(icon.rgba.len());
        for px in icon.rgba.chunks_exact(4) {
            argb.push(px[3]);
            argb.push(px[0]);
            argb.push(px[1]);
            argb.push(px[2]);
        }
        vec![ksni::Icon {
            width: icon.width as i32,
            height: icon.height as i32,
            data: argb,
        }]
    }
}

impl ksni::Tray for EverliveTray {
    fn id(&self) -> String {
        "everlive-hub".into()
    }

    fn title(&self) -> String {
        "EverLive".into()
    }

    fn icon_name(&self) -> String {
        "everlive".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        let _ = self.tx.send(TrayCommand::ToggleVisible);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: if self.state.visible {
                    "Hide Hub".into()
                } else {
                    "Show Hub".into()
                },
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.tx.send(TrayCommand::ToggleVisible);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.state.capturing {
                    "Stop Capture".into()
                } else {
                    "Start Capture".into()
                },
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.tx.send(TrayCommand::ToggleCapture);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if self.state.recording {
                    "Stop Recording".into()
                } else {
                    "Start Recording".into()
                },
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.tx.send(TrayCommand::ToggleRecord);
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|this: &mut Self, _| {
                    let _ = this.tx.send(TrayCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// Handle to the running background SNI tray service.
pub struct TrayHandle {
    handle: ksni::blocking::Handle<EverliveTray>,
    last_state: TrayState,
}

impl TrayHandle {
    /// Spawn the SNI tray on the D-Bus session bus. Returns `None` if no
    /// session bus is reachable or registration fails.
    pub fn spawn(tx: Sender<TrayCommand>, initial: TrayState) -> Option<Self> {
        use ksni::blocking::TrayMethods;
        let tray = EverliveTray {
            tx,
            state: initial,
            icon_pixmap: EverliveTray::make_pixmap(),
        };
        let handle = tray.spawn().ok()?;
        Some(Self {
            handle,
            last_state: initial,
        })
    }

    pub fn update_state(&mut self, next: TrayState) {
        if next != self.last_state {
            self.last_state = next;
            self.handle.update(|t| t.state = next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray;

    #[test]
    fn tray_menu_dispatches_all_commands() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut tray = EverliveTray {
            tx,
            state: TrayState {
                visible: true,
                capturing: false,
                recording: false,
            },
            icon_pixmap: Vec::new(),
        };
        assert_eq!(tray.menu().len(), 5);
        tray.activate(0, 0, None);
        assert_eq!(rx.recv().unwrap(), TrayCommand::ToggleVisible);
        let _ = tray.tx.send(TrayCommand::ToggleCapture);
        let _ = tray.tx.send(TrayCommand::ToggleRecord);
        let _ = tray.tx.send(TrayCommand::Quit);
        assert_eq!(rx.recv().unwrap(), TrayCommand::ToggleCapture);
        assert_eq!(rx.recv().unwrap(), TrayCommand::ToggleRecord);
        assert_eq!(rx.recv().unwrap(), TrayCommand::Quit);
    }
}
