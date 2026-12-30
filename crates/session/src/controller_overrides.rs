// SPDX-License-Identifier: AGPL-3.0-only
// ControllerOverrides.cs and MidiLearn.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{HashMap, HashSet};

use ndms_project::ProjectDocument;
use ndms_racks::{RackKind, RackState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    DeviceId, DeviceKind, ProjectSession, SessionError, TrackId,
    edit::Candidate,
    identity::DevicePosition,
    launch_mapping::{SCENE, SLOT, launchable_track},
    rack_edit,
    rack_transactions::midi_learn::rack_slot,
    session_slots::scene_count,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub enum ControllerTarget {
    Gain(TrackId),
    Pan(TrackId),
    Mute(TrackId),
    Solo(TrackId),
    Cue(TrackId),
    Arm(TrackId),
    Select(TrackId),
    Send(TrackId, u8),
    RackGain(DeviceId),
    ChainGain(DeviceId, usize),
    ChainMute(DeviceId, usize),
    ChainSolo(DeviceId, usize),
    /// The launch button in this row of the grid, whichever clip is there.
    Slot(TrackId, usize),
    Scene(usize),
    CueLevel,
    Master,
    Play,
    Stop,
    Record,
    Loop,
    Rewind,
    Forward,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ControllerOverride {
    Reset,
    Unbind,
    Pin {
        profile: String,
        control: String,
        label: String,
    },
}

/// StoredTarget of ControllerOverrides.cs, with -1 for a part that does not apply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Address {
    kind: i64,
    track: i64,
    param: i64,
    device: i64,
    sub: i64,
}

impl Address {
    fn new(kind: i64, track: i64) -> Self {
        Self {
            kind,
            track,
            param: -1,
            device: -1,
            sub: -1,
        }
    }

    fn read(row: &Value) -> Option<Self> {
        let field = |name| row.get(name).map_or(Some(-1), Value::as_i64);
        Some(Self {
            kind: row["kind"].as_i64()?,
            track: field("track")?,
            param: field("param")?,
            device: field("device")?,
            sub: field("sub")?,
        })
    }

    fn json(self) -> Value {
        json!({
            "kind":self.kind, "track":self.track, "param":self.param,
            "device":self.device, "sub":self.sub,
        })
    }

    /// Rows that apply without a track come from the workstation until the song has its own.
    fn workstation(self) -> bool {
        self.track == -1
            && match self.kind {
                7..=10 | 16..=19 => (self.param, self.device, self.sub) == (-1, -1, -1),
                SCENE => self.param >= 0 && (self.device, self.sub) == (-1, -1),
                _ => false,
            }
    }

    /// The rack or device this row addresses, as MidiLearn.cs 80-104 encodes it.
    fn host(self) -> Option<(usize, i64)> {
        let track = usize::try_from(self.track).ok()?;
        let host = match self.kind {
            0 if self.device >= 0 => self.device,
            1 if self.device >= -1 => self.device,
            2 if self.device >= 0 => -1000_i64.checked_sub(self.device)?,
            11..=14 | 23 | 24 => self.device,
            27..=29 => -1,
            _ => return None,
        };
        Some((track, host))
    }

    fn set_host(&mut self, host: i64) {
        match self.kind {
            2 => self.device = -1000 - host,
            27..=29 => (),
            _ => self.device = host,
        }
    }

    fn chain(self) -> Option<usize> {
        usize::try_from(match self.kind {
            12..=14 => self.param,
            23 if self.sub >= 0 => self.sub / 1024,
            24 => self.sub,
            27 | 29 => self.device,
            _ => return None,
        })
        .ok()
    }

    fn set_chain(&mut self, chain: usize) {
        let chain = chain as i64;
        match self.kind {
            23 => self.sub = chain * 1024 + self.sub % 1024,
            24 => self.sub = chain,
            27 | 29 => self.device = chain,
            _ => self.param = chain,
        }
    }
}

fn audible(rack: &RackState) -> bool {
    // ControlApplier.cs 201: a MIDI Effect Rack has no audio level.
    rack.kind != RackKind::Midi
}

impl ControllerTarget {
    /// The kind and track of a target that needs no other part of an address.
    pub(crate) fn address(self) -> Option<(i64, Option<TrackId>)> {
        Some(match self {
            Self::Gain(t) => (3, Some(t)),
            Self::Pan(t) => (4, Some(t)),
            Self::Mute(t) => (5, Some(t)),
            Self::Solo(t) => (6, Some(t)),
            Self::Master => (7, None),
            Self::Play => (8, None),
            Self::Stop => (9, None),
            Self::Record => (10, None),
            Self::Cue(t) => (15, Some(t)),
            Self::CueLevel => (16, None),
            Self::Loop => (17, None),
            Self::Rewind => (18, None),
            Self::Forward => (19, None),
            Self::Arm(t) => (20, Some(t)),
            Self::Select(t) => (21, Some(t)),
            Self::Send(..)
            | Self::RackGain(_)
            | Self::ChainGain(..)
            | Self::ChainMute(..)
            | Self::ChainSolo(..)
            | Self::Slot(..)
            | Self::Scene(_) => return None,
        })
    }

    fn locate(self, edit: &Candidate<'_>, removing: bool) -> Result<Address, SessionError> {
        let track = |track| edit.track_index(track).map(|index| index as i64);
        let rack = |kind, rack: DeviceId, chain: Option<usize>| {
            let position = edit
                .ids
                .device_position(rack)
                .ok_or(SessionError::UnknownDevice(rack))?;
            let node = crate::device::node(&edit.manifest, position);
            let state = rack_edit::read_at(&edit.document, node, position)?;
            if !removing
                && (chain.is_some_and(|chain| chain >= state.chains.len())
                    || matches!(kind, 11 | 12) && !audible(&state))
            {
                return Err(SessionError::InvalidEdit("unknown rack controller target"));
            }
            Ok(Address {
                param: chain.map_or(-1, |chain| chain as i64),
                device: rack_edit::host(position)?.into(),
                ..Address::new(kind, position.track as i64)
            })
        };
        let scene = |address, scene: usize| {
            if !removing && scene >= scene_count(&edit.manifest)? {
                return Err(SessionError::InvalidEdit(
                    "Session launch row no longer exists",
                ));
            }
            Ok(Address {
                param: scene as i64,
                ..address
            })
        };
        match self {
            Self::Send(id, bus @ 0..=3) => Ok(Address {
                param: bus.into(),
                ..Address::new(22, track(id)?)
            }),
            Self::Send(..) => Err(SessionError::InvalidEdit("invalid send bus")),
            Self::RackGain(id) => rack(11, id, None),
            Self::ChainGain(id, chain) => rack(12, id, Some(chain)),
            Self::ChainMute(id, chain) => rack(13, id, Some(chain)),
            Self::ChainSolo(id, chain) => rack(14, id, Some(chain)),
            Self::Slot(id, row) => {
                let index = edit.track_index(id)?;
                if !removing && !launchable_track(&edit.manifest["tracks"][index]) {
                    return Err(SessionError::InvalidEdit(
                        "track has no Session launch buttons",
                    ));
                }
                scene(Address::new(SLOT, index as i64), row)
            }
            Self::Scene(row) => scene(Address::new(SCENE, -1), row),
            _ => {
                let (kind, id) = self.address().expect("a plain controller target");
                Ok(Address::new(kind, id.map(track).transpose()?.unwrap_or(-1)))
            }
        }
    }

    pub(crate) fn resolve(kind: i64, index: i64, song: &ProjectSession) -> Option<Self> {
        let track = || song.track_id(usize::try_from(index).ok()?);
        Some(match kind {
            3 => Self::Gain(track()?),
            4 => Self::Pan(track()?),
            5 => Self::Mute(track()?),
            6 => Self::Solo(track()?),
            15 => Self::Cue(track()?),
            20 => Self::Arm(track()?),
            21 => Self::Select(track()?),
            _ if index != -1 => return None,
            7 => Self::Master,
            8 => Self::Play,
            9 => Self::Stop,
            10 => Self::Record,
            16 => Self::CueLevel,
            17 => Self::Loop,
            18 => Self::Rewind,
            19 => Self::Forward,
            _ => return None,
        })
    }
}

type Racks = HashMap<DeviceId, Option<RackState>>;

fn resolve(at: Address, song: &ProjectSession, racks: &mut Racks) -> Option<ControllerTarget> {
    use ControllerTarget as Target;
    if !matches!(at.kind, 11..=14) && at.device != -1 || at.sub != -1 {
        return None;
    }
    let index = usize::try_from(at.param).ok();
    let track = usize::try_from(at.track).ok();
    Some(match at.kind {
        22 => Target::Send(
            song.track_id(track?)?,
            u8::try_from(index?).ok().filter(|bus| *bus < 4)?,
        ),
        11..=14 => {
            let (stage, slot) = rack_slot(at.device)?;
            let rack = song.device_id_at_track_index(track?, stage, slot)?;
            let state = racks
                .entry(rack)
                .or_insert_with(|| song.rack_state(rack).ok())
                .as_ref()?;
            if at.kind == 11 {
                return (index.is_none() && audible(state)).then_some(Target::RackGain(rack));
            }
            let chain = index.filter(|chain| *chain < state.chains.len())?;
            match at.kind {
                12 if audible(state) => Target::ChainGain(rack, chain),
                12 => return None,
                13 => Target::ChainMute(rack, chain),
                _ => Target::ChainSolo(rack, chain),
            }
        }
        SLOT | SCENE => {
            let manifest = song.document().manifest();
            let row = index.filter(|row| scene_count(manifest).is_ok_and(|count| *row < count))?;
            if at.kind == SCENE {
                return (at.track == -1).then_some(Target::Scene(row));
            }
            let track = track?;
            if !launchable_track(manifest["tracks"].get(track)?) {
                return None;
            }
            Target::Slot(song.track_id(track)?, row)
        }
        _ if index.is_some() => return None,
        _ => Target::resolve(at.kind, at.track, song)?,
    })
}

impl ProjectSession {
    pub fn controller_overrides(&self) -> Vec<(ControllerTarget, ControllerOverride)> {
        let Some(file) = self.document().controller_overrides() else {
            return vec![];
        };
        let mut racks = Racks::new();
        let mut resolve = |row: &Value| {
            let at = Address::read(row)?;
            if at.track == -1 && file["global"] != true {
                return None;
            }
            resolve(at, self, &mut racks)
        };
        let mut targets = HashSet::new();
        let mut overrides = Vec::new();
        for row in file["unbind"].as_array().into_iter().flatten() {
            if let Some(t) = resolve(row)
                && targets.insert(t)
            {
                overrides.push((t, ControllerOverride::Unbind));
            }
        }
        let mut controls = HashSet::new();
        for row in file["pin"].as_array().into_iter().flatten() {
            if let (Some(t), Some(profile), Some(control)) = (
                resolve(&row["target"]),
                row["profile"].as_str(),
                row["control"].as_str(),
            ) && !profile.is_empty()
                && !control.is_empty()
                && !targets.contains(&t)
                && controls.insert((profile, control))
            {
                overrides.push((
                    t,
                    ControllerOverride::Pin {
                        profile: profile.into(),
                        control: control.into(),
                        label: row["label"].as_str().unwrap_or_default().into(),
                    },
                ));
            }
        }
        overrides
    }
}

pub(crate) fn edit(
    candidate: &mut Candidate<'_>,
    target: ControllerTarget,
    change: &ControllerOverride,
) -> Result<(), SessionError> {
    let at = target.locate(candidate, *change == ControllerOverride::Reset)?;
    let document = candidate.document.to_mut();
    let file = document
        .edit_controller_overrides()
        .ok_or(SessionError::InvalidEdit(
            "cannot edit unreadable controller overrides",
        ))?;
    let matches = |t: &Value| Address::read(t) == Some(at);
    if file["global"] != true {
        // A project without its own copy does not activate stale track-free rows.
        for key in ["pin", "unbind"] {
            if let Some(rows) = file.get_mut(key).and_then(Value::as_array_mut) {
                rows.retain(|r| {
                    let target = if key == "pin" { &r["target"] } else { r };
                    !Address::read(target).is_some_and(Address::workstation)
                });
            }
        }
        file["global"] = json!(true);
    }
    let dto = at.json();
    let fields = file.as_object_mut().unwrap();
    let unbinds = fields
        .entry("unbind")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    let mut kept = false;
    unbinds.retain(|row| {
        if !matches(row) {
            return true;
        }
        if !kept && *change == ControllerOverride::Unbind {
            kept = true;
            return true;
        }
        false
    });
    if !kept && *change == ControllerOverride::Unbind {
        unbinds.push(dto.clone());
    }
    let pins = fields
        .entry("pin")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    if let ControllerOverride::Pin {
        profile,
        control,
        label,
    } = change
    {
        if profile.is_empty() || control.is_empty() {
            return Err(SessionError::InvalidEdit("missing controller or message"));
        }
        let mut replaced = false;
        pins.retain_mut(|p| {
            if p["profile"] == *profile && p["control"] == *control {
                if replaced {
                    return false;
                }
                replaced = true;
                p["label"] = json!(label);
                p["target"]
                    .as_object_mut()
                    .unwrap()
                    .extend(dto.as_object().unwrap().clone());
                return true;
            }
            !matches(&p["target"])
        });
        if !replaced {
            pins.push(json!({"profile":profile,"control":control,"label":label,"target":dto}));
        }
    } else {
        pins.retain(|p| !matches(&p["target"]));
    }
    // An explicit empty global copy overrides the workstation defaults, including on undo.
    if at.track != -1 || *change != ControllerOverride::Reset {
        document.prune_empty_controller_overrides();
    }
    Ok(())
}

/// Visit the target of every row and drop the rows whose target is gone.
fn retarget(
    document: &mut ProjectDocument,
    mut keep: impl FnMut(&mut Value) -> bool,
) -> Result<(), SessionError> {
    if document.controller_overrides().is_none() {
        return Ok(());
    }
    let file = document
        .edit_controller_overrides()
        .ok_or(SessionError::InvalidEdit(
            "cannot remap controller overrides",
        ))?;
    let mut removed = false;
    for key in ["pin", "unbind"] {
        if let Some(rows) = file.get_mut(key).and_then(Value::as_array_mut) {
            rows.retain_mut(|row| {
                let kept = keep(if key == "pin" {
                    &mut row["target"]
                } else {
                    row
                });
                removed |= !kept;
                kept
            });
        }
    }
    if removed {
        document.prune_empty_controller_overrides();
    }
    Ok(())
}

pub(crate) fn remap_tracks(
    document: &mut ProjectDocument,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    retarget(document, |target| {
        let Some(old) = target["track"].as_u64() else {
            return true;
        };
        let Some(Some(new)) = positions.get(old as usize) else {
            return false;
        };
        target["track"] = json!(new);
        true
    })
}

/// Apply `update` to the addresses that `on` accepts. None drops the row.
fn readdress(
    document: &mut ProjectDocument,
    on: impl Fn(Address) -> bool,
    update: impl Fn(Address) -> Option<Address>,
) -> Result<(), SessionError> {
    let hit = |row: &Value| Address::read(row).is_some_and(&on);
    if !document.controller_overrides().is_some_and(|file| {
        let rows = |key: &str| file[key].as_array().into_iter().flatten();
        rows("unbind").any(hit) || rows("pin").any(|pin| hit(&pin["target"]))
    }) {
        return Ok(());
    }
    retarget(document, |target| {
        let Some(old) = Address::read(target).filter(|at| on(*at)) else {
            return true;
        };
        let Some(new) = update(old) else {
            return false;
        };
        write(target, old, new);
        true
    })
}

/// Change only the parts that differ, so that a row keeps the fields it left out.
fn write(target: &mut Value, old: Address, new: Address) {
    for (field, old, new) in [
        ("track", old.track, new.track),
        ("param", old.param, new.param),
        ("device", old.device, new.device),
        ("sub", old.sub, new.sub),
    ] {
        if old != new {
            target[field] = json!(new);
        }
    }
}

pub(crate) fn remap_devices(
    document: &mut ProjectDocument,
    track: usize,
    kind: DeviceKind,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    let slot = |at: Address| {
        let (owner, host) = at.host()?;
        let (stage, slot) = rack_slot(host)?;
        (owner == track && stage == kind).then_some(slot)
    };
    readdress(
        document,
        |at| slot(at).is_some(),
        |mut at| {
            let index = positions.get(slot(at)?).copied().flatten()?;
            at.set_host(
                rack_edit::host(DevicePosition { track, kind, index })
                    .ok()?
                    .into(),
            );
            Some(at)
        },
    )
}

pub(crate) fn remap_chains(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
    positions: &[Option<usize>],
) -> Result<(), SessionError> {
    readdress(
        document,
        |at| at.host() == Some((track, host.into())) && at.chain().is_some(),
        |mut at| {
            at.set_chain(positions.get(at.chain()?).copied().flatten()?);
            Some(at)
        },
    )
}

/// Rows of a device in flight between two chains. The flag marks a pin.
pub(crate) type Moved = Vec<(bool, Value)>;

pub(crate) fn take_device(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
) -> Result<Moved, SessionError> {
    let on =
        |row: &Value| Address::read(row).and_then(Address::host) == Some((track, i64::from(host)));
    let mut moved = Moved::new();
    if let Some(file) = document.controller_overrides() {
        for (key, pin) in [("pin", true), ("unbind", false)] {
            let rows = file[key].as_array().into_iter().flatten();
            moved.extend(
                rows.filter(|row| on(if pin { &row["target"] } else { row }))
                    .map(|row| (pin, row.clone())),
            );
        }
    }
    if !moved.is_empty() {
        retarget(document, |target| !on(target))?;
    }
    Ok(moved)
}

pub(crate) fn append_device(
    document: &mut ProjectDocument,
    track: usize,
    host: i32,
    moved: Moved,
) -> Result<(), SessionError> {
    if moved.is_empty() {
        return Ok(());
    }
    let file = document
        .edit_controller_overrides()
        .ok_or(SessionError::InvalidEdit(
            "cannot remap controller overrides",
        ))?;
    for (pin, mut row) in moved {
        let target = if pin { &mut row["target"] } else { &mut row };
        let old = Address::read(target).expect("a moved controller row has an address");
        let mut new = Address {
            track: track as i64,
            ..old
        };
        new.set_host(host.into());
        write(target, old, new);
        file.as_object_mut()
            .unwrap()
            .entry(if pin { "pin" } else { "unbind" })
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(row);
    }
    Ok(())
}
