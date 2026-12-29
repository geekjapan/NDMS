// SPDX-License-Identifier: AGPL-3.0-only
// Sidechain addresses and tool results adapted from Nota DAW Team and contributors (2026).

use std::collections::{BTreeMap, BTreeSet};

use ndms_session::{
    BuiltinDeviceEdit, DeviceKind, ProjectSession, SIDECHAIN_ROUTE_CAPACITY, validate_audio_routes,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    project_view::{ProjectView, RETURN_BUSES},
    wire::Edit,
};

const SNAPSHOT_ITEMS: usize = 8192;
const RHYTHM_PARTS: [&str; 8] = [
    "1 Kick",
    "2 Snare",
    "3 Clap",
    "4 Rim",
    "5 Closed Hat",
    "6 Open Hat",
    "7 Tom",
    "8 Perc",
];

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Key {
    source: Option<u32>,
    part: i64,
}

impl Key {
    fn whole(source: Option<u32>) -> Self {
        Self { source, part: -1 }
    }

    fn capture(
        node: &Value,
        source_field: &str,
        part_field: &str,
        track_at: impl Fn(usize) -> Option<u32>,
    ) -> Self {
        Self {
            source: node[source_field]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok())
                .and_then(track_at),
            part: node[part_field].as_i64().unwrap_or(-1),
        }
    }

    fn route(self) -> Option<(u32, i64)> {
        self.source.zip((self.part >= -1).then_some(self.part))
    }

    fn remove_source(&mut self, id: u32) {
        if self.source == Some(id) {
            *self = Self::whole(None);
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Effect {
    key: Key,
    accepts: bool,
    kind: i32,
    shutter: [Option<f32>; 2],
    hosted: bool,
    tap_pre: bool,
    gain_db: f64,
    mix: f64,
}

impl Effect {
    fn capture(node: &Value, track_at: impl Fn(usize) -> Option<u32>) -> Self {
        let kind = node["builtinKind"]
            .as_i64()
            .and_then(|kind| i32::try_from(kind).ok())
            .unwrap_or(-1);
        Self {
            key: Key::capture(node, "sidechainSource", "sidechainPart", track_at),
            accepts: DeviceKind::builtin_sidechain(kind),
            kind,
            shutter: [16, 24].map(|index| node["params"][index].as_f64().map(|value| value as f32)),
            hosted: !node["pluginId"].is_null(),
            tap_pre: node["sidechainTapPre"] == true,
            gain_db: node["sidechainGain"].as_f64().unwrap_or(0.),
            mix: node["sidechainMix"].as_f64().unwrap_or(1.),
        }
    }
    fn accepts_part(&self) -> bool {
        DeviceKind::builtin_sidechain_part(self.kind, |index| {
            [16, 24]
                .iter()
                .position(|&control| control == index)
                .and_then(|position| self.shutter[position])
        })
    }
}

#[derive(Deserialize, Serialize)]
struct Input {
    kind: i64,
    flux: bool,
    bypassed: bool,
    frozen: bool,
    instrument: Key,
    effects: Vec<Effect>,
    nested: Vec<(i64, Key)>,
    output: Option<i64>,
    automated_sends: [bool; RETURN_BUSES],
}

impl Input {
    fn capture(node: &Value, track_at: impl Copy + Fn(usize) -> Option<u32>) -> Self {
        let instrument = &node["instrument"];
        let builtin =
            node["type"] == 1 && (instrument["pluginId"].is_null() || instrument["pluginId"] == "");
        let kind = if builtin {
            instrument["kind"].as_i64().unwrap_or(-1)
        } else {
            -1
        };
        Self {
            kind,
            flux: kind == 11,
            bypassed: instrument["bypassed"] == true,
            frozen: instrument.is_object()
                && node["frozenState"]
                    .as_str()
                    .is_some_and(|state| !state.is_empty()),
            instrument: Key::capture(instrument, "sidechainSource", "sidechainPart", track_at),
            effects: items(&node["devices"])
                .iter()
                .map(|effect| Effect::capture(effect, track_at))
                .collect(),
            nested: items(&node["nestedSidechains"])
                .iter()
                .map(|route| {
                    (
                        route["host"].as_i64().unwrap_or(-2),
                        Key::capture(route, "source", "part", track_at),
                    )
                })
                .collect(),
            output: (!node["mainOutput"].is_null()).then(|| {
                node["mainOutput"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(track_at)
                    .map_or(-1, i64::from)
            }),
            automated_sends: std::array::from_fn(|bus| {
                items(&node["automation"]).iter().any(|lane| {
                    lane["target"] == 5
                        && lane["deviceIndex"] == bus
                        && items(&lane["points"])
                            .iter()
                            .any(|point| point["value"].as_f64().is_some_and(|gain| gain != 0.))
                })
            }),
        }
    }

    fn part_count(
        &self,
        layout: Option<&ndms_session::rack_layout::RackLayout>,
    ) -> Result<usize, &'static str> {
        match self.kind {
            12 => Ok(RHYTHM_PARTS.len()),
            3 | 4 => layout
                .map(|rack| rack.chains.len())
                .ok_or("rack parts are unavailable"),
            _ => Ok(0),
        }
    }

    #[cfg(feature = "worker")]
    fn part_name<'a>(
        &self,
        layout: Option<&'a ndms_session::rack_layout::RackLayout>,
        index: usize,
    ) -> Option<&'a str> {
        if self.kind == 12 {
            return RHYTHM_PARTS.get(index).copied();
        }
        let chain = layout?.chains.get(index)?;
        Some(if chain.name.is_empty() {
            ndms_mcp::builtin_device_name(DeviceKind::Instrument, chain.instrument_kind)
                .unwrap_or_default()
        } else {
            &chain.name
        })
    }

    fn set_instrument(&mut self, kind: i64, bypassed: bool) {
        self.kind = kind;
        self.flux = kind == 11;
        self.bypassed = bypassed;
        self.instrument = Key::whole(None);
    }

    fn keys(&self) -> impl Iterator<Item = Key> + '_ {
        std::iter::once(self.instrument)
            .chain(self.effects.iter().map(|effect| effect.key))
            .chain(self.nested.iter().map(|(_, key)| *key))
    }
}

