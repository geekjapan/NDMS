// SPDX-License-Identifier: AGPL-3.0-only
// PendulumModel and PhysicalModel adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

/// Exponential controls shared by the instrument, its card and MCP.
#[derive(Clone, Copy)]
pub struct Exponential(pub f64, pub f64);

impl Exponential {
    pub fn display(self, normalized: f64) -> f64 {
        self.0 * (self.1 / self.0).powf(normalized)
    }

    pub fn normalize(self, value: f64) -> f64 {
        (value.clamp(self.0, self.1) / self.0).ln() / (self.1 / self.0).ln()
    }
}

/// Managed instrument displays round half-way choices to the even index.
pub fn selection(normalized: f32, count: usize) -> usize {
    (normalized.clamp(0., 1.) * (count - 1) as f32).round_ties_even() as usize
}

pub mod pendulum {
    use super::Exponential;

    pub const VOICES: usize = 24;
    pub const DIVISIONS: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/16"];
    pub const MOTIONS: &[&str] = &["Linear", "Pendulum", "Ease", "Bounce"];
    pub const QUANTIZATIONS: &[&str] = &["Off", "1/16", "1/8"];
    pub const WAVES: &[&str] = &["Keys", "Glass", "Saw", "Sqr", "Bell"];
    pub const FREE_SECONDS: Exponential = Exponential(0.1, 4.0);
    pub const NOTE_SECONDS: Exponential = Exponential(0.05, 1.5);
    pub const ATTACK: Exponential = Exponential(0.001, 1.0);
    pub const DECAY: Exponential = Exponential(0.01, 2.0);
    pub const RELEASE: Exponential = Exponential(0.02, 3.0);
    pub const TONE_HZ: Exponential = Exponential(300., 12000.);
    pub const DETUNE_CENTS: f64 = 14.;

    pub fn ball_count(normalized: f32) -> usize {
        2 + super::selection(normalized, 5)
    }

    pub fn ball_count_norm(count: i32) -> f64 {
        f64::from(count.clamp(2, 6) - 2) / 4.
    }
}

pub mod physical {
    use super::Exponential;

    pub const VOICES: usize = 8;
    pub const MODES: usize = 16;
    pub const BANK_TYPES: [&str; 6] = ["Beam", "Marimba", "String", "Membrane", "Plate", "Pipe"];
    pub const DECAY: Exponential = Exponential(0.04, 18.);
    pub const CONTACT: Exponential = Exponential(0.0004, 0.010);
    pub const NOISE_HZ: Exponential = Exponential(60., 12000.);
    pub const NOTE_OFF: Exponential = Exponential(0.006, 4.);
    pub const TUNE_SEMITONES: f64 = 24.;

    pub type Partials = [[f32; 3]; MODES];

    /// Ratio, struck amplitude and ring seconds for each mode in a complete scope bank.
    pub fn scope_bank(scope: &[f32], bank: usize) -> Option<Partials> {
        let start = match bank {
            0 => 4,
            1 => 4 + 3 * MODES,
            _ => return None,
        };
        let rows = scope.get(start..start + 3 * MODES)?;
        Some(std::array::from_fn(|i| {
            [rows[i], rows[MODES + i], rows[2 * MODES + i]]
        }))
    }
}
