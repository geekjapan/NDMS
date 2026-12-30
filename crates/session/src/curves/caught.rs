// SPDX-License-Identifier: AGPL-3.0-only
// Hand edits of playing controls follow Nota's EngineHistory.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::Value;

use super::{automation_owner, overrides::ManualTarget};
use crate::{
    Command, DeviceKind, History, ProjectSession, RackEdit, RhythmEdit, SessionError, Snapshot,
    Stamp, device::rhythm,
};

/// Parameters that a history step leaves at their present values, with a command for each.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeptParameters(Vec<(ManualTarget, Command)>);

impl KeptParameters {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn restore(
        &self,
        step: Snapshot,
        live: &Snapshot,
    ) -> Result<Snapshot, SessionError> {
        let commands: Vec<_> = self
            .0
            .iter()
            .filter_map(|(_, command)| command.with_parameter_value(live.saved_parameter(command)?))
            .collect();
        if commands.is_empty() {
            return Ok(step);
        }
        // Setting a parameter makes no identity, so the generation does not matter.
        let stamp = Stamp {
            generation: 0,
            revision: 0,
        };
        let kept = step.build_preview(stamp, |edit| edit.apply_all(&commands), false)?;
        Ok(kept.snapshot)
    }

    fn carry<'a>(
        target: ManualTarget,
        command: &Command,
        before: &Snapshot,
        entries: impl Iterator<Item = &'a mut History>,
    ) {
        let saved = before.saved_parameter(command);
        for entry in entries {
            if let History::Snapshot(snapshot, _, kept, _) = entry {
                // A step that changed the parameter owns its previous value.
                if kept.0.iter().any(|(other, _)| *other == target)
                    || snapshot.saved_parameter(command) != saved
                {
                    break;
                }
                kept.0.push((target, command.clone()));
            }
        }
    }
}

impl Command {
    /// The same edit of one automatable parameter, set to another value.
    pub fn with_parameter_value(&self, to: f64) -> Option<Self> {
        if let Some((rack, control, _)) = self.custom_rack_parameter() {
            return Some(control.command(rack, to as f32));
        }
        let mut command = self.clone();
        match &mut command {
            Self::SetVolume { value, .. }
            | Self::SetPan { value, .. }
            | Self::SetMasterPan { pan: value }
            | Self::SetDeviceParameter { value, .. }
            | Self::SetRackDeviceParameter { value, .. }
            | Self::RecordHostedParameter { value, .. }
            | Self::EditRack {
                edit:
                    RackEdit::SetMacro {
                        value: Some(value), ..
                    },
                ..
            } => *value = to,
            Self::SetCustomDeviceParameter { normalized, .. } => *normalized = to as f32,
            Self::EditRhythm { edit, .. } => {
                let (index, _) = rhythm::automation_value(edit)?;
                *edit = rhythm::automation_edit(index, to as f32);
            }
            _ => return None,
        }
        Some(command)
    }
}

impl ProjectSession {
    fn manual_target(&self, command: &Command) -> Option<ManualTarget> {
        if let Command::EditRhythm { track, edit } = command {
            let device = self.device_id(*track, DeviceKind::Instrument, 0)?;
            return Some(ManualTarget::Parameter(
                device,
                rhythm::automation_value(edit)?.0,
            ));
        }
        ManualTarget::from_command(command)
    }

    /// The curve that still plays the control set by `command`.
    pub fn playing_lane(&self, command: &Command) -> Option<&Value> {
        let target = self.manual_target(command)?;
        let (owner, lane) = target.locate(&self.current)?;
        let owner = automation_owner(self.document().manifest(), owner);
        (!self.manual_automation.contains(&target)).then(|| &owner["automation"][lane])
    }

    /// Whether both commands set one parameter.
    pub fn same_parameter(&self, a: &Command, b: &Command) -> bool {
        let target = self.manual_target(a);
        target.is_some() && target == self.manual_target(b)
    }

