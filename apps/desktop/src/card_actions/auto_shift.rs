// SPDX-License-Identifier: AGPL-3.0-only
// Syncs Auto Shift's Auto-detected key and scale back to song parameters
// (Nota AutoShift.cpp:754).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Context;
use ndms_engine::{NodeId, RackAddress};
use ndms_racks::RackKind;
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit, TrackId};
use serde_json::Value;

use crate::Desktop;

const KEY: usize = 0;
const SCALE: usize = 1;
const SOURCE: usize = 8;
const FOLLOW: usize = 9;
const CUSTOM: usize = 17;

fn steps(value: f64, subdivisions: usize) -> usize {
    (value * subdivisions as f64)
        .round()
        .clamp(0.0, subdivisions as f64) as usize
}

fn auto_key_diff(
    params: &[f64],
    observer: &ndms_engine::EffectObserver,
    following_scale: bool,
) -> Option<(Option<f64>, Option<f64>)> {
    let source = params.get(SOURCE).copied().unwrap_or(0.5);
    let custom = params.get(CUSTOM).copied().unwrap_or(0.0);
    if source >= 0.25 || custom >= 0.5 || following_scale {
        return None;
    }
    let stored_scale = steps(params.get(SCALE).copied().unwrap_or(0.25), 4);
    if stored_scale == 0 {
        return None;
    }
    let mut scope = [0.0_f32; 32];
    let count = observer.read_desktop_scope(&mut scope);
    let (live_key, live_scale) = ndms_effects::auto_shift_live_key(&scope[..count])?;
    let stored_key = steps(params.get(KEY).copied().unwrap_or(0.0), 11);
    let next_key = (live_key != stored_key).then_some(live_key as f64 / 11.0);
    let next_scale = (matches!(stored_scale, 1 | 2)
        && matches!(live_scale, 1 | 2)
        && live_scale != stored_scale)
        .then_some(live_scale as f64 * 0.25);
    (next_key.is_some() || next_scale.is_some()).then_some((next_key, next_scale))
}

fn json_params(row: &Value) -> Vec<f64> {
    row["params"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|v| v.as_f64().unwrap_or_default())
                .collect()
        })
        .unwrap_or_default()
}

fn collect_top_level(
    session: &ProjectSession,
    meters: &crate::playback::DeviceMeters,
    track: TrackId,
    bus: &Value,
    commands: &mut Vec<Command>,
) {
    let Some(devices) = bus["devices"].as_array() else {
        return;
    };
    for (slot, row) in devices.iter().enumerate() {
        if row["builtinKind"] != 10 || !row["pluginId"].is_null() || row["bypassed"] == true {
            continue;
        }
        let Some(device) = session.device_id(track, DeviceKind::Audio, slot) else {
            continue;
        };
        let Some((_, observer)) = meters.effect(session, track, slot) else {
            continue;
        };
        let params = json_params(row);
        let follow = params.get(FOLLOW).copied().unwrap_or(0.0) >= 0.5
            && session
                .auto_shift_scale_source(device)
                .and_then(|s| s.scale)
                .is_some();
        if let Some((next_key, next_scale)) = auto_key_diff(&params, observer, follow) {
            if let Some(value) = next_key {
                commands.push(Command::SetDeviceParameter {
                    device,
                    index: KEY,
                    value,
                });
            }
            if let Some(value) = next_scale {
                commands.push(Command::SetDeviceParameter {
                    device,
                    index: SCALE,
                    value,
                });
            }
        }
    }
}

