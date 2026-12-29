// SPDX-License-Identifier: GPL-2.0-only
//! Port of tests/test_vfio_teardown.c — VFIO lifecycle, validation, and
//! discovery tests. All tests are hardware-free: they exercise the pure
//! validation logic, bounded teardown loops, fd/BAR/IRQ lifecycle with pipe
//! and eventfd stand-ins, the EVERLIVE_TEST_FAIL_UNMAP_DMA fault-injection
//! hook, and sysfs discovery against a fake sysfs tree.
//!
//! The gc573_vfio.h wrapper smoke test from the C file lives in the
//! everlive-gc573 crate (Phase 3A), not here.

use std::sync::{Arc, Mutex, MutexGuard};

use everlive_core::vfio::*;

const TEST_PAGE_SIZE: usize = 4096;

/// Serializes the whole suite: tests mutate process-global state (the
/// EVERLIVE_TEST_FAIL_UNMAP_DMA env var) and cargo runs tests in threads.
static SUITE_LOCK: Mutex<()> = Mutex::new(());

fn suite() -> MutexGuard<'static, ()> {
    SUITE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Log capture (port of struct captured_logs + capture_log)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct CapturedLogs {
    count: usize,
    last_level: Option<VfioLogLevel>,
    last_msg: String,
}

fn capture_logger(logs: Arc<Mutex<CapturedLogs>>) -> VfioLogFn {
    Arc::new(move |level: VfioLogLevel, msg: &str| {
        let mut l = logs.lock().unwrap_or_else(|e| e.into_inner());
        l.count += 1;
        l.last_level = Some(level);
        l.last_msg = msg.to_string();
    })
}

// ---------------------------------------------------------------------------
// DMA region table helpers (port of fill_regions / regions_are_clear /
// check_teardown_result)
// ---------------------------------------------------------------------------

fn fill_regions(ctx: &mut VfioContext, count: usize, stored_count: usize) {
    let mut t = ctx.lock_dma_tracker();
    for (i, region) in t.regions.iter_mut().enumerate().take(count) {
        region.vaddr = (0x1000 + i) as *mut u8;
        region.iova = 0x10000000 + (i as u64) * 0x10000;
        region.size = TEST_PAGE_SIZE;
    }
    // Deliberately overstate the count to prove the loops are bounded.
    t.count = stored_count;
}

fn regions_are_clear(ctx: &VfioContext) -> bool {
    ctx.lock_dma_tracker()
        .regions
        .iter()
        .all(|r| r.vaddr.is_null() && r.size == 0 && r.iova == 0)
}

fn check_teardown_result(ctx: &VfioContext, operation: &str) {
    assert_eq!(
        ctx.lock_dma_tracker().count,
        0,
        "{}: teardown zeroes the DMA region count",
        operation
    );
    assert!(
        regions_are_clear(ctx),
        "{}: teardown clears every DMA entry",
        operation
    );
}

fn run_teardown(ctx: &mut VfioContext, operation: &str) {
    if operation == "prepare_inherit" {
        ctx.prepare_inherit();
    } else {
        ctx.cleanup();
    }
}

// ---------------------------------------------------------------------------
// VFIO constants and struct layouts (verified against <linux/vfio.h>)
// ---------------------------------------------------------------------------

