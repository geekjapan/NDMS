// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession, RackEdit};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, json!({}))?, cancel)
}

#[test]
fn sidechains_follow_staged_track_and_device_order_and_undo_together() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"name":"Compressor channel","devices":[{"builtinKind":2},{"builtinKind":1,"sidechainSource":1,"sidechainPart":4,"sidechainTapPre":true,"sidechainGain":-5.0,"sidechainMix":0.4}]},
        {"type":1,"name":"Beats","instrument":{"kind":12}},
        {"type":1,"name":"Flux","instrument":{"kind":11}},
        {"type":0,"name":"Transient source"}
    ]));
    let before = session.document().manifest().clone();
    let beats = session.track_id(1).unwrap();
    let source = r#"
        tool({can:'destroy',run() {
            const [comp,beats,flux,transient] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
            const initial = nota.get_device_sidechain({...comp,deviceIndex:1});
            const readFlux = () => nota.get_instrument_sidechain(flux);
            if (!initial.accepts || initial.sourceName !== 'Beats · 5 Closed Hat'
                || !initial.tapPre || initial.gainDb !== -5 || initial.mix !== 0.4) throw Error('saved fields');
            nota.move_device({...comp,fromIndex:1,toIndex:0});
            const key = {...comp,deviceIndex:0,sourceTrackId:beats.trackId};
            const readKey = () => nota.get_device_sidechain({...comp,deviceIndex:0});
            nota.set_device_sidechain({...key,sourcePart:2,tapPre:false,gainDb:-99});
            const part = readKey();
            if (part.sourceName !== 'Beats · 3 Clap' || part.sourcePart !== 2
                || part.tapPre || part.gainDb !== -24 || part.mix !== 0.4) throw Error('staged part settings');
            nota.set_device_sidechain(key);
            const whole = readKey();
            if (whole.sourcePart !== -1 || whole.tapPre || whole.gainDb !== -24
                || whole.mix !== 0.4) throw Error('optional settings');
            nota.set_device_sidechain({...key,tapPre:true,gainDb:6,sourcePart:-1});
            nota.set_instrument_sidechain({...flux,sourceTrackId:beats.trackId,sourcePart:7});
            const group = nota.group_tracks({trackIds:[comp.trackId,flux.trackId]});
            nota.set_device_sidechain({...comp,deviceIndex:0,sourceTrackId:transient.trackId});
            nota.move_track({...beats,toIndex:0});
            nota.rename_track({...beats,name:'Renamed'});
            const routes = nota.list_sidechain_sources();
            if (readFlux().sourceName !== 'Renamed · 8 Perc' || routes.routesFree !== 14
                || !routes.sources.find(s=>s.trackId===beats.trackId).parts[7].routeInUse)
                throw Error('staged route names and pool');
            nota.remove_track(transient);
            nota.ungroup({groupId:group});
            const cleared = nota.get_device_sidechain({...comp,deviceIndex:0});
            if (cleared.sourceTrackId !== -1 || cleared.sourcePart !== -1 || cleared.sourceName !== 'none') throw Error('source deletion');
            return {flux:readFlux(), routes:nota.list_sidechain_sources()};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["remove_track"]);
    assert_eq!(session.document().manifest(), &before);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result["routes"]["routesFree"], 15);
    assert_eq!(
        result.result["flux"],
        json!({
            "accepts":true,"sourceTrackId":beats,"sourcePart":7,"sourceName":"Renamed · 8 Perc"
        })
    );
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    let flux = tracks.iter().find(|track| track["name"] == "Flux").unwrap();
    let target = tracks
        .iter()
        .find(|track| track["name"] == "Compressor channel")
        .unwrap();
    assert_eq!(
        flux["instrument"]["sidechainSource"],
        session.track_index(beats).unwrap()
    );
    assert_eq!(target["devices"][0]["sidechainSource"], -1);
    assert_eq!(target["devices"][0]["sidechainTapPre"], true);
    assert_eq!(target["devices"][0]["sidechainGain"], 6.0);
    assert_eq!(target["devices"][0]["sidechainMix"], 0.4);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

// A key only needs an existing source: one that closes a loop reads its previous block
// (EngineRouting.cpp:147-174, 180-206 at ea4778c2).
#[test]
fn sidechain_edits_may_close_a_loop_and_undo_together() {
    let host = host();
    let cancel = Cancellation::default();
    for (edit, device, instrument) in [
        (
            "nota.set_device_sidechain({...flux,deviceIndex:0,sourceTrackId:group.trackId})",
            1,
            -1,
        ),
        (
            "nota.set_instrument_sidechain({...flux,sourceTrackId:group.trackId})",
            -1,
            1,
        ),
    ] {
        let mut session = session(json!([
            {"type":1,"name":"Flux","groupId":1,"instrument":{"kind":11},"devices":[{"builtinKind":1}]},
            {"type":3,"name":"Group"}
        ]));
        let before = session.document().manifest().clone();
        let source = format!(
            r#"
            tool({{can:'change',run() {{
                const [flux,group] = nota.get_overview().tracks.map(t=>({{trackId:t.id}}));
                {edit};
            }}}});
        "#
        );
        let staged = stage(&host, &session, &source, &cancel).unwrap();
        let result = host.commit(&mut session, staged, &cancel).unwrap();
        let flux = &session.document().manifest()["tracks"][0];
        let source = |node: &Value| node["sidechainSource"].as_i64().unwrap_or(-1);
        assert_eq!(source(&flux["devices"][0]), device, "{edit}");
        assert_eq!(source(&flux["instrument"]), instrument, "{edit}");
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before, "{edit}");
        assert!(!session.can_undo());
    }
}

