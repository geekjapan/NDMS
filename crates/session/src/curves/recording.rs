// SPDX-License-Identifier: AGPL-3.0-only
// Automation recording follows Nota's EngineAutomationWrite.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::{
    AutomationBreakpoint, AutomationPoint, AutomationTarget, Command, DeviceKind, ProjectSession,
    SessionError, Stamp, device,
    edit::Candidate,
    section_edit::{check_automation_overdub_start, overdub_automation},
};

use super::{
    LaneAddress, automation_owner, automation_owner_mut, insert_lane, overrides::ManualTarget,
    validate_point,
};

fn change(command: &Command) -> Option<(AutomationTarget, f64)> {
    use AutomationTarget::*;
    Some(match *command {
        Command::SetVolume { track, value } => (Volume { track }, value),
        Command::SetPan { track, value } => (Pan { track }, value),
        Command::SetMasterVolume { volume } => (MasterVolume, volume),
        Command::SetMasterPan { pan } => (MasterPan, pan),
        Command::SetDeviceParameter {
            device,
            index,
            value,
        } => (
            Device {
                device,
                param: index,
            },
            value,
        ),
        _ => return None,
    })
}

impl AutomationBreakpoint {
    /// Simplifies a time-ordered recording while keeping its endpoints and closing hold.
    /// Returns whether the requested point budget could be met.
    pub fn simplify_recording(points: &mut Vec<Self>, limit: usize) -> bool {
        while points.len() > limit {
            let end = points.len() - 1;
            let closing_hold = end > 0 && points[end - 1].value == points[end].value;
            let candidates = &points[..points.len() - usize::from(closing_hold)];
            // shortcut: local linear error can accumulate, use a global fit if accuracy needs a bound.
            let Some((index, _, _)) = candidates
                .windows(3)
                .enumerate()
                .filter(|(_, p)| p[0].curve == 0.0 && p[1].curve == 0.0)
                .map(|(index, p)| {
                    let span = p[2].beat - p[0].beat;
                    let fraction = (p[1].beat - p[0].beat) / span;
                    let interpolated = p[0].value + (p[2].value - p[0].value) * fraction;
                    (index + 1, (p[1].value - interpolated).abs(), span)
                })
                .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)))
            else {
                return false;
            };
            points.remove(index);
        }
        true
    }
}

impl ProjectSession {
    pub fn recordable_parameter(&self, command: &Command) -> Option<(AutomationTarget, f64)> {
        let (target, value) = match command {
            Command::EditRhythm { track, edit } => {
                let (param, value) = device::rhythm::automation_value(edit)?;
                let device = self.device_id(*track, DeviceKind::Instrument, 0)?;
                (AutomationTarget::Device { device, param }, value)
            }
            _ => change(command)?,
        };
        if let AutomationTarget::Device { device, param } = target {
            let position = self.current.ids.device_position(device)?;
            let node = device::node(self.document().manifest(), position);
            let code = device::code(node, position.kind).ok()?;
            match position.kind {
                DeviceKind::Audio => {
                    let parameter =
                        ndms_effects::builtin_parameters(u32::try_from(code).ok()?)?.get(param)?;
                    if parameter.flags & ndms_effects::ParameterInfo::CONFIG != 0
                        || parameter.minimum >= parameter.maximum
                    {
                        return None;
                    }
                }
                DeviceKind::Instrument => {
                    ndms_instruments::named_automation_parameter(code, param)?;
                }
                DeviceKind::Midi => {
                    let kind =
                        *ndms_midi_effects::MidiEffectKind::ALL.get(usize::try_from(code).ok()?)?;
                    if !kind.automation_parameter_supported(param)
                        || (kind == ndms_midi_effects::MidiEffectKind::Arpeggiator
                            && matches!(param, 0 | 3))
                    {
                        return None;
                    }
                }
            }
        }
        Some((target, value))
    }

    pub fn check_parameter_recording_start(
        &self,
        target: AutomationTarget,
        beat: f64,
        immediate: bool,
    ) -> Result<(), SessionError> {
        crate::edit::validate_position(beat)?;
        let rows = if target == AutomationTarget::MasterVolume {
            &self.document().manifest()["masterVolumeAutomation"]
        } else {
            let edit = Candidate::new(self.document(), &self.current.ids, self.stamp().generation);
            let address = LaneAddress::read(&edit, target)?;
            let owner = automation_owner(self.document().manifest(), address.track);
            let Some(index) = address.matching(owner)? else {
                return Ok(());
            };
            if owner["automation"][index]["suppressRead"] == true {
                return Err(SessionError::InvalidEdit("automation lane is suppressed"));
            }
            &owner["automation"][index]["points"]
        };
        // A gesture can need a start, last changed value, and closing hold.
        check_automation_overdub_start(rows, beat, if immediate { 1 } else { 3 })
    }

