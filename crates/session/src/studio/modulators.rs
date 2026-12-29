// SPDX-License-Identifier: AGPL-3.0-only
// Settings and limits follow Nota Modulation.cpp and EngineModulation.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use super::{CvOwner, cv_edit::modulator, integer};
use crate::{
    Command, CvEdit, ProjectSession, SessionError, Stamp, edit::Candidate, identity::items,
};

/// A setting that the node of a modulator shows.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ModulatorField {
    /// The LFO's shape, the note signal of MIDI→CV or the operation of Math.
    Choice,
    TempoSync,
    RateHz,
    RateBeats,
    /// The Macro's value and the gain of Math.
    Depth,
    Phase,
    /// The smoothing time of MIDI→CV.
    Attack,
    Decay,
    Sustain,
    Release,
    Offset,
}

/// Modulator kinds, as Nota numbers them.
const LFO: i64 = 0;
const ENVELOPE: i64 = 1;
const MIDI: i64 = 2;
const ADSR: i64 = 3;
const MACRO: i64 = 4;
const MATH: i64 = 5;

impl ModulatorField {
    /// The settings on a node, in the order of ModularView.cs:1064-1130.
    pub fn of(kind: u8) -> &'static [Self] {
        use ModulatorField::*;
        match i64::from(kind) {
            LFO => &[Choice, TempoSync, RateHz, RateBeats, Depth, Phase],
            ENVELOPE => &[Attack, Release, Depth],
            MIDI => &[Choice, Attack, Depth],
            ADSR => &[Attack, Decay, Sustain, Release, Depth],
            MACRO => &[Depth],
            MATH => &[Choice, Depth, Offset],
            _ => &[],
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Choice => "waveform",
            Self::TempoSync => "tempoSync",
            Self::RateHz => "rateHz",
            Self::RateBeats => "rateSyncBeats",
            Self::Depth => "depth",
            Self::Phase => "phase",
            Self::Attack => "attack",
            Self::Decay => "decay",
            Self::Sustain => "sustain",
            Self::Release => "release",
            Self::Offset => "mathOffset",
        }
    }

    /// ProjectModel.cs:242-254.
    fn default(self) -> f64 {
        match self {
            Self::Choice | Self::Phase | Self::Offset => 0.0,
            Self::TempoSync | Self::RateHz | Self::Depth => 1.0,
            Self::RateBeats => 0.5,
            Self::Attack => 10.0,
            Self::Decay => 200.0,
            Self::Sustain => 0.7,
            Self::Release => 120.0,
        }
    }

    fn read(self, row: &Value) -> f64 {
        let value = &row[self.key()];
        value
            .as_bool()
            .map(|on| f64::from(u8::from(on)))
            .or_else(|| value.as_f64())
            .unwrap_or_else(|| self.default())
    }

    /// Modulation.cpp:87-117 limits a value. A choice must be one that the node offers.
    fn limit(self, kind: i64, value: f64) -> Option<f64> {
        let choices = match kind {
            LFO => 5.0,
            MIDI => 3.0,
            MATH => 7.0,
            _ => 0.0,
        };
        Some(match self {
            _ if !value.is_finite() || value.abs() > f64::from(f32::MAX) => return None,
            Self::Choice => {
                let choice = value.round();
                return (0.0..choices).contains(&choice).then_some(choice);
            }
            Self::TempoSync => f64::from(u8::from(value > 0.5)),
            Self::Depth => value.clamp(0.0, if kind == MATH { 2.0 } else { 1.0 }),
            Self::Attack => value.max(0.1),
            Self::Decay | Self::Release => value.max(1.0),
            Self::Sustain => value.clamp(0.0, 1.0),
            Self::RateHz | Self::RateBeats | Self::Phase | Self::Offset => value,
        })
    }

    fn json(self, value: f64) -> Value {
        match self {
            Self::Choice => json!(value as i64),
            Self::TempoSync => json!(value > 0.5),
            _ => json!(value),
        }
    }
}

const MISSING: SessionError = SessionError::InvalidEdit("The modulator is no longer there");

impl ProjectSession {
    pub fn add_modulator(
        &mut self,
        stamp: Stamp,
        owner: impl Into<CvOwner>,
        kind: u8,
    ) -> Result<i32, SessionError> {
        let owner = owner.into();
        let track = owner.track_index(&self.current.ids)?;
        let row = super::channel(self.document().manifest(), track);
        let id = row
            .map_or(&[][..], |row| items(&row["modulators"]))
            .iter()
            .filter_map(|row| integer(row, "id", -1).and_then(|id| i32::try_from(id).ok()))
            .max()
            .unwrap_or(-1)
            .max(-1)
            .checked_add(1)
            .ok_or(SessionError::InvalidEdit("No modulator IDs remain"))?;
        self.apply(
            stamp,
            &[Command::EditCv {
                edit: CvEdit::AddModulator { owner, id, kind },
            }],
        )?;
        Ok(id)
    }

    /// A setting of a modulator, or `None` if its node does not show the setting.
    pub fn modulator_value(&self, owner: CvOwner, id: i32, field: ModulatorField) -> Option<f64> {
        let track = owner.track_index(&self.current.ids).ok()?;
        let strip = super::channel(self.document().manifest(), track)?;
        let (_, row) = modulator(strip, id)?;
        let kind = u8::try_from(integer(row, "kind", 0)?).ok()?;
        ModulatorField::of(kind)
            .contains(&field)
            .then(|| field.read(row))
    }
}

pub(super) fn set(
    edit: &mut Candidate<'_>,
    owner: CvOwner,
    id: i32,
    field: ModulatorField,
    value: f64,
) -> Result<(), SessionError> {
    let track = owner.track_index(&edit.ids)?;
    let strip = super::cv_edit::channel_mut(&mut edit.manifest, track)?;
    let (index, row) = modulator(strip, id).ok_or(MISSING)?;
    let kind = integer(row, "kind", 0).ok_or(MISSING)?;
    let value = u8::try_from(kind)
        .ok()
        .filter(|kind| ModulatorField::of(*kind).contains(&field))
        .and_then(|_| field.limit(kind, value))
        .ok_or(SessionError::InvalidEdit(
            "The modulator cannot take this value",
        ))?;
    let row = &mut strip["modulators"][index];
    if field.read(row) != value {
        row[field.key()] = field.json(value);
    }
    Ok(())
}

/// EngineModulation.cpp:69-90. The cables of the modulator go with it, so each parameter returns
/// to the value that it had before the modulation.
pub(super) fn remove(
    edit: &mut Candidate<'_>,
    owner: CvOwner,
    id: i32,
) -> Result<(), SessionError> {
    let track = owner.track_index(&edit.ids)?;
    let strip = super::cv_edit::channel_mut(&mut edit.manifest, track)?;
    let (index, _) = modulator(strip, id).ok_or(MISSING)?;
    let same = |row: &Value, key| integer(row, key, -1) == Some(i64::from(id));
    if let Some(rows) = strip["modulators"].as_array_mut() {
        rows.remove(index);
        // Nota never gives an ID again. NDMS can, so no input may keep the old one.
        for row in rows {
            for key in ["inputA", "inputB"] {
                if same(row, key) {
                    row[key] = json!(-1);
                }
            }
        }
    }
    if let Some(links) = strip["cvLinks"].as_array_mut() {
        links.retain(|link| {
            integer(link, "sourceKind", 0) != Some(0)
                || integer(link, "source", 0) != Some(i64::from(id))
        });
    }
    Ok(())
}
