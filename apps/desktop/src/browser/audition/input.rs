// SPDX-License-Identifier: AGPL-3.0-only
// Routing rules from Nota PresetAudition.cs at ea4778c2. The test signals are independent.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_session::{DeviceKind, SessionNote, preset::PresetPatch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Input {
    Groove,
    Sampler(u8),
    Held,
    Bass,
    Pad,
    Texture,
    Lead,
    Pluck,
    Keys,
    Root,
    Chromatic,
    Lengths,
    Velocity,
    Repeat,
}

impl Input {
    pub(super) fn select(patch: &PresetPatch, category: &str, name: &str) -> Self {
        let kind = patch.builtin_kind;
        if patch.kind == DeviceKind::Midi {
            return match kind {
                0 => Self::Held,
                1 => Self::Root,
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
            let pitch = if program.sliced {
                program.first_note
            } else {
                sampler
                    .source
                    .as_ref()
                    .map_or(60, |source| source.root_note)
            };
            return Self::Sampler(pitch);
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
            Self::Sampler(_) => "sample",
            Self::Held => "held chord",
            Self::Bass => "bass",
            Self::Pad => "pad chord",
            Self::Texture => "texture",
            Self::Lead => "lead",
            Self::Pluck => "pluck",
            Self::Keys => "keys",
            Self::Root => "single root",
            Self::Chromatic => "chromatic pair",
            Self::Lengths => "mixed lengths",
            Self::Velocity => "velocity ramp",
            Self::Repeat => "repeated note",
        }
    }

    pub(super) fn notes(self) -> Vec<SessionNote> {
        let single = |pitch, length| vec![note(pitch, 0., length, 0.7)];
        let chord = |length| {
            [57, 60, 64]
                .map(|pitch| note(pitch, 0., length, 0.7))
                .to_vec()
        };
        match self {
            Self::Groove => vec![note(36, 0., 0.2, 0.8), note(38, 1., 0.2, 0.7)],
            Self::Sampler(pitch) => single(pitch, 1.),
            Self::Held => chord(2.5),
            Self::Bass => single(40, 1.25),
            Self::Pad => chord(3.25),
            Self::Texture => single(60, 3.25),
            Self::Lead => single(72, 1.5),
            Self::Pluck => single(65, 0.25),
            Self::Keys => single(60, 1.),
            Self::Root => single(57, 1.75),
            Self::Chromatic => vec![note(60, 0., 0.5, 0.7), note(61, 1., 0.5, 0.7)],
            Self::Lengths => vec![note(60, 0., 0.125, 0.7), note(60, 1., 1.5, 0.7)],
            Self::Velocity | Self::Repeat => (0..4)
                .map(|index| {
                    let velocity = if self == Self::Velocity {
                        0.25 + f64::from(index) * 0.23
                    } else {
                        0.7
                    };
                    note(60, f64::from(index) * 0.75, 0.375, velocity)
                })
                .collect(),
        }
    }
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
