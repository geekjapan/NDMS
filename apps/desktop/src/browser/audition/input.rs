// SPDX-License-Identifier: AGPL-3.0-only
// Phrases and routing rules from Nota PresetAudition.cs and PresetAudition.Kits.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{DeviceKind, SessionNote, preset::PresetPatch};

/// What a preview plays. All phrases last two bars at 120 BPM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Input {
    Groove,
    /// One hit of a saved Sampler preset that answers only on its slice keys.
    Slice(u8),
    Held,
    Bass,
    Pad,
    Texture,
    Lead,
    Pluck,
    Keys,
    Arpeggiate,
    Melody,
    Chromatic,
    Lengths,
    Velocity,
    Repeat,
}

pub(super) struct Phrase {
    pub(super) notes: Vec<SessionNote>,
    pub(super) beats: f64,
    /// Longest time the sound may ring after the phrase, in seconds.
    pub(super) tail: f64,
    /// Whether the instrument hears a running transport and plays its own pattern.
    pub(super) rolling: bool,
}

impl Input {
    pub(super) fn select(patch: &PresetPatch, category: &str, name: &str) -> Self {
        let kind = patch.builtin_kind;
        if patch.kind == DeviceKind::Midi {
            return match kind {
                0 => Self::Arpeggiate,
                1 => Self::Melody,
                2 => Self::Chromatic,
                3 => Self::Lengths,
                4 => Self::Velocity,
                _ => Self::Repeat,
            };
        }
        if let Some(sampler) = patch.sampler() {
            let program = ndms_instruments::sampler_editor_program(
                &serde_json::Value::Null,
                Some(&sampler.state),
            )
            .expect("validated Sampler preset");
            if program.sliced {
                return Self::Slice(program.first_note);
            }
        }
        Self::instrument(kind, category, name)
    }

    fn instrument(kind: i32, category: &str, name: &str) -> Self {
        match kind {
            12 => return Self::Groove,
            8 | 15 => return Self::Held,
            _ => {}
        }
        let text = format!("{category} {name}").to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        if has(&["sequence", "arp", "generative"]) {
            Self::Held
        } else if has(&["bass", "sub", "acid", "growl", "wobble", "808"]) {
            Self::Bass
        } else if has(&[
            "pad",
            "ambient",
            "ensemble",
            "string",
            "choir",
            "bowed",
            "waterfall",
            "swell",
            "morph",
        ]) {
            Self::Pad
        } else if has(&["texture", "drone", "sweep", " fx", "motion", "noise"]) {
            Self::Texture
        } else if has(&["lead", "brass", "solo", "whistle"]) {
            Self::Lead
        } else if has(&[
            "bell",
            "mallet",
            "pluck",
            "harp",
            "music box",
            "perc",
            "marimba",
            "vibra",
        ]) {
            Self::Pluck
        } else if has(&["keys", "piano", "organ", "electric", "rhodes"]) {
            Self::Keys
        } else {
            match kind {
                7 => Self::Bass,
                13 => Self::Lead,
                2 => Self::Pluck,
                10 => Self::Texture,
                _ => Self::Keys,
            }
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Groove => "groove",
            Self::Slice(_) => "sample",
            Self::Held | Self::Arpeggiate => "held chord",
            Self::Bass => "bass riff",
            Self::Pad => "pad chord",
            Self::Texture => "texture",
            Self::Lead => "lead line",
            Self::Pluck => "arpeggio",
            Self::Keys => "keys",
            Self::Melody => "melody",
            Self::Chromatic => "chromatic run",
            Self::Lengths => "mixed lengths",
            Self::Velocity => "velocity ramp",
            Self::Repeat => "repeating line",
        }
    }