fn instrument_host(host: i64) -> bool {
    matches!(host, -1 | ..=-100_000)
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Sidechains {
    tracks: BTreeMap<u32, Input>,
    master: Option<Input>,
    stale: bool,
    stale_sends: bool,
    #[serde(skip)]
    displaced: BTreeSet<u32>,
}

impl Sidechains {
    pub(crate) fn capture(session: &ProjectSession, ids: &[(u32, ndms_session::TrackId)]) -> Self {
        let manifest = session.document().manifest();
        let tracks = items(&manifest["tracks"]);
        let master = &manifest["master"];
        let mut budget = SNAPSHOT_ITEMS;
        let mut view = Self::default();
        let track_at = |index| ids.get(index).map(|&(id, _)| id);
        for (index, node) in tracks.iter().chain([master]).enumerate() {
            let count = items(&node["devices"]).len() + items(&node["nestedSidechains"]).len();
            let Some(remaining) = budget.checked_sub(count) else {
                return Self {
                    stale: true,
                    ..Default::default()
                };
            };
            budget = remaining;
            let input = Input::capture(node, track_at);
            if let Some(&(id, _)) = ids.get(index) {
                view.tracks.insert(id, input);
            } else {
                view.master = Some(input);
            }
        }
        view
    }

    pub(crate) fn add_track(&mut self, id: u32, node: &Value) {
        self.tracks.insert(id, Input::capture(node, |_| None));
    }

    pub(crate) fn remove_track(&mut self, id: u32, return_slot: Option<usize>) {
        self.tracks.remove(&id);
        for input in self.tracks.values_mut().chain(self.master.iter_mut()) {
            input.instrument.remove_source(id);
            for effect in &mut input.effects {
                effect.key.remove_source(id);
            }
            for (_, key) in &mut input.nested {
                key.remove_source(id);
            }
            if input.output == Some(i64::from(id)) {
                input.output = Some(-1);
            }
            if let Some(slot) = return_slot.filter(|slot| *slot < RETURN_BUSES) {
                input.automated_sends[slot..].rotate_left(1);
                input.automated_sends[RETURN_BUSES - 1] = false;
            }
        }
    }

    pub(crate) fn append_hosted_effect(&mut self, id: u32, node: &Value) {
        if let Some(input) = self.tracks.get_mut(&id) {
            input.effects.push(Effect::capture(node, |_| None));
        }
    }

    pub(crate) fn replace_instrument(&mut self, id: u32, kind: i64, bypassed: bool) {
        for input in self.tracks.values_mut().chain(self.master.iter_mut()) {
            for key in std::iter::once(&mut input.instrument)
                .chain(input.effects.iter_mut().map(|effect| &mut effect.key))
                .chain(input.nested.iter_mut().map(|(_, key)| key))
            {
                if key.source == Some(id) && key.part >= 0 {
                    key.part = -2;
                }
            }
        }
        if let Some(input) = self.tracks.get_mut(&id) {
            if matches!(input.kind, 3 | 4) {
                input.nested.retain(|(host, _)| !instrument_host(*host));
            }
            input.set_instrument(kind, bypassed);
        }
    }

    pub(crate) fn set_hosted_instrument(
        &mut self,
        id: u32,
        replaces_existing: bool,
    ) -> Result<(), &'static str> {
        if replaces_existing && !self.stale {
            let uses_part = |key: Key| key.source == Some(id) && key.part >= 0;
            if self
                .tracks
                .values()
                .any(|input| input.flux && uses_part(input.instrument))
            {
                return Err("instrument is a Flux sidechain part source");
            }
            if self.tracks.values().chain(self.master.iter()).any(|input| {
                input
                    .effects
                    .iter()
                    .map(|effect| effect.key)
                    .chain(input.nested.iter().map(|(_, key)| *key))
                    .any(uses_part)
            }) {
                return Err("instrument is an effect sidechain part source");
            }
        }
        if let Some(input) = self.tracks.get_mut(&id) {
            if replaces_existing {
                input.nested.retain(|(host, _)| !instrument_host(*host));
            }
            input.set_instrument(-1, true);
        }
        Ok(())
    }

    pub(crate) fn after_grouping(&mut self, track_id: u32) {
        self.stale = true;
        self.displaced.insert(track_id);
    }

    pub(crate) fn device_edit(&mut self, id: u32, action: BuiltinDeviceEdit) {
        if self.displaced.contains(&id) {
            return;
        }
        let Some(input) = self.tracks.get_mut(&id) else {
            return;
        };
        match action {
            BuiltinDeviceEdit::Append {
                chain: DeviceKind::Audio,
                kind,
            } => input.effects.push(Effect {
                key: Key::whole(None),
                accepts: DeviceKind::builtin_sidechain(kind),
                kind,
                shutter: [None; 2],
                hosted: false,
                tap_pre: DeviceKind::builtin_sidechain_tap_pre(kind),
                gain_db: 0.,
                mix: 1.,
            }),
            BuiltinDeviceEdit::Remove {
                chain: DeviceKind::Audio,
                index,
            } => {
                input.effects.remove(index);
                input.nested.retain_mut(|(host, _)| {
                    let index = index as i64;
                    if *host == index {
                        return false;
                    }
                    if *host > index {
                        *host -= 1;
                    }
                    true
                });
            }
            BuiltinDeviceEdit::Remove {
                chain: DeviceKind::Midi,
                index,
            } => {
                let removed = -1000 - index as i64;
                input.nested.retain_mut(|(host, _)| {
                    if *host == removed {
                        return false;
                    }
                    if *host < removed && *host > -100_000 {
                        *host += 1;
                    }
                    true
                });
            }
            BuiltinDeviceEdit::MoveAudio { from, to } => {
                let effect = input.effects.remove(from);
                input.effects.insert(to, effect);
                for (host, _) in &mut input.nested {
                    let (from, to) = (from as i64, to as i64);
                    if *host == from {
                        *host = to;
                    } else if from < *host && *host <= to {
                        *host -= 1;
                    } else if to <= *host && *host < from {
                        *host += 1;
                    }
                }
            }
            BuiltinDeviceEdit::SetBypass {
                chain: DeviceKind::Instrument,
                bypassed,
                ..
            } => input.bypassed = bypassed,
            _ => {}
        }
    }

    fn input_mut(&mut self, id: u32) -> Option<&mut Input> {
        match id {
            0 => self.master.as_mut(),
            _ => self.tracks.get_mut(&id),
        }
    }

    pub(crate) fn transfer(
        &mut self,
        tracks: &[crate::project_view::Track],
        kind: DeviceKind,
        (source, from): (u32, usize),
        (target, to): (u32, usize),
        copy: bool,
    ) -> Result<bool, &'static str> {
        self.current()?;
        if self.stale_sends {
            return Err("device transfer requires unchanged send automation");
        }
        let host_slot = |host| match kind {
            DeviceKind::Audio if host >= 0 => Some(host as usize),
            DeviceKind::Midi if host <= -1000 && host > -100_000 => Some((-1000 - host) as usize),
            _ => None,
        };
        let host_at = |index: usize| match kind {
            DeviceKind::Midi => -1000 - index as i64,
            _ => index as i64,
        };
        let source = self.input_mut(source).ok_or("unknown trackId")?;
        let mut effect = if kind == DeviceKind::Audio {
            let effect = source
                .effects
                .get(from)
                .ok_or("sidechain source device is unavailable")?;
            Some(if copy {
                effect.clone()
            } else {
                source.effects.remove(from)
            })
        } else {
            None
        };
        let mut nested: Vec<_> = if copy {
            source
                .nested
                .iter()
                .filter(|(host, _)| *host == host_at(from))
                .copied()
                .collect()
        } else {
            source
                .nested
                .extract_if(.., |(host, _)| match host_slot(*host) {
                    Some(index) if index == from => true,
                    Some(index) if index > from => {
                        *host = host_at(index - 1);
                        false
                    }
                    _ => false,
                })
                .collect()
        };
        let mut cleared = false;
        let mut clear = |key: &mut Key| {
            cleared |= key.source == Some(target);
            key.remove_source(target);
        };
        let destination = self.input_mut(target).ok_or("unknown targetTrackId")?;
        if let Some(ref mut effect) = effect {
            clear(&mut effect.key);
        }
        if let Some(effect) = effect {
            if to > destination.effects.len() {
                return Err("sidechain destination device is unavailable");
            }
            destination.effects.insert(to, effect);
        }
        for (host, _) in &mut destination.nested {
            if let Some(index) = host_slot(*host).filter(|&index| index >= to) {
                *host = host_at(index + 1);
            }
        }
        for (host, key) in &mut nested {
            *host = host_at(to);
            clear(key);
        }
        destination.nested.extend(nested);
        self.validate_graph(tracks)?;
        Ok(cleared)
    }

    pub(crate) fn transfer_instrument(
        &mut self,
        source: u32,
        target: u32,
        kind: i32,
        bypassed: bool,
    ) -> Result<bool, &'static str> {
        self.current()?;
        if self.stale_sends {
            return Err("device transfer requires unchanged send automation");
        }
        let source = self.tracks.get(&source).ok_or("unknown trackId")?;
        let destination = self.tracks.get(&target).ok_or("unknown targetTrackId")?;
        if source.frozen || destination.frozen {
            return Err("frozen instruments cannot be transferred");
        }
        let mut key = source.instrument;
        let mut nested: Vec<_> = source
            .nested
            .iter()
            .filter(|(host, _)| instrument_host(*host))
            .copied()
            .collect();
        let mut cleared = key.source == Some(target);
        key.remove_source(target);
        for (_, key) in &mut nested {
            cleared |= key.source == Some(target);
            key.remove_source(target);
        }
        self.replace_instrument(target, i64::from(kind), false);
        let destination = self.tracks.get_mut(&target).unwrap();
        destination.instrument = key;
        destination.bypassed = bypassed;
        destination
            .nested
            .retain(|(host, _)| !instrument_host(*host));
        destination.nested.extend(nested);
        Ok(cleared)
    }

    pub(crate) fn device_parameters(
        &mut self,
        address: crate::wire::DeviceAddress,
        raw: &Value,
    ) -> Result<(), &'static str> {
        if self.displaced.contains(&address.track) || address.chain != DeviceKind::Audio {
            return Ok(());
        }
        let Some(effect) = self
            .tracks
            .get_mut(&address.track)
            .and_then(|input| input.effects.get_mut(address.index))
            .filter(|effect| effect.kind == 19)
        else {
            return Ok(());
        };
        for change in items(raw) {
            if let Some(index) = [16, 24].iter().position(|&index| change[0] == index) {
                effect.shutter[index] = change[1].as_f64().map(|value| value as f32);
            }
        }
        if effect.key.part >= 0 && !effect.accepts_part() {
            return Err("MIDI sidechain keys require a whole track");
        }
        Ok(())
    }

    pub(crate) fn observe_edit(&mut self, edit: &Edit) {
        match edit {
            // shortcut: rack operations can renumber both listeners and parts, enable previews when both remaps are mirrored.
            Edit::DuplicateRackChain { .. }
            | Edit::RemoveRackChain { .. }
            | Edit::SetChainInstrument { .. }
            | Edit::AddEffectRackChain { .. }
            | Edit::DuplicateEffectRackChain { .. }
            | Edit::RemoveEffectRackChain { .. }
            | Edit::SetEffectRackChainInstrument { .. }
            | Edit::DuplicateMidiRackChain { .. }
            | Edit::RemoveMidiRackChain { .. } => self.stale = true,
            // shortcut: section edits can move send points, enable edits after staging those curves.
            Edit::MoveSection { .. }
            | Edit::DuplicateSectionWithContent { .. }
            | Edit::DeleteSectionWithContent { .. } => self.stale_sends = true,
            _ => {}
        }
    }

    fn current(&self) -> Result<(), &'static str> {
        if self.stale {
            Err(
                "sidechain preview is unavailable after rack structure changes or exceeds its snapshot limit",
            )
        } else {
            Ok(())
        }
    }

    fn routes(&self, tracks: &[crate::project_view::Track]) -> BTreeSet<(u32, i64)> {
        self.tracks
            .values()
            .chain(self.master.iter())
            .flat_map(Input::keys)
            .filter_map(Key::route)
            .chain(
                tracks
                    .iter()
                    .filter(|track| track.kind == "audio")
                    .filter_map(|track| track.inputs.sidechain_source().map(|id| (id, -1))),
            )
            .collect()
    }

    pub(crate) fn stage(project: &mut ProjectView, change: Change) -> Result<(), &'static str> {
        let view = &mut project.sidechains;
        view.current()?;
        if view.stale_sends {
            return Err("sidechain edits require unchanged send automation");
        }
        if let Some(source) = change.key.source {
            if source == change.track {
                return Err("sidechain requires another track");
            }
            let input = view.tracks.get(&source).ok_or("unknown sourceTrackId")?;
            if change.key.part >= 0
                && (input.frozen
                    || input.bypassed
                    || change.key.part as usize
                        >= input.part_count(project.rack_layouts.get(&source))?)
            {
                return Err("source has no playable instrument part at that index");
            }
        }
        let input = view
            .tracks
            .get_mut(&change.track)
            .ok_or("unknown trackId")?;
        if let Some(index) = change.device {
            let effect = input.effects.get_mut(index).ok_or("unknown audio effect")?;
            if effect.hosted
                || ((change.key.source.is_some()
                    || change.tap_pre.is_some()
                    || change.gain_db.is_some())
                    && !effect.accepts)
            {
                return Err("effect does not support an editable sidechain");
            }
            if change.key.part >= 0 && !effect.accepts_part() {
                return Err("MIDI sidechain keys require a whole track");
            }
            effect.key = change.key;
            if let Some(pre) = change.tap_pre {
                effect.tap_pre = pre;
            }
            if let Some(gain) = change.gain_db {
                effect.gain_db = gain;
            }
        } else {
            if !input.flux {
                return Err("instrument sidechain requires Flux");
            }
            input.instrument = change.key;
        }
        if change.key.source.is_some()
            && view.routes(&project.tracks).len() > SIDECHAIN_ROUTE_CAPACITY
        {
            return Err("all sixteen sidechain routes are in use");
        }
        view.validate_graph(&project.tracks)
    }

    pub(crate) fn validate_graph(
        &self,
        tracks: &[crate::project_view::Track],
    ) -> Result<(), &'static str> {
        let indexes: BTreeMap<_, _> = tracks
            .iter()
            .enumerate()
            .map(|(index, track)| (track.id, index))
            .collect();
        let position = |id| indexes.get(&id).copied();
        let tracks: Vec<_> = tracks.iter().filter_map(|track| {
            let input = self.tracks.get(&track.id)?;
            let group = u32::try_from(track.group_id).ok().and_then(position);
            let output = input.output.map(|id| u32::try_from(id).ok().and_then(position).map_or(-1, |index| index as i64));
            let sends = std::array::from_fn::<_, RETURN_BUSES, _>(|bus| track.sends[bus] != 0. || input.automated_sends[bus]);
            let kind = match track.kind.as_str() { "instrument" => 1, "return" => 2, "group" => 3, _ => 0 };
            Some(json!({
                "type":kind, "groupId":group, "mainOutput":output, "sends":sends.map(u8::from),
                "instrument": {"kind": input.kind, "bypassed":input.bypassed, "sidechainSource":input.instrument.source.and_then(position)},
                "devices": input.effects.iter().map(|effect| json!({"sidechainSource":effect.key.source.and_then(position)})).collect::<Vec<_>>(),
                "nestedSidechains": input.nested.iter().map(|(_, key)| json!({"source":key.source.and_then(position)})).collect::<Vec<_>>()
            }))
        }).collect();
        validate_audio_routes(&json!({"tracks":tracks}))
            .map_err(|_| "audio routing has a cycle or missing track")
    }
}

