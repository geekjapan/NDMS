// SPDX-License-Identifier: AGPL-3.0-only
// Live mixer controls follow Nota's TrackLifecycle.cpp and EngineHistory.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, sync::Arc};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::{
    Command, EditPreview, History, ProjectSession, SessionError, Snapshot, Stamp, TrackId, routing,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveMix {
    Mute(TrackId),
    Send(TrackId, u8),
    Volume(TrackId),
    Pan(TrackId),
    Name(TrackId),
    Color(TrackId),
    Tempo,
    Loop,
}

/// A control a listener can keep or temporarily override. Mute and solo share state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListenerTarget(LiveMix);

impl ListenerTarget {
    pub fn of(command: &Command) -> Option<Self> {
        LiveMix::listener(command).map(Self)
    }

    pub fn unchanged_since(
        self,
        before: &crate::CommandSnapshot,
        session: &ProjectSession,
    ) -> bool {
        before.stamp.generation == session.stamp.generation
            && self.0.unchanged(&before.current, &session.current)
    }
}

impl LiveMix {
    /// Every control in a gesture that leaves the history alone, or None for an ordinary edit.
    pub(super) fn manual(commands: &[Command]) -> Option<Vec<Self>> {
        if let [Command::SetSend { track, bus, .. }] = *commands {
            return Some(vec![Self::Send(track, bus)]);
        }
        let mutes = commands.iter().map(|command| match *command {
            Command::SetMute { track, .. } | Command::SetSolo { track, .. } => {
                Some(Self::Mute(track))
            }
            _ => None,
        });
        mutes.collect::<Option<Vec<_>>>().filter(|v| !v.is_empty())
    }

    fn listener(command: &Command) -> Option<Self> {
        match *command {
            Command::SetVolume { track, .. } => Some(Self::Volume(track)),
            Command::SetPan { track, .. } => Some(Self::Pan(track)),
            Command::RenameTrack { track, .. } => Some(Self::Name(track)),
            Command::SetTrackColor { track, .. } => Some(Self::Color(track)),
            Command::SetTempo { .. } => Some(Self::Tempo),
            Command::SetLoop { .. } => Some(Self::Loop),
            Command::SetMute { track, .. } | Command::SetSolo { track, .. } => {
                Some(Self::Mute(track))
            }
            Command::SetSend { track, bus, .. } => Some(Self::Send(track, bus)),
            _ => None,
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Mute(_) => &["mute", "solo", "muteBeforeSolo"],
            Self::Volume(_) => &["volume"],
            Self::Pan(_) => &["pan"],
            Self::Name(_) => &["name"],
            Self::Color(_) => &["colorIndex"],
            Self::Tempo => &["bpm"],
            Self::Loop => &["loopOn", "loopStart", "loopEnd"],
            Self::Send(..) => &[],
        }
    }

    fn owner(self, snapshot: &Snapshot) -> Result<Option<usize>, SessionError> {
        let track = match self {
            Self::Mute(track)
            | Self::Send(track, _)
            | Self::Volume(track)
            | Self::Pan(track)
            | Self::Name(track)
            | Self::Color(track) => track,
            Self::Tempo | Self::Loop => return Ok(None),
        };
        snapshot
            .ids
            .track_index(track)
            .map(Some)
            .ok_or(SessionError::UnknownTrack(track))
    }

    fn row(self, snapshot: &Snapshot) -> Result<&Value, SessionError> {
        let manifest = snapshot.document.manifest();
        Ok(match self.owner(snapshot)? {
            Some(index) => &manifest["tracks"][index],
            None => &manifest["transport"],
        })
    }

