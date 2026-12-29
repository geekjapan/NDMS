// SPDX-License-Identifier: AGPL-3.0-only
// Automatic source and kit-tempo selection follows Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use ndms_media::Audio;
use serde::{Deserialize, Serialize};

use super::super::kit_samples::Sound;
use super::{
    super::sample_index::{Signature, signature},
    SAMPLE_RATE, preset_phrase, render,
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
    Kit(Sound),
    File {
        path: PathBuf,
        signature: Option<Signature>,
    },
}

impl SampleInput {
    pub(in crate::browser) fn new(path: PathBuf) -> Self {
        if let Some(sound) = Sound::find(&path) {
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
    ) -> Result<Audio, String> {
        if self == Self::Sample {
            return sample
                .ok_or("Select a sample in an approved Files folder first.")?
                .render(cancelled);
        }
        let (bpm, kit_id, bass, keys, kick) = match self {
            Self::Drums => (110.0, Some("kompakt"), 0.0, 0.0, 2),
            Self::Keys => (110.0, None, 0.0, 0.7, 2),
            Self::Bass => (110.0, None, 0.7, 0.0, 2),
            Self::Auto | Self::Pop => (110.0, Some("kompakt"), 0.3, 0.4, 2),
            Self::House => (124.0, Some("volta"), 0.4, 0.35, 1),
            Self::Techno => (130.0, Some("kompakt"), 0.55, 0.15, 1),
            Self::HipHop => (90.0, Some("kompakt"), 0.45, 0.3, 2),
            Self::Trap => (140.0, Some("volta"), 0.5, 0.25, 4),
            Self::DrumAndBass => (172.0, Some("kompakt"), 0.5, 0.25, 2),
            Self::Synthwave => (100.0, Some("volta"), 0.32, 0.5, 2),
            Self::Ambient => (80.0, None, 0.1, 0.65, 4),
            Self::Sample => unreachable!(),
        };
        let beat_frames = (f64::from(SAMPLE_RATE) * 60.0 / bpm) as usize;
        let mut frames = vec![[0.0; 2]; beat_frames * 4];
        if let Some(kit) = ndms_instruments::factory_kits::factory_kits()
            .iter()
            .find(|kit| Some(kit.id.as_str()) == kit_id)
        {
            for (pitch, starts, gain) in [
                (
                    36,
                    (0..4)
                        .step_by(kick)
                        .map(|beat| beat_frames * beat)
                        .collect::<Vec<_>>(),
                    0.65,
                ),
                (38, vec![beat_frames, 3 * beat_frames], 0.45),
                (42, (0..8).map(|half| beat_frames * half / 2).collect(), 0.2),
            ] {
                if cancelled.load(Relaxed) {
                    return Err("Audition cancelled.".into());
                }
                let Some(index) = kit.pads.iter().position(|pad| pad.note == pitch) else {
                    continue;
                };
                let Some((drum, _)) = kit.render_pad(index) else {
                    continue;
                };
                for start in starts {
                    for (out, pcm) in frames[start..].iter_mut().zip(&drum.frames) {
                        out[0] += pcm[0] * gain;
                        out[1] += pcm[1] * gain;
                    }
                }
            }
        }
        for (gain, id, notes) in [
            (bass, "synth/Rubber Bass", &BASS_NOTES[..]),
            (
                keys,
                if self == Self::Ambient {
                    "synth/Warm Pad"
                } else {
                    "synth/Electric Piano"
                },
                &KEY_NOTES[..],
            ),
        ] {
            if gain == 0.0 {
                continue;
            }
            let patch = ndms_session::preset::factory_catalog()
                .iter()
                .find(|preset| preset.id == id)
                .and_then(|preset| preset.patch(false))
                .ok_or("The stock demo patch is unavailable.")?;
            let part = render(preset_phrase(patch, notes, bpm, cancelled)?, cancelled)?;
            for (out, frame) in frames.iter_mut().zip(part.frames) {
                out[0] += frame[0] * gain;
                out[1] += frame[1] * gain;
            }
        }
        let peak = frames
            .iter()
            .flatten()
            .map(|value| value.abs())
            .fold(0.0, f32::max);
        if peak > 0.0 {
            for sample in frames.iter_mut().flatten() {
                *sample *= 0.65 / peak;
            }
        }
        Ok(Audio {
            sample_rate: SAMPLE_RATE,
            frames,
        })
    }
}

const BASS_NOTES: [(u8, f64, f64); 5] = [
    (36, 0.0, 0.5),
    (39, 0.75, 0.25),
    (41, 1.25, 0.5),
    (36, 2.0, 0.5),
    (43, 3.0, 0.5),
];
const KEY_NOTES: [(u8, f64, f64); 6] = [
    (55, 0.0, 1.25),
    (60, 0.0, 1.25),
    (64, 0.0, 1.25),
    (57, 2.0, 1.25),
    (62, 2.0, 1.25),
    (65, 2.0, 1.25),
];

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
