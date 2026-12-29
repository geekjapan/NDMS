// SPDX-License-Identifier: AGPL-3.0-only
// Live mixer controls follow Nota's TrackLifecycle.cpp and EngineHistory.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::{Command, History, ProjectSession, SessionError, Snapshot, Stamp, TrackId, routing};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveMix {
    MuteSolo(TrackId),
    Send(TrackId, u8),
}

const MUTE_SOLO_FIELDS: [&str; 3] = ["mute", "solo", "muteBeforeSolo"];

impl LiveMix {
    pub(super) fn manual(commands: &[Command]) -> Option<Vec<Self>> {
        if commands.is_empty() {
            return None;
        }
        commands
            .iter()
            .map(|command| match *command {
                Command::SetMute { track, .. } | Command::SetSolo { track, .. } => {
                    Some(Self::MuteSolo(track))
                }
                Command::SetSend { track, bus, .. } if commands.len() == 1 => {
                    Some(Self::Send(track, bus))
                }
                _ => None,
            })
            .collect()
    }

    fn track(self) -> TrackId {
        match self {
            Self::MuteSolo(track) | Self::Send(track, _) => track,
        }
    }

    fn unchanged(self, before: &Snapshot, other: &Snapshot) -> bool {
        let track = self.track();
        let (Some(source), Some(index)) =
            (before.ids.track_index(track), other.ids.track_index(track))
        else {
            return false;
        };
        let a = &before.document.manifest()["tracks"][source];
        let b = &other.document.manifest()["tracks"][index];
        match self {
            Self::MuteSolo(_) => MUTE_SOLO_FIELDS.iter().all(|&key| a[key] == b[key]),
            Self::Send(_, bus) => {
                let destination = |snapshot: &Snapshot| {
                    snapshot
                        .ids
                        .0
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| snapshot.document.manifest()["tracks"][*i]["type"] == 2)
                        .nth(bus as usize)
                        .map(|(_, row)| row.id)
                };
                let level = |row: &Value| row["sends"][bus as usize].as_f64().unwrap_or(0.);
                destination(before) == destination(other) && level(a) == level(b)
            }
        }
    }

    // Only cross unrelated edits. A batch or a routing edit that changed this control
    // owns its previous value. Defer manifest copies until the snapshot is needed.
    fn carry<'a>(self, before: &Snapshot, entries: impl Iterator<Item = &'a mut History>) {
        for entry in entries {
            if let History::Snapshot(snapshot, mix) = entry {
                if mix.contains(&self) || !self.unchanged(before, snapshot) {
                    break;
                }
                mix.push(self);
            }
        }
    }
}

impl ProjectSession {
    pub(super) fn apply_live_mix(
        &mut self,
        expected: Stamp,
        commands: &[Command],
        controls: Vec<LiveMix>,
    ) -> Result<Stamp, SessionError> {
        let mut preview = self.preview(expected, commands)?;
        preview.record_history = false;
        let before = self.current.clone();
        let stamp = self.commit_preview(preview)?;
        for control in controls {
            if control.unchanged(&before, &self.current) {
                continue;
            }
            control.carry(&before, self.undo.iter_mut().rev());
            control.carry(&before, self.redo.iter_mut().rev());
        }
        Ok(stamp)
    }
}

impl Snapshot {
    pub(super) fn keep_live_mix(&self, live: &Self, mix: &[LiveMix]) -> Result<Self, SessionError> {
        if mix.is_empty() {
            return Ok(self.clone());
        }
        let mut manifest = self.document.manifest().clone();
        let mut connections = Vec::new();
        for &control in mix {
            let track = control.track();
            let index = self
                .ids
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            let source = live
                .ids
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            let row = &live.document.manifest()["tracks"][source];
            let target = &mut manifest["tracks"][index];
            match control {
                LiveMix::MuteSolo(_) => {
                    let target = crate::edit::object(target, "track")?;
                    for key in MUTE_SOLO_FIELDS {
                        if let Some(value) = row.get(key) {
                            target.insert(key.into(), value.clone());
                        } else {
                            target.remove(key);
                        }
                    }
                }
                LiveMix::Send(_, bus) => {
                    let level = row["sends"][bus as usize].as_f64().unwrap_or(0.);
                    let previous = target["sends"][bus as usize].as_f64().unwrap_or(0.);
                    if previous == 0. && level != 0. {
                        connections.push((index, bus, level));
                    } else {
                        routing::set_slot(target, "sends", bus, json!(level), json!(0))?;
                    }
                }
            }
        }
        // Disconnect old sends first. A restored output or sidechain can still
        // make a new send feed back, in which case only that send stays off.
        for (index, bus, level) in connections {
            let target = &mut manifest["tracks"][index];
            let saved = target.get("sends").cloned();
            routing::set_slot(target, "sends", bus, json!(level), json!(0))?;
            if routing::validate_audio(&manifest).is_err() {
                let target = crate::edit::object(&mut manifest["tracks"][index], "track")?;
                if let Some(value) = saved {
                    target.insert("sends".into(), value);
                } else {
                    target.remove("sends");
                }
            }
        }
        Ok(Self {
            document: Arc::new(self.document.with_session_manifest(manifest)?),
            ids: self.ids.clone(),
        })
    }
}
