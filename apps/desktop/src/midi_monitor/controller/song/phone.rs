// SPDX-License-Identifier: AGPL-3.0-only
// Phone control numbers and precedence follow Nota RemoteContracts and MidiLearnService at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use ndms_remote::{PhoneControls, PhoneMove};

impl Controller {
    fn phone_target(&self, session: &ProjectSession) -> Option<(SongMidiTarget, String)> {
        if !self.song.learn
            || !self.song.phone_connected
            || self.learn_armed == Some(LearnOrigin::Remote)
        {
            return None;
        }
        // Remote has its own Play, Stop and Record. A phone knob sets values only.
        let target = self.pending.clone()?;
        if matches!(target, LearnTarget::Transport(_)) {
            return None;
        }
        song_target(session, target, None).ok()
    }
}

impl crate::midi_monitor::Monitor {
    pub(crate) fn set_phone_connected(&mut self, connected: bool) {
        let c = &mut self.controller;
        if c.song.phone_connected && !connected && c.song.learn && !c.learn_input_available() {
            c.pending = None;
        }
        c.song.phone_connected = connected;
    }

    pub(crate) fn phone_controls(
        &mut self,
        session: &ProjectSession,
        writing: bool,
        can_learn: bool,
    ) -> PhoneControls {
        let c = &mut self.controller;
        c.sync_project(Some(session));
        let mut state = PhoneControls {
            writing,
            ..Default::default()
        };
        if can_learn && !writing {
            state.learning = c.song.learn
                && c.song.phone_connected
                && c.learn_armed != Some(LearnOrigin::Remote);
            state.pending = c.phone_target(session).map(|(_, name)| name);
        }
        for row in &c.song.learned {
            if let LaunchSource::Phone { number, scope } = row.mapping.source {
                state
                    .names
                    .entry((number, scope))
                    .or_insert_with(|| row.name.clone());
            }
        }
        state
    }

    pub(crate) fn phone_commands(
        &mut self,
        session: &ProjectSession,
        moves: Vec<PhoneMove>,
        learning: bool,
        host_time: Option<u64>,
        writing: bool,
    ) -> Vec<Command> {
        let c = &mut self.controller;
        c.sync_project(Some(session));
        if learning {
            // Only a local Learn click can authorize one assignment. Ignore older
            // packets and any second phone in the same UI frame.
            if !writing
                && host_time.is_some_and(|at| at >= c.learn_since)
                && let Some((target, name)) = c.phone_target(session)
                && let Some(movement) = moves.first()
            {
                c.pending = None;
                return vec![Command::SetSongMidiMapping {
                    target,
                    mapping: Some(LaunchMapping::new(movement.source)),
                    name,
                }];
            }
            return vec![];
        }
        let mut commands = Vec::new();
        let mut racks = device::SongRacks::default();
        for movement in moves {
            if let Some(binding) = movement.default {
                commands.extend(binding.command(movement.value));
                continue;
            }
            for row in &c.song.learned {
                let m = row.mapping;
                if m.source != movement.source {
                    continue;
                }
                let range = MappingRange {
                    min: m.min,
                    max: m.max,
                    invert: m.invert,
                };
                if let Some(target) = resolve(row, session, &mut racks)
                    && let Some(command) =
                        target.phone_command(session, range.apply(movement.value))
                {
                    commands.push(command);
                }
            }
        }
        if writing {
            // A non-automatable target must never become a direct edit mid-pass.
            commands.retain(|cmd| session.recordable_parameter(cmd).is_some());
        }
        commands
    }
}
