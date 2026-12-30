// SPDX-License-Identifier: AGPL-3.0-only
// Live mixer controls follow Nota's TrackLifecycle.cpp and EngineHistory.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{borrow::Cow, sync::Arc};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::curves::overrides::ManualTarget;
use crate::identity::{DevicePosition, items};
use crate::{
    AutomationTarget, BuiltinDeviceEdit, Command, DeviceId, DeviceKind, EditPreview, History,
    ProjectSession, RackEdit, SessionError, Snapshot, Stamp, TrackId, device, mod_wheel, rack_edit,
    routing,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveMix {
    Mute(TrackId),
    Armed(TrackId),
    Cue(TrackId),
    CueVolume,
    Send(TrackId, u8),
    Volume(TrackId),
    Pan(TrackId),
    Name(TrackId),
    Color(TrackId),
    Tempo,
    Meter,
    Loop,
    ModWheel(TrackId),
    Metronome,
    Monitor(TrackId),
    LaunchQuant,
    Input(TrackId),
    MasterVolume,
    Device(TrackId, DeviceKind, usize, DeviceValue),
    /// A value that a playing MIDI effect wrote to its own parameter.
    Played(crate::played::PlayedParameter),
}

/// One value of a built-in device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeviceValue {
    Bypass,
    Parameter(usize),
    /// A knob of the track's instrument rack.
    Macro(usize),
}

/// A control a listener can keep or temporarily override. Mute and solo share state.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ListenerTarget(LiveMix);

impl ListenerTarget {
    /// Every control that the command moves, each with the part of the command that moves it.
    pub fn split(command: &Command) -> Option<Vec<(Self, Command)>> {
        if let Command::SetBuiltinDeviceParameters {
            track,
            chain,
            device_index,
            ref values,
        } = *command
        {
            let part = |&(index, value): &(usize, f64)| {
                let target = DeviceValue::Parameter(index);
                let command = Command::SetBuiltinDeviceParameters {
                    track,
                    chain,
                    device_index,
                    values: vec![(index, value)],
                };
                let target = LiveMix::Device(track, chain, device_index, target);
                (Self(target), command)
            };
            return Some(values.iter().map(part).collect());
        }
        LiveMix::listener(command).map(|target| vec![(Self(target), command.clone())])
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

/// What an audio track records, by identity.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RecordSource {
    Hardware,
    Master,
    Track(Option<TrackId>),
}

impl RecordSource {
    fn of(row: &Value, snapshot: &Snapshot) -> Self {
        match row["recordInput"].as_i64().unwrap_or(0) {
            0 => Self::Hardware,
            source @ 2.. => Self::Track(
                usize::try_from(source - 2)
                    .ok()
                    .and_then(|index| snapshot.ids.0.get(index))
                    .map(|row| row.id),
            ),
            _ => Self::Master,
        }
    }

    /// The manifest value in another snapshot. None when that track is not in it.
    fn stored(self, snapshot: &Snapshot) -> Option<i64> {
        match self {
            Self::Hardware => Some(0),
            Self::Master => Some(-1),
            Self::Track(track) => {
                let index = snapshot.ids.track_index(track?)?;
                Some(i64::try_from(index).ok()? + 2)
            }
        }
    }
}

impl LiveMix {
    /// Every control in a gesture that leaves the history alone, or None for an ordinary edit.
    pub(super) fn manual(commands: &[Command]) -> Option<Vec<Self>> {
        if let [Command::SetSend { track, bus, .. }] = *commands {
            return Some(vec![Self::Send(track, bus)]);
        }
        let switches = commands.iter().map(|command| match *command {
            Command::SetMute { track, .. } | Command::SetSolo { track, .. } => {
                Some(Self::Mute(track))
            }
            // Nota keeps these outside the edited graph (EngineTransport.cpp:191-208,
            // EngineSession.cpp:183-184, EngineRecordingInputs.cpp:231).
            Command::SetMetronome { .. } => Some(Self::Metronome),
            Command::SetLoop { .. } => Some(Self::Loop),
            Command::SetSessionLaunchQuant { .. } => Some(Self::LaunchQuant),
            Command::SetInputMonitor { track, .. } => Some(Self::Monitor(track)),
            Command::SetArmed { track, .. } => Some(Self::Armed(track)),
            Command::SetCue { track, .. } => Some(Self::Cue(track)),
            Command::SetCueVolume { .. } => Some(Self::CueVolume),
            _ => None,
        });
        switches
            .collect::<Option<Vec<_>>>()
            .filter(|v| !v.is_empty())
    }