    /// The controls that `commands` take from their curves, each set to what `heard` gives.
    pub fn catch_curves(
        &self,
        commands: &[Command],
        heard: impl Fn(&Command, &Value) -> Option<f64>,
    ) -> Vec<Command> {
        let mut caught = Vec::new();
        let mut catch = |command: &Command| {
            if let Some(lane) = self.playing_lane(command)
                && let Some(value) = heard(command, lane)
            {
                caught.extend(command.with_parameter_value(value));
            }
        };
        for command in commands {
            match command {
                // An XY pad sets two parameters at once.
                Command::EditRhythm {
                    track,
                    edit: RhythmEdit::SetParameters { values },
                } => {
                    for &(index, value) in values {
                        catch(&Command::EditRhythm {
                            track: *track,
                            edit: rhythm::automation_edit(index, value),
                        });
                    }
                }
                command => catch(command),
            }
        }
        caught
    }

    /// A hand edit of controls that curves were playing. In Nota a curve writes the control
    /// itself (EngineAutomation.cpp:88-155), so the edit starts from `caught`, what was heard at
    /// the press: Undo returns there, and a press that changed nothing adds no step
    /// (EngineHistory.cpp:424-439).
    pub fn apply_manual_from(
        &mut self,
        expected: Stamp,
        caught: &[Command],
        commands: &[Command],
    ) -> Result<Stamp, SessionError> {
        if caught.is_empty() {
            return self.apply_manual(expected, commands);
        }
        let mut preview = self.preview(expected, caught)?;
        let after_commands = preview.snapshot.build_preview(
            expected,
            |edit| edit.apply_all(commands),
            commands.is_empty(),
        )?;
        if !std::sync::Arc::ptr_eq(
            &preview.snapshot.document,
            &after_commands.snapshot.document,
        ) {
            return self.apply_manual(expected, commands);
        }
        preview.record_history = false;
        let before = self.current.clone();
        let targets: Vec<_> = caught
            .iter()
            .filter_map(|command| Some((self.manual_target(command)?, command)))
            .collect();
        let stamp = self.apply_with_overrides(
            expected,
            targets.iter().map(|(target, _)| *target),
            |session| session.commit_preview(preview),
        )?;
        for (target, command) in targets {
            if std::sync::Arc::ptr_eq(&before.document, &self.current.document) {
                break;
            }
            KeptParameters::carry(target, command, &before, self.undo.iter_mut().rev());
            KeptParameters::carry(target, command, &before, self.redo.iter_mut().rev());
        }
        self.apply_manual(stamp, commands)
    }
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use crate::{Command, ProjectSession};

    fn session_with_volume_lane() -> (ProjectSession, crate::TrackId) {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 0,
                    "name": "Lead",
                    "volume": 0.5,
                    "automation": [{
                        "target": 0,
                        "points": [
                            {"beat": 0.0, "value": 0.25},
                            {"beat": 4.0, "value": 0.75}
                        ]
                    }]
                }]
            }))
            .unwrap();
        let session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        (session, track)
    }

    #[test]
    fn f1028_unmoved_catch_adds_no_undo_and_survives_unrelated_undo() {
        let (mut session, track) = session_with_volume_lane();
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 132.0 }])
            .unwrap();
        assert!(session.can_undo());

        let caught = [Command::SetVolume { track, value: 0.25 }];
        session
            .apply_manual_from(session.stamp(), &caught, &caught)
            .unwrap();
        assert!(session.has_automation_overrides());
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.25);

        // Undoing the unrelated tempo edit does not revert the caught volume to 0.5.
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert_eq!(session.document().manifest()["transport"]["bpm"], 120.0);
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.25);
    }

    #[test]
    fn f1028_moved_edit_undoes_to_saved_value_while_keeping_takeover() {
        let (mut session, track) = session_with_volume_lane();
        let caught = Command::SetVolume { track, value: 0.25 };
        let edited = Command::SetVolume { track, value: 0.75 };
        session
            .apply_manual_from(session.stamp(), &[caught], &[edited])
            .unwrap();
        assert!(session.has_automation_overrides());
        assert!(session.can_undo());
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.75);

        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.5);

        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.75);
    }
}
