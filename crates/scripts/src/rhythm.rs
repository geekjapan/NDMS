// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm pattern tools follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceKind, RhythmEdit, RhythmStep, ScriptRhythmPattern};
use serde::{Deserialize, Serialize};

use crate::project_view::ProjectView;
use crate::wire::DeviceAddress;

pub(crate) const MAX_RHYTHM_TRACKS: usize = 8;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RhythmTrack {
    current_bank: u8,
    selected_voice: u8,
    banks: [[[Option<ActiveStep>; 16]; 8]; 4],
    #[serde(skip)]
    raw_parameters_edited: bool,
    #[serde(skip)]
    bank_selected: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
struct ActiveStep(u8, bool);

impl ActiveStep {
    fn capture(step: RhythmStep) -> Option<Self> {
        step.on
            .then(|| Self((step.velocity * 255.).round() as u8, step.accent))
    }
}

impl From<ScriptRhythmPattern> for RhythmTrack {
    fn from(pattern: ScriptRhythmPattern) -> Self {
        Self {
            current_bank: pattern.current_bank,
            selected_voice: pattern.selected_voice,
            banks: pattern
                .banks
                .map(|bank| bank.map(|row| row.map(ActiveStep::capture))),
            raw_parameters_edited: false,
            bank_selected: false,
        }
    }
}

pub(crate) fn is_edit(name: &str) -> bool {
    matches!(
        name,
        "select_rhythm_bank"
            | "select_rhythm_voice"
            | "copy_rhythm_bank"
            | "clear_rhythm_bank"
            | "clear_rhythm_voice"
            | "set_rhythm_step"
            | "set_rhythm_row"
            | "set_rhythm_pattern"
    )
}

fn checked(address: u8, limit: usize) -> Result<usize, &'static str> {
    let address = usize::from(address);
    (address < limit)
        .then_some(address)
        .ok_or("Rhythm address out of bounds")
}

fn validate_step(step: RhythmStep) -> Result<Option<ActiveStep>, &'static str> {
    if !(0. ..=1.).contains(&step.velocity) {
        return Err("Rhythm step velocity must be between zero and one");
    }
    Ok(ActiveStep::capture(step))
}

impl RhythmTrack {
    fn current(&self) -> Result<usize, &'static str> {
        if self.raw_parameters_edited {
            return Err(
                "Rhythm pattern access needs a new script run after instrument parameter edits",
            );
        }
        checked(self.current_bank, 4)
    }

    fn stage(&mut self, edit: &RhythmEdit) -> Result<(), &'static str> {
        let current = self.current()?;
        match edit {
            RhythmEdit::SelectBank { bank } => {
                checked(*bank, 4)?;
                self.current_bank = *bank;
                self.bank_selected = true;
            }
            RhythmEdit::SelectVoice { voice } => {
                checked(*voice, 8)?;
                self.selected_voice = *voice;
            }
            RhythmEdit::CopyBank { from, to } => {
                let (from, to) = (checked(*from, 4)?, checked(*to, 4)?);
                if from == to {
                    return Err("choose different Rhythm banks");
                }
                self.banks[to] = self.banks[from];
            }
            RhythmEdit::ClearBank { bank } => self.banks[checked(*bank, 4)?] = [[None; 16]; 8],
            RhythmEdit::ClearVoice { voice } => {
                self.banks[current][checked(*voice, 8)?] = [None; 16];
            }
            RhythmEdit::SetStep { voice, index, step } => {
                self.banks[current][checked(*voice, 8)?][checked(*index, 16)?] =
                    validate_step(*step)?;
            }
            RhythmEdit::ReplacePattern { rows } => {
                if !(1..=8).contains(&rows.len()) {
                    return Err("expected one to eight Rhythm voice rows");
                }
                let mut seen = [false; 8];
                let mut bank = self.banks[current];
                for row in rows {
                    let voice = checked(row.voice, 8)?;
                    if std::mem::replace(&mut seen[voice], true) {
                        return Err("duplicate Rhythm voice row");
                    }
                    for (cell, step) in bank[voice].iter_mut().zip(row.steps) {
                        *cell = validate_step(step)?;
                    }
                }
                self.banks[current] = bank;
            }
            _ => return Err("unsupported Rhythm script edit"),
        }
        Ok(())
    }

    #[cfg(feature = "worker")]
    fn query(&self, bank: Option<u8>) -> Result<serde_json::Value, &'static str> {
        let current = self.current()?;
        let bank = bank.map_or(Ok(current), |bank| checked(bank, 4))?;
        let voices: Vec<_> = self.banks[bank]
            .iter()
            .enumerate()
            .map(|(voice, row)| {
                let row = row.map(|step| RhythmStep {
                    on: step.is_some(),
                    velocity: step.map_or(0., |step| f32::from(step.0) / 255.),
                    accent: step.is_some_and(|step| step.1),
                });
                ndms_mcp::script_rhythm_pattern_voice(voice, &row)
            })
            .collect();
        Ok(serde_json::json!({
            "currentBank": current,
            "selectedVoice": self.selected_voice,
            "bank": bank,
            "voices": voices,
        }))
    }
}

