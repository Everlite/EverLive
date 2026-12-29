// SPDX-License-Identifier: GPL-2.0-only
//! The `export_shims!` macro: generates the complete set of interposed
//! `#[no_mangle] extern "C"` symbols in a per-card cdylib crate, bound to
//! that crate's card descriptor.

/// Generate the complete set of interposed `#[no_mangle] extern "C"`
/// symbols, bound to the given card descriptor.
///
/// Two variants:
/// * `export_shims!(&CARD)` — the full interposer surface, including the
///   `readdir`/`readdir64` wrappers. This mirrors the C *test* DSOs built
///   by `tests/Makefile` (no `-fvisibility=hidden`) and is what the ported
///   `tests/run_v4l2_preload.sh` matrix runs against
///   (`everlive-v4l2-*-test` crates).
/// * `export_shims!(&CARD, no_dirent)` — omits `readdir`/`readdir64`, so
///   the dynamic export surface equals
///   `tools/libeverlive-core/abi/v4l2_shim.syms` exactly (48 symbols), the
///   set `tools/check_abi.py` enforces and the C *production* DSOs export
///   (their `readdir` definition lacks `EVERLIVE_API` and is hidden by
///   `-fvisibility=hidden`). Used by the production `everlive-v4l2-*`
///   crates. The export surface is controlled at the source level because
///   rustc generates its own cdylib version script from the crate's
///   `#[no_mangle]` symbols, which lld prioritises over user-supplied
///   `--version-script` link args.
///
/// The invoking crate (a cdylib) must:
/// * have `#![allow(invalid_runtime_symbol_definitions)]` at its crate root
///   (the variadic libc entry points use fixed-signature definitions — see
///   the crate-level documentation of `everlive-v4l2-preload` for the ABI
///   justification),
/// * depend on this crate (which re-exports `libc`).
///
/// # Safety
/// The generated functions are C ABI entry points called by the dynamic
/// linker with the platform C calling convention; their contracts are the
/// standard libc/libv4l2 contracts for each symbol.
#[macro_export]
macro_rules! export_shims {
    (@dirent $card:expr) => {
        /// # Safety
        /// C ABI entry point; `dirp` must be a valid `DIR *`.
        #[no_mangle]
        pub unsafe extern "C" fn readdir(
            dirp: *mut $crate::libc::DIR,
        ) -> *mut $crate::libc::dirent {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::readdir_impl($card, dirp) }
        }

        /// # Safety
        /// C ABI entry point; `dirp` must be a valid `DIR *`.
        #[no_mangle]
        pub unsafe extern "C" fn readdir64(
            dirp: *mut $crate::libc::DIR,
        ) -> *mut $crate::libc::dirent64 {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::readdir64_impl($card, dirp) }
        }
    };
    (@rest $card:expr) => {
        /// # Safety
        /// C ABI entry point; `name` must be a valid NUL-terminated string.
        #[no_mangle]
        pub unsafe extern "C" fn opendir(
            name: *const $crate::libc::c_char,
        ) -> *mut $crate::libc::DIR {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::opendir_impl($card, name) }
        }

        /// # Safety
        /// C ABI entry point; `dirp` must be a valid `DIR *`.
        #[no_mangle]
        pub unsafe extern "C" fn closedir(dirp: *mut $crate::libc::DIR) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::closedir_impl($card, dirp) }
        }

        /// # Safety
        /// C ABI entry point; `path`/`buf` follow the stat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn stat(
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::stat_impl($card, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; `path`/`buf` follow the lstat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn lstat(
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::lstat_impl($card, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; `buf` follows the fstat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn fstat(
            fd: $crate::libc::c_int,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fstat_impl($card, fd, buf) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the fstatat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn fstatat(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fstatat_impl($card, dirfd, pathname, buf, flags) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the access(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn access(
            pathname: *const $crate::libc::c_char,
            mode: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::access_impl($card, pathname, mode) }
        }

        /// # Safety
        /// C ABI entry point; `pathname`/`mode` must be valid NUL-terminated
        /// strings.
        #[no_mangle]
        pub unsafe extern "C" fn fopen(
            pathname: *const $crate::libc::c_char,
            mode: *const $crate::libc::c_char,
        ) -> *mut $crate::libc::FILE {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fopen_impl($card, pathname, mode) }
        }

        /// # Safety
        /// C ABI entry point; `pathname`/`mode` must be valid NUL-terminated
        /// strings.
        #[no_mangle]
        pub unsafe extern "C" fn fopen64(
            pathname: *const $crate::libc::c_char,
            mode: *const $crate::libc::c_char,
        ) -> *mut $crate::libc::FILE {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fopen64_impl($card, pathname, mode) }
        }

        /// # Safety
        /// C ABI entry point. Fixed-signature definition of the variadic
        /// open(2): `mode` is only used when `flags` contains O_CREAT, in
        /// which case POSIX guarantees the caller passed it.
        #[no_mangle]
        pub unsafe extern "C" fn open(
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
            mode: $crate::libc::mode_t,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::open_impl($card, pathname, flags, mode) }
        }

        /// # Safety
        /// C ABI entry point; see `open` for the fixed-signature rationale.
        #[no_mangle]
        pub unsafe extern "C" fn open64(
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
            mode: $crate::libc::mode_t,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::open64_impl($card, pathname, flags, mode) }
        }

        /// # Safety
        /// C ABI entry point; see `open` for the fixed-signature rationale.
        #[no_mangle]
        pub unsafe extern "C" fn openat(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
            mode: $crate::libc::mode_t,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::openat_impl($card, dirfd, pathname, flags, mode) }
        }

        /// # Safety
        /// C ABI entry point; see `open` for the fixed-signature rationale.
        #[no_mangle]
        pub unsafe extern "C" fn openat64(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
            mode: $crate::libc::mode_t,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::openat64_impl($card, dirfd, pathname, flags, mode) }
        }

        /// # Safety
        /// C ABI entry point; `fd` follows the close(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn close(fd: $crate::libc::c_int) -> $crate::libc::c_int {
            $crate::close_impl($card, fd)
        }

        /// # Safety
        /// C ABI entry point; `buffer` must be writable for `count` bytes.
        #[no_mangle]
        pub unsafe extern "C" fn read(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::read_impl($card, fd, buffer, count) }
        }

        /// # Safety
        /// C ABI entry point; fortify __read_chk contract.
        #[no_mangle]
        pub unsafe extern "C" fn __read_chk(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
            buflen: usize,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::read_chk_impl($card, fd, buffer, count, buflen) }
        }

        /// # Safety
        /// C ABI entry point; `buffer` must be writable for `count` bytes.
        #[no_mangle]
        pub unsafe extern "C" fn pread(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
            offset: $crate::libc::off_t,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::pread_impl($card, fd, buffer, count, offset as i64) }
        }

        /// # Safety
        /// C ABI entry point; fortify __pread_chk contract.
        #[no_mangle]
        pub unsafe extern "C" fn __pread_chk(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
            offset: $crate::libc::off_t,
            buflen: usize,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::pread_chk_impl($card, fd, buffer, count, offset as i64, buflen) }
        }

        /// # Safety
        /// C ABI entry point; fortify __pread64_chk contract.
        #[no_mangle]
        pub unsafe extern "C" fn __pread64_chk(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
            offset: i64,
            buflen: usize,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::pread64_chk_impl($card, fd, buffer, count, offset, buflen) }
        }

        /// # Safety
        /// C ABI entry point; pread64 alias (off64_t == off_t on x86_64).
        #[no_mangle]
        pub unsafe extern "C" fn pread64(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            count: usize,
            offset: i64,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::pread_impl($card, fd, buffer, count, offset) }
        }

        /// # Safety
        /// C ABI entry point. Fixed-signature definition of the variadic
        /// ioctl(2): the argument pointer is forwarded to the real ioctl
        /// exactly as it would arrive without this shim.
        #[no_mangle]
        pub unsafe extern "C" fn ioctl(
            fd: $crate::libc::c_int,
            request: $crate::libc::c_ulong,
            arg: *mut $crate::libc::c_void,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::ioctl_impl($card, fd, request, arg) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the mmap(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn mmap(
            addr: *mut $crate::libc::c_void,
            length: usize,
            prot: $crate::libc::c_int,
            flags: $crate::libc::c_int,
            fd: $crate::libc::c_int,
            offset: $crate::libc::off_t,
        ) -> *mut $crate::libc::c_void {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::mmap_impl($card, addr, length, prot, flags, fd, offset as i64) }
        }

        /// # Safety
        /// C ABI entry point; mmap64 alias (off64_t == off_t on x86_64).
        #[no_mangle]
        pub unsafe extern "C" fn mmap64(
            addr: *mut $crate::libc::c_void,
            length: usize,
            prot: $crate::libc::c_int,
            flags: $crate::libc::c_int,
            fd: $crate::libc::c_int,
            offset: i64,
        ) -> *mut $crate::libc::c_void {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::mmap_impl($card, addr, length, prot, flags, fd, offset) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the munmap(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn munmap(
            addr: *mut $crate::libc::c_void,
            length: usize,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::munmap_impl($card, addr, length) }
        }

        /// # Safety
        /// C ABI entry point; see `open` for the fixed-signature rationale.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_open(
            file: *const $crate::libc::c_char,
            oflag: $crate::libc::c_int,
            mode: $crate::libc::mode_t,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::v4l2_open_impl($card, file, oflag, mode) }
        }

        /// # Safety
        /// C ABI entry point; libv4l2 v4l2_fd_open contract.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_fd_open(
            fd: $crate::libc::c_int,
            v4l2_flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            $crate::v4l2_fd_open_impl($card, fd, v4l2_flags)
        }

        /// # Safety
        /// C ABI entry point; libv4l2 v4l2_close contract.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_close(fd: $crate::libc::c_int) -> $crate::libc::c_int {
            $crate::v4l2_close_impl($card, fd)
        }

        /// # Safety
        /// C ABI entry point; libv4l2 v4l2_dup contract.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_dup(fd: $crate::libc::c_int) -> $crate::libc::c_int {
            $crate::v4l2_dup_impl($card, fd)
        }

        /// # Safety
        /// C ABI entry point; see `ioctl` for the fixed-signature rationale.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_ioctl(
            fd: $crate::libc::c_int,
            request: $crate::libc::c_ulong,
            arg: *mut $crate::libc::c_void,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::v4l2_ioctl_impl($card, fd, request, arg) }
        }

        /// # Safety
        /// C ABI entry point; `buffer` must be writable for `n` bytes.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_read(
            fd: $crate::libc::c_int,
            buffer: *mut $crate::libc::c_void,
            n: usize,
        ) -> isize {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::v4l2_read_impl($card, fd, buffer, n) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the mmap(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_mmap(
            start: *mut $crate::libc::c_void,
            length: usize,
            prot: $crate::libc::c_int,
            flags: $crate::libc::c_int,
            fd: $crate::libc::c_int,
            offset: i64,
        ) -> *mut $crate::libc::c_void {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::v4l2_mmap_impl($card, start, length, prot, flags, fd, offset) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the munmap(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn v4l2_munmap(
            start: *mut $crate::libc::c_void,
            length: usize,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::v4l2_munmap_impl($card, start, length) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the stat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn stat64(
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::stat64_impl($card, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the lstat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn lstat64(
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::lstat64_impl($card, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the fstat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn fstat64(
            fd: $crate::libc::c_int,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fstat64_impl($card, fd, buf) }
        }

        /// # Safety
        /// C ABI entry point; arguments follow the fstatat(2) contract.
        #[no_mangle]
        pub unsafe extern "C" fn fstatat64(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fstatat64_impl($card, dirfd, pathname, buf, flags) }
        }

        /// # Safety
        /// C ABI entry point; legacy __xstat contract.
        #[no_mangle]
        pub unsafe extern "C" fn __xstat(
            ver: $crate::libc::c_int,
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::xstat_impl($card, ver, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __xstat64 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __xstat64(
            ver: $crate::libc::c_int,
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::xstat64_impl($card, ver, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __lxstat contract.
        #[no_mangle]
        pub unsafe extern "C" fn __lxstat(
            ver: $crate::libc::c_int,
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::lxstat_impl($card, ver, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __lxstat64 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __lxstat64(
            ver: $crate::libc::c_int,
            path: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::lxstat64_impl($card, ver, path, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __fxstat contract.
        #[no_mangle]
        pub unsafe extern "C" fn __fxstat(
            ver: $crate::libc::c_int,
            fd: $crate::libc::c_int,
            buf: *mut $crate::libc::stat,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fxstat_impl($card, ver, fd, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __fxstat64 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __fxstat64(
            ver: $crate::libc::c_int,
            fd: $crate::libc::c_int,
            buf: *mut $crate::libc::stat64,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fxstat64_impl($card, ver, fd, buf) }
        }

        /// # Safety
        /// C ABI entry point; legacy __fxstatat contract.
        #[no_mangle]
        pub unsafe extern "C" fn __fxstatat(
            ver: $crate::libc::c_int,
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fxstatat_impl($card, ver, dirfd, pathname, buf, flags) }
        }

        /// # Safety
        /// C ABI entry point; legacy __fxstatat64 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __fxstatat64(
            ver: $crate::libc::c_int,
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            buf: *mut $crate::libc::stat64,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::fxstatat64_impl($card, ver, dirfd, pathname, buf, flags) }
        }

        /// # Safety
        /// C ABI entry point; fortify __open_2 contract (no mode argument).
        #[no_mangle]
        pub unsafe extern "C" fn __open_2(
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::open_2_impl($card, pathname, flags) }
        }

        /// # Safety
        /// C ABI entry point; fortify __open64_2 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __open64_2(
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::open64_2_impl($card, pathname, flags) }
        }

        /// # Safety
        /// C ABI entry point; fortify __openat_2 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __openat_2(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::openat_2_impl($card, dirfd, pathname, flags) }
        }

        /// # Safety
        /// C ABI entry point; fortify __openat64_2 contract.
        #[no_mangle]
        pub unsafe extern "C" fn __openat64_2(
            dirfd: $crate::libc::c_int,
            pathname: *const $crate::libc::c_char,
            flags: $crate::libc::c_int,
        ) -> $crate::libc::c_int {
            // SAFETY: forwarded C ABI contract.
            unsafe { $crate::openat64_2_impl($card, dirfd, pathname, flags) }
        }
    };
    ($card:expr) => {
        $crate::export_shims!(@dirent $card);
        $crate::export_shims!(@rest $card);
    };
    ($card:expr, no_dirent) => {
        $crate::export_shims!(@rest $card);
    };
}
