// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_project::ProjectDocument;
use serde_json::json;

use crate::{
    NotaEngine, NotaResult, access,
    devices::{self, Node},
    instruments::rhythm::{MacroSnapshot, Receiver},
    plugin_host::device,
    state::{Engine, MASTER_TRACK_ID},
    tracks::identity::RoutingIdentities,
};

#[repr(C)]
pub struct NotaMixTarget {
    kind: i32,
    track_id: i32,
    device_index: i32,
    param_index: i32,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaMixTarget>() == 16 && align_of::<NotaMixTarget>() == 4);
    assert!(offset_of!(NotaMixTarget, kind) == 0);
    assert!(offset_of!(NotaMixTarget, track_id) == 4);
    assert!(offset_of!(NotaMixTarget, device_index) == 8);
    assert!(offset_of!(NotaMixTarget, param_index) == 12);
};

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(crate) enum Key {
    TrackVolume(i32),
    TrackPan(i32),
    MasterVolume,
    MasterPan,
    Parameter(ParameterKey),
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
enum ParameterKind {
    Instrument = 0,
    Audio = 1,
    Midi = 2,
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq)]
pub(crate) struct ParameterKey {
    track: i32,
    kind: ParameterKind,
    identity: u64,
    param: i32,
}

impl ParameterKey {
    fn resolve(
        self,
        document: &ProjectDocument,
        ids: &RoutingIdentities,
        index_of: impl Fn(i32) -> Option<usize>,
    ) -> Option<(Node, i32)> {
        let node = if self.track == MASTER_TRACK_ID {
            Node::Master
        } else {
            Node::Track(index_of(self.track)?)
        };
        let row = node.read(document.manifest());
        let matches =
            |slot| ids.query(self.track, -1, -1, self.kind as i32, slot) == Some(self.identity);
        let index = match self.kind {
            ParameterKind::Instrument if matches(-1) => -1,
            ParameterKind::Instrument => return None,
            ParameterKind::Audio | ParameterKind::Midi => {
                let list = if self.kind == ParameterKind::Audio {
                    "devices"
                } else {
                    "midiEffects"
                };
                (0..i32::try_from(row[list].as_array()?.len()).ok()?).find(|slot| matches(*slot))?
            }
        };
        Some((node, index))
    }

    fn read(self, document: &ProjectDocument, node: Node, slot: i32) -> Option<f32> {
        let row = node.read(document.manifest());
        match self.kind {
            ParameterKind::Audio => devices::audio_parameter_from(row, slot, self.param),
            ParameterKind::Midi => {
                devices::midi::parameter_from(&row["midiEffects"][slot as usize], self.param)
            }
            ParameterKind::Instrument => {
                let Node::Track(index) = node else {
                    return None;
                };
                device::instrument_parameter(document, index, self.track, self.param as usize)
            }
        }
    }

    fn write(
        self,
        document: &ProjectDocument,
        node: Node,
        slot: i32,
        value: f32,
    ) -> Result<ProjectDocument, NotaResult> {
        if self.kind == ParameterKind::Instrument {
            let Node::Track(index) = node else {
                return Err(NotaResult::InvalidArg);
            };
            return device::put_instrument_parameter(
                document,
                index,
                self.track,
                self.param as usize,
                value,
            );
        }
        let mut manifest = document.manifest().clone();
        let row = node.get_mut(&mut manifest);
        match self.kind {
            ParameterKind::Audio => devices::put_audio_parameter(row, slot, self.param, value)?,
            ParameterKind::Midi => devices::midi::put_parameter(
                &mut row["midiEffects"][slot as usize],
                self.param,
                value,
            )?,
            ParameterKind::Instrument => unreachable!(),
        }
        document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)
    }
}

impl NotaMixTarget {
    fn key(&self, engine: &Engine) -> Option<Key> {
        match (self.kind, self.track_id) {
            (0 | 2, MASTER_TRACK_ID) | (2, _) => Some(Key::MasterVolume),
            (1, MASTER_TRACK_ID) => Some(Key::MasterPan),
            (0, id) => Some(Key::TrackVolume(id)),
            (1, id) => Some(Key::TrackPan(id)),
            (3..=5, id) => {
                Key::parameter(engine, self.kind, id, self.device_index, self.param_index)
            }
            _ => None,
        }
    }
}

impl Key {
    pub(crate) fn parameter(
        engine: &Engine,
        kind: i32,
        track: i32,
        slot: i32,
        param: i32,
    ) -> Option<Self> {
        let kind = match (kind, slot) {
            (3, 0..) => ParameterKind::Audio,
            (4, 0..) => ParameterKind::Midi,
            (5, -1) => ParameterKind::Instrument,
            _ => return None,
        };
        let identity = engine
            .routing_identities
            .query(track, -1, -1, kind as i32, slot)?;
        Some(Self::Parameter(ParameterKey {
            track,
            kind,
            identity,
            param,
        }))
    }

