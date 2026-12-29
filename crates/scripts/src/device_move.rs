// SPDX-License-Identifier: AGPL-3.0-only
// Transfer contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use ndms_session::{Command, DeviceId, DeviceKind, TrackId};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    ScriptError,
    arrangement::Arrangement,
    project_view::{ArpCcTarget, Device, DeviceChain, ProjectView, Track},
    track_order::{TrackOrder, resolve_track},
    wire::{Edit, MAX_REQUEST},
};

pub(crate) struct DeviceMove {
    device: DeviceId,
    target: u32,
    index: usize,
    copy: bool,
}

impl DeviceMove {
    pub(crate) fn command(self, ids: &[(u32, TrackId)]) -> Result<Command, ScriptError> {
        Ok(Command::MoveDeviceToTrack {
            device: self.device,
            track: resolve_track(ids, self.target)?,
            index: self.index,
            copy: self.copy,
        })
    }
}

impl Edit {
    pub(crate) fn stage_device_move(
        &self,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        check_arp_mode: bool,
    ) -> Result<Option<(DeviceMove, Value)>, &'static str> {
        let Self::MoveDeviceToTrack {
            track_id,
            chain,
            index,
            target_track_id,
            at_index,
            copy,
        } = *self
        else {
            return Ok(None);
        };
        if track_id == 0 || target_track_id == 0 || track_id == target_track_id {
            return Err("device transfer requires two different non-master tracks");
        }
        if chain == DeviceKind::Instrument {
            return stage_instrument_move(project, arrangement, track_id, target_track_id, copy)
                .map(Some);
        }
        let index = usize::try_from(index).map_err(|_| "unknown source device index")?;
        if copy {
            project.check_extra_device()?;
        }
        let pos = |id| project.tracks.iter().position(|track| track.id == id);
        let source = pos(track_id).ok_or("unknown trackId")?;
        let target = pos(target_track_id).ok_or("unknown targetTrackId")?;
        let [source, target] = project
            .tracks
            .get_disjoint_mut([source, target])
            .map_err(|_| "device transfer requires two different tracks")?;
        let mapped_insert = source
            .midi_effects
            .0
            .as_deref()
            .filter(|_| chain == DeviceKind::Midi)
            .and_then(|midi| midi.get(index))
            .and_then(|effect| effect.arp_cc_target);
        let links_dropped = mapped_insert
            .map(|route| arp_link_dropped(route, &source.audio_devices, check_arp_mode))
            .transpose()?
            .unwrap_or(false);
        let source = devices(source, chain)?;
        let target = devices(target, chain)?;
        let selected = source.get(index).ok_or("unknown source device index")?;
        if selected.hosted
            || !chain.supports_builtin_effect(selected.kind)
            || matches!(
                (chain, selected.kind),
                (DeviceKind::Audio, 5 | 28) | (DeviceKind::Midi, 6 | 7)
            )
        {
            return Err("device transfer requires a supported built-in effect");
        }
        let device = selected
            .id
            .ok_or("source device has no identity in the script snapshot")?;
        let insert = at_index
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&index| index <= target.len())
            .unwrap_or(target.len());
        project
            .automation
            .transfer(chain, (track_id, index), (target_track_id, insert), copy)?;
        let mut moved = if copy {
            Device {
                id: None,
                arp_cc_target: None,
                kind: selected.kind,
                hosted: false,
                name: selected.name.clone(),
                bypassed: selected.bypassed,
                parameters: selected.parameters.clone(),
                preset_tag: selected.preset_tag.clone(),
                rack: None,
            }
        } else {
            source.remove(index)
        };
        moved.arp_cc_target = None;
        target.insert(insert, moved);
        let cleared = project.sidechains.transfer(
            &project.tracks,
            chain,
            (track_id, index),
            (target_track_id, insert),
            copy,
        )?;
        Ok(Some((
            DeviceMove {
                device,
                target: target_track_id,
                index: insert,
                copy,
            },
            json!({
                "index": insert, "sidechainCleared": cleared,
                "linksDropped": links_dropped, "sourceTrackRemoved": false
            }),
        )))
    }
}

