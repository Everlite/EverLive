// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_card_registry.c — registry and discovery tests.

use everlive_core::card::*;

#[test]
fn test_registry_enumeration() {
    let registry = get_card_registry();
    assert!(!registry.is_empty());

    let found_gc570d = registry.iter().any(|d| d.model_slug == "gc570d");
    let found_gc573 = registry.iter().any(|d| d.model_slug == "gc573");
    assert!(found_gc570d);
    assert!(found_gc573);

    // Every registry entry must survive a PCI-ID round-trip.
    for desc in registry {
        assert!(!desc.model_slug.is_empty());
        assert!(!desc.name.is_empty());
        assert!(desc.num_input_ports >= 1);

        let m = match_card(desc.vendor_id, desc.device_id, desc.subsystem_id);
        assert!(m.is_some());
        let m = m.unwrap();
        assert_eq!(m.model_slug, desc.model_slug);
        assert!(find_card_by_slug(desc.model_slug).is_some());
    }
}

#[test]
fn test_card_matching() {
    // Exact GC570D match (0x1461, 0x0054, 0x5700).
    let gc570d = match_card(0x1461, 0x0054, 0x5700).unwrap();
    assert_eq!(gc570d.model_slug, "gc570d");
    assert_eq!(gc570d.num_input_ports, 2);
    assert!(gc570d.capabilities & CAP_DUAL_INPUT != 0);
    assert!(gc570d.capabilities & CAP_HARDWARE_SPLITTER != 0);

    // GC573 fallback match (0x1461, 0x0054, 0x5730).
    let gc573 = match_card(0x1461, 0x0054, 0x5730).unwrap();
    assert_eq!(gc573.model_slug, "gc573");
    assert!(gc573.capabilities & CAP_FRAMEGEN != 0);
    assert!(gc573.capabilities & CAP_HDR10 != 0);
    assert!(gc573.capabilities & CAP_4K60 != 0);

    // GC573 BOLT (0x1461, 0x0055, 0x0000).
    let gc573_bolt = match_card(0x1461, 0x0055, 0x0000).unwrap();
    assert_eq!(gc573_bolt.model_slug, "gc573");

    // HWS UHD (0x8888, 0x8581, 0x0007).
    let hws = match_card(0x8888, 0x8581, 0x0007).unwrap();
    assert_eq!(hws.model_slug, "hwsuhd");

    // HWS UHD alternate vendor (0x1f33, 0x8581, 0x0007).
    let hws_alt = match_card(0x1f33, 0x8581, 0x0007).unwrap();
    assert_eq!(hws_alt.model_slug, "hwsuhd");

    // GC553G2 USB (0x07ca, 0x2553, 0).
    let gc553 = match_card(0x07ca, 0x2553, 0).unwrap();
    assert_eq!(gc553.model_slug, "gc553g2");
    assert!(gc553.capabilities & CAP_4K120 != 0);

    // Unknown device.
    assert!(match_card(0xffff, 0xffff, 0xffff).is_none());
}

#[test]
fn test_find_by_slug() {
    let gc573 = find_card_by_slug("gc573").unwrap();
    assert_eq!(gc573.model_slug, "gc573");
    assert!(find_card_by_slug("nonexistent").is_none());
}

#[test]
fn test_card_resources() {
    let res = card_resources_for("gc573").unwrap();
    assert_eq!(res.socket_name, "everlive.sock");
    assert_eq!(res.socket_template, "everlive-gc573-{bdf}.sock");
    assert_eq!(res.shm_name, "/gc573_v4l2_shm");
    assert_eq!(res.shm_template, "/gc573-{bdf}_v4l2_shm");
    assert_eq!(res.audio_node_count, 0);

    let res = card_resources_for("gc570d").unwrap();
    assert_eq!(res.socket_name, "everlive-gc570d.sock");
    assert_eq!(res.audio_node_count, 2);
    assert_eq!(res.audio_nodes[0], "gc570d_hdmi1_audio");
    assert_eq!(res.audio_nodes[1], "gc570d_hdmi2_audio");

    assert!(card_resources_for("nonexistent").is_none());
}

#[test]
fn test_format_pci_slug() {
    let mut buf = [0u8; 64];

    let n = format_pci_slug("0000:84:00.0", &mut buf).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..n]).unwrap(), "84-00-0");

    let n = format_pci_slug("0000:0a:00.0", &mut buf).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..n]).unwrap(), "0a-00-0");

    let n = format_pci_slug("85:00.0", &mut buf).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..n]).unwrap(), "85-00-0");

    assert!(format_pci_slug("", &mut buf).is_err());
}

#[test]
fn test_card_socket_name() {
    let mut buf = [0u8; 256];

    // Default (no BDF).
    assert!(card_socket_name("gc573", None, &mut buf).is_ok());
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..end]).unwrap(), "everlive.sock");

    // With BDF.
    assert!(card_socket_name("gc573", Some("0000:85:00.0"), &mut buf).is_ok());
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(
        std::str::from_utf8(&buf[..end]).unwrap(),
        "everlive-gc573-85-00-0.sock"
    );

    // Unknown model.
    assert!(card_socket_name("nonexistent", None, &mut buf).is_err());
}

#[test]
fn test_card_shm_name() {
    let mut buf = [0u8; 256];

    assert!(card_shm_name("gc573", None, &mut buf).is_ok());
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(std::str::from_utf8(&buf[..end]).unwrap(), "/gc573_v4l2_shm");

    assert!(card_shm_name("gc573", Some("0000:85:00.0"), &mut buf).is_ok());
    let end = buf.iter().position(|&b| b == 0).unwrap();
    assert_eq!(
        std::str::from_utf8(&buf[..end]).unwrap(),
        "/gc573-85-00-0_v4l2_shm"
    );

    // gc553g2 has no SHM.
    assert!(card_shm_name("gc553g2", None, &mut buf).is_err());
}

#[test]
fn test_capability_names() {
    let names = capability_names(CAP_VIDEO_CAPTURE | CAP_AUDIO_CAPTURE | CAP_4K60);
    assert!(names.contains(&"Video-Capture"));
    assert!(names.contains(&"Audio-Capture"));
    assert!(names.contains(&"4K60"));
    assert!(!names.contains(&"HDR10"));

    assert!(capability_names(0).is_empty());
}