    /// A control the original keeps on the transport or the live track, outside its undo
    /// history (EngineTransport.cpp:191-208, TrackLifecycle.cpp:48-53 and 96-115,
    /// EngineSession.cpp:183-184, EngineRecordingInputs.cpp:36-41, 95-124 and 231).
    fn outside_history(command: &Command) -> Option<Self> {
        match *command {
            Command::SetMute { .. }
            | Command::SetSolo { .. }
            | Command::SetSend { .. }
            | Command::SetLoop { .. } => Self::listener(command),
            Command::SetMetronome { .. } => Some(Self::Metronome),
            Command::SetSessionLaunchQuant { .. } => Some(Self::LaunchQuant),
            Command::SetInputMonitor { track, .. } => Some(Self::Monitor(track)),
            Command::SetArmed { track, .. } => Some(Self::Armed(track)),
            Command::SetCue { track, .. } => Some(Self::Cue(track)),
            Command::SetCueVolume { .. } => Some(Self::CueVolume),
            Command::SetTrackRecordInput { track, .. } => Some(Self::Input(track)),
            _ => None,
        }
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
            Command::SetMasterVolume { .. } => Some(Self::MasterVolume),
            Command::EditBuiltinDevice {
                track,
                action: BuiltinDeviceEdit::SetBypass { chain, index, .. },
            } => Some(Self::Device(track, chain, index, DeviceValue::Bypass)),
            Command::EditTrackRack {
                track,
                edit:
                    RackEdit::SetMacro {
                        index,
                        value: Some(_),
                        name: None,
                    },
            } => {
                let value = DeviceValue::Macro(index);
                Some(Self::Device(track, DeviceKind::Instrument, 0, value))
            }
            _ => None,
        }
    }

    fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Mute(_) => &["mute", "solo", "muteBeforeSolo"],
            Self::Armed(_) => &["armed"],
            Self::Cue(_) => &["cue"],
            Self::CueVolume => &["cueVolume"],
            Self::Volume(_) => &["volume"],
            Self::Pan(_) => &["pan"],
            Self::Name(_) => &["name"],
            Self::Color(_) => &["colorIndex"],
            Self::Tempo => &["bpm"],
            Self::Meter => &["timeSigNumerator", "timeSigDenominator"],
            Self::Loop => &["loopOn", "loopStart", "loopEnd"],
            Self::Metronome => &["metronomeOn"],
            Self::Monitor(_) => &["monitor"],
            Self::LaunchQuant => &["launchQuant"],
            // The source is a manifest position, so [RecordSource] follows the track instead.
            Self::Input(_) => &["inputChannels", "inputFirst", "inputWidth"],
            Self::MasterVolume => &["masterVolume"],
            Self::Send(..) | Self::ModWheel(_) | Self::Device(..) | Self::Played(_) => &[],
        }
    }

    fn owner(self, snapshot: &Snapshot) -> Result<Option<usize>, SessionError> {
        let track = match self {
            Self::Mute(track)
            | Self::Armed(track)
            | Self::Cue(track)
            | Self::Send(track, _)
            | Self::Volume(track)
            | Self::Pan(track)
            | Self::Name(track)
            | Self::Color(track)
            | Self::ModWheel(track)
            | Self::Monitor(track)
            | Self::Input(track)
            | Self::Device(track, ..) => track,
            Self::Tempo
            | Self::Meter
            | Self::Loop
            | Self::Metronome
            | Self::LaunchQuant
            | Self::CueVolume
            | Self::MasterVolume
            | Self::Played(_) => return Ok(None),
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
            None => &manifest[self.section()],
        })
    }

    /// The project section of a control no track owns.
    fn section(self) -> &'static str {
        match self {
            Self::LaunchQuant => "session",
            Self::CueVolume => "mixer",
            _ => "transport",
        }
    }

    /// The device and its value, or None when the device is gone or keeps the value elsewhere.
    fn device_value(self, snapshot: &Snapshot) -> Option<(DeviceId, f64)> {
        let Self::Device(track, kind, index, value) = self else {
            return None;
        };
        let track = snapshot.ids.track_index(track)?;
        let id = *snapshot.ids.0[track].devices(kind).get(index)?;
        let position = DevicePosition { track, kind, index };
        let document = &snapshot.document;
        let node = device::node(document.manifest(), position);
        let value = match value {
            DeviceValue::Bypass => f64::from(node["bypassed"] == true),
            DeviceValue::Parameter(index) => {
                *kind.builtin_parameter_values(document, node)?.get(index)?
            }
            DeviceValue::Macro(index) => {
                let rack = rack_edit::read_at(document, node, position).ok()?;
                f64::from(*rack.macro_values.get(index)?)
            }
        };
        Some((id, value))
    }

    /// The command that gives this device the value it has in the snapshot.
    fn device_command(self, snapshot: &Snapshot) -> Option<Command> {
        let Self::Device(track, chain, index, target) = self else {
            return None;
        };
        let (_, value) = self.device_value(snapshot)?;
        Some(match target {
            DeviceValue::Bypass => Command::EditBuiltinDevice {
                track,
                action: BuiltinDeviceEdit::SetBypass {
                    chain,
                    index,
                    bypassed: value != 0.,
                },
            },
            DeviceValue::Parameter(parameter) => Command::SetBuiltinDeviceParameters {
                track,
                chain,
                device_index: index,
                values: vec![(parameter, value)],
            },
            DeviceValue::Macro(index) => Command::EditTrackRack {
                track,
                edit: RackEdit::SetMacro {
                    index,
                    value: Some(value),
                    name: None,
                },
            },
        })
    }

    fn unchanged(self, before: &Snapshot, other: &Snapshot) -> bool {
        if let Self::ModWheel(track) = self {
            return mod_wheel::unchanged(before, other, track);
        }
        if matches!(self, Self::Device(..)) {
            let value = self.device_value(before);
            return value.is_some() && value == self.device_value(other);
        }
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
            Self::Input(_) => {
                RecordSource::of(a, before) == RecordSource::of(b, other)
                    && self.fields().iter().all(|&key| a[key] == b[key])
            }
            _ => self.fields().iter().all(|&key| a[key] == b[key]),
        }
    }

    // Only cross unrelated edits. A batch or a routing edit that changed this control
    // owns its previous value. Defer manifest copies until the snapshot is needed.
    fn carry<'a>(self, before: &Snapshot, entries: impl Iterator<Item = &'a mut History>) {
        for entry in entries {
            if let History::Snapshot(snapshot, mix, _) = entry {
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

/// An undo or redo that only moves the mixer.
pub struct MixerStep {
    /// The volumes and pans it changes, except those an automation lane is playing.
    pub faders: Vec<(AutomationTarget, f64)>,
    /// Whether it also changes sends, mute or solo.
    pub reroutes: bool,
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
            let targets = ListenerTarget::split(command)
                .ok_or(SessionError::InvalidEdit("listener cannot keep this edit"))?;
            for (ListenerTarget(control), _) in targets {
                if !controls.contains(&control) {
                    controls.push(control);
                }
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

    /// Keep the tempo and signature a launched scene gave the transport. They become the
    /// project's own values without an undo step, as in Nota's EngineSessionScenes.cpp
    /// 372-380 and MainWindow.axaml.cs 1018-1023. A leading Tempo lane keeps its tempo.
    pub fn keep_scene_clock(
        &mut self,
        expected: Stamp,
        bpm: Option<f64>,
        meter: Option<(u8, u8)>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        // The tempo field shows two decimals, and the original sends the shown value back.
        let bpm = bpm
            .filter(|_| !self.tempo_automated())
            .map(|bpm| (bpm * 100.).round() / 100.);
        let preview = self.build_preview(
            expected,
            |edit| {
                if let Some(bpm) = bpm {
                    crate::edit::validate_number(
                        bpm,
                        20.,
                        999.,
                        "scene tempo is outside the supported range",
                    )?;
                    edit.set_base_tempo(bpm)?;
                }
                if let Some((numerator, denominator)) = meter {
                    crate::properties::set_meter(&mut edit.manifest, numerator, denominator)?;
                }
                Ok(())
            },
            bpm.is_none() && meter.is_none(),
        )?;
        let controls = [bpm.map(|_| LiveMix::Tempo), meter.map(|_| LiveMix::Meter)];
        let controls: Vec<_> = controls.into_iter().flatten().collect();
        self.commit_live_mix(preview, &controls)
    }

    /// Keep control values that a device found by itself, such as the key that Auto Shift follows
    /// (AutoShift.cpp:757-770). Nobody edited them, so there is no Undo step and Redo stays.
    /// A device that refuses the edit keeps its saved values.
    pub fn keep_found_values(
        &mut self,
        expected: Stamp,
        mut commands: Vec<Command>,
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        commands.retain(|command| {
            self.preview(expected, std::slice::from_ref(command))
                .is_ok()
        });
        let mut preview = self.preview(expected, &commands)?;
        preview.record_history = false;
        self.commit_preview(preview)
    }

    pub(super) fn commit_live_mix(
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

    /// The next undo or redo, if it changes mixer values and nothing else.
    pub fn next_mixer_step(&self, redo: bool) -> Result<Option<MixerStep>, SessionError> {
        let entry = if redo {
            self.redo.last().filter(|_| self.can_redo())
        } else {
            self.undo.back()
        };
        let Some(entry) = entry else { return Ok(None) };
        let next = self.restore_piano_folds(&entry.restore(&self.current)?)?;
        // Equal rows do not prove equal tracks. Two empty tracks may have traded places.
        let tracks = |snapshot: &Snapshot| -> Vec<_> {
            snapshot.ids.0.iter().map(|track| track.id).collect()
        };
        if tracks(&next) != tracks(&self.current)
            || without_mixer(&next.document) != without_mixer(&self.current.document)
        {
            return Ok(None);
        }
        let mut step = MixerStep {
            faders: Vec::new(),
            reroutes: false,
        };
        let (old, new) = (self.document().manifest(), next.document.manifest());
        let mut fader = |target, old: &Value, new: &Value, default: f64| {
            let value = |row: &Value| row.as_f64().unwrap_or(default);
            if value(old) != value(new) {
                step.faders.push((target, value(new)));
            }
        };
        let plays = |target: ManualTarget| {
            !self.manual_automation.contains(&target) && target.locate(&self.current).is_some()
        };
        let [old_rows, new_rows] = [old, new].map(|manifest| items(&manifest["tracks"]));
        for ((ids, old), new) in next.ids.0.iter().zip(old_rows).zip(new_rows) {
            let track = ids.id;
            if !plays(ManualTarget::Volume(track)) {
                let target = AutomationTarget::Volume { track };
                fader(target, &old["volume"], &new["volume"], 1.0);
            }
            if !plays(ManualTarget::Pan(track)) {
                fader(
                    AutomationTarget::Pan { track },
                    &old["pan"],
                    &new["pan"],
                    0.0,
                );
            }
        }
        if items(&old["masterVolumeAutomation"]).is_empty() {
            let volume = |manifest: &Value| manifest["transport"]["masterVolume"].clone();
            fader(
                AutomationTarget::MasterVolume,
                &volume(old),
                &volume(new),
                1.0,
            );
        }
        if !plays(ManualTarget::MasterPan) {
            let pan = |manifest: &Value| manifest["master"]["pan"].clone();
            fader(AutomationTarget::MasterPan, &pan(old), &pan(new), 0.0);
        }
        step.reroutes = old_rows.iter().zip(new_rows).any(|(old, new)| {
            ["sends", "mute", "solo", "muteBeforeSolo"]
                .iter()
                .any(|&key| old[key] != new[key])
        });
        Ok(Some(step))
    }

    /// Apply one control that is not an undo step in the original: a send, mute, solo, arm,
    /// the loop, the metronome or a record input. Undo then takes back the edit before it, and
    /// keeps this value. Any other command is an ordinary edit.
    pub fn apply_outside_history(
        &mut self,
        expected: Stamp,
        command: Command,
    ) -> Result<Stamp, SessionError> {
        match LiveMix::outside_history(&command) {
            Some(control) if self.preview_group.is_none() => {
                self.apply_live_mix(expected, &[command], &[control])
            }
            _ => self.apply(expected, &[command]),
        }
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

fn copy_fields(row: &Value, target: &mut serde_json::Map<String, Value>, fields: &[&str]) {
    for &key in fields {
        if let Some(value) = row.get(key) {
            target.insert(key.into(), value.clone());
        } else {
            target.remove(key);
        }
    }
}

impl Snapshot {
    pub(super) fn keep_live_mix(&self, live: &Self, mix: &[LiveMix]) -> Result<Self, SessionError> {
        if mix
            .iter()
            .any(|control| matches!(control, LiveMix::Played(_)))
        {
            let mixer: Vec<_> = mix
                .iter()
                .filter(|control| !matches!(control, LiveMix::Played(_)))
                .copied()
                .collect();
            return self.keep_played(live, mix)?.keep_live_mix(live, &mixer);
        }
        if mix.is_empty() {
            return Ok(self.clone());
        }
        let mut document = Cow::Borrowed(self.document.as_ref());
        let mut manifest = document.manifest().clone();
        let mut connections = Vec::new();
        for &control in mix {
            if matches!(control, LiveMix::ModWheel(_) | LiveMix::Device(..)) {
                continue;
            }
            let row = control.row(live)?;
            let index = control.owner(self)?;
            if control == LiveMix::Tempo {
                let bpm = row["bpm"].as_f64().unwrap_or(120.);
                crate::curves::mapping::place_for_bpm(&mut document, &mut manifest, bpm)?;
            }
            let target = match index {
                Some(i) => &mut manifest["tracks"][i],
                None => &mut manifest[control.section()],
            };
            match (control, index) {
                (LiveMix::Input(_), Some(_)) => {
                    // A source that this state does not have keeps the state's own input.
                    let Some(source) = RecordSource::of(row, live).stored(self) else {
                        continue;
                    };
                    let old = target["recordInput"].as_i64().unwrap_or(0);
                    let picked = control.fields().iter().all(|&key| row[key] == target[key]);
                    let same_input = old == source && (source != 0 || picked);
                    let target = crate::edit::object(target, "live control owner")?;
                    if old != source {
                        target.insert("recordInput".into(), json!(source));
                    }
                    copy_fields(row, target, control.fields());
                    // The restored state may have monitored another input. It must not open
                    // this one, which nobody is listening to now.
                    if !same_input
                        && row["monitor"] != true
                        && target.get("monitor").is_some_and(|value| value == true)
                    {
                        target.insert("monitor".into(), json!(false));
                    }
                }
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
                    // A project without this section gets it from the first change.
                    if index.is_none() && target.is_null() {
                        *target = json!({});
                    }
                    let target = crate::edit::object(target, "live control owner")?;
                    copy_fields(row, target, control.fields());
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
        let mut kept = Self {
            document: Arc::new(document.with_same_audio_order(manifest)?),
            ids: self.ids.clone(),
        };
        let stamp = Stamp {
            generation: 0,
            revision: 0,
        };
        for command in mix
            .iter()
            .filter_map(|control| control.device_command(live))
        {
            // A value that the older project cannot take stays as it was there.
            let command = std::slice::from_ref(&command);
            let edit = |candidate: &mut crate::edit::Candidate<'_>| candidate.apply_all(command);
            if let Ok(preview) = kept.build_preview(stamp, edit, false) {
                kept = preview.snapshot;
            }
        }
        mod_wheel::keep(kept, live, mix)
    }
}
