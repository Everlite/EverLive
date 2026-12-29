// SPDX-License-Identifier: GPL-2.0-only
//! HDR10/HLG to SDR tonemapping for the EverLive streamer.
//!
//! Faithful port of `tools/opengc573-userd/src/gc573_user_hdr.c`
//! (exp/native-framegen). The FPGA delivers BT.2020 YCbCr with the transfer
//! function untouched, so an HDR source arrives as PQ- or HLG-encoded YUYV;
//! interpreting that as BT.709 gamma gives the washed-out picture from
//! issue #42. The whole transfer chain (EOTF, tonemap, SDR OETF,
//! limited-range scaling) collapses into a single 256-entry luma table
//! indexed by the byte that is already there, plus a constant 2x2 chroma
//! matrix for the BT.2020 -> BT.709 conversion: one table lookup and four
//! multiplies per two pixels, memory-bandwidth bound (~1-3 ms at 1440p).
//!
//! Differences from C, all semantics-preserving:
//! - C file-scope globals live in [`HdrState`] behind a `Mutex`. The C
//!   code races between the render thread's tonemap and the IPC thread's
//!   set_mode; the mutex makes the port race-free (a mid-frame LUT rebuild
//!   tearing in C is a bug, not behavior to preserve). The lock is held
//!   for the whole tonemap call; set_mode is rare, so contention is
//!   bounded by one frame pass (~1-3 ms).
//! - `hdr_tonemap_yuyv` takes `&mut [u8]` and validates the buffer length
//!   (C trusts width*height*2 and would read/write out of bounds — UB).
//! - Floating-point parity strategy (verified against the C build):
//!   - The C Makefile uses `-O2` with baseline `-march=x86-64`: no FMA
//!     contraction (zero `vfmadd` in gc573_user_hdr.o), so every C float
//!     operation rounds separately and Rust's separate f32/f64 ops match
//!     bit-for-bit.
//!   - C's `HDR_C_OFFSET` is the double literal `128.0` (no `f` suffix):
//!     the final chroma addition is promoted to f64 and rounds back to
//!     f32 at the `clamp_chroma(float)` parameter. Mirrored explicitly.
//!   - `pow`/`exp`/`log` resolve to the same glibc libm functions that
//!     Rust's `f64::powf`/`exp`/`ln` lower to on Linux; GCC's MPFR
//!     constant folding was verified bit-identical to glibc's runtime
//!     results for the folded constants in this file.

use std::sync::{Mutex, MutexGuard};

pub const HDR_LUT_SIZE: usize = 256;
/// Y and Cb/Cr use limited range in the FPGA output (C: double literals).
const HDR_Y_OFFSET: f64 = 16.0;
const HDR_Y_RANGE: f64 = 219.0;
const HDR_C_OFFSET: f64 = 128.0;
const HDR_C_MIN: i32 = 16;
const HDR_C_MAX: i32 = 240;

/// Saturation trim for the BT.2020 -> BT.709 gamut reduction (C: `1.15f`).
const HDR_SATURATION: f32 = 1.15;

/// BT.2020 -> BT.709 (linear light), ITU-R BT.2087.
const K_MATRIX_2020_TO_709: [[f64; 3]; 3] = [
    [1.6605, -0.5876, -0.0728],
    [-0.1246, 1.1329, -0.0083],
    [-0.0182, -0.1006, 1.1187],
];
const K_Y709: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// Port of `enum gc573_hdr_type`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum HdrType {
    #[default]
    Sdr = 0,
    /// SMPTE ST 2084 (HDR10).
    Pq = 1,
    /// Hybrid Log-Gamma (BT.2100).
    Hlg = 2,
}

/// Port of the C file-scope globals. `Default`/`new` mirror the C
/// initializers (`g_exposure = 1.0f`, everything else zero).
pub struct HdrState {
    y_lut: [u8; HDR_LUT_SIZE],
    cb_cb: f32,
    cb_cr: f32,
    cr_cb: f32,
    cr_cr: f32,
    active: bool,
    hdr_type: HdrType,
    exposure: f32,
    init_done: bool,
    /// C: function-local `static double white_scale` in tonemap_encode,
    /// lazily initialized on first call with 0.0 as the sentinel.
    white_scale: f64,
}