/// Verify every VFIO ioctl constant matches <linux/vfio.h> exactly.
///
/// Encoding: _IO(VFIO_TYPE=';'=0x3b, VFIO_BASE=100 + nr)
///         = (0x3b << 8) | (100 + nr) = 0x3b64 + nr
#[test]
fn test_vfio_ioctl_constants() {
    assert_eq!(VFIO_TYPE, 0x3b, "VFIO_TYPE must be ';' (0x3b)");
    assert_eq!(VFIO_BASE, 100, "VFIO_BASE must be 100");

    // Container ioctls.
    assert_eq!(VFIO_GET_API_VERSION, 0x3b64);
    assert_eq!(VFIO_CHECK_EXTENSION, 0x3b65);
    assert_eq!(VFIO_SET_IOMMU, 0x3b66);

    // Group ioctls.
    assert_eq!(VFIO_GROUP_GET_STATUS, 0x3b67);
    assert_eq!(VFIO_GROUP_SET_CONTAINER, 0x3b68);
    assert_eq!(VFIO_GROUP_UNSET_CONTAINER, 0x3b69);
    assert_eq!(VFIO_GROUP_GET_DEVICE_FD, 0x3b6a);

    // Device ioctls.
    assert_eq!(VFIO_DEVICE_GET_INFO, 0x3b6b);
    assert_eq!(VFIO_DEVICE_GET_REGION_INFO, 0x3b6c);
    assert_eq!(VFIO_DEVICE_GET_IRQ_INFO, 0x3b6d);
    assert_eq!(VFIO_DEVICE_SET_IRQS, 0x3b6e);
    assert_eq!(VFIO_DEVICE_RESET, 0x3b6f);
    assert_eq!(VFIO_DEVICE_GET_PCI_HOT_RESET_INFO, 0x3b70);
    assert_eq!(VFIO_DEVICE_PCI_HOT_RESET, 0x3b71);
    assert_eq!(VFIO_DEVICE_QUERY_GFX_PLANE, 0x3b72);
    assert_eq!(VFIO_DEVICE_GET_GFX_DMABUF, 0x3b73);
    assert_eq!(VFIO_DEVICE_IOEVENTFD, 0x3b74);

    // IOMMU ioctls — note MAP_DMA is +13, UNMAP_DMA is +14.
    // (GET_INFO at +12 shares the number with DEVICE_GET_PCI_HOT_RESET_INFO;
    // they are distinguished by which fd they are issued on.)
    assert_eq!(VFIO_IOMMU_GET_INFO, 0x3b70);
    assert_eq!(VFIO_IOMMU_MAP_DMA, 0x3b71);
    assert_eq!(VFIO_IOMMU_UNMAP_DMA, 0x3b72);
    assert_eq!(VFIO_IOMMU_ENABLE, 0x3b73);
    assert_eq!(VFIO_IOMMU_DISABLE, 0x3b74);

    // Verify the encoding formula: (VFIO_TYPE << 8) | (VFIO_BASE + nr).
    assert_eq!(VFIO_GET_API_VERSION, (VFIO_TYPE << 8) | VFIO_BASE);
    assert_eq!(VFIO_IOMMU_MAP_DMA, (VFIO_TYPE << 8) | (VFIO_BASE + 13));
    assert_eq!(VFIO_IOMMU_UNMAP_DMA, (VFIO_TYPE << 8) | (VFIO_BASE + 14));
}

/// Verify VFIO struct layouts match <linux/vfio.h> exactly.
#[test]
fn test_vfio_struct_layouts() {
    // struct vfio_region_info { __u32 argsz, flags, index, cap_offset;
    //   __aligned_u64 size, offset; } -> 32 bytes
    assert_eq!(std::mem::size_of::<VfioRegionInfo>(), 32);
    assert_eq!(std::mem::align_of::<VfioRegionInfo>(), 8);

    // struct vfio_irq_info { __u32 argsz, flags, index, count; } -> 16 bytes
    assert_eq!(std::mem::size_of::<VfioIrqInfo>(), 16);
    assert_eq!(std::mem::align_of::<VfioIrqInfo>(), 4);

    // struct vfio_irq_set { __u32 argsz, flags, index, start, count;
    //   __u8 data[]; } -> 20 bytes (without data)
    assert_eq!(std::mem::size_of::<VfioIrqSet>(), 20);
    assert_eq!(std::mem::align_of::<VfioIrqSet>(), 4);

    // struct vfio_iommu_type1_dma_map { __u32 argsz, flags;
    //   __u64 vaddr, iova, size; } -> 32 bytes
    assert_eq!(std::mem::size_of::<VfioIommuType1DmaMap>(), 32);
    assert_eq!(std::mem::align_of::<VfioIommuType1DmaMap>(), 8);

    // struct vfio_iommu_type1_dma_unmap { __u32 argsz, flags;
    //   __u64 iova, size; __u8 data[]; } -> 24 bytes (without data)
    assert_eq!(std::mem::size_of::<VfioIommuType1DmaUnmap>(), 24);
    assert_eq!(std::mem::align_of::<VfioIommuType1DmaUnmap>(), 8);

    // struct vfio_group_status { __u32 argsz, flags; } -> 8 bytes
    assert_eq!(std::mem::size_of::<VfioGroupStatus>(), 8);
    assert_eq!(std::mem::align_of::<VfioGroupStatus>(), 4);

    // struct vfio_device_info { __u32 argsz, flags, num_regions, num_irqs,
    //   cap_offset, pad; } -> 24 bytes
    assert_eq!(std::mem::size_of::<VfioDeviceInfo>(), 24);
    assert_eq!(std::mem::align_of::<VfioDeviceInfo>(), 4);

    // struct vfio_iommu_type1_info { __u32 argsz, flags;
    //   __aligned_u64 iova_pgsizes; __u32 cap_offset, pad; } -> 24 bytes
    assert_eq!(std::mem::size_of::<VfioIommuType1Info>(), 24);
    assert_eq!(std::mem::align_of::<VfioIommuType1Info>(), 8);
}

