// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Model defaults and pickup display from KeysModel.cs at ea4778c2.

pub struct Model {
    pub name: &'static str,
    pub symmetry: f64,
    pub distance: f64,
    pub cabinet: f64,
}

pub const MODELS: [Model; 4] = [
    Model {
        name: "Tine",
        symmetry: 0.6,
        distance: 0.4,
        cabinet: 1.0,
    },
    Model {
        name: "Suitcase",
        symmetry: 0.64,
        distance: 0.46,
        cabinet: 1.0 / 3.0,
    },
    Model {
        name: "Reed",
        symmetry: 0.5,
        distance: 0.28,
        cabinet: 2.0 / 3.0,
    },
    Model {
        name: "Clav",
        symmetry: 0.5,
        distance: 0.5,
        cabinet: 1.0,
    },
];
pub const POSITIONS: [&str; 3] = ["Upper", "Both", "Lower"];
pub const CABINETS: [&str; 4] = ["Off", "Suitcase", "Combo", "DI"];
pub const VOICE_COUNTS: [usize; 4] = [8, 16, 32, 64];
pub const DIVISIONS: [&str; 8] = ["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"];

#[derive(Clone, Copy)]
pub struct Pickup {
    pub values: [f64; 2],
    compression: f64,
    distortion: f64,
    asymmetry: f64,
}

impl Pickup {
    pub fn new(model: usize, values: [f64; 2]) -> Self {
        let [symmetry, distance] = values;
        let reed = model == 2;
        let compression = 0.3 + (1.0 - distance) * 3.2;
        Self {
            values,
            compression: compression
                * match model {
                    2 => 0.6,
                    3 => 0.5,
                    _ => 1.0,
                },
            distortion: if reed { (1.0 - distance) * 0.8 } else { 0.0 },
            asymmetry: (2.0 * symmetry - 1.0) * (if reed { 0.35 } else { 0.55 }) * (2.0 - distance),
        }
    }

    pub fn sample(self, x: f64) -> f64 {
        let square = x * x;
        x / (1.0 + self.compression * x.abs()) * (1.0 + self.distortion * square)
            / (1.0 + self.distortion)
            + self.asymmetry * square
    }

    pub fn harmonics(self) -> [f64; 8] {
        let phase = |n| std::f64::consts::TAU * n as f64 / 128.0;
        let samples: [f64; 128] = std::array::from_fn(|n| self.sample(0.72 * phase(n).sin()));
        std::array::from_fn(|k| {
            let (re, im) = samples
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (n, sample)| {
                    let (sin, cos) = (phase(n) * (k + 1) as f64).sin_cos();
                    (re + sample * cos, im + sample * sin)
                });
            re.hypot(im)
        })
    }
}