impl HdrState {
    const fn new() -> Self {
        HdrState {
            y_lut: [0; HDR_LUT_SIZE],
            cb_cb: 0.0,
            cb_cr: 0.0,
            cr_cb: 0.0,
            cr_cr: 0.0,
            active: false,
            hdr_type: HdrType::Sdr,
            exposure: 1.0,
            init_done: false,
            white_scale: 0.0,
        }
    }
}

static STATE: Mutex<HdrState> = Mutex::new(HdrState::new());

fn state() -> MutexGuard<'static, HdrState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Transfer functions
// ---------------------------------------------------------------------------

/// SMPTE ST 2084 EOTF: normalised signal -> cd/m^2.
fn pq_eotf(n: f64) -> f64 {
    let m1 = 2610.0 / 16384.0;
    let m2 = 2523.0 / 32.0;
    let c1 = 3424.0 / 4096.0;
    let c2 = 2413.0 / 128.0;
    let c3 = 2392.0 / 128.0;
    let p = n.powf(1.0 / m2);
    let mut num = p - c1;
    let den = c2 - c3 * p;

    // Kept as C's comparison form: f64::max would substitute the non-NaN
    // operand, changing NaN semantics (C keeps NaN here).
    if num < 0.0 {
        num = 0.0;
    }
    if den <= 0.0 {
        return 10000.0;
    }

    10000.0 * (num / den).powf(1.0 / m1)
}

/// BT.2100 HLG inverse OETF: normalised signal -> linear (1.0 = 1000 cd/m^2).
fn hlg_eotf(e: f64) -> f64 {
    let a = 0.17883277f64;
    let b = 1.0 - 4.0 * a;
    let c = 0.5 - a * (4.0 * a).ln();

    if e <= 0.5 {
        return e * e / 3.0;
    }
    (((e - c) / a).exp() + b) / 12.0
}

/// Filmic curve (John Hable / Uncharted 2 fit).
fn hable_partial(x: f64) -> f64 {
    let a = 0.15f64; // Shoulder strength
    let b = 0.50f64; // Linear strength
    let c = 0.10f64; // Linear angle
    let d = 0.20f64; // Toe strength
    let e = 0.02f64; // Toe numerator
    let f = 0.30f64; // Toe denominator

    ((x * (a * x + c * b) + d * e) / (x * (a * x + b) + d * f)) - (e / f)
}

/// Hable curve followed by the BT.709 OETF. `white_scale` keeps C's
/// function-local static lazy initialization (sentinel 0.0).
fn tonemap_encode(st: &mut HdrState, x: f64, exposure: f64) -> f64 {
    if st.white_scale == 0.0 {
        st.white_scale = 1.0 / hable_partial(11.2);
    }

    let mut x = x;
    x *= 2.0 * exposure;
    if x <= 0.0 {
        return 0.0;
    }

    // C: `if (m < 0.0) m = 0.0; if (m > 1.0) m = 1.0;` — clamp() matches
    // for all reachable inputs (m > 0 here; NaN passes through in both).
    let m = (hable_partial(x) * st.white_scale).clamp(0.0, 1.0);

    if m < 0.018 {
        return 4.5 * m;
    }
    1.099 * m.powf(0.45) - 0.099
}