/// Verify field offsets within VFIO structs match the C layout.
#[test]
fn test_vfio_struct_field_offsets() {
    use std::mem::offset_of;

    assert_eq!(offset_of!(VfioRegionInfo, argsz), 0);
    assert_eq!(offset_of!(VfioRegionInfo, flags), 4);
    assert_eq!(offset_of!(VfioRegionInfo, index), 8);
    assert_eq!(offset_of!(VfioRegionInfo, cap_offset), 12);
    assert_eq!(offset_of!(VfioRegionInfo, size), 16);
    assert_eq!(offset_of!(VfioRegionInfo, offset), 24);

    assert_eq!(offset_of!(VfioIommuType1DmaMap, argsz), 0);
    assert_eq!(offset_of!(VfioIommuType1DmaMap, flags), 4);
    assert_eq!(offset_of!(VfioIommuType1DmaMap, vaddr), 8);
    assert_eq!(offset_of!(VfioIommuType1DmaMap, iova), 16);
    assert_eq!(offset_of!(VfioIommuType1DmaMap, size), 24);

    assert_eq!(offset_of!(VfioIrqSet, argsz), 0);
    assert_eq!(offset_of!(VfioIrqSet, flags), 4);
    assert_eq!(offset_of!(VfioIrqSet, index), 8);
    assert_eq!(offset_of!(VfioIrqSet, start), 12);
    assert_eq!(offset_of!(VfioIrqSet, count), 16);
}

/// Verify region and IRQ index constants match the enum in <linux/vfio.h>.
#[test]
fn test_vfio_index_constants() {
    assert_eq!(VFIO_PCI_BAR0_REGION_INDEX, 0);
    assert_eq!(VFIO_PCI_BAR1_REGION_INDEX, 1);
    assert_eq!(VFIO_PCI_BAR2_REGION_INDEX, 2);
    assert_eq!(VFIO_PCI_BAR3_REGION_INDEX, 3);
    assert_eq!(VFIO_PCI_BAR4_REGION_INDEX, 4);
    assert_eq!(VFIO_PCI_BAR5_REGION_INDEX, 5);
    assert_eq!(VFIO_PCI_ROM_REGION_INDEX, 6);
    assert_eq!(VFIO_PCI_CONFIG_REGION_INDEX, 7);
    assert_eq!(VFIO_PCI_VGA_REGION_INDEX, 8);

    assert_eq!(VFIO_PCI_INTX_IRQ_INDEX, 0);
    assert_eq!(VFIO_PCI_MSI_IRQ_INDEX, 1);
    assert_eq!(VFIO_PCI_MSIX_IRQ_INDEX, 2);
    assert_eq!(VFIO_PCI_ERR_IRQ_INDEX, 3);
    assert_eq!(VFIO_PCI_REQ_IRQ_INDEX, 4);
}

// ---------------------------------------------------------------------------
// Bounded teardown (port of test_teardown)
// ---------------------------------------------------------------------------

fn test_teardown(operation: &str) {
    // Exactly full table.
    let mut ctx = VfioContext::new();
    fill_regions(&mut ctx, VFIO_MAX_DMA_REGIONS, VFIO_MAX_DMA_REGIONS);
    run_teardown(&mut ctx, operation);
    check_teardown_result(&ctx, operation);

    // Out-of-range count must be clamped, not read past the array.
    let mut ctx = VfioContext::new();
    fill_regions(&mut ctx, VFIO_MAX_DMA_REGIONS, VFIO_MAX_DMA_REGIONS + 7);
    run_teardown(&mut ctx, operation);
    check_teardown_result(&ctx, operation);

    // Empty table.
    let mut ctx = VfioContext::new();
    run_teardown(&mut ctx, operation);
    check_teardown_result(&ctx, operation);
}

