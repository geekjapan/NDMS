// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Ported from Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::sync::LazyLock;

pub use library::{KitFiles, KitLibrary};
use ndms_media::Audio;

mod catalog;
mod dsp;
mod library;
mod renderer;
mod voices;

/// Synthesis model for a factory drum hit.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DrumModel {
    KickAnalog,
    KickPunch,
    KickAcoustic,
    SubHit,
    SnareAnalog,
    SnarePunch,
    SnareAcoustic,
    Clap,
    Rim,
    HatMetal,
    HatNoise,
    Cymbal,
    Tom,
    Conga,
    Shaker,
    Cowbell,
    Block,
    Zap,
    PercMetal,
}

/// Sound recipe and rack placement for one pad.
#[derive(Clone, Debug)]
pub struct Pad {
    pub name: String,
    pub model: DrumModel,
    pub note: u8,
    pub choke: u8,
    pub pan: f32,
    pub gain: f32,
    freq: f64,
    decay: f64,
    pitch_amt: f64,
    pitch_decay: f64,
    noise: f64,
    noise_decay: f64,
    tone: f64,
    body: f64,
    click: f64,
    drive: f64,
    warmth: f64,
    hp_hz: f64,
    lp_hz: f64,
    drift: f64,
    hiss: f64,
    room: f64,
    room_size: f64,
    room_decay: f64,
    room_damp: f64,
    width: f64,
    room_gate: f64,
    lofi: f64,
    bits: f64,
    crush_hz: f64,
    length: f64,
    peak_db: f64,
}

impl Pad {
    /// Reverb send baked into the sample.
    pub fn room(&self) -> f64 {
        self.room
    }

    fn new(name: &str, model: DrumModel, note: u8) -> Self {
        Self {
            name: name.into(),
            model,
            note,
            choke: 0,
            pan: 0.0,
            gain: 1.0,
            freq: 60.0,
            decay: 0.4,
            pitch_amt: 0.0,
            pitch_decay: 0.03,
            noise: 0.0,
            noise_decay: 0.12,
            tone: 0.5,
            body: 0.5,
            click: 0.0,
            drive: 0.0,
            warmth: 0.35,
            hp_hz: 0.0,
            lp_hz: 0.0,
            drift: 0.0,
            hiss: 0.0,
            room: 0.0,
            room_size: 0.4,
            room_decay: 0.15,
            room_damp: 0.55,
            width: 0.7,
            room_gate: 0.0,
            lofi: 0.0,
            bits: 24.0,
            crush_hz: 0.0,
            length: 1.2,
            peak_db: -3.0,
        }
    }
}

/// Factory kit recipes and rack-wide settings.
#[derive(Clone, Debug)]
pub struct Kit {
    pub id: String,
    pub name: String,
    pub blurb: String,
    pub pads: Vec<Pad>,
    pub swing: f32,
    pub humanize: f32,
    pub fx_space: f64,
    pub fx_drive: f64,
    pub fx_tape: bool,
}

impl Kit {
    /// Render an indexed pad at 48 kHz. The second value is the channel count.
    /// Mono samples are copied into both slots of each stereo frame.
    pub fn render_pad(&self, index: usize) -> Option<(Audio, u16)> {
        let pad = self.pads.get(index)?;
        // The pinned factory library hashes .NET UTF-16 code units.
        let seed = format!("{}/{}/{}", self.id, pad.name, pad.note)
            .encode_utf16()
            .fold(2_166_136_261_u32, |hash, unit| {
                (hash ^ u32::from(unit)).wrapping_mul(16_777_619)
            });
        self.render_pad_with_seed(index, seed)
    }

    /// Render an indexed pad with a caller's noise seed instead of the kit's own.
    pub fn render_pad_with_seed(&self, index: usize, seed: u32) -> Option<(Audio, u16)> {
        Some(renderer::render(self.pads.get(index)?, seed))
    }
}

/// The factory catalog in browser order.
pub fn factory_kits() -> &'static [Kit] {
    static KITS: LazyLock<Vec<Kit>> = LazyLock::new(catalog::build);
    &KITS
}

#[cfg(test)]
mod tests;
