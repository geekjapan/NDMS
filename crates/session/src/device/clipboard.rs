// SPDX-License-Identifier: AGPL-3.0-only
// Device clipboard semantics follow Nota RackCard.Clipboard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::Arc;

use ndms_racks::{
    Child, Payload,
    grouping::DRUM_BASE,
    links::{self, LinkOwner},
};
use serde_json::{Value, json};

use crate::{
    DeviceId, DeviceKind, ProjectSession, SessionError, TrackId,
    edit::{Candidate, list},
    rack_edit,
    rack_transactions::nested_drum,
};

use super::{
    code, field, get, node, position, read_native_state_with_limit, remap,
    validate_sidechain_capacity, validate_sidechain_part,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClipboardSource {
    Track(DeviceId),
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        kind: DeviceKind,
        slot: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClipboardDestination {
    Track {
        track: TrackId,
        index: usize,
    },
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        index: usize,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSnapshot(Arc<Snapshot>);

#[derive(Debug, PartialEq)]
struct Snapshot {
    generation: u64,
    kind: DeviceKind,
    child: Child,
    key: Option<Sidechain>,
    cc: bool,
}

#[derive(Debug, PartialEq)]
struct Sidechain {
    source: Option<TrackId>,
    part: Option<u8>,
    tap_pre: bool,
    gain: Option<f64>,
}

impl DeviceSnapshot {
    pub fn kind(&self) -> DeviceKind {
        self.0.kind
    }

    pub fn can_paste_in_rack(&self) -> bool {
        self.0.kind == DeviceKind::Midi || self.0.child.payload.bytes() == Some(&[])
    }

    pub fn has_external_key(&self) -> bool {
        self.0.key.as_ref().is_some_and(|key| key.source.is_some())
    }

    pub fn has_midi_route(&self) -> bool {
        self.0.cc
    }
}

impl ProjectSession {
    pub fn snapshot_device(
        &self,
        source: DeviceClipboardSource,
    ) -> Result<DeviceSnapshot, SessionError> {
        let manifest = self.document().manifest();
        let ids = &self.current.ids;
        let (kind, child, key, cc) = match source {
            DeviceClipboardSource::Track(id) => {
                let pos = ids
                    .device_position(id)
                    .ok_or(SessionError::UnknownDevice(id))?;
                let row = node(manifest, pos);
                let builtin = code(row, pos.kind)?;
                if !supported(pos.kind, builtin)
                    || row
                        .get("pluginId")
                        .is_some_and(|id| !id.is_null() && id != "")
                {
                    return Err(unsupported());
                }
                let params = if pos.kind == DeviceKind::Midi {
                    ndms_midi_effects::parameter_values(row)?
                } else {
                    match row.get("params").filter(|v| !v.is_null()) {
                        Some(v) => serde_json::from_value::<Vec<f32>>(v.clone())
                            .map_err(|_| SessionError::MalformedField("device parameters"))?,
                        None => Vec::new(),
                    }
                };
                const MAX_STATE_BYTES: u64 = 128 * 1024 * 1024;
                let child = Child {
                    kind: builtin,
                    bypassed: row["bypassed"].as_bool().unwrap_or(false),
                    params,
                    payload: Payload::Bytes(
                        read_native_state_with_limit(self.document(), row, MAX_STATE_BYTES)?
                            .unwrap_or_default(),
                    ),
                    preview: read_native_state_with_limit(
                        self.document(),
                        &json!({"state": row["preview"]}),
                        MAX_STATE_BYTES,
                    )?
                    .unwrap_or_default(),
                    ..Child::default()
                };
                let key = DeviceKind::builtin_sidechain(builtin).then(|| Sidechain {
                    source: track_id(self, &row["sidechainSource"]),
                    part: row["sidechainPart"]
                        .as_u64()
                        .and_then(|part| u8::try_from(part).ok()),
                    tap_pre: row["sidechainTapPre"].as_bool().unwrap_or(false),
                    gain: row["sidechainGain"].as_f64(),
                });
                let cc = pos.kind == DeviceKind::Midi
                    && row["ccDestDevice"]
                        .as_i64()
                        .is_some_and(|target| target != -2)
                    && row["ccDestParam"].as_u64().is_some();
                (pos.kind, child, key, cc)
            }
            DeviceClipboardSource::Rack {
                rack,
                outer_chain,
                chain,
                kind,
                slot,
            } => {
                let pos = ids
                    .device_position(rack)
                    .ok_or(SessionError::UnknownDevice(rack))?;
                let mut state = self.rack_state(rack)?;
                let (state, host) = match outer_chain {
                    Some(index) => (nested_drum(&mut state, index)?, DRUM_BASE - index as i32),
                    None => (&mut state, rack_edit::host(pos)?),
                };
                let row = state
                    .chains
                    .get(chain)
                    .ok_or(SessionError::InvalidEdit("unknown rack chain"))?;
                let child = match kind {
                    DeviceKind::Audio => row.effects.get(slot),
                    DeviceKind::Midi => row.midi.get(slot),
                    DeviceKind::Instrument => None,
                }
                .filter(|child| child.plugin_id.is_empty() && supported(kind, child.kind))
                .ok_or_else(unsupported)?
                .clone();
                let bus = &manifest["tracks"][pos.track];
                let key = if kind == DeviceKind::Audio {
                    let mut routes = links::nested_sidechains(bus)?.into_iter().filter(|route| {
                        route.host == host && route.chain == chain && route.slot == slot as i32
                    });
                    let key = routes.next();
                    if routes.next().is_some() {
                        return Err(SessionError::InvalidEdit("ambiguous rack child sidechain"));
                    }
                    key.map(|route| Sidechain {
                        source: route.source.and_then(|index| self.track_id(index)),
                        part: route.part.and_then(|part| u8::try_from(part).ok()),
                        tap_pre: route.tap_pre,
                        gain: Some(f64::from(route.gain_db)),
                    })
                } else {
                    None
                };
                let cc = kind == DeviceKind::Midi
                    && links::nested_cc_routes(bus)?.iter().any(|route| {
                        route.host == host && route.chain == chain && route.index == slot
                    });
                (kind, child, key, cc)
            }
        };
        Ok(DeviceSnapshot(Arc::new(Snapshot {
            generation: self.stamp().generation,
            kind,
            child,
            key,
            cc,
        })))
    }
}

fn track_id(session: &ProjectSession, index: &Value) -> Option<TrackId> {
    index
        .as_u64()
        .and_then(|index| session.track_id(index as usize))
}

fn supported(kind: DeviceKind, builtin: i32) -> bool {
    match kind {
        DeviceKind::Audio => !matches!(builtin, 5 | 28) && kind.supports_builtin_effect(builtin),
        DeviceKind::Midi => builtin != 6 && kind.supports_builtin_effect(builtin),
        DeviceKind::Instrument => false,
    }
}

fn unsupported() -> SessionError {
    SessionError::InvalidEdit("clipboard supports built-in audio and MIDI inserts")
}

pub(super) fn paste(
    edit: &mut Candidate<'_>,
    destination: DeviceClipboardDestination,
    snapshot: &DeviceSnapshot,
) -> Result<(), SessionError> {
    let clip = &snapshot.0;
    if clip.generation != edit.generation {
        return Err(SessionError::InvalidEdit(
            "device clipboard belongs to another project",
        ));
    }
    match destination {
        DeviceClipboardDestination::Track { track, index } => paste_track(edit, track, index, clip),
        DeviceClipboardDestination::Rack {
            rack,
            outer_chain,
            chain,
            index,
        } => {
            if !snapshot.can_paste_in_rack() {
                return Err(SessionError::InvalidEdit(
                    "device binary state cannot be stored in a rack",
                ));
            }
            let pos = position(edit, rack)?;
            let mut root = rack_edit::read_at(&edit.document, get(edit, pos), pos)?;
            let (state, host) = match outer_chain {
                Some(outer) => (nested_drum(&mut root, outer)?, DRUM_BASE - outer as i32),
                None => (&mut root, rack_edit::host(pos)?),
            };
            let midi = clip.kind == DeviceKind::Midi;
            let count = state.insert_child(chain, midi, index, clip.child.clone())?;
            let map: Vec<_> = (0..count)
                .map(|old| Some(old + usize::from(old >= index)))
                .collect();
            links::remap_children(
                &mut edit.manifest,
                LinkOwner::Track(pos.track),
                host,
                chain,
                midi,
                &map,
            )?;
            rack_edit::stage(edit, pos, &root)
        }
    }
}

fn paste_track(
    edit: &mut Candidate<'_>,
    track: TrackId,
    index: usize,
    clip: &Snapshot,
) -> Result<(), SessionError> {
    let track = edit.track_index(track)?;
    let count = edit.ids.0[track].devices(clip.kind).len();
    if index > count
        || (clip.kind == DeviceKind::Midi && edit.manifest["tracks"][track]["type"] != 1)
    {
        return Err(SessionError::InvalidEdit(
            "incompatible device clipboard destination",
        ));
    }
    let child = &clip.child;
    let key = if clip.kind == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    let mut row = json!({(key): child.kind, "params": child.params, "bypassed": child.bypassed});
    if let Some(key) = &clip.key {
        let source = key
            .source
            .and_then(|id| edit.track_index(id).ok())
            .filter(|&source| source != track);
        if let Some(source) = source {
            row["sidechainSource"] = json!(source);
            if let Some(part) = key.part {
                validate_sidechain_part(edit, Some(source), part)?;
                row["sidechainPart"] = json!(part);
            }
        }
        row["sidechainTapPre"] = json!(key.tap_pre);
        if let Some(gain) = key.gain {
            row["sidechainGain"] = json!(gain);
        }
    }
    if clip.kind == DeviceKind::Midi {
        row["params"] = json!(ndms_midi_effects::parameter_values(&row)?);
    }
    for (field, bytes) in [
        ("state", child.payload.bytes().ok_or_else(unsupported)?),
        ("preview", child.preview.as_slice()),
    ] {
        if !bytes.is_empty() {
            row[field] = json!(edit.stage_tracked_state(bytes)?);
        }
    }
    if index < count {
        let map: Vec<_> = (0..count)
            .map(|old| Some(old + usize::from(old >= index)))
            .collect();
        remap(edit, track, clip.kind, &map)?;
    }
    let source = row["sidechainSource"]
        .as_u64()
        .map(|source| source as usize);
    list(&mut edit.manifest["tracks"][track], field(clip.kind))?.insert(index, row);
    edit.ids.0[track]
        .device_chain_mut(clip.kind)
        .insert(index, DeviceId::new());
    if source.is_some() {
        validate_sidechain_capacity(edit, source)?;
        edit.validate_audio_routes = true;
    }
    Ok(())
}
