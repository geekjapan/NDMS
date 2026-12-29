// SPDX-License-Identifier: AGPL-3.0-only
// Demo tracks, automatic source and kit-tempo selection follow Nota PresetAudition.Tracks.cs and
// PresetAudition.Kits.cs at ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering::Relaxed},
};

use ndms_media::Audio;
use ndms_session::SessionNote;
use serde::{Deserialize, Serialize};

use super::super::kit_samples;
use super::{
    super::sample_index::{Signature, signature},
    Input, Phrase, SAMPLE_RATE,
    input::{chord, kit_groove, line, note, sequence},
    kit_notes, preset_notes, render,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::browser) enum Demo {
    #[default]
    Auto,
    Drums,
    Keys,
    Bass,
    Pop,
    House,
    Techno,
    HipHop,
    Trap,
    DrumAndBass,
    Synthwave,
    Ambient,
    Sample,
}

#[derive(Clone, PartialEq)]
pub(in crate::browser) enum SampleInput {
    Kit(kit_samples::Sound),
    File {
        path: PathBuf,
        signature: Option<Signature>,
    },
}

impl SampleInput {
    pub(in crate::browser) fn new(path: PathBuf) -> Self {
        if let Some(sound) = kit_samples::Sound::find(&path) {
            return Self::Kit(sound);
        }
        Self::File {
            signature: signature(&path),
            path,
        }
    }

    pub(in crate::browser) fn name(&self) -> String {
        match self {
            Self::Kit(sound) => sound.demo_name(),
            Self::File { path, .. } => path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        }
    }

    fn render(self, cancelled: &AtomicBool) -> Result<Audio, String> {
        let (path, expected) = match self {
            Self::Kit(sound) => return Ok(sound.render().0),
            Self::File { path, signature } => (
                path,
                signature.ok_or("The selected Files sample is unavailable.")?,
            ),
        };
        if signature(&path) != Some(expected) {
            return Err("The selected Files sample changed.".into());
        }
        const MAX_SAMPLE_FRAMES: usize = 8 * 192_000;
        let use_input =
            ndms_import::decode_preview(&path, MAX_SAMPLE_FRAMES, || cancelled.load(Relaxed))
                .map_err(|error| error.to_string())?;
        if signature(&path) != Some(expected) {
            return Err("The selected Files sample changed while decoding.".into());
        }
        let audio = use_input.audio;
        let take = audio.frames.len().min(audio.sample_rate as usize * 8);
        Ok(Audio {
            sample_rate: audio.sample_rate,
            frames: audio.frames[..take].to_vec(),
        })
    }
}

impl Demo {
    pub(in crate::browser) const CHOICES: [Self; 13] = [
        Self::Auto,
        Self::Drums,
        Self::Keys,
        Self::Bass,
        Self::Pop,
        Self::House,
        Self::Techno,
        Self::HipHop,
        Self::Trap,
        Self::DrumAndBass,
        Self::Synthwave,
        Self::Ambient,
        Self::Sample,
    ];