impl ProjectView {
    #[cfg(feature = "worker")]
    pub(crate) fn rhythm_pattern(
        &mut self,
        id: u32,
        bank: Option<u8>,
    ) -> Result<serde_json::Value, &'static str> {
        self.rhythm_track(id)?.query(bank)
    }

    pub(crate) fn stage_rhythm(&mut self, id: u32, edit: &RhythmEdit) -> Result<(), &'static str> {
        self.rhythm_track(id)?.stage(edit)
    }

    fn rhythm_track(&mut self, id: u32) -> Result<&mut RhythmTrack, &'static str> {
        if !self.tracks.iter().any(|track| track.id == id) {
            return Err("unknown Rhythm trackId");
        }
        self.rhythms
            .get_mut(&id)
            .ok_or("built-in Rhythm pattern is unavailable within the script snapshot limit")
    }

    pub(crate) fn check_rhythm_raw_parameters(
        &self,
        address: DeviceAddress,
    ) -> Result<(), &'static str> {
        if address.chain == DeviceKind::Instrument
            && self
                .rhythms
                .get(&address.track)
                .is_some_and(|track| track.bank_selected)
        {
            return Err(
                "Rhythm instrument parameter access needs a new script run after selecting a bank",
            );
        }
        Ok(())
    }

    pub(crate) fn stage_rhythm_raw_parameters(
        &mut self,
        address: DeviceAddress,
    ) -> Result<(), &'static str> {
        self.check_rhythm_raw_parameters(address)?;
        if address.chain == DeviceKind::Instrument
            && let Some(track) = self.rhythms.get_mut(&address.track)
        {
            track.raw_parameters_edited = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn eight_dense_four_bank_snapshots_fit_within_48_kib() {
        let bank = [[RhythmStep {
            on: true,
            velocity: 1.,
            accent: true,
        }; 16]; 8];
        let snapshot: BTreeMap<_, _> = (0..MAX_RHYTHM_TRACKS)
            .map(|index| {
                (
                    u32::MAX - index as u32,
                    RhythmTrack::from(ScriptRhythmPattern {
                        current_bank: 3,
                        selected_voice: 7,
                        banks: [bank; 4],
                    }),
                )
            })
            .collect();
        assert!(serde_json::to_vec(&snapshot).unwrap().len() <= 48 * 1024);
    }

    #[test]
    fn replay_rejects_unavailable_operations_and_keeps_prior_rows_intact() {
        use ndms_session::RhythmRow;

        let mut snapshot = RhythmTrack::from(ScriptRhythmPattern::for_new_instrument());
        let edit = RhythmEdit::SetVoiceSource {
            voice: 0,
            sample: true,
        };
        assert!(snapshot.stage(&edit).is_err());
        let before = serde_json::to_vec(&snapshot).unwrap();
        let steps = [RhythmStep {
            on: true,
            velocity: 1.,
            accent: true,
        }; 16];
        let valid = RhythmRow { voice: 0, steps };
        let mut bad = RhythmRow { voice: 1, steps };
        bad.steps[15].velocity = 2.;
        assert!(
            snapshot
                .stage(&RhythmEdit::ReplacePattern {
                    rows: vec![valid, bad]
                })
                .is_err()
        );
        assert_eq!(serde_json::to_vec(&snapshot).unwrap(), before);
    }
}
