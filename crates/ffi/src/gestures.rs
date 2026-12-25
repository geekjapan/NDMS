// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::{NotaEngine, access, state::MASTER_TRACK_ID};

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
}

impl NotaMixTarget {
    fn key(&self) -> Option<Key> {
        match (self.kind, self.track_id) {
            (0 | 2, MASTER_TRACK_ID) | (2, _) => Some(Key::MasterVolume),
            (1, MASTER_TRACK_ID) => Some(Key::MasterPan),
            (0, id) => Some(Key::TrackVolume(id)),
            (1, id) => Some(Key::TrackPan(id)),
            _ => None,
        }
    }
}

impl Key {
    fn field(
        self,
        index_of: impl Fn(i32) -> Option<usize>,
    ) -> Option<(Option<usize>, &'static str, &'static str, f64)> {
        match self {
            Self::TrackVolume(id) => Some((Some(index_of(id)?), "tracks", "volume", 1.0)),
            Self::TrackPan(id) => Some((Some(index_of(id)?), "tracks", "pan", 0.0)),
            Self::MasterVolume => Some((None, "transport", "masterVolume", 1.0)),
            Self::MasterPan => Some((None, "master", "pan", 0.0)),
        }
    }

    pub(crate) fn read(
        self,
        manifest: &Value,
        index_of: impl Fn(i32) -> Option<usize>,
    ) -> Option<f64> {
        let (index, section, field, default) = self.field(index_of)?;
        let section = &manifest[section];
        let value = index.map_or(section, |index| &section[index]);
        Some(value[field].as_f64().unwrap_or(default))
    }

    pub(crate) fn write(
        self,
        manifest: &mut Value,
        index_of: impl Fn(i32) -> Option<usize>,
        value: f64,
    ) {
        if let Some((index, section, field, _)) = self.field(index_of) {
            if let Some(index) = index {
                manifest[section][index][field] = json!(value);
            } else {
                manifest[section][field] = json!(value);
            }
        }
    }
}

pub(crate) type Values = BTreeMap<Key, f64>;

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
        engine
            .begin_mix(targets.iter().filter_map(NotaMixTarget::key))
            .unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_mix_gesture_end(handle: *mut NotaEngine, gesture: i32) {
    access(handle, (), (), |engine| engine.end_mix(gesture));
}