    pub fn apply_recorded_parameters(
        &mut self,
        stamp: Stamp,
        writes: &[(Command, Vec<AutomationBreakpoint>)],
    ) -> Result<(Stamp, bool), SessionError> {
        self.check_stamp(stamp)?;
        let mut simplified = false;
        let preview = self.build_preview(
            stamp,
            |candidate| {
                for (command, captured) in writes {
                    let (target, value) =
                        self.recordable_parameter(command)
                            .ok_or(SessionError::InvalidEdit(
                                "unsupported automation recording target",
                            ))?;
                    if captured.last().is_none_or(|point| point.value != value)
                        || captured.windows(2).any(|pair| pair[0].beat >= pair[1].beat)
                    {
                        return Err(SessionError::InvalidEdit(
                            "invalid automation recording samples",
                        ));
                    }
                    simplified |= record(candidate, command, target, captured)?;
                }
                Ok(())
            },
            writes.is_empty(),
        )?;
        let after = self.commit_preview(preview)?;
        for (command, _) in writes {
            let target = match self.recordable_parameter(command) {
                Some((AutomationTarget::Device { device, param }, _)) => {
                    Some(ManualTarget::Parameter(device, param))
                }
                _ => ManualTarget::from_command(command),
            };
            if let Some(target) = target {
                self.manual_automation.remove(&target);
            }
        }
        Ok((after, simplified))
    }
}

fn record(
    edit: &mut Candidate<'_>,
    command: &Command,
    target: AutomationTarget,
    captured: &[AutomationBreakpoint],
) -> Result<bool, SessionError> {
    use AutomationTarget::*;
    let address = (target != MasterVolume)
        .then(|| LaneAddress::read(edit, target))
        .transpose()?;
    let (min, max) = address
        .as_ref()
        .map_or((0.0, ndms_engine::MAX_MASTER_VOLUME), |address| {
            address.range
        });
    for &AutomationBreakpoint { beat, value, curve } in captured {
        crate::edit::validate_position(beat)?;
        validate_point(Some(AutomationPoint { value, curve }), min, max)?;
    }
    let before = match target {
        Volume { track } => edit.manifest["tracks"][edit.track_index(track)?]["volume"]
            .as_f64()
            .unwrap_or(1.0),
        Pan { track } => edit.manifest["tracks"][edit.track_index(track)?]["pan"]
            .as_f64()
            .unwrap_or(0.0),
        MasterVolume => edit.manifest["transport"]["masterVolume"]
            .as_f64()
            .unwrap_or(1.0),
        MasterPan => edit.manifest["master"]["pan"].as_f64().unwrap_or(0.0),
        Device { device, param } => {
            let position = device::position(edit, device)?;
            let node = device::get(edit, position);
            position
                .kind
                .builtin_parameter_values(&edit.document, node)
                .and_then(|values| values.get(param).copied())
                .ok_or(SessionError::InvalidEdit(
                    "original device parameter value is unavailable",
                ))?
        }
        _ => {
            return Err(SessionError::InvalidEdit(
                "unsupported automation recording target",
            ));
        }
    };
    let simplified = if let Some(address) = address {
        let owner = automation_owner(&edit.manifest, address.track);
        let index = address.matching(owner)?;
        if index.is_some_and(|index| owner["automation"][index]["suppressRead"] == true) {
            return Err(SessionError::InvalidEdit("automation lane is suppressed"));
        }
        let owner = automation_owner_mut(&mut edit.manifest, address.track)?;
        let lane = if let Some(index) = index {
            &mut crate::edit::list(owner, "automation")?[index]
        } else {
            insert_lane(owner, address.new_row())?
        };
        overdub_automation(&mut lane["points"], captured, before)?
    } else {
        overdub_automation(
            &mut edit.manifest["masterVolumeAutomation"],
            captured,
            before,
        )?
    };
    edit.apply_all(std::slice::from_ref(command))?;
    Ok(simplified)
}
