// SPDX-License-Identifier: AGPL-3.0-only
// Based on AutoShiftDeviceBody.FindScaleDevice and FollowTick at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_engine::{ScaleSource, auto_shift_scale_source};
use ndms_racks::links::{CvTarget, LinkOwner};
use serde_json::{Value, json};

use crate::{
    DeviceId, ProjectSession,
    edit::Candidate,
    identity::{Identities, items},
};

fn source(manifest: &Value, track: Option<usize>, effect: &Value) -> Option<ScaleSource> {
    let midi = effect["sidechainSource"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok());
    auto_shift_scale_source(manifest, track, midi)
}

fn locate<'a>(
    manifest: &'a Value,
    ids: &Identities,
    device: DeviceId,
) -> Option<(Option<usize>, &'a Value)> {
    let (track, row) = if let Some(pos) = ids.device_position(device) {
        (Some(pos.track), super::node(manifest, pos))
    } else {
        let slot = ids.master_audio_device_index(device)?;
        (None, &manifest["master"]["devices"][slot])
    };
    (row["builtinKind"] == 10).then_some((track, row))
}

fn followed(
    manifest: &Value,
    track: Option<usize>,
    effect: &Value,
) -> Option<ndms_effects::AutoShiftScale> {
    if (effect["params"][9].as_f64()? as f32) < 0.5 {
        return None;
    }
    source(manifest, track, effect)?.scale
}

impl ProjectSession {
    pub fn auto_shift_scale_source(&self, device: DeviceId) -> Option<ScaleSource> {
        let manifest = self.document().manifest();
        let (track, effect) = locate(manifest, &self.current.ids, device)?;
        source(manifest, track, effect)
    }
}

// Apply the copy in the originating edit. Never rewrite a loaded project just
// because the card was drawn or an unrelated edit occurred.
pub(crate) fn sync(edit: &mut Candidate<'_>) {
    let old = edit.document.manifest();
    let mut changes = Vec::new();
    for (track, bus) in items(&edit.manifest["tracks"])
        .iter()
        .enumerate()
        .map(|(i, bus)| (Some(i), bus))
        .chain([(None, &edit.manifest["master"])])
    {
        for (slot, effect) in items(&bus["devices"]).iter().enumerate() {
            if effect["builtinKind"] != 10
                || !effect["pluginId"].is_null()
                || !effect["state"].is_null()
            {
                continue;
            }
            let id = match track {
                Some(t) => edit
                    .ids
                    .0
                    .get(t)
                    .and_then(|track| track.audio_devices.get(slot))
                    .copied(),
                None => edit.ids.master_audio_device_id(slot),
            };
            let (old_track, before) = id
                .and_then(|id| locate(old, edit.original_ids, id))
                .unwrap_or((None, &Value::Null));
            let current = followed(&edit.manifest, track, effect);
            let prior = followed(old, old_track, before);
            if current.is_none() && prior.is_none() {
                continue;
            }
            let pitches_unchanged = [0, 1]
                .into_iter()
                .chain(17..30)
                .all(|i| before["params"][i] == effect["params"][i]);
            if current == prior && pitches_unchanged {
                continue;
            }
            // Removing or emptying the last Scale (or switching Follow off)
            // keeps its last pitches unless this edit supplied new ones.
            let Some(scale) = current.or(prior.filter(|_| pitches_unchanged)) else {
                continue;
            };
            let owner = track.map_or(LinkOwner::Master, LinkOwner::Track);
            if effect["params"].is_array() {
                scale.copy_to(|index, value| {
                    if effect["params"][index].as_f64().map(|v| v as f32) != Some(value) {
                        changes.push((owner, slot, index, value));
                    }
                });
            }
        }
    }
    for (owner, slot, index, value) in changes {
        let row = &mut super::bus_mut(&mut edit.manifest, owner)["devices"][slot];
        let params = row["params"].as_array_mut().unwrap();
        let defaults = ndms_effects::builtin_parameters(10).unwrap();
        while params.len() <= index {
            params.push(json!(defaults[params.len()].default));
        }
        params[index] = json!(value);
        CvTarget::Audio(slot).set_base(&mut edit.manifest, owner, index, value);
    }
}