/// Port of `hdr_build_lut`.
fn build_lut(st: &mut HdrState, hdr_type: HdrType, exposure: f64) {
    for i in 0..HDR_LUT_SIZE {
        // Finite by construction (i in 0..256); clamp() matches C's
        // two comparisons exactly.
        let n = ((i as f64 - HDR_Y_OFFSET) / HDR_Y_RANGE).clamp(0.0, 1.0);

        let out = if hdr_type == HdrType::Sdr {
            let linear = n.powf(2.2) * exposure;
            if linear <= 0.0 {
                0.0
            } else {
                // Kept as C's ternary: f64::min would substitute the
                // non-NaN operand, changing NaN semantics.
                let clamped = if linear > 1.0 { 1.0 } else { linear };
                clamped.powf(1.0 / 2.2)
            }
        } else {
            let linear = if hdr_type == HdrType::Pq {
                pq_eotf(n) / 203.0 // ITU-R BT.2408 reference white: 203 cd/m^2
            } else {
                hlg_eotf(n) * 3.5
            };
            tonemap_encode(st, linear, exposure)
        };
        // C: `if (out < 0.0) out = 0.0; if (out > 1.0) out = 1.0;` —
        // clamp() matches (NaN passes through in both; a -0.0 vs +0.0
        // difference would not change the final LUT byte).
        let out = out.clamp(0.0, 1.0);

        // C: (uint8_t)(...) truncates toward zero; the value is in
        // [16, 235.5] so Rust's `as u8` matches exactly.
        st.y_lut[i] = (HDR_Y_OFFSET + out * HDR_Y_RANGE + 0.5) as u8;
    }
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Port of `gc573_hdr_init`: precompute the static BT.2020 -> BT.709
/// chroma matrix. Idempotent.
fn init_locked(st: &mut HdrState) {
    if st.init_done {
        return;
    }

    // w = M^T * y709: the BT.709 luma of the converted primaries.
    // Accumulation order (j ascending) matches C exactly.
    let mut w = [0.0f64; 3];
    let mut a_b = [0.0f64; 3];
    let mut a_r = [0.0f64; 3];
    for i in 0..3 {
        for j in 0..3 {
            w[i] += K_MATRIX_2020_TO_709[j][i] * K_Y709[j];
        }
    }

    for i in 0..3 {
        a_b[i] = K_MATRIX_2020_TO_709[2][i] - w[i];
        a_r[i] = K_MATRIX_2020_TO_709[0][i] - w[i];
    }

    /*
     * With R' = Y' + 1.5816 Cr', B' = Y' + 1.9404 Cb' and
     * G' = Y' - 0.6129 Cr' - 0.1697 Cb', the Y' term cancels because every
     * row of M sums to 1, leaving a pure 2x2 chroma transform.
     * C casts the double results to float (round-to-nearest); `as f32`
     * matches.
     */
    st.cb_cb = ((-0.1697 * a_b[1] + 1.9404 * a_b[2]) / 1.8556) as f32;
    st.cb_cr = ((1.5816 * a_b[0] - 0.6129 * a_b[1]) / 1.8556) as f32;
    st.cr_cb = ((-0.1697 * a_r[1] + 1.9404 * a_r[2]) / 1.5748) as f32;
    st.cr_cr = ((1.5816 * a_r[0] - 0.6129 * a_r[1]) / 1.5748) as f32;

    st.init_done = true;
}

/// Port of `gc573_hdr_init`.
pub fn hdr_init() {
    let mut st = state();
    init_locked(&mut st);
}

/// Port of `gc573_hdr_set_mode`: select the transfer function and rebuild
/// the LUT. Rebuilding the 256-entry table only happens when the signal or
/// the exposure changes.
pub fn hdr_set_mode(hdr_type: HdrType, exposure: f32) {
    let mut st = state();
    if !st.init_done {
        init_locked(&mut st);
    }

    // C: `if (exposure < 0.25f) exposure = 0.25f; if (exposure > 4.0f)
    // exposure = 4.0f;` — clamp() matches for all inputs (NaN passes
    // through in both; -0.0 clamps to 0.25 in both).
    let exposure = exposure.clamp(0.25, 4.0);

    let active = hdr_type != HdrType::Sdr || (exposure - 1.0f32).abs() > 0.01;

    if hdr_type == st.hdr_type && exposure == st.exposure {
        st.active = active;
        return;
    }

    st.hdr_type = hdr_type;
    st.exposure = exposure;
    st.active = active;

    if active {
        build_lut(&mut st, hdr_type, exposure as f64);
    }
}

/// Port of `gc573_hdr_active`.
pub fn hdr_active() -> bool {
    state().active
}

/// Port of `gc573_hdr_label`: short human readable status for OSD/log.
pub fn hdr_label() -> &'static str {
    let st = state();
    if !st.active {
        return "SDR";
    }

    match st.hdr_type {
        HdrType::Pq => "HDR10 -> SDR Tonemapped",
        HdrType::Hlg => "HLG -> SDR Tonemapped",
        HdrType::Sdr => "SDR",
    }
}

