// SPDX-License-Identifier: AGPL-3.0-only
// Transfer contracts adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use ndms_session::{Command, DeviceId, DeviceKind, TrackId};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    ScriptError,
    arrangement::Arrangement,
    project_view::{Device, ProjectView, Track},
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
        let links_dropped = project.links.transfer_effect(device, copy)?;
        let insert = at_index
            .and_then(|index| usize::try_from(index).ok())
            .filter(|&index| index <= target.len())
            .unwrap_or(target.len());
        project
            .automation
            .transfer(chain, (track_id, index), (target_track_id, insert), copy)?;
        let moved = if copy {
            Device {
                id: None,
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
    // Before the source track goes, because its links to the moved rack go with it.
    let links_dropped = project.links.transfer_instrument(source, target, copy)?;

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
    if copy
        && let Some(chains) = project.rack_chains.get_mut(&target)
        && let Some(macros) = &mut chains.macros
    {
        macros.forget_plugins();
    }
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
            "linksDropped": links_dropped, "sourceTrackRemoved": !copy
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
        .stage_device_move(&mut project, &mut arrangement)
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
        links: crate::links::Links::capture(session, ids),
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
    let routes = |session: &ndms_session::ProjectSession| {
        let links = session.modulation_links();
        links.filter(|link| link.cc).count()
    };
    assert_eq!(routes(&session), 1);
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
        .stage_device_move(&mut staging, &mut arrangement)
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
    assert_eq!(routes(&session), 0);
    assert_eq!(tracks[0]["devices"][0]["params"][24], 0.0);
    assert_eq!(tracks[1]["midiEffects"][0]["ccDestDevice"], -1);
}

// EngineDeviceTransfer.cpp 181 to 191 clears the target of a moved Arp whatever its mode is.
#[cfg(all(test, feature = "worker"))]
#[test]
fn arp_transfer_script_cuts_a_route_in_every_staged_mode() {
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
        let output = outcome.unwrap();
        assert_eq!(
            output.result["linksDropped"], true,
            "{original} {mode_edit}"
        );
    }
}

/// A script reads its receipt before the session makes the edit, so the two must agree.
#[cfg(test)]
#[test]
fn f0463_staged_receipts_match_the_links_the_session_cuts() {
    use DeviceKind::{Audio, Instrument, Midi};
    let cv = |fields: Value| {
        let mut link = json!({"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0,"param":0});
        for (name, value) in fields.as_object().unwrap() {
            link[name] = value.clone();
        }
        json!([link])
    };
    let effects = || json!([{"builtinKind":4},{"builtinKind":3}]);
    let arp = |slot: i64| json!([{"kind":0,"ccDestDevice":slot,"ccDestParam":0}]);
    let plain = || json!({"type":1,"instrument":{"kind":6},"devices":effects()});
    let with = |fields: Value| {
        let mut track = plain();
        for (name, value) in fields.as_object().unwrap() {
            track[name] = value.clone();
        }
        track
    };
    let rack =
        || json!({"kind":3,"chains":[{"instrument":{"kind":6},"effects":[{"builtinKind":4}]}]});
    let in_rack = json!({"device":-1,"targetChain":0,"targetSlot":0});
    // What moves, the tracks, and whether a move and a copy cut a CV or CC link.
    let cases = [
        (Audio, [plain(), plain(), plain()], [false, false]),
        (
            Audio,
            [with(json!({"cvLinks":cv(json!({}))})), plain(), plain()],
            [true, false],
        ),
        (
            Audio,
            [
                with(json!({"cvLinks":cv(json!({"device":1}))})),
                plain(),
                plain(),
            ],
            [false, false],
        ),
        (
            Audio,
            [
                with(json!({"cvLinks":cv(json!({"sourceKind":1,"sourceDevice":0,"device":1}))})),
                plain(),
                plain(),
            ],
            [true, false],
        ),
        (
            Audio,
            [
                plain(),
                plain(),
                with(json!({"cvLinks":cv(json!({"targetTrack":0}))})),
            ],
            [true, false],
        ),
        (
            Audio,
            [
                plain(),
                with(json!({"cvLinks":cv(json!({}))})),
                with(json!({"cvLinks":cv(json!({"targetTrack":1}))})),
            ],
            [false, false],
        ),
        (
            Audio,
            [with(json!({"midiEffects":arp(0)})), plain(), plain()],
            [true, false],
        ),
        (
            Audio,
            [with(json!({"midiEffects":arp(1)})), plain(), plain()],
            [false, false],
        ),
        (
            Midi,
            [with(json!({"midiEffects":arp(1)})), plain(), plain()],
            [true, true],
        ),
        // The target slot is empty, but the assignment still goes.
        (
            Midi,
            [with(json!({"midiEffects":arp(9)})), plain(), plain()],
            [true, true],
        ),
        (
            Midi,
            [with(json!({"midiEffects":arp(-1)})), plain(), plain()],
            [false, false],
        ),
        (
            Midi,
            [
                with(json!({
                    "midiEffects":arp(-1),"cvLinks":cv(json!({"targetKind":2}))
                })),
                plain(),
                plain(),
            ],
            [true, false],
        ),
        (Instrument, [plain(), plain(), plain()], [false, false]),
        // The rack that is replaced takes the links to its children along.
        (
            Instrument,
            [
                plain(),
                with(json!({"instrument":rack(),"cvLinks":cv(in_rack.clone())})),
                plain(),
            ],
            [true, true],
        ),
        // These go with the source track, which has its own flag.
        (
            Instrument,
            [
                with(json!({"instrument":rack(),"cvLinks":cv(in_rack.clone())})),
                plain(),
                plain(),
            ],
            [false, false],
        ),
        (
            Instrument,
            [
                with(json!({"cvLinks":cv(json!({"targetKind":1,"device":-1}))})),
                plain(),
                plain(),
            ],
            [false, false],
        ),
    ];
    for (case, (chain, tracks, expected)) in cases.into_iter().enumerate() {
        for (copy, expected) in [false, true].into_iter().zip(expected) {
            let document = ndms_project::ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
                .unwrap();
            let mut session = ndms_session::ProjectSession::new(document);
            let ids = [1, 2, 3].map(|id| (id, session.track_id(id as usize - 1).unwrap()));
            let project = transfer_project_snapshot(&session, &ids);
            let mut project: ProjectView =
                serde_json::from_slice(&serde_json::to_vec(&project).unwrap()).unwrap();
            let (transfer, receipt) = Edit::MoveDeviceToTrack {
                track_id: 1,
                chain,
                index: 0,
                target_track_id: 2,
                at_index: Some(0),
                copy,
            }
            .stage_device_move(&mut project, &mut Arrangement::default())
            .unwrap()
            .unwrap();
            session
                .apply(session.stamp(), &[transfer.command(&ids).unwrap()])
                .unwrap();
            let done = session.last_device_transfer().unwrap();
            let links = [done.device, done.replaced]
                .iter()
                .any(|cut| cut.cv + cut.cc > 0);
            assert_eq!(links, expected, "session: case {case}, copy {copy}");
            assert_eq!(
                receipt["linksDropped"], expected,
                "script: case {case}, copy {copy}"
            );
            assert_eq!(receipt["sourceTrackRemoved"], done.source_track_removed);
        }
    }
}