#[test]
fn test_teardown_cleanup() {
    let _g = suite();
    test_teardown("cleanup");
}

#[test]
fn test_teardown_prepare_inherit() {
    let _g = suite();
    test_teardown("prepare_inherit");
}

// ---------------------------------------------------------------------------
// fd / BAR / inherit lifecycle (port of test_fd_and_bar_lifecycle)
// ---------------------------------------------------------------------------

#[test]
fn test_fd_and_bar_lifecycle() {
    let _g = suite();
    let mut ctx = VfioContext::new();

    let mut p_container = [0; 2];
    let mut p_group = [0; 2];
    let mut p_device = [0; 2];
    // SAFETY: the arrays are valid writable pointers to two c_ints; pipe2
    // does not retain them. The write ends are closed immediately.
    unsafe {
        assert_eq!(libc::pipe2(p_container.as_mut_ptr(), libc::O_CLOEXEC), 0);
        assert_eq!(libc::pipe2(p_group.as_mut_ptr(), libc::O_CLOEXEC), 0);
        assert_eq!(libc::pipe2(p_device.as_mut_ptr(), libc::O_CLOEXEC), 0);
        libc::close(p_container[1]);
        libc::close(p_group[1]);
        libc::close(p_device[1]);
    }

    // SAFETY: anonymous mmap with valid arguments; checked for MAP_FAILED.
    let fake_bar = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            TEST_PAGE_SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(fake_bar, libc::MAP_FAILED, "mmap anonymous fake BAR0");

    ctx.container_fd = p_container[0];
    ctx.group_fd = p_group[0];
    ctx.device_fd = p_device[0];
    // SAFETY: eventfd with valid arguments.
    ctx.irq_efd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    assert!(ctx.irq_efd >= 0);
    ctx.irq_configured = true;
    ctx.msi_enabled = true;
    ctx.bar0 = fake_bar as *mut u8;
    ctx.bar0_size = TEST_PAGE_SIZE;
    ctx.bar0_offset = 0x10000;

    ctx.prepare_inherit();
    assert!(ctx.bar0.is_null(), "prepare_inherit unmaps BAR0");
    assert_eq!(
        ctx.bar0_size, TEST_PAGE_SIZE,
        "prepare_inherit preserves bar0_size"
    );
    assert_eq!(
        ctx.bar0_offset, 0x10000,
        "prepare_inherit preserves bar0_offset"
    );
    assert_eq!(ctx.irq_efd, -1, "prepare_inherit releases irq_efd");
    assert!(!ctx.irq_configured, "prepare_inherit clears irq_configured");
    assert!(!ctx.msi_enabled, "prepare_inherit clears msi_enabled");
    for fd in [ctx.container_fd, ctx.group_fd, ctx.device_fd] {
        // SAFETY: fcntl on a valid open fd; no pointers involved.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_eq!(
            flags & libc::FD_CLOEXEC,
            0,
            "prepare_inherit clears FD_CLOEXEC on VFIO fds"
        );
    }

    ctx.cleanup();
    assert_eq!(ctx.container_fd, -1, "cleanup closes container fd");
    assert_eq!(ctx.group_fd, -1, "cleanup closes group fd");
    assert_eq!(ctx.device_fd, -1, "cleanup closes device fd");

    // Exercise cleanup with active bar0, irq_efd, and irq_lock.
    let mut ctx = VfioContext::new();
    {
        let _guard = ctx.irq_lock.lock().unwrap();
    }
    // SAFETY: anonymous mmap with valid arguments; checked for MAP_FAILED.
    let bar = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            TEST_PAGE_SIZE,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(bar, libc::MAP_FAILED);
    ctx.bar0 = bar as *mut u8;
    ctx.bar0_size = TEST_PAGE_SIZE;
    // SAFETY: eventfd with valid arguments.
    ctx.irq_efd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    assert!(ctx.irq_efd >= 0);
    ctx.irq_configured = true;
    ctx.cleanup();
    assert!(
        ctx.bar0.is_null() && ctx.irq_efd == -1 && !ctx.irq_configured,
        "cleanup unmaps BAR0 and releases IRQ"
    );
}

// ---------------------------------------------------------------------------
// DMA and IRQ error paths (port of test_dma_and_irq_error_paths)
// ---------------------------------------------------------------------------