fn arp_link_dropped(
    route: ArpCcTarget,
    inserts: &DeviceChain,
    check_mode: bool,
) -> Result<bool, &'static str> {
    let target = if let Some(inserts) = &inserts.0 {
        let Some(target) = inserts
            .iter()
            .find(|device| device.id == Some(route.target))
        else {
            return Ok(false);
        };
        Some(target)
    } else {
        None
    };
    // Owner replay validates the combined commands against the session.
    if check_mode {
        let mappable = target
            .and_then(|target| {
                target
                    .parameters
                    .as_ref()
                    .map(|parameters| (target.kind, parameters))
            })
            .map_or(route.initially_mappable, |(kind, parameters)| {
                ndms_session::arp_cc_parameter_mappable(kind as u32, route.parameter, |index| {
                    parameters.get(index).map(|&value| value as f32)
                })
            });
        if !mappable {
            return Err("device transfer would disconnect a CC or modulation route");
        }
    }
    Ok(true)
}

fn devices(track: &mut Track, chain: DeviceKind) -> Result<&mut Vec<Device>, &'static str> {
    let devices = match chain {
        DeviceKind::Audio => &mut track.audio_devices,
        DeviceKind::Midi if track.kind == "instrument" => &mut track.midi_effects,
        _ => return Err("MIDI effects require instrument tracks"),
    };
    devices
        .0
        .as_mut()
        .ok_or("device list exceeds the script snapshot limit")
}

#[inline(never)]
fn stage_instrument_move(
    project: &mut ProjectView,
    arrangement: &mut Arrangement,
    source: u32,
    target: u32,
    copy: bool,
) -> Result<(DeviceMove, Value), &'static str> {
    let position = |id| project.tracks.iter().position(|track| track.id == id);
    let from = position(source).ok_or("unknown trackId")?;
    let to = position(target).ok_or("unknown targetTrackId")?;
    let [from, to] = project
        .tracks
        .get_disjoint_mut([from, to])
        .map_err(|_| "instrument transfer requires two different tracks")?;
    if from.kind != "instrument"
        || to.kind != "instrument"
        || !from.editable_instrument
        || (!to.editable_instrument && to.instrument_kind != -2)
        || from.instrument_kind == 19
        || to.instrument_kind == 19
    {
        return Err("instrument transfer requires supported built-in instruments");
    }
    let selected = from
        .parameter_instrument
        .as_ref()
        .ok_or("source instrument is unavailable")?;
    let device = selected
        .id
        .ok_or("source device has no identity in the script snapshot")?;
    let bypassed = from.instrument_off;
    let groupable = from.groupable_instrument;
    let kind = selected.kind;
    project
        .automation
        .transfer_instrument(source, target, copy, to.instrument_kind, kind)?;
    let cleared = project
        .sidechains
        .transfer_instrument(source, target, kind, bypassed)?;

    let budget = &mut project.instrument_copy_bytes;
    to.parameter_instrument = if copy {
        let mut instrument: Device = copy_snapshot(selected, budget)?;
        instrument.id = None;
        Some(instrument)
    } else {
        from.parameter_instrument.take()
    };
    to.instrument_kind = kind;
    to.instrument_off = bypassed;
    to.editable_instrument = true;
    to.groupable_instrument = groupable;
    to.external_midi = Default::default();

    transfer_snapshot(&mut project.racks, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rack_chains, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rack_layouts, source, target, copy, budget)?;
    transfer_snapshot(
        &mut project.instrument_restorations,
        source,
        target,
        copy,
        budget,
    )?;
    transfer_snapshot(&mut project.sample_infos, source, target, copy, budget)?;
    transfer_snapshot(&mut project.rhythms, source, target, copy, budget)?;
    transfer_snapshot(&mut project.twins, source, target, copy, budget)?;
    transfer_snapshot(&mut project.mosaics, source, target, copy, budget)?;
    project.midi_roles.forget_track(target);
    if !copy {
        TrackOrder::stage(
            project,
            arrangement,
            &Edit::RemoveTrack {
                track_id: i64::from(source),
            },
        )?;
        project.midi_roles.forget_track(source);
    }
    project.sidechains.validate_graph(&project.tracks)?;

    Ok((
        DeviceMove {
            device,
            target,
            index: 0,
            copy,
        },
        json!({
            "index": 0, "sidechainCleared": cleared,
            "linksDropped": false, "sourceTrackRemoved": !copy
        }),
    ))
}

