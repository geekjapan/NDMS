// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Factory metadata and layouts follow MosaicSources.cs, MosaicLibrary.cs, and
// FactoryPresetCatalog.cs at Nota ea4778c2d0b1048340542d955fdaec28642636e7.

use std::fmt::Write;

use ndms_media::Audio;

use crate::MOSAIC_SAMPLE_PREFIX;

mod render;

const RATE: u32 = 48_000;

#[derive(Clone, Copy)]
enum Recipe {
    Piano,
    Mallets,
    Nylon,
    Brass,
    Pad,
    MusicBox,
}

struct Source {
    id: &'static str,
    title: &'static str,
    recipe: Recipe,
    roots: (u8, u8, usize),
    layers: &'static [&'static str],
    rr: u8,
    release: bool,
    loop_seconds: Option<[f64; 2]>,
}

const SOURCES: [Source; 6] = [
    Source {
        id: "felt-piano",
        title: "Felt Piano",
        recipe: Recipe::Piano,
        roots: (24, 96, 4),
        layers: &["p", "f"],
        rr: 1,
        release: true,
        loop_seconds: None,
    },
    Source {
        id: "glass-mallets",
        title: "Glass Mallets",
        recipe: Recipe::Mallets,
        roots: (48, 96, 6),
        layers: &["p", "f"],
        rr: 2,
        release: false,
        loop_seconds: None,
    },
    Source {
        id: "nylon",
        title: "Nylon Guitar",
        recipe: Recipe::Nylon,
        roots: (40, 79, 3),
        layers: &["p", "f"],
        rr: 2,
        release: false,
        loop_seconds: None,
    },
    Source {
        id: "brass-pluck",
        title: "Brass Pluck",
        recipe: Recipe::Brass,
        roots: (36, 84, 6),
        layers: &["p", "f"],
        rr: 1,
        release: false,
        loop_seconds: None,
    },
    Source {
        id: "warm-pad",
        title: "Warm Pad",
        recipe: Recipe::Pad,
        roots: (36, 84, 12),
        layers: &["mf"],
        rr: 1,
        release: false,
        loop_seconds: Some([1.2, 3.6]),
    },
    Source {
        id: "music-box",
        title: "Music Box",
        recipe: Recipe::MusicBox,
        roots: (60, 96, 4),
        layers: &["mf"],
        rr: 2,
        release: false,
        loop_seconds: None,
    },
];

pub struct FactoryMosaicPreset {
    pub name: &'static str,
    pub folder: &'static str,
    source: Option<usize>,
    overrides: &'static [(&'static str, f32)],
}

pub struct FactoryMosaicProgram {
    pub text: String,
    pub samples: Vec<FactoryMosaicSample>,
}

pub struct FactoryMosaicSample {
    pub file_name: String,
    recipe: Recipe,
    root: u8,
    layer: usize,
    rr: u8,
    release: bool,
    seed: u32,
}

pub fn factory_mosaic_presets() -> &'static [FactoryMosaicPreset] {
    const KEYS: &str = "Keys";
    const PLUCKS: &str = "Mallets & Plucks";
    const PADS: &str = "Pads";
    const PRESETS: &[FactoryMosaicPreset] = &[
        FactoryMosaicPreset {
            name: "Init",
            folder: "",
            source: None,
            overrides: &[],
        },
        FactoryMosaicPreset {
            name: "Felt Piano",
            folder: KEYS,
            source: Some(0),
            overrides: &[("release", 0.75), ("velamount", 0.8)],
        },
        FactoryMosaicPreset {
            name: "Felt Piano Soft",
            folder: KEYS,
            source: Some(0),
            overrides: &[
                ("release", 0.72),
                ("velamount", 0.75),
                ("velcurve", 0.35),
                ("filtertype", 1.0 / 3.0),
                ("cutoff", 0.62),
                ("keytrack", 0.5),
                ("relvol", 0.6),
            ],
        },
        FactoryMosaicPreset {
            name: "Felt Piano Bright",
            folder: KEYS,
            source: Some(0),
            overrides: &[
                ("release", 0.72),
                ("velamount", 0.85),
                ("velcurve", 0.65),
                ("relvol", 0.7),
            ],
        },
        FactoryMosaicPreset {
            name: "Music Box",
            folder: KEYS,
            source: Some(5),
            overrides: &[("release", 0.78), ("velamount", 0.6)],
        },
        FactoryMosaicPreset {
            name: "Glass Mallets",
            folder: PLUCKS,
            source: Some(1),
            overrides: &[("release", 0.76), ("velamount", 0.75)],
        },
        FactoryMosaicPreset {
            name: "Nylon Guitar",
            folder: PLUCKS,
            source: Some(2),
            overrides: &[("release", 0.66), ("velamount", 0.8)],
        },
        FactoryMosaicPreset {
            name: "Brass Pluck",
            folder: PLUCKS,
            source: Some(3),
            overrides: &[("release", 0.55), ("velamount", 0.8)],
        },
        FactoryMosaicPreset {
            name: "Brass Lead",
            folder: PLUCKS,
            source: Some(3),
            overrides: &[
                ("voicemode", 0.5),
                ("glide", 0.54),
                ("release", 0.5),
                ("velamount", 0.6),
            ],
        },
        FactoryMosaicPreset {
            name: "Warm Pad",
            folder: PADS,
            source: Some(4),
            overrides: &[("attack", 0.71), ("release", 0.85), ("velamount", 0.4)],
        },
        FactoryMosaicPreset {
            name: "Warm Pad Filtered",
            folder: PADS,
            source: Some(4),
            overrides: &[
                ("attack", 0.8),
                ("release", 0.9),
                ("velamount", 0.4),
                ("filtertype", 1.0 / 3.0),
                ("cutoff", 0.55),
                ("envcutoff", 1.0),
                ("envamount", 0.7),
            ],
        },
    ];
    PRESETS
}

