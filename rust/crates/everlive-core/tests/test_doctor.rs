// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_doctor.c — mocked environment doctor checks.

use everlive_core::doctor::*;
use std::path::Path;

fn mkdir_p(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
}

fn write_str(path: &Path, s: &str) {
    std::fs::write(path, s).unwrap();
}

fn make_exec(path: &Path) {
    std::fs::write(path, "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn find_check<'a>(report: &'a DoctorReport, id: &str) -> Option<&'a DoctorCheck> {
    report.checks.iter().find(|c| c.id == id)
}

#[test]
fn test_doctor_healthy_env() {
    let root = format!("/tmp/everlive_doctor_rust_test_{}", std::process::id());
    let _ = std::fs::remove_dir_all(&root);
    let root_path = Path::new(&root);

    let sys_root = root_path.join("sys");
    let dev_root = root_path.join("dev");
    let shm_root = root_path.join("shm");
    let bin_dir = root_path.join("bin");
    let app_dir = root_path.join("app");
    let run_dir = root_path.join("run");

    // Build a completely healthy mocked environment.
    mkdir_p(&sys_root.join("kernel/iommu_groups/25"));
    mkdir_p(&sys_root.join("bus/pci/drivers/vfio-pci"));
    mkdir_p(&sys_root.join("module/v4l2loopback"));

    let pci_dev = sys_root.join("bus/pci/devices/0000:0a:00.0");
    mkdir_p(&pci_dev);
    write_str(&pci_dev.join("vendor"), "0x1461\n");
    write_str(&pci_dev.join("device"), "0x0054\n");
    write_str(&pci_dev.join("subsystem_device"), "0x0000\n");

    std::os::unix::fs::symlink(
        sys_root.join("bus/pci/drivers/vfio-pci"),
        pci_dev.join("driver"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        sys_root.join("kernel/iommu_groups/25"),
        pci_dev.join("iommu_group"),
    )
    .unwrap();

    mkdir_p(&dev_root.join("vfio"));
    let vfio_node = dev_root.join("vfio/25");
    std::fs::write(&vfio_node, "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&vfio_node, std::fs::Permissions::from_mode(0o660)).unwrap();

    make_exec(&dev_root.join("video10"));

    mkdir_p(&shm_root);
    mkdir_p(&bin_dir);
    make_exec(&bin_dir.join("ffmpeg"));
    make_exec(&bin_dir.join("wpctl"));

    mkdir_p(&app_dir.join("tools/opengc573-userd"));
    make_exec(&app_dir.join("tools/opengc573-userd/gc573_user_streamer"));

    mkdir_p(&run_dir);
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let env = DoctorEnv {
        sys_root: sys_root.to_string_lossy().into_owned(),
        dev_root: dev_root.to_string_lossy().into_owned(),
        shm_root: shm_root.to_string_lossy().into_owned(),
        path_env: bin_dir.to_string_lossy().into_owned(),
        app_libdir: app_dir.to_string_lossy().into_owned(),
        libexec_dir: "/usr/local/libexec".to_string(),
        runtime_dir: Some(run_dir.to_string_lossy().into_owned()),
        euid: unsafe { libc::geteuid() },
        use_mock_uid: true,
        mock_in_video_group: 1,
        mock_memlock_bytes: 1024 * 1024 * 1024,
    };

    let (report, rc) = doctor_collect(&env);
    assert_eq!(rc, 0, "healthy env should have no failures");
    assert_eq!(report.fails, 0);
    assert_eq!(report.warns, 0);

    // Verify JSON formatting runs cleanly.
    let json = doctor_format_json(&report);
    assert!(json.contains("\"ok\":true"));
    let text = doctor_format_text(&report, true);
    assert!(text.contains("=== EverLive Doctor ==="));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_doctor_failing_env() {
    let root = format!("/tmp/everlive_doctor_rust_fail_{}", std::process::id());
    let _ = std::fs::remove_dir_all(&root);
    let root_path = Path::new(&root);

    let sys_root = root_path.join("sys");
    let dev_root = root_path.join("dev");
    let shm_root = root_path.join("shm");
    let bin_dir = root_path.join("bin");
    let app_dir = root_path.join("app");
    let run_dir = root_path.join("run");

    // Build environment with failures: no IOMMU, no vfio-pci, unbound card,
    // missing ffmpeg, bad shm, not in video group, low memlock.
    mkdir_p(&sys_root.join("bus/pci/devices/0000:0a:00.0"));
    let pci_dev = sys_root.join("bus/pci/devices/0000:0a:00.0");
    write_str(&pci_dev.join("vendor"), "0x1461\n");
    write_str(&pci_dev.join("device"), "0x0054\n");
    write_str(&pci_dev.join("subsystem_device"), "0x0000\n");
    // No driver symlink (unbound).
    // No iommu_group symlink.

    mkdir_p(&dev_root);
    mkdir_p(&shm_root);
    // Bad SHM: wrong mode.
    let bad_shm = shm_root.join("gc573_v4l2_shm");
    std::fs::write(&bad_shm, "").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&bad_shm, std::fs::Permissions::from_mode(0o644)).unwrap();

    mkdir_p(&bin_dir);
    // No ffmpeg, no wpctl.
    mkdir_p(&app_dir);
    mkdir_p(&run_dir);
    std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let env = DoctorEnv {
        sys_root: sys_root.to_string_lossy().into_owned(),
        dev_root: dev_root.to_string_lossy().into_owned(),
        shm_root: shm_root.to_string_lossy().into_owned(),
        path_env: bin_dir.to_string_lossy().into_owned(),
        app_libdir: app_dir.to_string_lossy().into_owned(),
        libexec_dir: "/usr/local/libexec".to_string(),
        runtime_dir: Some(run_dir.to_string_lossy().into_owned()),
        euid: unsafe { libc::geteuid() },
        use_mock_uid: true,
        mock_in_video_group: 0,
        mock_memlock_bytes: 8 * 1024 * 1024,
    };

    let (report, rc) = doctor_collect(&env);
    assert_eq!(rc, 1, "failing env should return 1");
    assert!(
        report.fails >= 5,
        "expected at least 5 failures, got {}",
        report.fails
    );

    // Check specific failures.
    let chk = find_check(&report, "kernel.iommu").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);

    let chk = find_check(&report, "kernel.vfio_pci").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);

    let chk = find_check(&report, "hardware.binding").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);
    assert!(chk.fix.contains("everlive-vfio-bind"));

    let chk = find_check(&report, "user.video_group").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);

    let chk = find_check(&report, "user.memlock").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);
    assert!(chk.fix.contains("everlive-setcap"));

    let chk = find_check(&report, "deps.ffmpeg").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);

    let chk = find_check(&report, "ipc.framestore_shm").unwrap();
    assert_eq!(chk.status, CheckStatus::Fail);

    // JSON output should indicate failure.
    let json = doctor_format_json(&report);
    assert!(json.contains("\"ok\":false"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_doctor_env_defaults() {
    let env = DoctorEnv::default();
    assert_eq!(env.sys_root, "/sys");
    assert_eq!(env.dev_root, "/dev");
    assert_eq!(env.shm_root, "/dev/shm");
    assert_eq!(env.app_libdir, "/usr/local/lib/everlive");
    assert_eq!(env.libexec_dir, "/usr/local/libexec");
    assert_eq!(env.mock_in_video_group, -1);
    assert_eq!(env.mock_memlock_bytes, -1);
}