fn collect_racks(
    session: &ProjectSession,
    meters: &crate::playback::DeviceMeters,
    commands: &mut Vec<Command>,
) {
    let doc = session.document();
    let manifest = doc.manifest();
    for (node, track_id, track_index, bus) in manifest["tracks"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(i, row)| Some((NodeId::Track(i), session.track_id(i)?, Some(i), row)))
        .chain([(NodeId::Master, TrackId::MASTER, None, &manifest["master"])])
    {
        let scale_source = ndms_engine::auto_shift_scale_source(manifest, track_index, None)
            .and_then(|s| s.scale)
            .is_some();
        // Audio racks in the strip
        for (slot, row) in bus["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            if row["builtinKind"] != 5 || !row["pluginId"].is_null() || row["bypassed"] == true {
                continue;
            }
            let Some(rack_id) = session.device_id(track_id, DeviceKind::Audio, slot) else {
                continue;
            };
            let Some(readback) = meters.rack(session, track_id, RackAddress::Audio(slot)) else {
                continue;
            };
            let Ok(state) = ndms_racks::read_state(doc, RackKind::Audio, row["state"].as_str())
            else {
                continue;
            };
            collect_rack_chains(&state, readback, scale_source, |chain, child_slot, index, value| {
                commands.push(Command::SetRackDeviceParameter {
                    rack: rack_id,
                    chain,
                    kind: DeviceKind::Audio,
                    slot: child_slot,
                    index,
                    value,
                });
            });
        }
        // Instrument / Drum racks on track
        if let NodeId::Track(_) = node {
            let inst = &bus["instrument"];
            let kind = match inst["kind"].as_i64() {
                Some(3) => Some(RackKind::Instrument),
                Some(4) => Some(RackKind::Drum),
                _ => None,
            };
            if let Some(kind) = kind
                && inst["bypassed"] != true
                && let Some(rack_id) = session.device_id(track_id, DeviceKind::Instrument, 0)
                && let Ok(state) = ndms_racks::read_state(doc, kind, inst["state"].as_str())
            {
                if let Some(readback) = meters.rack(session, track_id, RackAddress::Instrument) {
                    collect_rack_chains(
                        &state,
                        readback,
                        scale_source,
                        |chain, child_slot, index, value| {
                            commands.push(Command::SetRackDeviceParameter {
                                rack: rack_id,
                                chain,
                                kind: DeviceKind::Audio,
                                slot: child_slot,
                                index,
                                value,
                            });
                        },
                    );
                }
                if kind == RackKind::Instrument {
                    for (outer_chain, chain) in state.chains.iter().enumerate() {
                        if chain.instrument.kind != 4
                            || !chain.instrument.plugin_id.is_empty()
                            || chain.instrument.bypassed
                        {
                            continue;
                        }
                        let Some(readback) =
                            meters.rack(session, track_id, RackAddress::Drum(outer_chain))
                        else {
                            continue;
                        };
                        let Some(bytes) = chain
                            .instrument
                            .payload
                            .bytes()
                            .filter(|b| !b.is_empty())
                        else {
                            continue;
                        };
                        let Ok(nested) = ndms_racks::RackState::decode(RackKind::Drum, bytes)
                        else {
                            continue;
                        };
                        collect_rack_chains(
                            &nested,
                            readback,
                            scale_source,
                            |pad, child_slot, index, value| {
                                commands.push(Command::EditNestedDrumRack {
                                    rack: rack_id,
                                    outer_chain,
                                    edit: RackEdit::SetDeviceParameter {
                                        chain: pad,
                                        kind: DeviceKind::Audio,
                                        slot: child_slot,
                                        index,
                                        value,
                                    },
                                });
                            },
                        );
                    }
                }
            }
        }
    }
}

fn collect_rack_chains(
    state: &ndms_racks::RackState,
    readback: &ndms_racks::RackReadback,
    scale_available: bool,
    mut emit: impl FnMut(usize, usize, usize, f64),
) {
    for (chain_index, chain) in state.chains.iter().enumerate() {
        for (slot, child) in chain.effects.iter().enumerate() {
            if child.kind != 10 || !child.plugin_id.is_empty() || child.bypassed {
                continue;
            }
            let Some(observer) = readback.effect(chain_index, slot) else {
                continue;
            };
            let params: Vec<f64> = child.params.iter().map(|&v| f64::from(v)).collect();
            let follow = params.get(FOLLOW).copied().unwrap_or(0.0) >= 0.5 && scale_available;
            if let Some((next_key, next_scale)) = auto_key_diff(&params, observer, follow) {
                if let Some(value) = next_key {
                    emit(chain_index, slot, KEY, value);
                }
                if let Some(value) = next_scale {
                    emit(chain_index, slot, SCALE, value);
                }
            }
        }
    }
}