    pub(in crate::browser) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Drums => "Drums",
            Self::Keys => "Keys",
            Self::Bass => "Bass",
            Self::Pop => "Pop",
            Self::House => "House",
            Self::Techno => "Techno",
            Self::HipHop => "Hip-Hop",
            Self::Trap => "Trap",
            Self::DrumAndBass => "Drum & Bass",
            Self::Synthwave => "Synthwave",
            Self::Ambient => "Ambient",
            Self::Sample => "Files sample",
        }
    }

    pub(in crate::browser) fn resolve(self, effect: i32) -> Self {
        if self != Self::Auto {
            return self;
        }
        match effect {
            1 | 11 | 19 | 21 => Self::Drums,
            2 | 3 | 9 | 10 | 15 | 20 | 23 | 24 | 25 | 26 => Self::Keys,
            _ => Self::Pop,
        }
    }

    pub(super) fn render(
        self,
        sample: Option<SampleInput>,
        cancelled: &AtomicBool,
    ) -> Result<Arc<Audio>, String> {
        if self == Self::Sample {
            return sample
                .ok_or("Select a sample in an approved Files folder first.")?
                .render(cancelled)
                .map(Arc::new);
        }
        // Rendering a track takes several instruments, so keep it for the rest of the session.
        static RENDERED: Mutex<Vec<(Demo, Arc<Audio>)>> = Mutex::new(Vec::new());
        let demo = if self == Self::Auto { Self::Pop } else { self };
        let rendered = || {
            RENDERED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if let Some((_, audio)) = rendered().iter().find(|(kept, _)| *kept == demo) {
            return Ok(audio.clone());
        }
        let audio = Arc::new(demo.track().render(cancelled)?);
        rendered().push((demo, audio.clone()));
        Ok(audio)
    }

    /// The parts and genre loops of PresetAudition.Tracks.cs 31-153, played on factory sounds.
    fn track(self) -> Track {
        use Sound::{Kit, Preset};
        let part = |sound, gain, notes: &[Vec<SessionNote>]| Part {
            sound,
            gain,
            notes: notes.concat(),
        };
        let eighths = |pitch, on, off| every(pitch, 0.5, [0., 8.], on, off);
        let on_beats = [0., 1., 2., 3., 4., 5., 6., 7.];
        let (bpm, beats, parts) = match self {
            Self::Drums => (110., 8., vec![part(Kit("volta"), 1., &[kit_groove(0.)])]),
            Self::Keys => (
                110.,
                8.,
                vec![part(
                    Preset("operator/E-Piano"),
                    1.,
                    &[Input::Keys.phrase().notes],
                )],
            ),
            Self::Bass => (
                110.,
                8.,
                vec![part(
                    Preset("bass/Finger Bass"),
                    1.,
                    &[line(&[
                        (0., 0.9, 36, 0.9),
                        (1., 0.4, 36, 0.7),
                        (1.5, 0.45, 48, 0.8),
                        (2., 0.9, 43, 0.85),
                        (3., 0.45, 41, 0.7),
                        (3.5, 0.45, 40, 0.75),
                        (4., 0.9, 33, 0.9),
                        (5., 0.4, 33, 0.7),
                        (5.5, 0.45, 45, 0.8),
                        (6., 0.9, 41, 0.85),
                        (7., 0.45, 43, 0.75),
                        (7.5, 0.45, 35, 0.7),
                    ])],
                )],
            ),
            Self::Auto | Self::Pop => (
                110.,
                8.,
                vec![
                    part(
                        Kit("atelier"),
                        0.9,
                        &[
                            hits(KICK, 0.95, &[0., 1.5, 2., 4., 5.5, 6.]),
                            hits(SNARE, 0.85, &[1., 3., 5., 7.]),
                            hits(CRASH, 0.6, &[0.]),
                            eighths(HAT, 0.6, 0.45),
                        ],
                    ),
                    part(
                        Preset("bass/Finger Bass"),
                        0.8,
                        &[pulse(
                            0.5,
                            0.4,
                            0.8,
                            &[(0., 36), (2., 31), (4., 33), (6., 29)],
                        )],
                    ),
                    part(
                        Preset("pentad/Poly Keys"),
                        0.75,
                        &[
                            chord(0., 1.9, 0.6, &[60, 64, 67]),
                            chord(2., 1.9, 0.6, &[59, 62, 67]),
                            chord(4., 1.9, 0.6, &[57, 60, 64]),
                            chord(6., 1.9, 0.6, &[57, 60, 65]),
                        ],
                    ),
                ],
            ),
            Self::House => (
                124.,
                8.,
                vec![
                    part(
                        Kit("kompakt"),
                        0.9,
                        &[
                            hits(KICK, 0.95, &on_beats),
                            hits(CLAP, 0.8, &[1., 3., 5., 7.]),
                            every(OPEN_HAT, 1., [0.5, 8.], 0.55, 0.55),
                            every(PEDAL_HAT, 0.5, [0.25, 8.], 0.3, 0.3),
                        ],
                    ),
                    part(
                        Preset("bass/Stab Bass"),
                        2.6,
                        &[pulse(1., 0.35, 0.85, &[(0.5, 33), (4.5, 38)])],
                    ),
                    part(
                        Preset("operator/Drawbar Organ"),
                        0.5,
                        &[
                            chord(0.75, 0.3, 0.7, &[57, 60, 64, 67]),
                            chord(1.5, 0.3, 0.6, &[57, 60, 64, 67]),
                            chord(2.75, 0.3, 0.7, &[57, 60, 64, 67]),
                            chord(4.75, 0.3, 0.7, &[57, 60, 62, 65]),
                            chord(5.5, 0.3, 0.6, &[57, 60, 62, 65]),
                            chord(6.75, 0.6, 0.7, &[57, 60, 62, 65]),
                        ],
                    ),
                ],
            ),
            Self::Techno => (
                130.,
                8.,
                vec![
                    part(
                        Kit("bunker"),
                        0.9,
                        &[
                            hits(KICK, 1., &on_beats),
                            hits(CLAP, 0.75, &[1., 3., 5., 7.]),
                            every(HAT, 0.25, [0., 8.], 0.55, 0.3),
                            every(OPEN_HAT, 1., [0.5, 8.], 0.45, 0.45),
                        ],
                    ),
                    part(Preset("bass/Acid 303"), 0.7, &[acid()]),
                ],
            ),
            Self::HipHop => (
                90.,
                8.,
                vec![
                    part(
                        Kit("crate"),
                        0.95,
                        &[
                            hits(KICK, 0.95, &[0., 0.75, 2.5, 4., 4.75, 6.5, 7.25]),
                            hits(SNARE, 0.9, &[1., 3., 5., 7.]),
                            eighths(HAT, 0.55, 0.4),
                        ],
                    ),
                    part(
                        Preset("operator/Wurly"),
                        0.65,
                        &[
                            chord(0., 3.8, 0.6, &[50, 53, 57, 60, 64]),
                            chord(4., 3.8, 0.6, &[43, 53, 57, 59, 64]),
                        ],
                    ),
                    part(
                        Preset("bass/Finger Bass"),
                        0.8,
                        &[line(&[
                            (0., 1.4, 38, 0.9),
                            (2.5, 0.7, 38, 0.8),
                            (3.25, 0.6, 41, 0.75),
                            (4., 1.9, 31, 0.9),
                            (6.5, 0.6, 31, 0.8),
                            (7.25, 0.6, 33, 0.75),
                        ])],
                    ),
                ],
            ),
            Self::Trap => (
                140.,
                8.,
                vec![
                    part(
                        Kit("neon"),
                        1.4,
                        &[
                            hits(KICK, 0.95, &[0., 2.5, 4., 6.75]),
                            hits(CLAP, 0.9, &[2., 6.]),
                            every(HAT, 0.5, [0., 3.], 0.55, 0.4),
                            every(HAT, 0.25, [3., 4.], 0.5, 0.35),
                            every(HAT, 0.5, [4., 7.], 0.55, 0.4),
                            every(HAT, 1. / 6., [7., 7.5], 0.5, 0.4),
                            hits(OPEN_HAT, 0.5, &[7.5]),
                        ],
                    ),
                    part(
                        Preset("bass/808 Sub"),
                        0.7,
                        &[line(&[
                            (0., 1.4, 29, 0.95),
                            (2.5, 0.9, 29, 0.85),
                            (3.5, 0.45, 32, 0.8),
                            (4., 2.2, 25, 0.95),
                            (6.5, 1.2, 27, 0.85),
                        ])],
                    ),
                    part(
                        Preset("operator/FM Bell"),
                        2.2,
                        &[sequence(
                            0.8,
                            0.5,
                            0.6,
                            &[
                                77, 80, 84, 80, 77, 80, 85, 84, 77, 80, 84, 80, 75, 77, 80, 72,
                            ],
                        )],
                    ),
                ],
            ),
            Self::DrumAndBass => {
                let bar = [
                    hits(KICK, 0.95, &[0., 2.5]),
                    hits(SNARE, 0.9, &[1., 3.]),
                    hits(SNARE, 0.3, &[3.75]),
                    every(HAT, 0.5, [0., 4.], 0.5, 0.35),
                ]
                .concat();
                let mut drums: Vec<_> = (0..4)
                    .flat_map(|index| {
                        bar.iter().map(move |note| SessionNote {
                            start: note.start + 4.0 * f64::from(index),
                            ..*note
                        })
                    })
                    .collect();
                drums.extend(hits(CRASH, 0.6, &[0.]));
                drums.extend(hits(HIGH_TOM, 0.7, &[15.25]));
                drums.extend(hits(LOW_TOM, 0.75, &[15.5]));
                (
                    172.,
                    16.,
                    vec![
                        part(Kit("breakline"), 0.9, &[drums]),
                        part(
                            Preset("bass/Reese Bass"),
                            0.55,
                            &[line(&[
                                (0., 3.9, 33, 0.9),
                                (4., 3.9, 29, 0.9),
                                (8., 3.9, 36, 0.9),
                                (12., 3.5, 31, 0.9),
                            ])],
                        ),
                        part(
                            Preset("aurora/Glacier Pad"),
                            0.9,
                            &[
                                chord(0., 3.9, 0.5, &[57, 60, 64]),
                                chord(4., 3.9, 0.5, &[53, 57, 60]),
                                chord(8., 3.9, 0.5, &[55, 60, 64]),
                                chord(12., 3.9, 0.5, &[55, 59, 62]),
                            ],
                        ),
                    ],
                )
            }
            Self::Synthwave => (
                100.,
                8.,
                vec![
                    part(
                        Kit("linnwood"),
                        1.1,
                        &[
                            hits(KICK, 0.95, &on_beats),
                            hits(SNARE, 0.9, &[1., 3., 5., 7.]),
                            eighths(HAT, 0.5, 0.4),
                        ],
                    ),
                    part(
                        Preset("monolith/Fat Bass"),
                        0.7,
                        &[octaves(0.5, &[(0., 33), (2., 29), (4., 36), (6., 31)])],
                    ),
                    part(
                        Preset("pentad/Analog Strings"),
                        0.4,
                        &[
                            chord(0., 1.9, 0.55, &[57, 60, 64]),
                            chord(2., 1.9, 0.55, &[53, 57, 60]),
                            chord(4., 1.9, 0.55, &[55, 60, 64]),
                            chord(6., 1.9, 0.55, &[55, 59, 62]),
                        ],
                    ),
                    part(
                        Preset("pentad/Sync Lead"),
                        1.1,
                        &[line(&[
                            (4., 0.7, 76, 0.75),
                            (4.75, 0.25, 74, 0.7),
                            (5., 0.95, 72, 0.75),
                            (6., 0.45, 71, 0.7),
                            (6.5, 1.4, 72, 0.8),
                        ])],
                    ),
                ],
            ),
            Self::Ambient => (
                80.,
                8.,
                vec![
                    part(
                        Preset("aurora/Glacier Pad"),
                        0.6,
                        &[
                            chord(0., 3.9, 0.55, &[48, 55, 64, 71]),
                            chord(4., 3.9, 0.55, &[45, 52, 60, 67, 71]),
                        ],
                    ),
                    part(
                        Preset("physical/Vibraphone"),
                        0.55,
                        &[line(&[
                            (0.5, 0.9, 76, 0.6),
                            (1.5, 1.2, 79, 0.55),
                            (3., 1., 74, 0.6),
                            (4.5, 0.9, 72, 0.6),
                            (5.5, 1.2, 71, 0.55),
                            (7., 1., 67, 0.6),
                        ])],
                    ),
                ],
            ),
            Self::Sample => unreachable!("a Files sample is not composed"),
        };
        Track { bpm, beats, parts }
    }
}