// A key needs only a part that exists (EngineDeviceSidechain.cpp:51-61, 165-177).
#[test]
fn f2249_parts_of_a_frozen_or_bypassed_instrument_can_be_keys() {
    let host = host();
    let cancel = Cancellation::default();
    for (bypassed, frozen) in [(true, false), (false, true), (true, true)] {
        let mut session = session(json!([
            {"type":1,"name":"Flux","instrument":{"kind":11},"devices":[{"builtinKind":1}]},
            {"type":1,"name":"Beats","instrument":{"kind":12,"bypassed":bypassed},
                "frozenState":if frozen { "synthetic" } else { "" }}
        ]));
        let before = session.document().manifest().clone();
        let source = r#"
            tool({can:'change',run() {
                const [flux,beats] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
                nota.set_instrument_sidechain({...flux,sourceTrackId:beats.trackId,sourcePart:0});
                nota.set_device_sidechain({...flux,deviceIndex:0,sourceTrackId:beats.trackId,sourcePart:7});
                const listed = nota.list_sidechain_sources();
                const row = listed.sources.find(s => s.trackId === beats.trackId);
                return [nota.get_instrument_sidechain(flux).sourceName, row.frozen, row.parts.length,
                    listed.routesFree];
            }});
        "#;
        let staged = stage(&host, &session, source, &cancel).unwrap();
        let result = host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(result.result, json!(["Beats · 1 Kick", frozen, 8, 14]));
        let flux = &session.document().manifest()["tracks"][0];
        for (row, part) in [(&flux["instrument"], 0), (&flux["devices"][0], 7)] {
            assert_eq!(
                (&row["sidechainSource"], &row["sidechainPart"]),
                (&json!(1), &json!(part))
            );
        }
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn sidechain_edits_reject_invalid_targets_atomically() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session(json!([
        {"type":1,"name":"Flux","groupId":1,"instrument":{"kind":11},"devices":[{"builtinKind":1}]},
        {"type":3,"name":"Group"},
        {"type":0,"name":"Hosted","devices":[{"builtinKind":1,"pluginId":"fixture-plugin"}]},
        {"type":1,"name":"Rhythm","instrument":{"kind":12,"bypassed":true}}
    ]));
    for edit in [
        "nota.set_instrument_sidechain({...flux,sourceTrackId:flux.trackId})",
        "nota.set_instrument_sidechain({...flux,sourceTrackId:rhythm.trackId,sourcePart:8})",
        "nota.set_instrument_sidechain({...flux,sourceTrackId:-1,sourcePart:0})",
        "nota.set_instrument_sidechain({...hosted,sourceTrackId:rhythm.trackId})",
        "nota.set_device_sidechain({...hosted,deviceIndex:0,sourceTrackId:-1})",
        "nota.set_device_sidechain({...flux,deviceIndex:1,sourceTrackId:rhythm.trackId})",
        "nota.set_device_sidechain({...flux,deviceIndex:0,sourceTrackId:rhythm.trackId,sourcePart:8})",
        "nota.set_device_sidechain({...flux,deviceIndex:0,sourceTrackId:rhythm.trackId,tapPre:0})",
        "nota.set_device_sidechain({...flux,deviceIndex:0,sourceTrackId:rhythm.trackId,gainDb:'3'})",
    ] {
        let source = format!(
            r#"
            tool({{can:'change',run() {{
                const [flux,group,hosted,rhythm] = nota.get_overview().tracks.map(t=>({{trackId:t.id}}));
                nota.rename_track({{...flux,name:'Uncommitted'}});
                try {{ {edit}; }} catch (e) {{}}
            }}}});
        "#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
    }
    let source = r#"
        tool({can:'read',run() {
            const [flux,group,hosted,rhythm] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
            let denied = false;
            try { nota.get_device_sidechain({...hosted,deviceIndex:0}); } catch (e) { denied = e.tool === 'get_device_sidechain'; }
            if (!denied) throw Error('hosted read leaked');
            nota.set_instrument_sidechain({...flux,sourceTrackId:rhythm.trackId});
        }});
    "#;
    assert!(matches!(
        stage(&host, &session, source, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Flux");
    assert!(!session.can_undo());
}

#[test]
fn sidechain_capacity_is_shared_and_patch_requires_on_run() {
    let host = host();
    let cancel = Cancellation::default();
    let mut tracks = (0..17)
        .map(|index| {
            let devices = if index < 16 {
                vec![json!({"builtinKind":1,"sidechainSource":index + 1})]
            } else {
                vec![json!({"builtinKind":1})]
            };
            json!({"type":0,"devices":devices})
        })
        .collect::<Vec<_>>();
    tracks.push(json!({"type":1,"instrument":{"kind":11}}));
    tracks.push(json!({"type":0,"devices":[{"builtinKind":1}]}));
    let mut session = session(json!(tracks));
    let source = r#"
        tool({can:'change',run() {
            const ids = nota.get_overview().tracks.map(t=>t.id);
            nota.set_instrument_sidechain({trackId:ids[17],sourceTrackId:ids[16]});
            if (nota.list_sidechain_sources().routesFree !== 0) throw Error('shared key');
            nota.set_device_sidechain({trackId:ids[18],deviceIndex:0,sourceTrackId:ids[17]});
        }});
    "#;
    // The original unique keys remain populated even when their source has a second listener.
    assert!(matches!(
        stage(&host, &session, source, &cancel),
        Err(ScriptError::Rejected(reason)) if reason.contains("all sixteen sidechain routes are in use")
    ));
    let source = r#"
        tool({can:'change',run() {
            const ids = nota.get_overview().tracks.map(t=>t.id);
            nota.set_device_sidechain({trackId:ids[0],deviceIndex:0,sourceTrackId:-1});
            nota.set_device_sidechain({trackId:ids[1],deviceIndex:0,sourceTrackId:ids[17]});
            return nota.list_sidechain_sources().routesFree;
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        1
    );
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},
            {"id":"key","type":"op.set_instrument_sidechain","params":{"trackId":1,"sourceTrackId":-1}}],
        "wires":[{"from":"start.fired","to":"key.run"}]
    });
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_ok());
    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}

#[test]
fn rack_part_deletion_and_new_project_revision_do_not_reuse_stale_routes() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"name":"Flux","instrument":{"kind":11}},
        {"type":1,"name":"Rack","instrument":{"kind":3}}
    ]));
    let rack = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditTrackRack {
                    track: rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(6),
                    },
                },
                Command::EditTrackRack {
                    track: rack,
                    edit: RackEdit::SetChainName {
                        chain: 0,
                        name: "Layer".into(),
                    },
                },
            ],
        )
        .unwrap();
    let source = r#"
        tool({can:'destroy',run() {
            const [flux,rack] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
            nota.set_instrument_sidechain({...flux,sourceTrackId:rack.trackId,sourcePart:0});
            if (nota.get_instrument_sidechain(flux).sourceName !== 'Rack · Layer') throw Error('rack part name');
            nota.remove_rack_chain({...rack,chain:0});
            let unavailable = false;
            try { nota.get_instrument_sidechain(flux); }
            catch (error) { unavailable = error.tool === 'get_instrument_sidechain'; }
            if (!unavailable) throw Error('discarded part preview');
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let old_stage = stage(&host, &session, source, &cancel).unwrap();
    host.commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let stamp = session.stamp();
    assert!(matches!(
        host.commit_with_destroy_confirmation(&mut session, old_stage, &cancel),
        Err(ScriptError::Session(_))
    ));
    assert_eq!(session.stamp(), stamp);
    let read = r#"
        tool({can:'read',run() {
            const trackId = nota.get_overview().tracks[0].id;
            return [nota.get_instrument_sidechain({trackId}), nota.list_sidechain_sources().routesFree];
        }});
    "#;
    let staged = stage(&host, &session, read, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!([{"accepts":true,"sourceTrackId":rack,"sourcePart":-2,"sourceName":"Rack · missing"},16])
    );
}

#[test]
fn rack_append_and_volume_curve_leave_other_keys_available() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"name":"Compressor","devices":[{"builtinKind":1}]},
        {"type":0,"name":"Key"},
        {"type":1,"name":"Rack","instrument":{"kind":3}}
    ]));
    let source = r#"
        tool({can:'change',run() {
            const [comp,key,rack] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
            const part = nota.add_rack_chain({...rack,instrumentKind:6});
            if (nota.list_sidechain_sources().sources[2].parts[part].index !== part)
                throw Error('appended part unavailable');
            const laneIndex = nota.add_automation_lane({...comp,target:'volume'});
            nota.set_automation_points({...comp,laneIndex,points:[{beat:0,value:0.5,curve:0}]});
            nota.set_device_sidechain({...comp,deviceIndex:0,sourceTrackId:key.trackId,tapPre:true});
            return nota.get_device_sidechain({...comp,deviceIndex:0});
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result["sourceName"], "Key");
    assert_eq!(result.result["tapPre"], true);
    let target = &session.document().manifest()["tracks"][0];
    assert_eq!(target["devices"][0]["sidechainSource"], 1);
    assert_eq!(target["automation"][0]["points"][0]["value"], 0.5);
}

#[test]
fn master_read_and_internal_record_inputs_share_the_route_pool() {
    let host = host();
    let cancel = Cancellation::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Source"},
        {"type":0,"name":"Recorder","recordInput":2,"monitor":true},
        {"type":0,"name":"Silent source"},
        {"type":0,"name":"Armed recorder","recordInput":4,"armed":true},
    ]);
    manifest["master"] = json!({"devices":[{"builtinKind":1,"sidechainGain":2.0}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = r#"
        tool({can:'change',run() {
            const [,recorder,,armed] = nota.get_overview().tracks.map(t=>({trackId:t.id}));
            const pool = nota.list_sidechain_sources();
            if (pool.routesFree !== 14 || !pool.sources[0].routeInUse || !pool.sources[2].routeInUse)
                throw Error('record inputs missing');
            nota.set_track_monitor({...recorder,on:false});
            nota.set_track_arm({...armed,armed:false});
            const after = nota.list_sidechain_sources();
            if (after.routesFree !== 16 || after.sources[0].routeInUse || after.sources[2].routeInUse)
                throw Error('record inputs not released');
            return nota.get_device_sidechain({trackId:0,deviceIndex:0});
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result["gainDb"], 2.0);
    assert_eq!(result.result["sourceTrackId"], -1);
    assert!(session.sidechain_routes().is_empty());
}

#[test]
fn shutter_takes_midi_trigger_after_a_part_but_no_part_after_midi_trigger() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"devices":[{"builtinKind":19}]},
        {"type":1,"instrument":{"kind":12}},
    ]));
    let source = |steps: &str| {
        format!(
            r#"
        tool({{can:'change',run() {{
            const [trackId,sourceTrackId] = nota.get_overview().tracks.map(t=>t.id);
            const key = {{trackId,deviceIndex:0,sourceTrackId}};
            const trigger = () => nota.set_device_params({{device:{{track:trackId,chain:'audio'}},
                raw:[{{index:16,value:1}},{{index:24,value:1}}]}});
            {steps}
        }}}});
    "#
        )
    };
    // EngineDeviceSidechain.cpp:168 refuses the part. Turning the trigger on is never refused.
    assert!(matches!(
        stage(&host, &session, &source("trigger(); nota.set_device_sidechain({...key,sourcePart:0});"), &cancel),
        Err(ScriptError::Rejected(reason)) if reason.contains("MIDI sidechain keys require a whole track")
    ));
    assert!(!session.can_undo());
    let staged = stage(&host, &session, &source(
        "nota.set_device_sidechain({...key,sourcePart:0}); trigger(); return nota.get_device_sidechain({trackId,deviceIndex:0});"
    ), &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result["sourcePart"],
        0
    );
    session.undo(session.stamp()).unwrap();
    let staged = stage(&host, &session, &source(
        "trigger(); nota.set_device_sidechain(key); return nota.get_device_sidechain({trackId,deviceIndex:0});"
    ), &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result["sourcePart"],
        -1
    );
}