impl Desktop {
    pub(crate) fn tick_auto_shift(&mut self, ctx: &Context) {
        if self.recording.busy()
            || self.pending_project_save.is_some()
            || self.modal.is_some()
            || self.strata_busy()
        {
            return;
        }
        let Some(workspace) = self.workspace.as_mut() else {
            return;
        };
        let Some(meters) = self.playback.device_meters(&workspace.session) else {
            return;
        };
        let mut commands = Vec::new();
        {
            let manifest = workspace.session.document().manifest();
            for (index, track) in manifest["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if let Some(track_id) = workspace.session.track_id(index) {
                    collect_top_level(&workspace.session, &meters, track_id, track, &mut commands);
                }
            }
            collect_top_level(
                &workspace.session,
                &meters,
                TrackId::MASTER,
                &manifest["master"],
                &mut commands,
            );
            collect_racks(&workspace.session, &meters, &mut commands);
        }
        if commands.is_empty() {
            return;
        }
        let stamp = workspace.session.stamp();
        if workspace.session.apply(stamp, &commands).is_ok() {
            self.revision_changed_for_graph(ctx, crate::GraphChange::PreserveRender);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_effects::{Effect, ProcessContext};
    use ndms_project::ProjectDocument;
    use serde_json::json;

    #[test]
    fn auto_key_diff_extracts_detected_key_and_scale_only_in_auto_mode() {
        let mut effect = Effect::prepare(
            &json!({
                "builtinKind": 10,
                "params": [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0]
            }),
            48_000,
            1024,
        )
        .unwrap();
        let observer = effect.enable_observation().unwrap();
        let notes = [
            440.0_f64,
            493.883_30,
            554.365_26,
            587.329_54,
            659.255_11,
            739.988_85,
            830.609_40,
        ];
        for block in 0..220 {
            let start_frame = block * 1024;
            let hz = notes[(block as usize / 4) % notes.len()];
            let mut frames: [[f32; 2]; 1024] = std::array::from_fn(|i| {
                let phase =
                    (start_frame + i as u64) as f64 * std::f64::consts::TAU * hz / 48_000.;
                [0.35 * phase.sin() as f32; 2]
            });
            effect.process(
                &mut frames,
                ProcessContext {
                    start_frame,
                    beat: 0.,
                    bpm: 120.,
                    playing: true,
                    beats_per_bar: 4.,
                    sidechain: None,
                },
            );
        }

        // Auto mode (source = 0.0), C Major stored -> detects A Major (key 9, scale 1 unchanged).
        let auto_params = [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0];
        let (key, scale) = auto_key_diff(&auto_params, &observer, false).unwrap();
        assert!((key.unwrap() - 9.0 / 11.0).abs() < 1e-6);
        assert_eq!(scale, None);

        // If stored scale was C Minor (0.5), both Key and Scale update to A Major (0.25).
        let minor_params = [0.0, 0.5, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0];
        let (key, scale) = auto_key_diff(&minor_params, &observer, false).unwrap();
        assert!((key.unwrap() - 9.0 / 11.0).abs() < 1e-6);
        assert_eq!(scale, Some(0.25));

        // Manual mode (source = 0.5) or Follow Scale active -> no write.
        let manual_params = [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.5];
        assert_eq!(auto_key_diff(&manual_params, &observer, false), None);
        assert_eq!(auto_key_diff(&auto_params, &observer, true), None);

        // Apply to ProjectSession and verify persistence + Source->Manual + Undo/Redo.
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 0,
                    "devices": [{
                        "builtinKind": 10,
                        "params": [0.0, 0.5, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.0]
                    }]
                }]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let device = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap();
        let before = session.document().manifest().clone();
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetDeviceParameter {
                        device,
                        index: KEY,
                        value: key.unwrap(),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: SCALE,
                        value: scale.unwrap(),
                    },
                ],
            )
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: SOURCE,
                    value: 0.5,
                }],
            )
            .unwrap();
        let saved = session.document().manifest()["tracks"][0]["devices"][0]["params"].clone();
        assert!((saved[KEY].as_f64().unwrap() - 9.0 / 11.0).abs() < 1e-6);
        assert_eq!(saved[SCALE].as_f64().unwrap(), 0.25);
        assert_eq!(saved[SOURCE].as_f64().unwrap(), 0.5);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auto_shift.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["devices"][0]["params"],
            saved
        );

        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        session.redo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"],
            saved
        );
    }
}
