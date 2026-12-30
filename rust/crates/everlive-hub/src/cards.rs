// SPDX-License-Identifier: GPL-2.0-only
//! Card detection for the Hub, ported from `tools/everlive/card_profile.py`
//! (`detect_capture_cards`, `identify_pci_card`) on top of
//! `everlive_core::card` (which ports the C card registry generated from
//! `data/cards/*.json`).

use everlive_core::card::{
    self, DetectedDevice, DetectedUsbDevice, CAP_1080P240, CAP_1440P120, CAP_4K120, CAP_4K60,
    CAP_AUDIO_CAPTURE, CAP_BITSTREAM_AUDIO, CAP_DUAL_INPUT, CAP_EDID_PASSTHROUGH, CAP_FRAMEGEN,
    CAP_HARDWARE_SCALER, CAP_HARDWARE_SPLITTER, CAP_HDR10, CAP_PASSTHROUGH, CAP_RGB_LED,
    CAP_VIDEO_CAPTURE,
};

/// One capture card as presented in the Hub sidebar.
#[derive(Clone, Debug)]
pub struct HubCard {
    pub model_slug: String,
    pub display_name: String,
    /// PCI BDF for PCIe cards, empty for USB cards.
    pub pci_bdf: String,
    pub is_usb: bool,
    pub is_vfio_bound: bool,
    pub iommu_group: i32,
    pub capabilities: u32,
    pub num_input_ports: i32,
    /// Per-card control socket path (multi-card sessions).
    pub socket_path: Option<String>,
}

impl HubCard {
    pub fn has_cap(&self, cap: u32) -> bool {
        self.capabilities & cap != 0
    }

    pub fn supports_dual_input(&self) -> bool {
        self.has_cap(CAP_DUAL_INPUT) || self.num_input_ports >= 2
    }

    pub fn supports_hdr(&self) -> bool {
        self.has_cap(CAP_HDR10)
    }

    pub fn supports_framegen(&self) -> bool {
        self.has_cap(CAP_FRAMEGEN)
    }

    pub fn uses_edid_policy(&self) -> bool {
        self.has_cap(CAP_HARDWARE_SPLITTER)
    }

    pub fn supports_edid_presets(&self) -> bool {
        self.has_cap(CAP_EDID_PASSTHROUGH) && !self.uses_edid_policy()
    }

    pub fn supports_edid(&self) -> bool {
        self.has_cap(CAP_EDID_PASSTHROUGH)
            || self.uses_edid_policy()
            || self.supports_edid_presets()
    }

    pub fn refresh_vfio_bound(&mut self) {
        if !self.is_usb && !self.pci_bdf.is_empty() {
            self.is_vfio_bound = card::is_pci_vfio_bound(&self.pci_bdf, None);
        }
    }

    /// Human-readable capability list for the details panel.
    pub fn capability_labels(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let caps = [
            (CAP_VIDEO_CAPTURE, "Video capture"),
            (CAP_AUDIO_CAPTURE, "Audio capture"),
            (CAP_PASSTHROUGH, "HDMI passthrough"),
            (CAP_4K60, "4K60"),
            (CAP_4K120, "4K120"),
            (CAP_1440P120, "1440p120"),
            (CAP_1080P240, "1080p240"),
            (CAP_HDR10, "HDR10"),
            (CAP_DUAL_INPUT, "Dual input"),
            (CAP_RGB_LED, "RGB LED"),
            (CAP_BITSTREAM_AUDIO, "Bitstream audio"),
            (CAP_FRAMEGEN, "FrameGen"),
            (CAP_HARDWARE_SCALER, "Hardware scaler"),
            (CAP_HARDWARE_SPLITTER, "Hardware splitter"),
            (CAP_EDID_PASSTHROUGH, "EDID passthrough"),
        ];
        for (bit, label) in caps {
            if self.has_cap(bit) {
                out.push(label);
            }
        }
        out
    }
}

fn pci_card(dev: &DetectedDevice) -> HubCard {
    let slug = dev.desc.model_slug;
    HubCard {
        model_slug: slug.to_string(),
        display_name: crate::theme::model_display_name(slug).to_string(),
        pci_bdf: dev.pci_bdf.clone(),
        is_usb: false,
        is_vfio_bound: dev.is_vfio_bound,
        iommu_group: dev.iommu_group,
        capabilities: dev.desc.capabilities,
        num_input_ports: dev.desc.num_input_ports,
        socket_path: crate::ipc::card_socket_path(slug, Some(&dev.pci_bdf)),
    }
}

