// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MultisampleMapper.cs and MosaicCreateWindow.cs at ea4778c2.

//! The mapping of a folder as the Create multisample window shows it. It uses file names and
//! pitch estimates only, so changing an option never reads a sample again.

use std::fmt::Write;

use super::mapping::{self, Instrument, Region};
use crate::mosaic_escape;

/// The choices beside the instrument list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MultisampleOptions {
    /// Semitones added to every named note. `None` asks the pitch detector.
    pub octave: Option<i16>,
    /// How far the outermost roots stretch past themselves, in semitones.
    pub edge: i16,
    /// 0 plays in order, 1 at random, 2 at random without a repeat.
    pub round_robin: u8,
}

impl Default for MultisampleOptions {
    fn default() -> Self {
        Self {
            octave: None,
            edge: 12,
            round_robin: 2,
        }
    }
}

pub struct MultisampleSheet {
    /// The instrument with the most samples comes first.
    pub instruments: Vec<SheetInstrument>,
    pub octave_shift: i16,
    /// What the pitch detector heard. Empty when it was not asked or heard nothing.
    pub octave_note: String,
}

pub struct SheetInstrument {
    pub stem: String,
    /// Duplicates last, then by note and name.
    pub files: Vec<SheetFile>,
    /// Softest first, each with the velocities it answers.
    pub layers: Vec<(String, [u8; 2])>,
    pub roots: usize,
    pub round_robin: u8,
    pub releases: usize,
    /// Percent.
    pub confidence: u8,
    pub keys: [u8; 2],
    /// Keys half-way between two roots that are far apart.
    pub gaps: Vec<u8>,
    program: String,
    samples: Vec<usize>,
}

pub struct SheetFile {
    /// Its place in the list that was mapped.
    pub source: usize,
    pub name: String,
    pub note: Option<u8>,
    /// The note as the name spells it.
    pub named: Option<u8>,
    pub origin: NoteOrigin,
    pub layer: String,
    /// The name has no layer, and the file joined the softest one.
    pub layer_guessed: bool,
    pub round_robin: u8,
    pub release: bool,
    pub confidence: u8,
    pub duplicate: bool,
    pub keys: [u8; 2],
    pub velocities: [u8; 2],
    pub stretched: bool,
    pub near_gap: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoteOrigin {
    Name,
    /// A MIDI number in the name.
    Number,
    Analysis,
    None,
}

impl SheetFile {
    pub fn plays(&self) -> bool {
        self.note.is_some() && !self.duplicate
    }
}

/// The files whose pitch the mapping needs to hear.
pub fn multisample_pitches_wanted(names: &[String]) -> Vec<usize> {
    mapping::pitch_wanted(names.iter().map(String::as_str))
}

/// The fundamental as a fractional MIDI note, heard in the first 1.5 seconds.
pub fn multisample_pitch(audio: &ndms_media::Audio) -> Option<f64> {
    mapping::detect_pitch(audio)
}

pub fn multisample_note_name(note: u8) -> String {
    mapping::note_name(i16::from(note))
}

/// A preset name in words: `grand_piano` becomes `Grand Piano`.
pub fn multisample_title(stem: &str) -> String {
    let words = stem.split('_').filter(|word| !word.is_empty());
    let words: Vec<_> = words
        .map(|word| {
            let mut letters = word.chars();
            let first = letters.next().into_iter().flat_map(char::to_uppercase);
            first.chain(letters).collect::<String>()
        })
        .collect();
    words.join(" ")
}

impl MultisampleSheet {
    /// `pitches` holds an estimate for each file of `multisample_pitches_wanted`.
    pub fn map(names: &[String], pitches: &[Option<f64>], options: MultisampleOptions) -> Self {
        let proposal = mapping::map_estimates(
            names.iter().map(String::as_str),
            |index| pitches.get(index).copied().flatten(),
            options.octave,
            options.edge.clamp(0, 48),
        );
        let check = &proposal.octave_check;
        let octave_note = if proposal.octave_shift != 0 && options.octave.is_none() {
            let named: Vec<_> = check
                .named
                .iter()
                .map(|note| mapping::note_name(*note).to_lowercase())
                .collect();
            format!(
                "Pitch detector on {} files ({}): offset is a stable {}12. Whole set shifted one octave.",
                check.heard,
                named.join(", "),
                if proposal.octave_shift > 0 {
                    "+"
                } else {
                    "−"
                }
            )
        } else if check.heard > 0 {
            format!(
                "Pitch detector on {} files agrees with the names.",
                check.heard
            )
        } else {
            String::new()
        };
        Self {
            octave_shift: proposal.octave_shift,
            octave_note,
            instruments: proposal
                .instruments
                .into_iter()
                .map(|instrument| SheetInstrument::new(instrument, options.round_robin))
                .collect(),
        }
    }
}

impl SheetInstrument {
    fn new(instrument: Instrument<'_>, round_robin: u8) -> Self {
        let (program, samples) = instrument.program_with("", round_robin);
        let attacks = || instrument.used().filter(|region| !region.release);
        let key = |note: i16| note.clamp(0, 127) as u8;
        let roots: std::collections::BTreeSet<_> =
            attacks().filter_map(|region| region.note).collect();
        let layers = instrument.layers.iter().map(|layer| {
            let region = attacks().find(|region| region.layer == *layer);
            let velocity = region.map_or([0, 127], |region| region.velocity);
            // The lowest layer also answers velocity 0. The window counts from 1.
            (layer.clone(), [velocity[0].max(1), velocity[1]])
        });
        let lowest = instrument.used().map(|region| region.keys[0]).min();
        let highest = instrument.used().map(|region| region.keys[1]).max();
        let mut result = Self {
            layers: layers.collect(),
            roots: roots.len(),
            round_robin: instrument.used().map(|region| region.rr).max().unwrap_or(0),
            releases: instrument.used().filter(|region| region.release).count(),
            confidence: instrument.confidence(),
            keys: [key(lowest.unwrap_or(0)), key(highest.unwrap_or(0))],
            gaps: instrument.gaps.iter().copied().map(key).collect(),
            files: instrument.files.into_iter().map(SheetFile::new).collect(),
            stem: instrument.name,
            program,
            samples,
        };
        result
            .files
            .sort_by(|a, b| (a.duplicate, a.note, &a.name).cmp(&(b.duplicate, b.note, &b.name)));
        result
    }