#[test]
fn test_dma_and_irq_error_paths() {
    let _g = suite();
    let logs = Arc::new(Mutex::new(CapturedLogs::default()));
    let mut ctx = VfioContext::new();
    ctx.ops.log = Some(capture_logger(logs.clone()));

    assert_eq!(
        ctx.map_dma(0x1000usize as *mut u8, TEST_PAGE_SIZE, 0),
        Err(-libc::EINVAL),
        "map_dma rejects closed container_fd"
    );
    assert_eq!(
        ctx.unmap_dma(0x10000000, 0),
        Err(-libc::EINVAL),
        "unmap_dma rejects zero size"
    );
    assert_eq!(
        ctx.unmap_dma(0x10000000, TEST_PAGE_SIZE),
        Err(-libc::EINVAL),
        "unmap_dma rejects closed container_fd"
    );
    assert_eq!(
        ctx.setup_msi(),
        Err(-libc::EINVAL),
        "setup_msi rejects closed device_fd"
    );
    // unmask_intx on a fresh context must not crash.
    ctx.unmask_intx();

    let mut pfd = [0; 2];
    // SAFETY: valid writable pointer; write end closed immediately.
    unsafe {
        assert_eq!(libc::pipe2(pfd.as_mut_ptr(), libc::O_CLOEXEC), 0);
        libc::close(pfd[1]);
    }
    ctx.container_fd = pfd[0];
    ctx.device_fd = pfd[0];

    // Non-VFIO fd ioctl failures preserve negative errno and log an error.
    logs.lock().unwrap().count = 0;
    let ret = ctx.map_dma(0x1000usize as *mut u8, TEST_PAGE_SIZE, 0x10000000);
    assert!(ret.is_err(), "map_dma fails cleanly on non-VFIO fd");
    {
        let l = logs.lock().unwrap();
        assert!(l.count > 0, "map_dma logs on non-VFIO fd");
        assert_eq!(l.last_level, Some(VfioLogLevel::Err));
    }

    let ret = ctx.unmap_dma(0x10000000, TEST_PAGE_SIZE);
    assert!(ret.is_err(), "unmap_dma fails cleanly on non-VFIO fd");

    ctx.lock_dma_tracker().count = VFIO_MAX_DMA_REGIONS;
    let ret = ctx.map_dma(0x1000usize as *mut u8, TEST_PAGE_SIZE, 0x10000000);
    assert_eq!(ret, Err(-libc::ENOSPC), "map_dma rejects full DMA table");
    ctx.lock_dma_tracker().count = 0;

    // setup_msi tries MSI, falls back to INTx, and cleans up the eventfd.
    let ret = ctx.setup_msi();
    assert!(ret.is_err(), "setup_msi fails on non-VFIO fd");
    assert_eq!(ctx.irq_efd, -1, "setup_msi cleans up eventfd on failure");
    assert!(!ctx.irq_configured, "setup_msi leaves irq unconfigured");

    // unmask_intx handles active INTx state without crashing.
    ctx.irq_configured = true;
    ctx.irq_index = VFIO_PCI_INTX_IRQ_INDEX;
    ctx.unmask_intx();
    ctx.irq_configured = false;

    ctx.container_fd = -1;
    ctx.device_fd = -1;
    // SAFETY: pfd[0] is a valid open fd owned by this test.
    unsafe { libc::close(pfd[0]) };
}

// ---------------------------------------------------------------------------
// Injected unmap failure (port of test_injected_unmap_failure)
// ---------------------------------------------------------------------------

#[test]
fn test_injected_unmap_failure() {
    let _g = suite();

    let mut ctx = VfioContext::new();
    fill_regions(&mut ctx, 4, 4);

    std::env::set_var("EVERLIVE_TEST_FAIL_UNMAP_DMA", "1");
    ctx.cleanup();
    check_teardown_result(&ctx, "cleanup with injected failure");

    let mut ctx = VfioContext::new();
    fill_regions(&mut ctx, 4, 4);
    ctx.prepare_inherit();
    check_teardown_result(&ctx, "prepare_inherit with injected failure");

    std::env::remove_var("EVERLIVE_TEST_FAIL_UNMAP_DMA");
}

// ---------------------------------------------------------------------------
// BAR0 validation (port of test_bar0_validation)
// ---------------------------------------------------------------------------