impl FactoryMosaicPreset {
    /// The full parameter values, including defaults for unmodified controls.
    pub fn parameters(&self) -> Vec<(&'static str, f32)> {
        crate::mosaic::REGISTRATION
            .parameters
            .iter()
            .map(|param| {
                let value = self
                    .overrides
                    .iter()
                    .find(|(id, _)| *id == param.id)
                    .map_or(param.default, |(_, value)| *value);
                (param.id, value)
            })
            .collect()
    }

    /// The program uses the same sample order as its bundleSample references.
    /// Init returns no replacement program so the owner can reset controls in place.
    pub fn program(&self) -> Option<FactoryMosaicProgram> {
        let source = &SOURCES[self.source?];
        let roots: Vec<_> = (source.roots.0..=source.roots.1)
            .step_by(source.roots.2)
            .collect();
        let mut seed = source.id.bytes().fold(2_166_136_261u32, |seed, byte| {
            (seed ^ u32::from(byte)).wrapping_mul(16_777_619)
        });
        let mut samples = Vec::new();
        for &root in &roots {
            for (layer, token) in source.layers.iter().enumerate() {
                for rr in 1..=source.rr {
                    let mut file_name = format!("{}_{}_{}", source.id, note_token(root), token);
                    if source.rr > 1 {
                        write!(file_name, "_rr{rr}").unwrap();
                    }
                    file_name.push_str(".wav");
                    samples.push(FactoryMosaicSample {
                        file_name,
                        recipe: source.recipe,
                        root,
                        layer,
                        rr,
                        release: false,
                        seed,
                    });
                    render::advance(&mut seed, source.recipe, root, rr, false);
                }
            }
            if source.release {
                samples.push(FactoryMosaicSample {
                    file_name: format!("{}_{}_rel.wav", source.id, note_token(root)),
                    recipe: source.recipe,
                    root,
                    layer: 0,
                    rr: 1,
                    release: true,
                    seed,
                });
                render::advance(&mut seed, source.recipe, root, 1, true);
            }
        }
        samples.sort_by_key(|sample| (sample.release, sample.layer, sample.root, sample.rr));
        let mut text = format!(
            "mosaic 1\nname {}\nsource factory {}\n",
            source.title.replace(' ', "%20"),
            source.id
        );
        for token in source.layers {
            let suffix = if source.layers.len() > 1 {
                format!("%20·%20{token}")
            } else {
                String::new()
            };
            writeln!(
                text,
                "group gain=0 tune=0 rr=2 seq={} name=Sustain{suffix}",
                source.rr
            )
            .unwrap();
        }
        if source.release {
            text.push_str("group gain=0 tune=0 rr=2 seq=1 name=Release\n");
        }
        for (file, sample) in samples.iter().enumerate() {
            writeln!(text, "file {MOSAIC_SAMPLE_PREFIX}{file}").unwrap();
            let index = roots.binary_search(&sample.root).expect("factory root");
            let lo = index
                .checked_sub(1)
                .map_or(sample.root.saturating_sub(12), |previous| {
                    (roots[previous] + sample.root) / 2 + 1
                });
            let hi = roots
                .get(index + 1)
                .map_or((sample.root + 12).min(127), |next| (sample.root + next) / 2);
            let (group, velocity) = if sample.release {
                (source.layers.len(), [0, 127])
            } else if source.layers.len() == 1 {
                (sample.layer, [0, 127])
            } else if sample.layer == 0 {
                (0, [0, 63])
            } else {
                (1, [64, 127])
            };
            write!(
                text,
                "zone f={file} g={group} root={} klo={lo} khi={hi} vlo={} vhi={} seq={} trig={}",
                sample.root,
                velocity[0],
                velocity[1],
                sample.rr,
                u8::from(sample.release)
            )
            .unwrap();
            if let Some([start, end]) = source.loop_seconds {
                write!(
                    text,
                    " lm=1 ls={} le={} xf=0.25",
                    start * f64::from(RATE),
                    end * f64::from(RATE)
                )
                .unwrap();
            }
            text.push('\n');
        }
        Some(FactoryMosaicProgram { text, samples })
    }
}

impl FactoryMosaicSample {
    /// Render one factory sample as decoded stereo PCM16 at 48 kHz.
    pub fn render(&self) -> Audio {
        let mut seed = self.seed;
        let frames = render::sample(
            self.recipe,
            self.root,
            self.layer,
            self.rr,
            self.release,
            &mut seed,
        );
        let frames = frames
            .into_iter()
            .map(|frame| {
                frame.map(|sample| {
                    let sample = sample.clamp(-1.0, 1.0) as f32;
                    (sample * 32_767.0).round_ties_even() / 32_768.0
                })
            })
            .collect();
        Audio {
            sample_rate: RATE,
            frames,
        }
    }
}

fn note_token(note: u8) -> String {
    const PITCHES: [&str; 12] = [
        "c", "c#", "d", "d#", "e", "f", "f#", "g", "g#", "a", "a#", "b",
    ];
    format!(
        "{}{}",
        PITCHES[usize::from(note % 12)],
        i16::from(note / 12) - 1
    )
}
