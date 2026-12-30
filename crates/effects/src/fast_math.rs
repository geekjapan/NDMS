// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's FastMath.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

//! Nota's approximations. An exact function here is audible through resonant
//! filters, and so is a sum that rounds its product separately.

use crate::Fused;
use std::f32::consts::LN_2;

pub(crate) fn exp2(x: f32) -> f32 {
    let x = x.clamp(-60.0, 60.0);
    let whole = x.floor();
    let f = x - whole;
    let p = f.fma(0.000_154_04, 0.001_333_36);
    let p = f.fma(p, 0.009_618_13);
    let p = f.fma(p, 0.055_504_11);
    let p = f.fma(p, 0.240_226_5);
    let p = f.fma(f.fma(p, LN_2), 1.0);
    p * f32::from_bits(((whole as i32 + 127) as u32) << 23)
}

pub(crate) fn log2(x: f32) -> f32 {
    if x <= 1.0e-15 {
        return -50.0;
    }
    let bits = x.to_bits();
    let exponent = (bits >> 23) as i32 - 127;
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000) - 1.0;
    let p = m.fma(0.044_004_69, -0.190_319_03);
    let p = m.fma(p, 0.412_344_22);
    let p = m.fma(p, -0.707_770_17);
    let p = m * m.fma(p, 1.441_740_3);
    exponent as f32 + p
}

pub(crate) fn db_to_linear(db: f32) -> f32 {
    exp2(db * 0.166_096_4)
}

pub(crate) fn linear_to_db(linear: f32) -> f32 {
    6.020_6 * log2(linear)
}

pub(crate) fn tanh(x: f32) -> f32 {
    if x.abs() >= 4.2 {
        return x.signum();
    }
    let x2 = x * x;
    let num = x * x2.fma(x2.fma(378.0 + x2, 17_325.0), 135_135.0);
    let den = x2.fma(x2.fma(28.0_f32.fma(x2, 3150.0), 62_370.0), 135_135.0);
    num / den
}

/// One sine cycle per unit of phase.
pub(crate) fn sin_phase(phase: f32) -> f32 {
    let phase = phase - phase.floor() - 0.5;
    let square = phase * phase;
    let p = (-57.133_476_f32).fma(square, 78.333_176);
    let p = square.fma(p, -41.136_84);
    -phase * square.fma(p, 6.279_744)
}