    pub(super) fn phrase(self) -> Phrase {
        let (notes, tail) = match self {
            Self::Slice(pitch) => (vec![note(pitch, 0., 1., 0.75)], 2.0),
            // GM drum map (Nota Rhythm): kick 36, snare 38, clap 39, rim 37, hats 42 / 46, toms 45 / 41.
            Self::Groove => (groove(), 1.5),
            // A held chord for arp and sequencer synths: they make the rhythm themselves.
            Self::Held => (chord(0., 7.5, 0.8, &[48, 55, 60, 63, 67]), 3.0),
            // A syncopated riff with an octave jump and two overlapping (glide / legato) moves.
            Self::Bass => (
                line(&[
                    (0., 0.45, 36, 0.95),
                    (0.75, 0.25, 36, 0.7),
                    (1., 0.45, 48, 0.85),
                    (1.5, 0.5, 46, 0.75),
                    (2., 0.7, 43, 0.9),
                    (2.75, 0.5, 41, 0.75),
                    (3.5, 0.5, 39, 0.8),
                    (4., 0.45, 36, 0.95),
                    (4.75, 0.25, 36, 0.7),
                    (5., 0.45, 48, 0.85),
                    (5.5, 0.6, 43, 0.75),
                    (6., 0.95, 44, 0.9),
                    (6.9, 0.6, 43, 0.8),
                    (7.5, 0.45, 36, 0.85),
                ]),
                1.5,
            ),
            // Cmaj9 to Am9, voiced wide, held long enough for a slow attack to bloom.
            Self::Pad => (
                [
                    chord(0., 3.8, 0.7, &[48, 55, 64, 71, 74]),
                    chord(4., 3.8, 0.7, &[45, 52, 60, 67, 71]),
                ]
                .concat(),
                4.5,
            ),
            // A slow, low drone with a fifth and a late ninth.
            Self::Texture => (
                [
                    chord(0., 6.5, 0.7, &[36, 43, 55]),
                    line(&[(3., 3.5, 62, 0.55)]),
                ]
                .concat(),
                4.5,
            ),
            // A melody with a legato run and a long last note for vibrato and filter motion.
            Self::Lead => (
                line(&[
                    (0., 0.5, 60, 0.75),
                    (0.5, 0.5, 63, 0.75),
                    (1., 1., 67, 0.85),
                    (2., 0.3, 70, 0.75),
                    (2.25, 0.3, 72, 0.75),
                    (2.5, 0.3, 70, 0.75),
                    (2.75, 1.25, 67, 0.8),
                    (4., 0.5, 65, 0.75),
                    (4.5, 0.55, 67, 0.75),
                    (5., 0.55, 70, 0.75),
                    (5.5, 2.3, 72, 0.9),
                ]),
                2.0,
            ),
            // Rising and falling arpeggio in the upper register, finishing on a chord.
            Self::Pluck => {
                let keys = [60, 64, 67, 72, 76, 72, 67, 64, 57, 60, 64, 69];
                let mut notes = sequence(0.45, 0.5, 0.75, &keys);
                for note in &mut notes {
                    // Seq writes a share of the step; these are 0.45 beats.
                    note.length = 0.45;
                }
                notes[4].velocity = 0.85;
                notes[11].velocity = 0.85;
                notes.extend(chord(6., 1.5, 0.8, &[60, 64, 67, 72]));
                (notes, 3.0)
            }
            // Chords with a melody on top, then a stab: attack, body and release.
            Self::Keys => (keys(), 2.5),
            Self::Arpeggiate => (
                [
                    chord(0., 3.9, 0.8, &[48, 55, 60, 64]),
                    chord(4., 3.9, 0.8, &[45, 52, 57, 60]),
                ]
                .concat(),
                2.0,
            ),
            Self::Melody => (
                sequence(0.9, 1., 0.8, &[60, 62, 64, 65, 67, 69, 71, 72]),
                2.0,
            ),
            Self::Chromatic => (
                sequence(
                    0.45,
                    0.5,
                    0.75,
                    &[
                        60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 71, 69, 67,
                    ],
                ),
                1.5,
            ),
            Self::Lengths => (
                line(&[
                    (0., 0.2, 60, 0.75),
                    (0.5, 0.2, 64, 0.75),
                    (1., 1.5, 67, 0.75),
                    (3., 0.1, 72, 0.75),
                    (3.25, 0.1, 72, 0.75),
                    (3.5, 0.4, 71, 0.75),
                    (4., 2., 69, 0.75),
                    (6., 0.25, 67, 0.75),
                    (6.5, 0.25, 64, 0.75),
                    (7., 0.9, 60, 0.75),
                ]),
                1.5,
            ),
            Self::Velocity => (
                (0..16)
                    .map(|index| {
                        let step = if index < 8 { index } else { 15 - index };
                        note(
                            [60, 64, 67, 64][index as usize % 4],
                            f64::from(index) * 0.5,
                            0.4,
                            0.15 + 0.85 * f64::from(step) / 7.0,
                        )
                    })
                    .collect(),
                1.5,
            ),
            Self::Repeat => (
                sequence(
                    0.45,
                    0.5,
                    0.75,
                    &[
                        60, 64, 67, 72, 67, 64, 60, 64, 67, 72, 67, 64, 60, 67, 72, 76,
                    ],
                ),
                1.5,
            ),
        };
        Phrase {
            notes,
            beats: 8.0,
            tail,
            rolling: matches!(
                self,
                Self::Held
                    | Self::Arpeggiate
                    | Self::Melody
                    | Self::Chromatic
                    | Self::Lengths
                    | Self::Velocity
                    | Self::Repeat
            ),
        }
    }
}