enum Sound {
    Kit(&'static str),
    Preset(&'static str),
}

struct Part {
    sound: Sound,
    gain: f32,
    notes: Vec<SessionNote>,
}

struct Track {
    bpm: f64,
    beats: f64,
    parts: Vec<Part>,
}

impl Part {
    fn render(self, beats: f64, bpm: f64, cancelled: &AtomicBool) -> Result<Audio, String> {
        let phrase = Phrase {
            notes: self.notes,
            beats,
            tail: 1.5,
            rolling: false,
        };
        let excerpt = match self.sound {
            Sound::Kit(id) => kit_notes(id, false, phrase, bpm, cancelled)?,
            Sound::Preset(id) => {
                let patch = ndms_session::preset::factory_catalog()
                    .iter()
                    .find(|preset| preset.id == id)
                    .and_then(|preset| preset.patch(false))
                    .ok_or("The stock demo patch is unavailable.")?;
                preset_notes(patch, phrase, bpm, None, cancelled)?
            }
        };
        render(excerpt, cancelled)
    }
}

impl Track {
    /// Mixes the parts and brings the loop to one level, so an effect compares fairly across them.
    fn render(self, cancelled: &AtomicBool) -> Result<Audio, String> {
        const SOURCE_PEAK: f32 = 0.6;
        // The first preview waits for this, so play the parts side by side.
        let sounds: Vec<_> = std::thread::scope(|scope| {
            let started: Vec<_> = self
                .parts
                .into_iter()
                .map(|part| {
                    scope.spawn(move || {
                        let gain = part.gain;
                        Ok::<_, String>((part.render(self.beats, self.bpm, cancelled)?, gain))
                    })
                })
                .collect();
            started
                .into_iter()
                .map(|part| {
                    part.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect::<Result<_, _>>()
        })?;
        let mut mix: Vec<[f32; 2]> = Vec::new();
        for (sound, gain) in sounds {
            mix.resize(mix.len().max(sound.frames.len()), [0.0; 2]);
            for (out, frame) in mix.iter_mut().zip(sound.frames) {
                out[0] += frame[0] * gain;
                out[1] += frame[1] * gain;
            }
        }
        let peak = mix
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        for sample in mix.iter_mut().flatten() {
            *sample *= SOURCE_PEAK / peak;
        }
        Ok(Audio {
            sample_rate: SAMPLE_RATE,
            frames: mix,
        })
    }
}

// The pad map every factory kit shares.
const KICK: u8 = 36;
const SNARE: u8 = 38;
const CLAP: u8 = 39;
const LOW_TOM: u8 = 41;
const HAT: u8 = 42;
const PEDAL_HAT: u8 = 44;
const HIGH_TOM: u8 = 45;
const OPEN_HAT: u8 = 46;
const CRASH: u8 = 49;

fn hits(pitch: u8, velocity: f64, beats: &[f64]) -> Vec<SessionNote> {
    beats
        .iter()
        .map(|&beat| note(pitch, beat, 0.2, velocity))
        .collect()
}

/// A hit every `step` beats in a range, at `on` on the beat and `off` between beats.
fn every(pitch: u8, step: f64, [from, to]: [f64; 2], on: f64, off: f64) -> Vec<SessionNote> {
    std::iter::successors(Some(from), |beat| Some(beat + step))
        .take_while(|beat| *beat < to - 1e-9)
        .map(|beat| {
            let velocity = if (beat - beat.round()).abs() < 1e-6 {
                on
            } else {
                off
            };
            note(pitch, beat, (step * 0.8).min(0.2), velocity)
        })
        .collect()
}

/// Each root and its beats up to the next one, over two bars.
fn roots(step: f64, roots: &[(f64, u8)]) -> impl Iterator<Item = (f64, u8, usize)> + '_ {
    roots
        .iter()
        .enumerate()
        .flat_map(move |(index, &(at, pitch))| {
            let end = roots.get(index + 1).map_or(8.0, |next| next.0);
            std::iter::successors(Some(at), move |beat| Some(beat + step))
                .take_while(move |beat| *beat < end - 1e-9)
                .zip(0..)
                .map(move |(beat, count)| (beat, pitch, count))
        })
}

fn pulse(step: f64, length: f64, velocity: f64, notes: &[(f64, u8)]) -> Vec<SessionNote> {
    roots(step, notes)
        .map(|(beat, pitch, _)| note(pitch, beat, length, velocity))
        .collect()
}

/// Root, octave up, root and so on.
fn octaves(step: f64, notes: &[(f64, u8)]) -> Vec<SessionNote> {
    roots(step, notes)
        .map(|(beat, pitch, count)| {
            let (up, velocity) = if count % 2 == 0 { (0, 0.85) } else { (12, 0.7) };
            note(pitch + up, beat, step * 0.8, velocity)
        })
        .collect()
}

/// Sixteenths over A with accents, octave jumps and overlapping (sliding) notes, played twice.
fn acid() -> Vec<SessionNote> {
    const KEYS: [u8; 16] = [
        33, 33, 45, 33, 36, 33, 43, 33, 33, 45, 33, 40, 33, 31, 33, 45,
    ];
    const ACCENTS: [usize; 6] = [0, 4, 6, 9, 12, 15];
    const SLIDES: [usize; 4] = [2, 7, 11, 14];
    (0..32)
        .map(|index| {
            let step = index % 16;
            note(
                KEYS[step],
                index as f64 * 0.25,
                if SLIDES.contains(&step) { 0.3 } else { 0.18 },
                if ACCENTS.contains(&step) { 0.95 } else { 0.6 },
            )
        })
        .collect()
}

pub(super) fn kit_tempo(description: &str) -> f64 {
    let description = description.to_ascii_lowercase();
    [
        (160.0, &["jungle", "breakbeat"][..]),
        (128.0, &["techno", "industrial", "hyperpop", "edm"][..]),
        (122.0, &["house", "garage", "disco", "afro", "electro"][..]),
        (
            88.0,
            &["boom bap", "vinyl", "dub", "reggae", "808", "sub-forward"][..],
        ),
        (84.0, &["jazz", "ambient", "cinematic", "orchestral"][..]),
    ]
    .into_iter()
    .find(|(_, styles)| styles.iter().any(|style| description.contains(style)))
    .map_or(104.0, |(bpm, _)| bpm)
}