    pub fn has_samples(&self) -> bool {
        !self.samples.is_empty()
    }

    /// The files that the program plays, in the order in which it numbers them.
    pub fn samples(&self) -> &[usize] {
        &self.samples
    }

    /// The program under its preset name. `reference` writes the place of file `n` of
    /// [`Self::samples`], and `source` is where the folder is.
    pub fn program(
        &self,
        name: &str,
        source: &str,
        mut reference: impl FnMut(usize) -> String,
    ) -> String {
        let mut text = String::with_capacity(self.program.len() * 2);
        for line in self.program.lines() {
            let slot = line
                .strip_prefix("file ")
                .and_then(|file| file.strip_prefix(ndms_instruments::MOSAIC_SAMPLE_PREFIX))
                .and_then(|slot| slot.parse().ok());
            if let Some(slot) = slot {
                writeln!(text, "file {}", mosaic_escape(&reference(slot))).unwrap();
            } else {
                writeln!(text, "{line}").unwrap();
            }
            if line == "mosaic 1" {
                writeln!(text, "name {}", mosaic_escape(name)).unwrap();
                writeln!(text, "source folder {}", mosaic_escape(source)).unwrap();
            }
        }
        text
    }
}

impl SheetFile {
    fn new(region: Region<'_>) -> Self {
        let note = |note: Option<i16>| note.map(|note| note.clamp(0, 127) as u8);
        Self {
            source: region.source,
            name: region.name.to_owned(),
            note: note(region.note),
            named: note(region.named),
            origin: match region.method {
                "name" => NoteOrigin::Name,
                "midi" => NoteOrigin::Number,
                "analysis" => NoteOrigin::Analysis,
                _ => NoteOrigin::None,
            },
            layer_guessed: region.layer_guessed,
            round_robin: region.rr,
            release: region.release,
            confidence: region.confidence,
            duplicate: region.duplicate,
            keys: region.keys.map(|key| key.clamp(0, 127) as u8),
            velocities: region.velocity,
            stretched: region.stretched,
            near_gap: region.near_gap,
            layer: region.layer,
        }
    }
}

#[cfg(test)]
mod tests;