fn keys() -> Vec<SessionNote> {
    [
        chord(0., 1.4, 0.75, &[48, 60, 64, 67, 71]),
        line(&[
            (1.5, 0.45, 76, 0.7),
            (2., 0.45, 74, 0.65),
            (2.5, 0.9, 72, 0.7),
        ]),
        chord(4., 1.4, 0.75, &[45, 57, 60, 64, 67]),
        line(&[(5.5, 0.45, 72, 0.7), (6., 0.45, 71, 0.65)]),
        chord(6.5, 1.2, 0.8, &[43, 55, 59, 62, 65]),
    ]
    .concat()
}

fn groove() -> Vec<SessionNote> {
    let mut notes = line(&[
        (0., 0.25, 36, 1.),
        (1.75, 0.25, 36, 0.8),
        (2., 0.25, 36, 0.95),
        (4., 0.25, 36, 1.),
        (5.75, 0.25, 36, 0.8),
        (6., 0.25, 36, 0.95),
        (1., 0.25, 38, 0.9),
        (3., 0.25, 38, 0.9),
        (5., 0.25, 38, 0.9),
        (7., 0.25, 39, 0.9),
        (3.75, 0.25, 37, 0.6),
        (6.5, 0.25, 45, 0.8),
        (6.75, 0.25, 41, 0.8),
        (7.5, 0.25, 46, 0.7),
    ]);
    notes.extend((0..12).map(|index| {
        note(
            if index == 7 { 46 } else { 42 },
            f64::from(index) * 0.5,
            0.25,
            if index % 2 == 0 { 0.75 } else { 0.5 },
        )
    }));
    notes
}

/// Two bars on the pad map every factory kit shares (36 kick to 51 cowbell). Swing delays the odd
/// sixteenths by up to an eighth of a beat. Notes a kit lacks do not sound.
pub(super) fn kit_groove(swing: f64) -> Vec<SessionNote> {
    let mut notes = Vec::new();
    let mut hit = |beat: f64, pitch, velocity| {
        let late = if (beat * 4.0) as u32 % 2 == 1 {
            swing * 0.125
        } else {
            0.0
        };
        notes.push(note(pitch, beat + late, 0.2, velocity));
    };
    for beat in [0., 1.75, 2.5, 4., 4.75, 6.5] {
        hit(beat, 36, 0.95);
    }
    for beat in [1., 3., 5.] {
        hit(beat, 38, 0.9);
    }
    hit(7., 39, 0.85);
    hit(7., 38, 0.75);
    hit(3.75, 38, 0.3);
    hit(0., 49, 0.7);
    // Bar 1: eighths, open on the last "and". Bar 2: sixteenths, where the swing shows.
    for step in (0..16).step_by(2).chain(16..28) {
        let velocity = match step % 4 {
            0 => 0.7,
            2 => 0.5,
            _ => 0.32,
        };
        hit(
            f64::from(step) * 0.25,
            if step == 14 { 46 } else { 42 },
            velocity,
        );
    }
    for (beat, pitch, velocity) in [
        (4.75, 48, 0.6),
        (5.5, 50, 0.55),
        (5.75, 47, 0.6),
        (6.25, 51, 0.5),
        (2.25, 37, 0.45),
        (7.25, 45, 0.8),
        (7.5, 43, 0.8),
        (7.75, 41, 0.85),
    ] {
        hit(beat, pitch, velocity);
    }
    notes
}

/// Notes as (start, length, pitch, velocity), the order Nota writes them in.
pub(super) fn line(notes: &[(f64, f64, u8, f64)]) -> Vec<SessionNote> {
    notes
        .iter()
        .map(|&(start, length, pitch, velocity)| note(pitch, start, length, velocity))
        .collect()
}

pub(super) fn chord(start: f64, length: f64, velocity: f64, pitches: &[u8]) -> Vec<SessionNote> {
    pitches
        .iter()
        .map(|&pitch| note(pitch, start, length, velocity))
        .collect()
}

/// One note per step, each `length` of a step long.
pub(super) fn sequence(length: f64, step: f64, velocity: f64, pitches: &[u8]) -> Vec<SessionNote> {
    pitches
        .iter()
        .zip(0..)
        .map(|(&pitch, index)| note(pitch, f64::from(index) * step, length * step, velocity))
        .collect()
}

pub(super) fn note(pitch: u8, start: f64, length: f64, velocity: f64) -> SessionNote {
    SessionNote {
        pitch,
        start,
        length,
        velocity,
        articulation: 0,
    }
}