pub(crate) struct Change {
    track: u32,
    device: Option<usize>,
    key: Key,
    tap_pre: Option<bool>,
    gain_db: Option<f64>,
}

impl Change {
    pub(crate) fn from_edit(edit: &Edit) -> Result<Option<Self>, &'static str> {
        let (track, device, source, part, tap_pre, gain_db) = match *edit {
            Edit::SetDeviceSidechain {
                track_id,
                device_index,
                source_track_id,
                source_part,
                tap_pre,
                gain_db,
            } => (
                track_id,
                Some(device_index),
                source_track_id,
                source_part,
                tap_pre,
                gain_db,
            ),
            Edit::SetInstrumentSidechain {
                track_id,
                source_track_id,
                source_part,
            } => (track_id, None, source_track_id, source_part, None, None),
            _ => return Ok(None),
        };
        if gain_db.is_some_and(|gain| !gain.is_finite()) {
            return Err("sidechain gain must be finite");
        }
        let source = if source == -1 {
            None
        } else {
            Some(u32::try_from(source).map_err(|_| "invalid sourceTrackId")?)
        };
        let part = part.unwrap_or(-1);
        if part != -1 && (source.is_none() || u8::try_from(part).is_err()) {
            return Err("invalid sourcePart");
        }
        Ok(Some(Self {
            track,
            device,
            key: Key { source, part },
            tap_pre,
            gain_db: gain_db.map(|gain| gain.clamp(-24., 24.)),
        }))
    }

    pub(crate) fn command(
        &self,
        ids: &[(u32, ndms_session::TrackId)],
    ) -> Result<ndms_session::Command, crate::ScriptError> {
        let resolve = |id| crate::track_order::resolve_track(ids, id);
        Ok(ndms_session::Command::SetTrackSidechain {
            track: resolve(self.track)?,
            device_index: self.device,
            source: self.key.source.map(resolve).transpose()?,
            part: u8::try_from(self.key.part).ok(),
            tap_pre: self.tap_pre,
            gain_db: self.gain_db,
        })
    }
}