#[test]
fn test_bar0_validation() {
    let _g = suite();
    let page = TEST_PAGE_SIZE;
    let bar = 16 * 1024 * 1024;
    let max = VFIO_BAR0_MAX_SIZE as usize;

    assert_eq!(
        VfioContext::validate_bar0_size(page, page, page, max),
        Ok(page),
        "accepts a normal page-sized BAR"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar, bar, page, max),
        Ok(bar),
        "accepts matching page-aligned sizes"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(0, bar, page, max),
        Err(-libc::EINVAL),
        "rejects zero VFIO size"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar, 0, page, max),
        Err(-libc::EINVAL),
        "rejects zero sysfs size"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar + 1, bar, page, max),
        Err(-libc::EINVAL),
        "rejects non-page-aligned VFIO size"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar, bar + 1, page, max),
        Err(-libc::EINVAL),
        "rejects non-page-aligned sysfs size"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(max, max + page, page, max),
        Err(-libc::E2BIG),
        "rejects an absurdly large BAR"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar, bar / 2, page, max),
        Err(-libc::EINVAL),
        "rejects VFIO size larger than sysfs size"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar / 2, bar, page, max),
        Ok(bar / 2),
        "accepts a VFIO window smaller than sysfs"
    );
    assert_eq!(
        VfioContext::validate_bar0_size(bar, bar, 0, max),
        Err(-libc::EINVAL),
        "rejects a zero page size"
    );
}

// ---------------------------------------------------------------------------
// Sysfs, resolve, and init errors (port of test_sysfs_resolve_and_init_errors)
// ---------------------------------------------------------------------------