fn usb_card(dev: &DetectedUsbDevice) -> HubCard {
    let slug = dev.desc.model_slug;
    HubCard {
        model_slug: slug.to_string(),
        display_name: crate::theme::model_display_name(slug).to_string(),
        pci_bdf: String::new(),
        is_usb: true,
        is_vfio_bound: false,
        iommu_group: -1,
        capabilities: dev.desc.capabilities,
        num_input_ports: dev.desc.num_input_ports,
        socket_path: crate::ipc::card_socket_path(slug, None),
    }
}

/// `detect_capture_cards()`: all installed PCIe cards plus USB cards.
/// `sysfs_pci_root`/`sysfs_usb_root` are test hooks (None = real sysfs).
pub fn detect_capture_cards(
    sysfs_pci_root: Option<&str>,
    sysfs_usb_root: Option<&str>,
) -> Vec<HubCard> {
    let mut out: Vec<HubCard> = card::detect_installed_cards(sysfs_pci_root)
        .iter()
        .map(pci_card)
        .collect();
    out.extend(card::detect_usb_cards(sysfs_usb_root).iter().map(usb_card));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_labels_for_gc573() {
        let Some(desc) = card::find_card_by_slug("gc573") else {
            panic!("gc573 must be in the registry");
        };
        let card = HubCard {
            model_slug: "gc573".into(),
            display_name: crate::theme::model_display_name("gc573").into(),
            pci_bdf: "0000:01:00.0".into(),
            is_usb: false,
            is_vfio_bound: true,
            iommu_group: 12,
            capabilities: desc.capabilities,
            num_input_ports: desc.num_input_ports,
            socket_path: None,
        };
        let labels = card.capability_labels();
        assert!(labels.contains(&"Video capture"));
        assert!(labels.contains(&"4K60"));
        assert!(card.has_cap(CAP_VIDEO_CAPTURE));
        assert_eq!(card.display_name, "GC573 • LIVE GAMER 4K");
    }

    #[test]
    fn capability_gating_helpers_match_card_manifests() {
        let make = |slug: &str, is_usb: bool| {
            let desc = card::find_card_by_slug(slug).expect("card must exist");
            HubCard {
                model_slug: slug.into(),
                display_name: crate::theme::model_display_name(slug).into(),
                pci_bdf: if is_usb {
                    String::new()
                } else {
                    "0000:01:00.0".into()
                },
                is_usb,
                is_vfio_bound: !is_usb,
                iommu_group: 1,
                capabilities: desc.capabilities,
                num_input_ports: desc.num_input_ports,
                socket_path: None,
            }
        };

        let gc573 = make("gc573", false);
        assert!(!gc573.supports_dual_input());
        assert!(gc573.supports_hdr());
        assert!(gc573.supports_framegen());
        assert!(!gc573.uses_edid_policy());
        assert!(gc573.supports_edid_presets());
        assert!(gc573.supports_edid());

        let gc570d = make("gc570d", false);
        assert!(gc570d.supports_dual_input());
        assert!(!gc570d.supports_hdr());
        assert!(gc570d.supports_framegen());
        assert!(gc570d.uses_edid_policy());
        assert!(!gc570d.supports_edid_presets());
        assert!(gc570d.supports_edid());

        let gc553g2 = make("gc553g2", true);
        assert!(!gc553g2.supports_dual_input());
        assert!(gc553g2.supports_hdr());
        assert!(!gc553g2.supports_framegen());
        assert!(!gc553g2.uses_edid_policy());
        assert!(gc553g2.supports_edid_presets());
        assert!(gc553g2.supports_edid());

        let hwsuhd = make("hwsuhd", false);
        assert!(!hwsuhd.supports_dual_input());
        assert!(!hwsuhd.supports_hdr());
        assert!(!hwsuhd.supports_framegen());
        assert!(!hwsuhd.uses_edid_policy());
        assert!(!hwsuhd.supports_edid_presets());
        assert!(!hwsuhd.supports_edid());
    }

    #[test]
    fn detect_on_empty_sysfs_returns_no_cards() {
        let dir = std::env::temp_dir().join(format!("everlive-hub-cards-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.to_string_lossy().to_string();
        let cards = detect_capture_cards(Some(&empty), Some(&empty));
        assert!(cards.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
