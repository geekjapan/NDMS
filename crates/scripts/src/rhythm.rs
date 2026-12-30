// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm pattern tools follow Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceKind, RhythmEdit, RhythmStep, ScriptRhythmControls, ScriptRhythmPattern};
use serde::{Deserialize, Serialize};

use crate::project_view::ProjectView;
use crate::wire::DeviceAddress;

pub(crate) const MAX_RHYTHM_TRACKS: usize = 8;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RhythmTrack {
    current_bank: u8,
    selected_voice: u8,
    banks: [[[Option<ActiveStep>; 16]; 8]; 4],
    controls: Option<ScriptRhythmControls>,
    #[serde(default)]
    controls_edited: bool,
    #[serde(default)]
    raw_parameters_edited: bool,
    #[serde(default)]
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
            controls: None,
            controls_edited: false,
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
    ) || is_control(name)
}

pub(crate) fn is_control(name: &str) -> bool {
    matches!(
        name,
        "set_rhythm_voice"
            | "set_rhythm_voice_source"
            | "set_rhythm_perform"
            | "add_rhythm_voice_fx"
            | "remove_rhythm_voice_fx"
            | "set_rhythm_voice_fx"
            | "set_rhythm_macro"
            | "map_rhythm_macro"
            | "unmap_rhythm_macro"
    )
}

pub(crate) fn is_control_edit(edit: &RhythmEdit) -> bool {
    matches!(
        edit,
        RhythmEdit::SetParameters { .. }
            | RhythmEdit::SetVoiceSource { .. }
            | RhythmEdit::AddVoiceFx { .. }
            | RhythmEdit::RemoveVoiceFx { .. }
            | RhythmEdit::SetVoiceFx { .. }
            | RhythmEdit::SetMacro { .. }
            | RhythmEdit::MapMacro { .. }
            | RhythmEdit::UnmapMacro { .. }
            | RhythmEdit::ClearMacroMappings { .. }
    )
}

pub(crate) fn control_input_optional(name: &str, field: &str) -> bool {
    match name {
        "set_rhythm_voice" | "set_rhythm_voice_fx" => {
            !matches!(field, "trackId" | "voice" | "index")
        }
        "set_rhythm_perform" | "unmap_rhythm_macro" => field != "trackId",
        "set_rhythm_macro" => matches!(field, "value" | "name"),
        "map_rhythm_macro" => matches!(field, "device" | "rangeMin" | "rangeMax"),
        _ => false,
    }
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
    pub(crate) fn with_controls(mut self, controls: Option<ScriptRhythmControls>) -> Self {
        self.controls = controls;
        self
    }

    pub(crate) fn for_new_instrument() -> Self {
        Self::from(ScriptRhythmPattern::for_new_instrument())
            .with_controls(Some(ScriptRhythmControls::for_new_instrument()))
    }

    #[cfg(feature = "worker")]
    fn row_steps(row: &[Option<ActiveStep>; 16]) -> [RhythmStep; 16] {
        row.map(|step| RhythmStep {
            on: step.is_some(),
            velocity: step.map_or(0., |step| f32::from(step.0) / 255.),
            accent: step.is_some_and(|step| step.1),
        })
    }

    pub(crate) fn replace_kit(
        &mut self,
        kit: ndms_session::FactoryKitRecipe,
    ) -> Result<Vec<f64>, &'static str> {
        let previous = self
            .controls
            .as_ref()
            .ok_or("Rhythm controls are unavailable within the script snapshot limit")?;
        let controls = kit
            .rhythm_controls(Some(previous))
            .map_err(|_| "invalid factory Rhythm")?;
        let parameters = controls
            .parameters()
            .iter()
            .copied()
            .map(f64::from)
            .collect();
        self.controls = Some(controls);
        self.raw_parameters_edited = false;
        Ok(parameters)
    }

    fn check_control_access(&self) -> Result<(), &'static str> {
        if self.raw_parameters_edited {
            return Err(
                "Rhythm control access needs a new script run after instrument parameter edits",
            );
        }
        Ok(())
    }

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
            .map(|(voice, row)| ndms_mcp::script_rhythm_pattern_voice(voice, &Self::row_steps(row)))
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

    #[cfg(feature = "worker")]
    pub(crate) fn rhythm_control_read(
        &mut self,
        id: u32,
        query: ndms_mcp::ScriptRhythmControlQuery,
    ) -> Result<serde_json::Value, String> {
        let track = self.rhythm_track(id)?;
        track.check_control_access()?;
        let controls = track
            .controls
            .as_ref()
            .ok_or("Rhythm controls are unavailable within the script snapshot limit")?;
        query.read(controls)
    }

    pub(crate) fn stage_rhythm(&mut self, id: u32, edit: &RhythmEdit) -> Result<(), &'static str> {
        self.rhythm_track(id)?.stage(edit)
    }

    #[cfg(feature = "worker")]
    pub(crate) fn rhythm_controls(&self, id: u32) -> Option<&ScriptRhythmControls> {
        self.rhythms.get(&id)?.controls.as_ref()
    }

    pub(crate) fn rhythm_controls_for_edit(
        &mut self,
        id: u32,
    ) -> Result<&mut ScriptRhythmControls, &'static str> {
        let track = self.rhythm_track(id)?;
        track.check_control_access()?;
        let controls = track
            .controls
            .as_mut()
            .ok_or("Rhythm controls are unavailable within the script snapshot limit")?;
        track.controls_edited = true;
        Ok(controls)
    }

    pub(crate) fn stage_rhythm_control(
        &mut self,
        id: u32,
        edit: &RhythmEdit,
    ) -> Result<serde_json::Value, &'static str> {
        self.rhythm_controls_for_edit(id)?
            .stage(edit)
            .map_err(|error| match error {
                ndms_session::SessionError::InvalidEdit(reason) => reason,
                _ => "invalid Rhythm control edit",
            })
    }

    #[cfg(feature = "worker")]
    pub(crate) fn rhythm_control_summary(
        &self,
        id: u32,
        voice: Option<u8>,
    ) -> Result<serde_json::Value, String> {
        let track = self.rhythms.get(&id).ok_or("unknown Rhythm trackId")?;
        let controls = track
            .controls
            .as_ref()
            .ok_or("Rhythm controls unavailable")?;
        let row = voice.map(|voice| {
            RhythmTrack::row_steps(
                &track.banks[usize::from(track.current_bank)][usize::from(voice)],
            )
        });
        ndms_mcp::script_rhythm_control_summary(controls, voice.zip(row.as_ref()))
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
            && let Some(track) = self.rhythms.get(&address.track)
        {
            if track.bank_selected {
                return Err(
                    "Rhythm instrument parameter access needs a new script run after selecting a bank",
                );
            }
            if track.controls_edited {
                return Err(
                    "Rhythm instrument parameter access needs a new script run after editing Rhythm controls",
                );
            }
        }
        Ok(())
    }

    pub(crate) fn stage_rhythm_raw_parameters(
        &mut self,
        address: DeviceAddress,
        raw: &serde_json::Value,
    ) -> Result<(), &'static str> {
        self.check_rhythm_raw_parameters(address)?;
        if address.chain == DeviceKind::Instrument
            && let Some(track) = self.rhythms.get_mut(&address.track)
        {
            if let Some(controls) = &mut track.controls {
                let changes: Vec<(usize, f64)> = serde_json::from_value(raw.clone())
                    .map_err(|_| "invalid Rhythm device parameter edit")?;
                track.current_bank = controls
                    .stage_raw_parameters(&changes)
                    .map_err(|_| "invalid Rhythm device parameter edit")?;
            }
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