#[test]
fn test_sysfs_resolve_and_init_errors() {
    let _g = suite();
    let root = format!(
        "{}/everlive-vfio-test-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&root);
    let dev_gc570d = format!("{}/0000:01:00.0", root);
    let dev_gc573 = format!("{}/0000:02:00.0", root);
    std::fs::create_dir_all(&dev_gc570d).unwrap();
    std::fs::create_dir_all(&dev_gc573).unwrap();

    // 1461:0054 subsys 5700 (GC570D) without iommu_group; subsys 5730
    // (GC573) with group 17.
    std::fs::write(format!("{}/vendor", dev_gc570d), "0x1461\n").unwrap();
    std::fs::write(format!("{}/device", dev_gc570d), "0x0054\n").unwrap();
    std::fs::write(format!("{}/subsystem_device", dev_gc570d), "0x5700\n").unwrap();

    std::fs::write(format!("{}/vendor", dev_gc573), "0x1461\n").unwrap();
    std::fs::write(format!("{}/device", dev_gc573), "0x0054\n").unwrap();
    std::fs::write(format!("{}/subsystem_device", dev_gc573), "0x5730\n").unwrap();
    std::fs::write(
        format!("{}/resource", dev_gc573),
        "0x00000000f0000000 0x00000000f0ffffff 0x0000000000040200\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        "/sys/kernel/iommu_groups/17",
        format!("{}/iommu_group", dev_gc573),
    )
    .unwrap();

    // resource0 fallback on the gc570d device.
    let res0 = format!("{}/resource0", dev_gc570d);
    let f = std::fs::File::create(&res0).unwrap();
    f.set_len(8192).unwrap();

    assert_eq!(
        VfioContext::read_iommu_group("0000:02:00.0", Some(&root)),
        17,
        "read_iommu_group parses symlink group 17"
    );
    assert_eq!(
        VfioContext::read_iommu_group("0000:01:00.0", Some(&root)),
        -1,
        "read_iommu_group returns -1 when missing"
    );
    assert_eq!(
        VfioContext::read_iommu_group("", Some(&root)),
        -1,
        "read_iommu_group rejects empty bdf"
    );

    assert_eq!(
        VfioContext::read_sysfs_bar0_size("0000:02:00.0", Some(&root)),
        Ok(16 * 1024 * 1024),
        "read_sysfs_bar0_size parses resource file"
    );
    assert_eq!(
        VfioContext::read_sysfs_bar0_size("0000:01:00.0", Some(&root)),
        Ok(8192),
        "read_sysfs_bar0_size falls back to resource0"
    );
    assert_eq!(
        VfioContext::read_sysfs_bar0_size("0000:99:00.0", Some(&root)),
        Err(-libc::ENODATA),
        "read_sysfs_bar0_size returns -ENODATA when missing"
    );

    let logs = Arc::new(Mutex::new(CapturedLogs::default()));

    // Slug-based auto-discovery isolates GC573 from GC570D.
    let gc573_ops = VfioOps {
        model_slug: Some("gc573".to_string()),
        sysfs_pci_root: Some(root.clone()),
        log: Some(capture_logger(logs.clone())),
        ..Default::default()
    };
    let (bdf, group) = resolve(None, &gc573_ops).expect("resolve selects gc573");
    assert_eq!(bdf, "0000:02:00.0", "resolve selects gc573, skips gc570d");
    assert_eq!(group, 17);

    // Explicit BDF resolve.
    let (bdf, group) = resolve(Some("0000:02:00.0"), &gc573_ops).expect("explicit BDF resolve");
    assert_eq!(bdf, "0000:02:00.0");
    assert_eq!(group, 17, "resolve with explicit BDF reads iommu_group");

    // Missing slug logs error and returns -ENODEV.
    let missing_ops = VfioOps {
        model_slug: Some("gc575".to_string()),
        not_found_msg: Some("No GC575 present".to_string()),
        sysfs_pci_root: Some(root.clone()),
        log: Some(capture_logger(logs.clone())),
        ..Default::default()
    };
    logs.lock().unwrap().count = 0;
    assert_eq!(resolve(None, &missing_ops), Err(-libc::ENODEV));
    {
        let l = logs.lock().unwrap();
        assert_eq!(l.count, 1, "resolve logs exactly one not-found message");
        assert_eq!(l.last_msg, "No GC575 present");
    }

    // Custom find_device callback miss.
    let cb_ops_miss = VfioOps {
        not_found_msg: Some("Custom callback miss".to_string()),
        find_device: Some(Arc::new(|_bdf: &mut String, _group: &mut i32| {
            -libc::ENODEV
        })),
        log: Some(capture_logger(logs.clone())),
        ..Default::default()
    };
    assert_eq!(
        resolve(None, &cb_ops_miss),
        Err(-libc::ENODEV),
        "resolve forwards custom find_device miss"
    );

    // Custom find_device callback hit.
    let cb_ops_hit = VfioOps {
        find_device: Some(Arc::new(|bdf: &mut String, group: &mut i32| {
            *bdf = "0000:99:00.0".to_string();
            *group = 42;
            0
        })),
        ..Default::default()
    };
    let (bdf, group) = resolve(None, &cb_ops_hit).expect("custom find_device hit");
    assert_eq!(bdf, "0000:99:00.0");
    assert_eq!(group, 42);

    // init() rejects a device with no IOMMU group.
    let mut ctx = VfioContext::new();
    ctx.ops = gc573_ops.clone();
    assert_eq!(
        ctx.init(Some("0000:01:00.0")),
        Err(-libc::ENODEV),
        "init rejects device with no IOMMU group"
    );

    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Remaining unit tests (mocked sysfs, defaults, fresh-ctx lifecycle)
// ---------------------------------------------------------------------------

#[test]
fn test_ctx_init_defaults() {
    let _g = suite();
    let ctx = VfioContext::new();
    assert_eq!(ctx.container_fd, -1);
    assert_eq!(ctx.group_fd, -1);
    assert_eq!(ctx.device_fd, -1);
    assert_eq!(ctx.iommu_group, -1);
    assert_eq!(ctx.irq_efd, -1);
    assert!(ctx.bar0.is_null());
    assert_eq!(ctx.bar0_size, 0);
    assert_eq!(ctx.lock_dma_tracker().count, 0);
    assert!(!ctx.irq_configured);
    assert!(!ctx.msi_enabled);
}

#[test]
fn test_read_iommu_group_missing() {
    let _g = suite();
    assert_eq!(
        VfioContext::read_iommu_group("0000:ff:00.0", Some("/nonexistent")),
        -1
    );
    assert_eq!(VfioContext::read_iommu_group("", None), -1);
}

#[test]
fn test_read_iommu_group_mocked() {
    let _g = suite();
    let root = format!(
        "{}/everlive_vfio_iommu_rust_test_{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&root);
    let dev_dir = format!("{}/0000:0a:00.0", root);
    let group_dir = format!("{}/kernel/iommu_groups/42", root);
    std::fs::create_dir_all(&dev_dir).unwrap();
    std::fs::create_dir_all(&group_dir).unwrap();

    std::os::unix::fs::symlink(&group_dir, format!("{}/iommu_group", dev_dir)).unwrap();

    assert_eq!(
        VfioContext::read_iommu_group("0000:0a:00.0", Some(&root)),
        42
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_read_sysfs_bar0_size_missing() {
    let _g = suite();
    assert_eq!(
        VfioContext::read_sysfs_bar0_size("0000:ff:00.0", Some("/nonexistent")),
        Err(-libc::ENODATA)
    );
    assert_eq!(
        VfioContext::read_sysfs_bar0_size("", Some("/nonexistent")),
        Err(-libc::EINVAL)
    );
}

#[test]
fn test_read_sysfs_bar0_size_mocked() {
    let _g = suite();
    let root = format!(
        "{}/everlive_vfio_rust_test_{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&root);
    let dev_dir = format!("{}/0000:0a:00.0", root);
    std::fs::create_dir_all(&dev_dir).unwrap();

    // Mock resource file: BAR0 is 64KB at 0xf7000000-0xf700ffff with
    // non-zero flags (three %llx fields like the real sysfs file).
    std::fs::write(
        format!("{}/resource", dev_dir),
        "0x00000000f7000000 0x00000000f700ffff 0x0000000000040200\n\
         0x0000000000000000 0x0000000000000000 0x0000000000000000\n",
    )
    .unwrap();

    let size = VfioContext::read_sysfs_bar0_size("0000:0a:00.0", Some(&root)).unwrap();
    assert_eq!(size, 0x10000);

    // Zero flags must be rejected (C: matched==3 && flags != 0).
    std::fs::write(
        format!("{}/resource", dev_dir),
        "0x00000000f7000000 0x00000000f700ffff 0x0000000000000000\n",
    )
    .unwrap();
    assert_eq!(
        VfioContext::read_sysfs_bar0_size("0000:0a:00.0", Some(&root)),
        Err(-libc::ENODATA),
        "zero flags fall through to resource0/-ENODATA"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_find_pci_device_missing() {
    let _g = suite();
    assert!(find_pci_device(0x1461, 0x0054, 0x5730, Some("/nonexistent")).is_none());
}

#[test]
fn test_find_pci_device_mocked() {
    let _g = suite();
    let root = format!(
        "{}/everlive_vfio_find_rust_test_{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let _ = std::fs::remove_dir_all(&root);
    let dev_dir = format!("{}/0000:85:00.0", root);
    std::fs::create_dir_all(&dev_dir).unwrap();

    std::fs::write(format!("{}/vendor", dev_dir), "0x1461\n").unwrap();
    std::fs::write(format!("{}/device", dev_dir), "0x0054\n").unwrap();
    std::fs::write(format!("{}/subsystem_device", dev_dir), "0x5730\n").unwrap();

    let found = find_pci_device(0x1461, 0x0054, 0x5730, Some(&root));
    assert_eq!(found.as_deref(), Some("0000:85:00.0"));

    // Wrong subsystem.
    assert!(find_pci_device(0x1461, 0x0054, 0x9999, Some(&root)).is_none());

    // Wrong vendor.
    assert!(find_pci_device(0xffff, 0x0054, 0x5730, Some(&root)).is_none());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_cleanup_on_fresh_ctx() {
    let _g = suite();
    let mut ctx = VfioContext::new();
    ctx.cleanup();
    assert_eq!(ctx.container_fd, -1);
    assert_eq!(ctx.device_fd, -1);
}

#[test]
fn test_prepare_inherit_on_fresh_ctx() {
    let _g = suite();
    let mut ctx = VfioContext::new();
    ctx.prepare_inherit();
    assert_eq!(ctx.lock_dma_tracker().count, 0);
    assert!(ctx.bar0.is_null());
}

#[test]
fn test_unmap_bar_on_fresh_ctx() {
    let _g = suite();
    let mut ctx = VfioContext::new();
    ctx.unmap_bar();
    assert!(ctx.bar0.is_null());
    assert_eq!(ctx.bar0_size, 0);
}

#[test]
fn test_release_irq_on_fresh_ctx() {
    let _g = suite();
    let mut ctx = VfioContext::new();
    ctx.release_irq();
    assert!(!ctx.irq_configured);
    assert!(!ctx.msi_enabled);
    assert_eq!(ctx.irq_efd, -1);
}