fn transfer_snapshot<T: Serialize + DeserializeOwned>(
    snapshots: &mut BTreeMap<u32, T>,
    source: u32,
    target: u32,
    copy: bool,
    budget: &mut usize,
) -> Result<(), &'static str> {
    let value = if copy {
        snapshots
            .get(&source)
            .map(|value| copy_snapshot(value, budget))
            .transpose()?
    } else {
        snapshots.remove(&source)
    };
    snapshots.remove(&target);
    if let Some(value) = value {
        snapshots.insert(target, value);
    }
    Ok(())
}

fn copy_snapshot<T: Serialize + DeserializeOwned>(
    value: &T,
    used: &mut usize,
) -> Result<T, &'static str> {
    let encoding = serde_json::to_vec(value).map_err(|_| "instrument snapshot is unavailable")?;
    *used += encoding.len();
    if *used > MAX_REQUEST {
        return Err("instrument copies exceed the script snapshot limit");
    }
    serde_json::from_slice(&encoding).map_err(|_| "instrument snapshot is unavailable")
}

#[cfg(test)]
#[test]
fn arp_transfer_receipts_follow_the_staged_device_and_local_cc_target() {
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"devices":[{"builtinKind":4},{"builtinKind":3}],
                 "midiEffects":[{"kind":0,"ccDestDevice":1,"ccDestParam":0,"ccDepth":0.375}]},
                {"type":1,"devices":[{"builtinKind":4}]},
                {"type":1}
            ]
        }))
        .unwrap();
    let mut session = ndms_session::ProjectSession::new(document);
    let ids = [1, 2, 3].map(|id| (id, session.track_id(id as usize - 1).unwrap()));
    let project = transfer_project_snapshot(&session, &ids);
    let mut project: ProjectView =
        serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
    let mut arrangement = Arrangement::default();
    for (from, to, copy, dropped) in [
        (1, 2, true, true),
        (1, 3, false, true),
        (3, 2, false, false),
    ] {
        let (transfer, receipt) = Edit::MoveDeviceToTrack {
            track_id: from,
            chain: DeviceKind::Midi,
            index: 0,
            target_track_id: to,
            at_index: Some(0),
            copy,
        }
        .stage_device_move(&mut project, &mut arrangement, true)
        .unwrap()
        .unwrap();
        assert_eq!(receipt["linksDropped"], dropped);
        session
            .apply(session.stamp(), &[transfer.command(&ids).unwrap()])
            .unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][to as usize - 1]["midiEffects"][0]["ccDestDevice"],
            -1
        );
    }
}

#[cfg(test)]
fn transfer_project_snapshot(
    session: &ndms_session::ProjectSession,
    ids: &[(u32, TrackId)],
) -> ProjectView {
    let nodes = session.document().manifest()["tracks"].as_array().unwrap();
    let track_at = |index: usize| ids.get(index).map(|&(id, _)| id);
    let mut budget = 32;
    let mut parameter_budget = 512;
    let tracks = nodes
        .iter()
        .zip(ids.iter().copied())
        .map(|(node, (id, track_id))| {
            let mut track = Track::new(id, node, track_at);
            track.capture_devices(node, &mut budget, session, track_id, &mut parameter_budget);
            track
        })
        .collect();
    ProjectView {
        tracks,
        automation: crate::automation::AutomationView::capture(
            session,
            nodes
                .iter()
                .zip(ids.iter().copied())
                .map(|(node, (id, track))| (id, Some(track), node)),
        ),
        sidechains: crate::sidechains::Sidechains::capture(session, ids),
        ..Default::default()
    }
}