    fn unchanged(self, before: &Snapshot, other: &Snapshot) -> bool {
        let (Ok(a), Ok(b)) = (self.row(before), self.row(other)) else {
            return false;
        };
        match self {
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
            _ => self.fields().iter().all(|&key| a[key] == b[key]),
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

/// Everything a mixer strip does not own, for comparing two states of a project.
fn without_mixer(document: &ProjectDocument) -> Value {
    fn remove(row: &mut Value, keys: &[&str]) {
        if let Some(row) = row.as_object_mut() {
            row.retain(|key, _| !keys.contains(&key.as_str()));
        }
    }
    let mut manifest = document.manifest().clone();
    for track in manifest["tracks"].as_array_mut().into_iter().flatten() {
        remove(
            track,
            &[
                "volume",
                "pan",
                "sends",
                "name",
                "colorIndex",
                "mute",
                "solo",
                "muteBeforeSolo",
            ],
        );
    }
    if let Some(transport) = manifest.get_mut("transport") {
        remove(transport, &["masterVolume"]);
    }
    if let Some(master) = manifest.get_mut("master") {
        remove(master, &["pan"]);
        // Moving the master pan creates this object.
        if master.as_object().is_some_and(|master| master.is_empty()) {
            remove(&mut manifest, &["master"]);
        }
    }
    manifest
}

/// A checked Keep batch and the exact controls it may carry across the history.
pub struct ListenerEdit {
    preview: EditPreview,
    controls: Vec<LiveMix>,
}

impl ProjectSession {
    /// Keep the listener's values in the project without adding a step or discarding Redo.
    pub fn preview_listener_edit(
        &self,
        expected: Stamp,
        commands: &[Command],
    ) -> Result<ListenerEdit, SessionError> {
        let mut controls = Vec::new();
        for command in commands {
            let control = LiveMix::listener(command)
                .ok_or(SessionError::InvalidEdit("listener cannot keep this edit"))?;
            if !controls.contains(&control) {
                controls.push(control);
            }
        }
        Ok(ListenerEdit {
            preview: self.preview(expected, commands)?,
            controls,
        })
    }

    pub fn commit_listener_edit(&mut self, edit: ListenerEdit) -> Result<Stamp, SessionError> {
        self.commit_live_mix(edit.preview, &edit.controls)
    }

    fn commit_live_mix(
        &mut self,
        mut preview: EditPreview,
        controls: &[LiveMix],
    ) -> Result<Stamp, SessionError> {
        preview.record_history = false;
        let expected = preview.stamp;
        let before = self.current.clone();
        let stamp = if controls.contains(&LiveMix::Tempo) {
            self.commit_tempo_preview(preview)?
        } else {
            self.commit_preview(preview)?
        };
        if stamp != expected {
            for control in controls {
                control.carry(&before, self.undo.iter_mut().rev());
                control.carry(&before, self.redo.iter_mut().rev());
            }
        }
        Ok(stamp)
    }

    /// Whether the next undo or redo changes mixer values and nothing else.
    pub fn history_moves_only_the_mixer(&self, redo: bool) -> Result<bool, SessionError> {
        let entry = if redo {
            self.redo.last().filter(|_| self.can_redo())
        } else {
            self.undo.back()
        };
        let Some(entry) = entry else { return Ok(false) };
        let next = self.restore_piano_folds(&entry.restore(&self.current)?)?;
        // Equal rows do not prove equal tracks. Two empty tracks may have traded places.
        let tracks = |snapshot: &Snapshot| -> Vec<_> {
            snapshot.ids.0.iter().map(|track| track.id).collect()
        };
        Ok(tracks(&next) == tracks(&self.current)
            && without_mixer(&next.document) == without_mixer(&self.current.document))
    }

    pub(super) fn apply_live_mix(
        &mut self,
        expected: Stamp,
        commands: &[Command],
        controls: &[LiveMix],
    ) -> Result<Stamp, SessionError> {
        let preview = self.preview(expected, commands)?;
        self.commit_live_mix(preview, controls)
    }
}

impl Snapshot {
    pub(super) fn keep_live_mix(&self, live: &Self, mix: &[LiveMix]) -> Result<Self, SessionError> {
        if mix.is_empty() {
            return Ok(self.clone());
        }
        let mut document = Cow::Borrowed(self.document.as_ref());
        let mut manifest = document.manifest().clone();
        let mut connections = Vec::new();
        for &control in mix {
            let row = control.row(live)?;
            let index = control.owner(self)?;
            if control == LiveMix::Tempo {
                let bpm = row["bpm"].as_f64().unwrap_or(120.);
                crate::curves::mapping::place_for_bpm(&mut document, &mut manifest, bpm)?;
            }
            let target = match index {
                Some(i) => &mut manifest["tracks"][i],
                None => &mut manifest["transport"],
            };
            match (control, index) {
                (LiveMix::Send(_, bus), Some(index)) => {
                    let level = row["sends"][bus as usize].as_f64().unwrap_or(0.);
                    let previous = target["sends"][bus as usize].as_f64().unwrap_or(0.);
                    if previous == 0. && level != 0. {
                        connections.push((index, bus, level));
                    } else {
                        routing::set_slot(target, "sends", bus, json!(level), json!(0))?;
                    }
                }
                _ => {
                    let target = crate::edit::object(target, "live control owner")?;
                    for &key in control.fields() {
                        if let Some(value) = row.get(key) {
                            target.insert(key.into(), value.clone());
                        } else {
                            target.remove(key);
                        }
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
            document: Arc::new(document.with_same_audio_order(manifest)?),
            ids: self.ids.clone(),
        })
    }
}
