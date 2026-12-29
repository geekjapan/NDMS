// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's SampleClassifier, SampleNameHints, MusicalKey, and ImportTiming at
// ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod name;

use std::{fmt, path::Path};

const ONE_SHOT_MAX_SEC: f64 = 1.2;
const FIT_TOLERANCE: f64 = 0.04;
const LOOP_BEATS: [u8; 11] = [4, 8, 16, 32, 64, 2, 12, 24, 48, 3, 6];
const OCTAVES: [f64; 3] = [1.0, 2.0, 0.5];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKind {
    Unknown,
    Loop,
    OneShot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFactSource {
    None,
    Name,
    Folder,
    Duration,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleKeyMode {
    Major,
    Minor,
    Note,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleKey {
    pub tonic: u8,
    pub mode: SampleKeyMode,
}

impl fmt::Display for SampleKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MAJOR: [&str; 12] = [
            "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
        ];
        const MINOR: [&str; 12] = [
            "Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm",
        ];
        let names = if self.mode == SampleKeyMode::Minor {
            MINOR
        } else {
            MAJOR
        };
        f.write_str(names[usize::from(self.tonic % 12)])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleFacts {
    pub kind: SampleKind,
    pub kind_source: SampleFactSource,
    pub bpm: f64,
    pub bpm_source: SampleFactSource,
    pub key: Option<SampleKey>,
    pub key_source: SampleFactSource,
}

impl SampleFacts {
    /// Classify a measured sample using hints from its name and immediate parent folder.
    /// Measured key is (tonic, mode, confidence), with -1 for unknown tonic or mode.
    pub fn classify(
        path: &Path,
        duration_sec: f64,
        bpm: f64,
        tail_ratio: f32,
        key: (i32, i32, f32),
    ) -> Self {
        Self::classify_in(
            path,
            None,
            crate::SampleSummary {
                duration: duration_sec,
                bpm,
                tail_ratio,
                key,
            },
        )
    }

    /// A library sample also inherits the closest explicit kind below its registered root.
    pub fn classify_in(path: &Path, root: Option<&Path>, summary: crate::SampleSummary) -> Self {
        let crate::SampleSummary {
            duration: duration_sec,
            bpm,
            tail_ratio,
            key,
        } = summary;
        use SampleFactSource as Source;
        use SampleKind::*;

        let hints = name::hints(path, root);
        let (mut kind, mut kind_source) = if hints.kind != Unknown {
            (hints.kind, Source::Name)
        } else if hints.folder_kind != Unknown {
            (hints.folder_kind, Source::Folder)
        } else {
            (Unknown, Source::None)
        };
        if duration_sec > 0.0 && duration_sec < ONE_SHOT_MAX_SEC && kind_source != Source::Name {
            (kind, kind_source) = (OneShot, Source::Duration);
        }

        let decayed = f64::from(tail_ratio) < 0.12 && duration_sec < 6.0;
        let fit = if kind == OneShot {
            0.0
        } else {
            loop_fit(duration_sec, bpm)
        };
        let (mut tempo, mut bpm_source) = if hints.bpm > 0.0
            && (hints.bpm_explicit || kind == Loop || agrees(hints.bpm, fit, bpm, duration_sec))
        {
            if kind == Unknown && duration_sec >= ONE_SHOT_MAX_SEC {
                (kind, kind_source) = (Loop, Source::Name);
            }
            (hints.bpm, Source::Name)
        } else if fit > 0.0 {
            if kind == Unknown && !decayed {
                (kind, kind_source) = (Loop, Source::Duration);
            }
            (fit, Source::Duration)
        } else if bpm > 0.0 && kind != OneShot && (kind == Loop || duration_sec >= 8.0) {
            (bpm, Source::Audio)
        } else {
            (0.0, Source::None)
        };

        if kind == Unknown {
            if decayed {
                (kind, kind_source) = (OneShot, Source::Audio);
            } else if hints.drum_word && duration_sec < 2.5 {
                (kind, kind_source) = (OneShot, Source::Name);
            } else if duration_sec < 2.5 && tempo == 0.0 {
                (kind, kind_source) = (OneShot, Source::Duration);
            }
        }
        if kind == OneShot && bpm_source != Source::Name {
            (tempo, bpm_source) = (0.0, Source::None);
        }

        let (tonic, mode, confidence) = key;
        let (key, key_source) = if let Some(key) = hints.key {
            (Some(key), Source::Name)
        } else if (0..12).contains(&tonic) && f64::from(confidence) >= 0.55 {
            let mode = match (kind, mode) {
                (OneShot, _) => SampleKeyMode::Note,
                (_, 0) => SampleKeyMode::Major,
                (_, 1) => SampleKeyMode::Minor,
                _ => SampleKeyMode::Note,
            };
            (
                Some(SampleKey {
                    tonic: tonic as u8,
                    mode,
                }),
                Source::Audio,
            )
        } else {
            (None, Source::None)
        };

        Self {
            kind,
            kind_source,
            bpm: if tempo < 1e16 {
                (tempo * 100.0).round_ties_even() / 100.0
            } else {
                tempo
            },
            bpm_source,
            key,
            key_source,
        }
    }

    /// Return the source tempo to apply and the shortest pitch shift to the project key.
    /// A project key is (tonic, is_minor).
    pub fn adjustments(&self, warp_loops: bool, project_key: Option<(u8, bool)>) -> (f64, i8) {
        if self.kind == SampleKind::OneShot {
            return (0.0, 0);
        }
        let tempo = if self.kind == SampleKind::Loop && !warp_loops {
            0.0
        } else {
            self.bpm
        };
        let shift = match (self.key, project_key) {
            (Some(key), Some((tonic, minor))) => {
                let relative = match (key.mode, minor) {
                    (SampleKeyMode::Minor, false) => 9,
                    (SampleKeyMode::Major, true) => 3,
                    _ => 0,
                };
                let semitones = (i16::from(tonic) + relative - i16::from(key.tonic)).rem_euclid(12);
                ((semitones + 6).rem_euclid(12) - 6) as i8
            }
            _ => 0,
        };
        (tempo, shift)
    }
}

fn loop_fit(duration: f64, heard: f64) -> f64 {
    if duration < ONE_SHOT_MAX_SEC || heard <= 0.0 {
        return 0.0;
    }

    let (mut best, mut best_error) = (0.0, f64::MAX);
    for (i, beats) in LOOP_BEATS.into_iter().enumerate() {
        let bpm = f64::from(beats) * 60.0 / duration;
        if !(60.0..=200.0).contains(&bpm) {
            continue;
        }
        let mut error = OCTAVES
            .map(|octave| {
                let pulse = heard * octave;
                (bpm - pulse).abs() / pulse + if octave == 1.0 { 0.0 } else { 0.005 }
            })
            .into_iter()
            .fold(f64::MAX, f64::min);
        if i >= 5 {
            error += 0.008;
        }
        if !(75.0..=170.0).contains(&bpm) {
            error += 0.015;
        }
        if error < best_error {
            (best, best_error) = (bpm, error);
        }
    }

    if best_error > FIT_TOLERANCE {
        return 0.0;
    }
    let rounded = best.round_ties_even();
    if (best - rounded).abs() < 0.06 {
        rounded
    } else {
        best
    }
}

fn agrees(named: f64, fit: f64, heard: f64, duration: f64) -> bool {
    let close = |bpm: f64| (bpm - named).abs() / named < FIT_TOLERANCE;
    if (fit > 0.0 && close(fit))
        || (heard > 0.0 && OCTAVES.into_iter().any(|oct| close(heard * oct)))
    {
        return true;
    }
    if duration < ONE_SHOT_MAX_SEC {
        return false;
    }
    let beats = duration * named / 60.0;
    let rounded = beats.round_ties_even();
    (beats - rounded).abs() < 0.02 && LOOP_BEATS.into_iter().any(|b| f64::from(b) == rounded)
}