/// Port of `clamp_chroma`. C: `int v = (int)(value + 0.5f);` truncates
/// toward zero; the values here are small enough that Rust's saturating
/// float->int cast matches exactly.
fn clamp_chroma(value: f32) -> u8 {
    // Integer clamp: exactly C's two comparisons for all i32 values.
    let v = ((value + 0.5f32) as i32).clamp(HDR_C_MIN, HDR_C_MAX);
    v as u8
}

/// Port of `gc573_hdr_tonemap_yuyv`: tonemap a packed YUYV frame in place.
///
/// Safe to call from the render thread; touches only the frame buffer.
/// Unlike C, the slice length is validated (C would read/write out of
/// bounds on a short buffer — UB); a short buffer is left untouched.
pub fn hdr_tonemap_yuyv(frame: &mut [u8], width: u32, height: u32) {
    let st = state();
    if !st.active || width < 2 || height == 0 {
        return;
    }

    // Width is always even for YUYV; a trailing odd pixel is not reachable.
    let macropixels = (width as usize / 2) * height as usize;
    let Some(byte_len) = macropixels.checked_mul(4) else {
        return;
    };
    if frame.len() < byte_len {
        return;
    }

    if st.hdr_type == HdrType::Sdr {
        for i in 0..macropixels {
            let p = &mut frame[i * 4..i * 4 + 4];
            p[0] = st.y_lut[p[0] as usize];
            p[2] = st.y_lut[p[2] as usize];
        }
        return;
    }

    for i in 0..macropixels {
        let p = &mut frame[i * 4..i * 4 + 4];
        // C: `float cb = (float)p[1] - HDR_C_OFFSET;` — HDR_C_OFFSET is a
        // double literal, so the subtraction is promoted to f64 and rounds
        // back to f32. The values are small integers so this is exact
        // either way; written in f64 to mirror the C promotion.
        let cb = (p[1] as f64 - HDR_C_OFFSET) as f32;
        let cr = (p[3] as f64 - HDR_C_OFFSET) as f32;

        p[0] = st.y_lut[p[0] as usize];
        p[2] = st.y_lut[p[2] as usize];
        // C: clamp_chroma((g_cb_cb * cb + g_cb_cr * cr) * HDR_SATURATION
        //                 + HDR_C_OFFSET)
        // - the multiply-add is f32 with separate rounding (no FMA on the
        //   C build's baseline -march=x86-64; verified zero vfmadd);
        // - * HDR_SATURATION is f32 (1.15f has the f suffix);
        // - + HDR_C_OFFSET is f64 (128.0 has no f suffix): the f32 product
        //   is promoted, added in f64, and rounded back to f32 at the
        //   clamp_chroma parameter. Mirrored explicitly.
        let sum = st.cb_cb * cb + st.cb_cr * cr;
        let scaled = sum * HDR_SATURATION;
        p[1] = clamp_chroma((scaled as f64 + HDR_C_OFFSET) as f32);
        let sum = st.cr_cb * cb + st.cr_cr * cr;
        let scaled = sum * HDR_SATURATION;
        p[3] = clamp_chroma((scaled as f64 + HDR_C_OFFSET) as f32);
    }
}

// ---------------------------------------------------------------------------
// Differential-harness accessors (not part of the C API)
// ---------------------------------------------------------------------------

/// Snapshot of the 256-entry luma LUT.
#[doc(hidden)]
pub fn hdr_lut_snapshot() -> [u8; HDR_LUT_SIZE] {
    state().y_lut
}

/// Snapshot of the 2x2 chroma matrix (cb_cb, cb_cr, cr_cb, cr_cr).
#[doc(hidden)]
pub fn hdr_matrix_snapshot() -> (f32, f32, f32, f32) {
    let st = state();
    (st.cb_cb, st.cb_cr, st.cr_cb, st.cr_cr)
}

/// Snapshot of (active, type, exposure, init_done, white_scale).
#[doc(hidden)]
pub fn hdr_state_snapshot() -> (bool, HdrType, f32, bool, f64) {
    let st = state();
    (
        st.active,
        st.hdr_type,
        st.exposure,
        st.init_done,
        st.white_scale,
    )
}

/// Direct access to the PQ EOTF for differential testing.
#[doc(hidden)]
pub fn pq_eotf_for_test(n: f64) -> f64 {
    pq_eotf(n)
}

/// Direct access to the HLG EOTF for differential testing.
#[doc(hidden)]
pub fn hlg_eotf_for_test(e: f64) -> f64 {
    hlg_eotf(e)
}