#[cfg(all(test, feature = "worker"))]
#[test]
fn arp_transfer_script_can_enable_a_control_before_reporting_detachment() {
    let params = [vec![0.0; 24], vec![1.0]].concat();
    let mut session = ndms_session::ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[
                    {"type":1, "devices":[{"builtinKind":19,"params":params}],
                     "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":16}]},
                    {"type":1}
                ]
            }))
            .unwrap(),
    );
    let ids = [1, 2].map(|id| (id, session.track_id(id as usize - 1).unwrap()));
    let arp = session.device_id(ids[0].1, DeviceKind::Midi, 0).unwrap();
    assert_eq!(session.arp_cc_transfer_target(arp), None);
    let mut staging = transfer_project_snapshot(&session, &ids);
    let request = crate::wire::Request {
        mode: crate::wire::RunMode::Run,
        source: r#"tool({can:'change', run() {
            nota.set_device_params({device:{track:1, chain:'audio', index:0},raw:[{index:24,value:0}]});
            return nota.move_device_to_track({trackId:1, targetTrackId:2, chain:'midi', index:0});
        }});"#.into(),
        arguments: json!({}),
        project: transfer_project_snapshot(&session, &ids),
        new_track_ids: None,
        arrangement: Arrangement::default(),
        user_tools: vec![],
    };
    let mut response = Vec::new();
    crate::worker::serve(
        serde_json::to_vec(&request).unwrap().as_slice(),
        &mut response,
    )
    .unwrap();
    let output: crate::wire::Outcome<crate::wire::Failure> =
        serde_json::from_slice(&response).unwrap();
    let output = output.unwrap();
    assert_eq!(output.result["linksDropped"], true);
    let [parameter, transfer]: [Edit; 2] = output.edits.try_into().ok().unwrap();
    let mut arrangement = Arrangement::default();
    let (transfer, _) = transfer
        .stage_device_move(&mut staging, &mut arrangement, false)
        .unwrap()
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[
                parameter.command(&ids).unwrap(),
                transfer.command(&ids).unwrap(),
            ],
        )
        .unwrap();
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["devices"][0]["params"][24], 0.0);
    assert_eq!(tracks[1]["midiEffects"][0]["ccDestDevice"], -1);
}

#[cfg(all(test, feature = "worker"))]
#[test]
fn arp_transfer_script_rejects_an_unavailable_staged_mode() {
    for (original, mode_edit) in [
        (1.0, ""),
        (
            0.0,
            "nota.set_device_params({device:{track:1, chain:'audio', index:0},raw:[{index:24,value:1}]});",
        ),
    ] {
        let params = [vec![0.0; 24], vec![original]].concat();
        let session = ndms_session::ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,
                    "tracks":[
                        {"type":1, "devices":[{"builtinKind":19,"params":params}],
                         "midiEffects":[{"kind":0,"ccDestDevice":0,"ccDestParam":16}]},
                        {"type":1}
                    ]
                }))
                .unwrap(),
        );
        let ids = [1, 2].map(|id| (id, session.track_id(id as usize - 1).unwrap()));
        let request = crate::wire::Request {
            mode: crate::wire::RunMode::Run,
            source: format!(
                "tool({{can:'change', run() {{
                    {mode_edit}
                    return nota.move_device_to_track({{trackId:1,targetTrackId:2,chain:'midi',index:0}});
                }}}});"
            ),
            arguments: json!({}),
            project: transfer_project_snapshot(&session, &ids),
            new_track_ids: None,
            arrangement: Arrangement::default(),
            user_tools: vec![],
        };
        let mut response = Vec::new();
        crate::worker::serve(
            serde_json::to_vec(&request).unwrap().as_slice(),
            &mut response,
        )
        .unwrap();
        let outcome: crate::wire::Outcome<crate::wire::Failure> =
            serde_json::from_slice(&response).unwrap();
        assert!(
            matches!(outcome, Err(crate::wire::Failure::Rejected(message))
            if message.contains("CC or modulation route"))
        );
    }
}