#[cfg(feature = "worker")]
impl Sidechains {
    pub(crate) fn query(
        project: &ProjectView,
        operation: &str,
        args: Value,
    ) -> Result<Value, &'static str> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Query {
            track_id: u32,
            device_index: Option<usize>,
        }

        let view = &project.sidechains;
        view.current()?;
        let name = |track: &crate::project_view::Track| {
            if track.name.is_empty() {
                format!("track {}", track.id)
            } else {
                track.name.clone()
            }
        };
        if operation == "list_sidechain_sources" {
            if !args.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err("expected empty sidechain source arguments");
            }
            let routes = view.routes(&project.tracks);
            let sources = project.tracks.iter().map(|track| {
                let input = &view.tracks[&track.id];
                let layout = project.rack_layouts.get(&track.id);
                let parts: Vec<_> = (0..input.part_count(layout)?).map(|index| {
                    let name: String = input.part_name(layout, index).unwrap_or_default()
                        .chars().take(64).collect();
                    json!({"index":index, "name":name, "routeInUse":routes.contains(&(track.id,index as i64))})
                }).collect();
                Ok(json!({"trackId":track.id, "name":name(track), "frozen":input.frozen && !parts.is_empty(),
                    "routeInUse":routes.contains(&(track.id,-1)), "parts":parts}))
            }).collect::<Result<Vec<_>, &'static str>>()?;
            return Ok(json!({"routeCapacity":SIDECHAIN_ROUTE_CAPACITY,
                "routesFree":SIDECHAIN_ROUTE_CAPACITY.saturating_sub(routes.len()), "sources":sources}));
        }
        let query: Query =
            serde_json::from_value(args).map_err(|_| "invalid sidechain query arguments")?;
        let input = if query.track_id == 0 && operation == "get_device_sidechain" {
            view.master.as_ref()
        } else {
            view.tracks.get(&query.track_id)
        }
        .ok_or("unknown trackId")?;
        let effect = match (operation, query.device_index) {
            ("get_device_sidechain", Some(index)) => {
                let effect = input.effects.get(index).ok_or("unknown audio effect")?;
                if effect.hosted {
                    return Err("hosted plug-in sidechain capabilities require the host");
                }
                Some(effect)
            }
            ("get_instrument_sidechain", None) => None,
            _ => return Err("invalid sidechain query arguments"),
        };
        let (accepts, key) = effect.map_or((input.flux, input.instrument), |effect| {
            (effect.accepts, effect.key)
        });
        let source_name = project
            .tracks
            .iter()
            .find(|track| Some(track.id) == key.source)
            .map_or_else(
                || "none".into(),
                |track| {
                    let name = name(track);
                    if key.part == -2 {
                        return format!("{name} · missing");
                    }
                    if let Some(part) = usize::try_from(key.part).ok().and_then(|index| {
                        view.tracks[&track.id].part_name(project.rack_layouts.get(&track.id), index)
                    }) {
                        let part: String = part.chars().take(64).collect();
                        return format!("{name} · {part}");
                    }
                    name
                },
            );
        let mut result = json!({"accepts":accepts, "sourceTrackId":key.source.map_or(-1, i64::from),
            "sourcePart":key.part, "sourceName":source_name});
        if let Some(effect) = effect {
            result["tapPre"] = json!(effect.tap_pre);
            result["gainDb"] = json!(effect.gain_db);
            result["mix"] = json!(effect.mix);
        }
        Ok(result)
    }
}