/// Direct access to the Hable curve for differential testing.
#[doc(hidden)]
pub fn hable_partial_for_test(x: f64) -> f64 {
    hable_partial(x)
}

/// Direct access to tonemap_encode (with the C lazy white_scale init).
#[doc(hidden)]
pub fn tonemap_encode_for_test(x: f64, exposure: f64) -> f64 {
    let mut st = state();
    tonemap_encode(&mut st, x, exposure)
}

/// Direct access to clamp_chroma for differential testing.
#[doc(hidden)]
pub fn clamp_chroma_for_test(value: f32) -> u8 {
    clamp_chroma(value)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Serialize tests that depend on the global state (cargo runs tests
    /// in parallel threads; the public API locks per call, not per test
    /// sequence).
    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn pq_eotf_known_points() {
        assert_eq!(pq_eotf(0.0), 0.0);
        assert_eq!(pq_eotf(1.0), 10000.0);
        // Monotonic non-decreasing on [0, 1].
        let mut prev = 0.0f64;
        for i in 0..=1000 {
            let v = pq_eotf(i as f64 / 1000.0);
            assert!(v >= prev, "pq_eotf not monotonic at {}", i);
            prev = v;
        }
    }

    #[test]
    fn hlg_eotf_known_points() {
        assert_eq!(hlg_eotf(0.0), 0.0);
        // e <= 0.5 branch: e^2/3.
        assert_eq!(hlg_eotf(0.5), 0.25 / 3.0);
        // Continuous at the 0.5 boundary (both branches agree to ~1e-15).
        let lo = hlg_eotf(0.5);
        let hi = hlg_eotf(0.5 + 1e-12);
        assert!((hi - lo).abs() < 1e-9);
        // Monotonic non-decreasing on [0, 1].
        let mut prev = 0.0f64;
        for i in 0..=1000 {
            let v = hlg_eotf(i as f64 / 1000.0);
            assert!(v >= prev, "hlg_eotf not monotonic at {}", i);
            prev = v;
        }
    }

    #[test]
    fn hable_partial_shape() {
        // hable_partial(0) = (d*e)/(d*f) - e/f = e/f - e/f = 0.
        assert_eq!(hable_partial(0.0), 0.0);
        // Strictly increasing for x > 0.
        let mut prev = hable_partial(0.0);
        for i in 1..=1000 {
            let v = hable_partial(i as f64 / 100.0);
            assert!(v > prev, "hable_partial not increasing at {}", i);
            prev = v;
        }
    }

    #[test]
    fn tonemap_encode_bounds() {
        let _g = serial();
        // x <= 0 -> 0.
        assert_eq!(tonemap_encode_for_test(0.0, 1.0), 0.0);
        assert_eq!(tonemap_encode_for_test(-1.0, 1.0), 0.0);
        // Output stays within [0, 1] across a wide grid.
        for xi in 0..=200 {
            let x = xi as f64 / 20.0;
            for e in [0.25f64, 0.5, 1.0, 2.0, 4.0] {
                let v = tonemap_encode_for_test(x, e);
                assert!((0.0..=1.0).contains(&v), "out of range: {v} at {x}/{e}");
            }
        }
    }

    #[test]
    fn init_computes_matrix_once() {
        let _g = serial();
        hdr_init();
        let m1 = hdr_matrix_snapshot();
        let (_, _, _, init_done, _) = hdr_state_snapshot();
        assert!(init_done);
        // Idempotent: a second init changes nothing.
        hdr_init();
        let m2 = hdr_matrix_snapshot();
        assert_eq!(m1, m2);
        // Bit patterns verified against the C gc573_user_hdr.c build
        // (differential harness /tmp/hdrdiff, 850/850 lines identical).
        assert_eq!(m1.0.to_bits(), 0x3f96e85a);
        assert_eq!(m1.1.to_bits(), 0x3c924bfb);
        assert_eq!(m1.2.to_bits(), 0xbcd8ae30);
        assert_eq!(m1.3.to_bits(), 0x3ff2c16f);
    }

    /// LUT spot values verified against the C build (differential harness).
    #[test]
    fn lut_matches_c_reference() {
        let _g = serial();
        // (type, exposure, lut[0], lut[16], lut[17], lut[128], lut[129],
        //  lut[235], lut[255]) — from /tmp/hdrdiff c_out.txt.
        let cases: [(HdrType, f32, [u8; 7]); 3] = [
            (HdrType::Sdr, 2.0, [16, 16, 17, 169, 171, 235, 235]),
            (HdrType::Pq, 1.0, [16, 16, 16, 136, 138, 235, 235]),
            (HdrType::Hlg, 1.0, [16, 16, 16, 112, 113, 222, 222]),
        ];
        for (t, e, expected) in cases {
            hdr_set_mode(t, e);
            let lut = hdr_lut_snapshot();
            let got = [
                lut[0], lut[16], lut[17], lut[128], lut[129], lut[235], lut[255],
            ];
            assert_eq!(got, expected, "LUT mismatch for {t:?}/{e}");
        }
    }

    /// C quirk verified differentially: set_mode(SDR, 1.0) from an active
    /// HDR mode deactivates the pass but leaves the previous LUT in place
    /// (no rebuild on the inactive path).
    #[test]
    fn inactive_sdr_keeps_stale_lut() {
        let _g = serial();
        hdr_set_mode(HdrType::Hlg, 0.25);
        let hlg_lut = hdr_lut_snapshot();
        assert!(hdr_active());

        hdr_set_mode(HdrType::Sdr, 1.0);
        assert!(!hdr_active());
        assert_eq!(hdr_lut_snapshot(), hlg_lut);
    }

    #[test]
    fn set_mode_state_machine() {
        let _g = serial();
        // SDR with neutral exposure: inactive, label "SDR".
        hdr_set_mode(HdrType::Sdr, 1.0);
        assert!(!hdr_active());
        assert_eq!(hdr_label(), "SDR");

        // Exposure clamping: below 0.25 and above 4.0.
        hdr_set_mode(HdrType::Pq, 0.1);
        let (active, t, exposure, _, _) = hdr_state_snapshot();
        assert!(active);
        assert_eq!(t, HdrType::Pq);
        assert_eq!(exposure, 0.25);
        assert_eq!(hdr_label(), "HDR10 -> SDR Tonemapped");

        hdr_set_mode(HdrType::Pq, 10.0);
        let (_, _, exposure, _, _) = hdr_state_snapshot();
        assert_eq!(exposure, 4.0);

        // HLG label.
        hdr_set_mode(HdrType::Hlg, 1.0);
        assert!(hdr_active());
        assert_eq!(hdr_label(), "HLG -> SDR Tonemapped");

        // SDR with non-neutral exposure is active (luma-only path).
        hdr_set_mode(HdrType::Sdr, 2.0);
        assert!(hdr_active());
        assert_eq!(hdr_label(), "SDR");

        // Back to neutral SDR: inactive.
        hdr_set_mode(HdrType::Sdr, 1.0);
        assert!(!hdr_active());
    }

    #[test]
    fn set_mode_same_params_keeps_lut() {
        let _g = serial();
        hdr_set_mode(HdrType::Pq, 1.0);
        let lut1 = hdr_lut_snapshot();
        // Same params: early-return path, LUT untouched.
        hdr_set_mode(HdrType::Pq, 1.0);
        let lut2 = hdr_lut_snapshot();
        assert_eq!(lut1, lut2);
        // A real change rebuilds the LUT.
        hdr_set_mode(HdrType::Pq, 2.0);
        let lut3 = hdr_lut_snapshot();
        assert_ne!(lut1, lut3);
        // ...and changing back restores the identical table (pure function
        // of type+exposure).
        hdr_set_mode(HdrType::Pq, 1.0);
        let lut4 = hdr_lut_snapshot();
        assert_eq!(lut1, lut4);
    }

    #[test]
    fn lut_entry_range() {
        let _g = serial();
        for (t, e) in [
            (HdrType::Sdr, 2.0f32),
            (HdrType::Pq, 1.0),
            (HdrType::Hlg, 1.0),
        ] {
            hdr_set_mode(t, e);
            let lut = hdr_lut_snapshot();
            // Limited-range luma output: entries stay within [16, 235].
            for (i, &v) in lut.iter().enumerate() {
                assert!((16..=235).contains(&v), "lut[{i}]={v} out of range");
            }
        }
    }

    #[test]
    fn tonemap_inactive_is_noop() {
        let _g = serial();
        hdr_set_mode(HdrType::Sdr, 1.0);
        assert!(!hdr_active());
        let mut frame = [0x5au8; 64];
        let before = frame;
        hdr_tonemap_yuyv(&mut frame, 8, 4);
        assert_eq!(frame, before);
    }

    #[test]
    fn tonemap_guards() {
        let _g = serial();
        hdr_set_mode(HdrType::Pq, 1.0);
        assert!(hdr_active());

        // width < 2: no-op.
        let mut frame = [0x5au8; 64];
        let before = frame;
        hdr_tonemap_yuyv(&mut frame, 1, 4);
        assert_eq!(frame, before);

        // height == 0: no-op.
        hdr_tonemap_yuyv(&mut frame, 8, 0);
        assert_eq!(frame, before);

        // Short buffer: no-op (C would overflow — UB; Rust validates).
        let mut short = [0x5au8; 8];
        let before_short = short;
        hdr_tonemap_yuyv(&mut short, 8, 4); // needs 64 bytes
        assert_eq!(short, before_short);
    }

    #[test]
    fn tonemap_sdr_path_is_luma_only() {
        let _g = serial();
        // SDR with exposure != 1 activates the luma-only LUT path.
        hdr_set_mode(HdrType::Sdr, 2.0);
        assert!(hdr_active());
        let lut = hdr_lut_snapshot();

        let mut frame = [0x80u8; 16]; // 4 macropixels
        frame[1] = 0x11;
        frame[3] = 0x22;
        hdr_tonemap_yuyv(&mut frame, 4, 2);
        // Luma mapped through the LUT, chroma untouched.
        assert_eq!(frame[0], lut[0x80]);
        assert_eq!(frame[2], lut[0x80]);
        assert_eq!(frame[1], 0x11);
        assert_eq!(frame[3], 0x22);
    }

    #[test]
    fn tonemap_pq_path_clamps_chroma() {
        let _g = serial();
        hdr_set_mode(HdrType::Pq, 1.0);
        assert!(hdr_active());

        // Extreme chroma drives the matrix output past the clamps.
        let mut frame = [0u8; 8]; // 2 macropixels
        frame[0] = 235;
        frame[1] = 255; // cb = +127
        frame[2] = 235;
        frame[3] = 255; // cr = +127
        frame[4] = 16;
        frame[5] = 0; // cb = -128
        frame[6] = 16;
        frame[7] = 0; // cr = -128
        hdr_tonemap_yuyv(&mut frame, 4, 1);

        // Chroma always lands inside the limited range [16, 240].
        for &c in [frame[1], frame[3], frame[5], frame[7]].iter() {
            assert!((16..=240).contains(&c), "chroma {c} out of range");
        }
        // Luma mapped through the LUT.
        let lut = hdr_lut_snapshot();
        assert_eq!(frame[0], lut[235]);
        assert_eq!(frame[2], lut[235]);
        assert_eq!(frame[4], lut[16]);
        assert_eq!(frame[6], lut[16]);
    }

    #[test]
    fn tonemap_matches_lut_for_neutral_chroma() {
        let _g = serial();
        hdr_set_mode(HdrType::Hlg, 1.0);
        let lut = hdr_lut_snapshot();

        // Neutral chroma (128,128) centers cb/cr at exactly 0.0, so the
        // matrix output is exactly 0.0 and chroma stays at 128 while luma
        // follows the LUT.
        let mut frame = [0u8; 8];
        frame[0] = 100;
        frame[1] = 128;
        frame[2] = 200;
        frame[3] = 128;
        frame[4] = 30;
        frame[5] = 128;
        frame[6] = 220;
        frame[7] = 128;
        hdr_tonemap_yuyv(&mut frame, 4, 1);

        assert_eq!(frame[0], lut[100]);
        assert_eq!(frame[2], lut[200]);
        assert_eq!(frame[4], lut[30]);
        assert_eq!(frame[6], lut[220]);
        assert_eq!(frame[1], 128);
        assert_eq!(frame[3], 128);
        assert_eq!(frame[5], 128);
        assert_eq!(frame[7], 128);
    }
}