    fn field(
        self,
        index_of: impl Fn(i32) -> Option<usize>,
    ) -> Option<(Option<usize>, &'static str, &'static str, f64)> {
        match self {
            Self::TrackVolume(id) => Some((Some(index_of(id)?), "tracks", "volume", 1.0)),
            Self::TrackPan(id) => Some((Some(index_of(id)?), "tracks", "pan", 0.0)),
            Self::MasterVolume => Some((None, "transport", "masterVolume", 1.0)),
            Self::MasterPan => Some((None, "master", "pan", 0.0)),
            Self::Parameter(_) => None,
        }
    }

    pub(crate) fn read(
        self,
        document: &ProjectDocument,
        identities: &RoutingIdentities,
        index_of: impl Fn(i32) -> Option<usize>,
    ) -> Option<SavedValue> {
        if let Self::Parameter(key) = self {
            let (node, slot) = key.resolve(document, identities, index_of)?;
            if key.kind == ParameterKind::Instrument
                && let Node::Track(index) = node
                && let Some(snapshot) =
                    MacroSnapshot::read(document, index, key.track, key.param as usize)
            {
                return Some(SavedValue::RhythmMacro(snapshot));
            }
            return Some(SavedValue::Scalar(f64::from(
                key.read(document, node, slot)?,
            )));
        }
        let manifest = document.manifest();
        let (index, section, field, default) = self.field(index_of)?;
        let section = &manifest[section];
        let value = index.map_or(section, |index| &section[index]);
        Some(SavedValue::Scalar(value[field].as_f64().unwrap_or(default)))
    }

    pub(crate) fn write(
        self,
        document: &ProjectDocument,
        identities: &RoutingIdentities,
        index_of: impl Fn(i32) -> Option<usize>,
        value: SavedValue,
    ) -> Result<ProjectDocument, NotaResult> {
        if let Self::Parameter(key) = self {
            let Some((node, slot)) = key.resolve(document, identities, index_of) else {
                return Ok(document.clone());
            };
            return match (node, value) {
                (_, SavedValue::Scalar(value)) => key.write(document, node, slot, value as f32),
                (Node::Track(index), SavedValue::RhythmMacro(snapshot)) => {
                    snapshot.restore(document, index, key.track, key.param as usize)
                }
                _ => Err(NotaResult::InvalidArg),
            };
        }
        let SavedValue::Scalar(value) = value else {
            return Err(NotaResult::InvalidArg);
        };
        let Some((index, section, field, _)) = self.field(index_of) else {
            return Ok(document.clone());
        };
        let mut manifest = document.manifest().clone();
        if let Some(index) = index {
            manifest[section][index][field] = json!(value);
        } else {
            manifest[section][field] = json!(value);
        }
        document
            .with_manifest(manifest)
            .map_err(|_| NotaResult::InvalidArg)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum SavedValue {
    Scalar(f64),
    RhythmMacro(MacroSnapshot),
}

pub(crate) type Values = BTreeMap<Key, SavedValue>;

// An undo group may move the same receiver through different knobs. Keep
// the value from before the first gesture, regardless of macro index order.
pub(crate) fn retain_new_rhythm_receivers(first: &Values, later: &mut Values) {
    for (key, value) in later {
        let (Key::Parameter(key), SavedValue::RhythmMacro(snapshot)) = (key, value) else {
            continue;
        };
        for (earlier, saved) in first {
            let Key::Parameter(earlier) = earlier else {
                continue;
            };
            if earlier.kind != key.kind
                || earlier.track != key.track
                || earlier.identity != key.identity
            {
                continue;
            }
            match saved {
                SavedValue::Scalar(_) => {
                    snapshot
                        .receivers
                        .remove(&Receiver::Parameter(earlier.param as usize));
                }
                SavedValue::RhythmMacro(previous) => {
                    snapshot
                        .receivers
                        .retain(|target, _| !previous.receivers.contains_key(target));
                }
            }
        }
    }
}

/// # Safety
/// Non-null `targets` must point to `count` initialized records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_mix_gesture_begin(
    handle: *mut NotaEngine,
    targets: *const NotaMixTarget,
    count: i32,
) -> i32 {
    if targets.is_null() || !targets.is_aligned() || !(1..=64).contains(&count) {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let targets = unsafe { std::slice::from_raw_parts(targets, count as usize) };
        let keys = targets
            .iter()
            .filter_map(|target| target.key(engine))
            .collect::<Vec<_>>();
        engine.begin_mix(keys.into_iter()).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_mix_gesture_end(handle: *mut NotaEngine, gesture: i32) {
    access(handle, (), (), |engine| engine.end_mix(gesture));
}
