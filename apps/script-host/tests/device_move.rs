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
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, review_session_script,
};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit, ScriptAsset, ScriptAssetKind};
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
fn a_transfer_moves_the_original_lane_and_sidechain_in_one_undo_step() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"devices":[{"builtinKind":1,"sidechainSource":1,"sidechainGain":-6.,"opaque":"preserve"},{"builtinKind":4}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":2,"points":[{"beat":1,"value":0.5,"curve":0.2}],"opaque":"preserve"},
                       {"target":2,"deviceIndex":1,"paramIndex":0,"points":[]}]},
        {"type":0,"devices":[{"builtinKind":4}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[]}]},
        {"type":0,"devices":[]}
    ]));
    let from = session.track_id(0).unwrap();
    let through = session.track_id(1).unwrap();
    let to = session.track_id(2).unwrap();
    let moved = session.device_id(from, DeviceKind::Audio, 0).unwrap();
    let remaining = session.device_id(from, DeviceKind::Audio, 1).unwrap();
    let original_destination = session.device_id(through, DeviceKind::Audio, 0).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device: moved,
                index: 2,
                value: 1.,
            }],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"
        tool({can:'change',run() {
            const [trackId, middle, last] = nota.get_overview().tracks.map(t=>t.id);
            const rows = trackId => nota.list_automation({trackId}).map(l=>[l.index,l.deviceIndex,l.pointCount]);
            const kinds = trackId => nota.list_devices({trackId}).map(d=>d.builtinKind);
            const first = nota.move_device_to_track({trackId,chain:'audio',index:0,targetTrackId:middle,atIndex:0});
            const intermediate = [kinds(trackId), kinds(middle), rows(trackId), rows(middle)];
            const sidechain = nota.get_device_sidechain({trackId:middle,deviceIndex:0});
            const second = nota.move_device_to_track({trackId:middle,chain:'audio',index:0,targetTrackId:last});
            const points = nota.get_automation_points({trackId:last,laneIndex:0});
            return {first, second, intermediate, sidechain, points, end:[kinds(middle),kinds(last),rows(middle),rows(last)]};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result["first"],
        json!({"index":0,"sidechainCleared":true,"linksDropped":false,"sourceTrackRemoved":false})
    );
    assert_eq!(
        result.result["second"],
        json!({"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false})
    );
    assert_eq!(
        result.result["intermediate"],
        json!([[4], [1, 4], [[0, 0, 0]], [[0, 1, 0], [1, 0, 1]]])
    );
    assert_eq!(result.result["sidechain"]["sourceTrackId"], -1);
    assert_eq!(result.result["sidechain"]["gainDb"], -6.);
    assert_eq!(
        result.result["points"],
        json!([{"beat":1,"value":0.5,"curve":0.2}])
    );
    assert_eq!(
        result.result["end"],
        json!([[4], [1], [[0, 0, 0]], [[0, 0, 1]]])
    );
    assert_eq!(
        session.device_id(from, DeviceKind::Audio, 0),
        Some(remaining)
    );
    assert_eq!(
        session.device_id(through, DeviceKind::Audio, 0),
        Some(original_destination)
    );
    assert_eq!(session.device_id(to, DeviceKind::Audio, 0), Some(moved));
    assert_eq!(
        session.overridden_automation(Some(to)).collect::<Vec<_>>(),
        [0]
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[2]["devices"][0]["opaque"], "preserve");
    assert_eq!(tracks[2]["devices"][0]["sidechainSource"], -1);
    assert_eq!(
        tracks[2]["automation"][0],
        before["tracks"][0]["automation"][0]
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(from, DeviceKind::Audio, 0), Some(moved));
}

#[test]
fn copying_a_midi_effect_appends_with_a_new_identity_and_leaves_automation() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"instrument":{"kind":6},"midiEffects":[{"kind":4,"bypassed":true}],
          "automation":[{"target":4,"deviceIndex":0,"paramIndex":0,"points":[{"beat":0,"value":-2}]}]},
        {"type":1,"instrument":{"kind":6},"midiEffects":[{"kind":1}]}
    ]));
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let id = session.device_id(from, DeviceKind::Midi, 0).unwrap();
    let before = session.document().manifest().clone();
    let staged = stage(&host, &session, r#"
        tool({can:'change',run() {
            const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
            const report = nota.move_device_to_track({trackId,chain:'midi',index:0,targetTrackId,atIndex:999,copy:true});
            const rows = nota.list_midi_fx({trackId:targetTrackId});
            return [report, rows.map(r=>[r.kind,r.bypassed]), nota.list_automation({trackId:targetTrackId})];
        }});
    "#, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!([
            {"index":1,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":false},
            [[1,false],[4,true]], []
        ])
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0], before["tracks"][0]);
    assert_eq!(tracks[1]["midiEffects"][1], tracks[0]["midiEffects"][0]);
    assert!(tracks[1]["automation"].is_null());
    assert_eq!(session.device_id(from, DeviceKind::Midi, 0), Some(id));
    assert_ne!(session.device_id(to, DeviceKind::Midi, 1).unwrap(), id);
}

#[test]
fn unsupported_addresses_reject_even_if_caught() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session(json!([
        {"type":0,"devices":[{"builtinKind":4},{"builtinKind":4,"pluginId":"synthetic.plugin"},{"builtinKind":5},{"builtinKind":28}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[],"suppressRead":true}]},
        {"type":1,"instrument":{"kind":6},"midiEffects":[{"kind":4}],"devices":[{"builtinKind":4}],
         "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,"points":[],"suppressRead":true}]},
        {"type":0,"devices":[{"builtinKind":4}]}
    ]));
    let before = session.document().manifest().clone();
    let move_with = |args: &str| {
        let source = format!(
            r#"tool({{can:'change',run() {{
                const [trackId,targetTrackId,empty] = nota.get_overview().tracks.map(t=>t.id);
                nota.add_device({{trackId:empty,kind:4}});
                try {{ nota.move_device_to_track({args}); }} catch (e) {{}}
            }}}});"#
        );
        stage(&host, &session, &source, &cancel)
    };
    // The owner has not let scripts place plug-ins.
    assert!(matches!(
        move_with("{trackId,chain:'audio',index:1,targetTrackId}"),
        Err(ScriptError::Input(_))
    ));
    for args in [
        "{trackId,chain:'audio',index:4,targetTrackId}",
        "{trackId,chain:'audio',index:-1,targetTrackId}",
        "{trackId,chain:'audio',index:0,targetTrackId:trackId}",
        "{trackId:0,chain:'audio',index:0,targetTrackId}",
        "{trackId,chain:'audio',index:0,targetTrackId:99999}",
        "{trackId:targetTrackId,chain:'instrument',index:0,targetTrackId:trackId}",
        "{trackId:targetTrackId,chain:'midi',index:0,targetTrackId:trackId}",
    ] {
        let source = format!(
            r#"tool({{can:'change',run() {{
                const [trackId,targetTrackId,empty] = nota.get_overview().tracks.map(t=>t.id);
                const added=nota.add_device({{trackId:empty,kind:4}});
                try {{ nota.move_device_to_track({args}); }} catch (e) {{}}
            }}}});"#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
    }
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

// CatalogBridge.cs:124-171 gives a script the MCP tool, which takes racks, Custom effects,
// devices of the same run and Master, with every lane (EngineDeviceTransfer.cpp:79-232).
#[test]
fn f2209_a_script_moves_any_effect_with_its_lanes_and_uses_master() {
    let host = host();
    let cancel = Cancellation::default();
    let mut seed = session(json!([
        {"type":0,"devices":[{"builtinKind":4},{"builtinKind":5},{"builtinKind":28}]},
        {"type":0,"devices":[{"builtinKind":1}]}
    ]));
    let owner = seed.track_id(0).unwrap();
    let rack = seed.device_id(owner, DeviceKind::Audio, 1).unwrap();
    let edits = [
        RackEdit::AddChain {
            instrument_kind: None,
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 4,
        },
    ];
    let edits = edits.map(|edit| Command::EditRack { rack, edit });
    seed.apply(seed.stamp(), &edits).unwrap();
    let mut manifest = seed.document().manifest().clone();
    let points = json!([{"beat":1.0,"value":0.5}]);
    manifest["tracks"][0]["automation"] = json!([
        {"target":2,"deviceIndex":1,"chain":0,"slot":0,"paramIndex":0,"points":points},
        {"target":2,"deviceIndex":0,"paramIndex":0,"points":points},
    ]);
    // The lane that playback skips moves up with its device.
    manifest["tracks"][1]["automation"] =
        json!([{"target":2,"deviceIndex":0,"paramIndex":0,"points":[],"suppressRead":true}]);
    let document = seed.document().clone().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document);
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let rack = session.device_id(from, DeviceKind::Audio, 1).unwrap();
    let before = session.document().manifest().clone();
    let read = r#"
        const [from,to] = nota.get_overview().tracks.map(t=>t.id);
        const read = () => [from,to,0].map(trackId => [
            nota.list_devices({trackId}), nota.list_automation({trackId}),
            nota.list_devices({trackId}).map(d => d.builtinKind === 5
                ? nota.get_effect_rack({trackId,deviceIndex:d.index}).chains.length : null),
        ]);
    "#;
    for steps in [
        "move(from,1,to,0)",
        "move(from,2,to,-1)",
        "move(from,2,to,0,true)",
        "move(from,1,0,0)",
        "move(from,1,0,0), move(from,0,0,0), move(0,1,to,0)",
        "nota.add_device({trackId:from,kind:4}), move(from,3,0,-1), move(0,0,to,0)",
    ] {
        let source = format!(
            r#"tool({{can:'change',run() {{ {read}
                const move = (trackId,index,targetTrackId,atIndex,copy=false) =>
                    nota.move_device_to_track({{trackId,chain:'audio',index,targetTrackId,atIndex,copy}});
                const reports = [{steps}];
                return [reports.at(-1), read()];
            }}}});"#
        );
        let staged = stage(&host, &session, &source, &cancel).unwrap();
        let result = host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(result.result[0]["linksDropped"], false, "{steps}");
        let listed = format!("tool({{can:'read',run() {{ {read} return read(); }}}});");
        let listed = stage(&host, &session, &listed, &cancel).unwrap();
        let listed = host.commit(&mut session, listed, &cancel).unwrap().result;
        assert_eq!(result.result[1], listed, "{steps}");
        if steps == "move(from,1,to,0)" {
            let track = &session.document().manifest()["tracks"][1];
            assert_eq!(track["devices"][0], before["tracks"][0]["devices"][1]);
            assert_eq!(session.device_id(to, DeviceKind::Audio, 0), Some(rack));
            let lanes = track["automation"].as_array().unwrap();
            assert_eq!(lanes[0]["deviceIndex"], 1);
            assert_eq!(
                [&lanes[1]["deviceIndex"], &lanes[1]["chain"]],
                [&json!(0), &json!(0)]
            );
            assert_eq!(lanes[1]["points"], points);
        }
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before, "{steps}");
    }
    assert!(!session.can_undo());
}

// A script reads its receipt before the session makes the edit, so the two must agree.
#[test]
fn f2209_the_receipt_of_a_moved_rack_or_custom_effect_matches_what_the_session_cuts() {
    let host = host();
    let cancel = Cancellation::default();
    let link = |fields: Value| {
        let mut link = json!({"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0,"param":0});
        for (name, value) in fields.as_object().unwrap() {
            link[name] = value.clone();
        }
        json!({"cvLinks":[link]})
    };
    let child = json!({"targetChain":0,"targetSlot":0});
    let key =
        |source: i32| json!({"nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":source}]});
    for (custom, extra, to_master) in [
        (false, json!({}), false),
        (false, link(json!({})), false),
        (false, link(child.clone()), false),
        (false, link(child), true),
        (false, key(1), false),
        (false, key(2), false),
        (false, key(2), true),
        (true, json!({}), false),
        (true, link(json!({})), false),
    ] {
        for copy in [false, true] {
            let kind = if custom { 28 } else { 5 };
            let mut seed = session(json!([
                {"type":0,"devices":[{"builtinKind":kind}]}, {"type":0}, {"type":0}
            ]));
            if !custom {
                let track = seed.track_id(0).unwrap();
                let rack = seed.device_id(track, DeviceKind::Audio, 0).unwrap();
                let edits = [
                    RackEdit::AddChain {
                        instrument_kind: None,
                    },
                    RackEdit::AddChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        builtin_kind: 1,
                    },
                ];
                let edits = edits.map(|edit| Command::EditRack { rack, edit });
                seed.apply(seed.stamp(), &edits).unwrap();
            }
            let mut manifest = seed.document().manifest().clone();
            for (name, value) in extra.as_object().unwrap() {
                manifest["tracks"][0][name] = value.clone();
            }
            let document = seed.document().clone().with_manifest(manifest).unwrap();
            let mut session = ProjectSession::new(document);
            let source = format!(
                r#"tool({{can:'change',run() {{
                    const [trackId,other] = nota.get_overview().tracks.map(t=>t.id);
                    const targetTrackId = {to_master} ? 0 : other;
                    return nota.move_device_to_track({{trackId,chain:'audio',index:0,targetTrackId,copy:{copy}}});
                }}}});"#
            );
            let case = format!("custom {custom}, {extra}, Master {to_master}, copy {copy}");
            let staged = stage(&host, &session, &source, &cancel)
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            let receipt = host.commit(&mut session, staged, &cancel).unwrap().result;
            let done = session.last_device_transfer().unwrap();
            let cut = [done.device, done.replaced];
            assert_eq!(
                receipt,
                json!({
                    "index": 0,
                    "sidechainCleared": cut.iter().any(|cut| cut.sidechains > 0),
                    "linksDropped": cut.iter().any(|cut| cut.cv + cut.cc > 0),
                    "sourceTrackRemoved": done.source_track_removed,
                }),
                "{case}"
            );
            let linked = extra["cvLinks"].is_array();
            assert_eq!(receipt["linksDropped"], linked && !copy, "{case}");
        }
    }
}

const MOVE: &str = r#"
    tool({can:'change',run() {
        const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
        nota.rename_track({trackId,name:'uncommitted'});
        return nota.move_device_to_track({trackId,chain:'audio',index:0,targetTrackId});
    }});
"#;

#[test]
fn invalid_optional_insertion_point_rejects_even_if_caught() {
    let host = host();
    let session = session(json!([{"type":0,"devices":[{"builtinKind":4}]},{"type":0}]));
    let before = session.document().manifest().clone();
    for value in ["NaN", "Infinity", "-Infinity", "null", "1.25", "'2'"] {
        let source = format!(
            r#"tool({{can:'change',run(){{
            const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
            nota.rename_track({{trackId,name:'uncommitted'}});
            try {{ nota.move_device_to_track({{trackId,chain:'audio',index:0,targetTrackId,atIndex:{value}}}); }} catch {{}}
        }}}});"#
        );
        refused(&source, |source| {
            stage(&host, &session, source, &Cancellation::default())
        });
    }
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn cancellation_and_a_stale_revision_prevent_commit() {
    let host = host();
    let mut session = session(json!([
        {"type":0,"name":"source","devices":[{"builtinKind":4}]},{"type":0}
    ]));
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let result = stage(&host, &session, MOVE, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, result, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let cancel = Cancellation::default();
    let result = stage(&host, &session, MOVE, &cancel).unwrap();
    session
        .apply(stamp, &[Command::SetTempo { bpm: 121. }])
        .unwrap();
    assert!(host.commit(&mut session, result, &cancel).is_err());
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
}

// EngineDeviceTransfer.cpp 100 to 113 cuts the links of a moved device and reports them, and
// CatalogBridge.cs 124 to 171 gives a script the same result as the MCP tool.
#[test]
fn f0463_a_script_move_cuts_dependent_modulation_and_reports_it() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":0,"devices":[{"builtinKind":4},{"builtinKind":3}],
         "cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0},
                    {"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":1}]},
        {"type":0}
    ]));
    let before = session.document().manifest().clone();
    let result = stage(&host, &session, MOVE, &cancel).unwrap();
    let result = host.commit(&mut session, result, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"index":0,"sidechainCleared":false,"linksDropped":true,"sourceTrackRemoved":false})
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(
        tracks[1]["devices"],
        json!([before["tracks"][0]["devices"][0]])
    );
    let links = tracks[0]["cvLinks"].as_array().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0]["device"], 0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn f0463_a_script_reports_each_link_once_and_not_after_its_other_end_is_gone() {
    let host = host();
    let cancel = Cancellation::default();
    for (edit, linked) in [
        ("", true),
        ("nota.remove_device({trackId:first,deviceIndex:0});", false),
        ("nota.remove_track({trackId:first});", false),
    ] {
        let mut session = session(json!([
            {"type":0,"devices":[{"builtinKind":4},{"builtinKind":3}],
             "cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0}]},
            {"type":0},
            {"type":0,"devices":[{"builtinKind":4}],
             "cvLinks":[{"sourceKind":1,"sourceDevice":0,"targetTrack":0,"targetKind":0,"device":1}]}
        ]));
        let before = session.document().manifest().clone();
        let source = r#"
            tool({can:'destroy',run() {
                const [first,second,third] = nota.get_overview().tracks.map(t=>t.id);
                const move = (trackId,targetTrackId) =>
                    nota.move_device_to_track({trackId,chain:'audio',index:0,targetTrackId}).linksDropped;
                const moved = [move(first,second),move(second,third)];
                EDIT
                return [...moved,move(third,second)];
            }});
        "#
        .replace("EDIT", edit);
        let staged = stage(&host, &session, &source, &cancel).unwrap();
        let result = if edit.is_empty() {
            host.commit(&mut session, staged, &cancel)
        } else {
            host.commit_with_destroy_confirmation(&mut session, staged, &cancel)
        }
        .unwrap();
        assert_eq!(result.result, json!([true, false, linked]), "{edit}");
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

// EngineDeviceTransfer.cpp 119, 120 and 207 to 246: the lanes of the rack's devices arrive with
// the rack, and the ones of the replaced rack go with it.
#[test]
fn f0463_a_script_moves_a_rack_with_the_lanes_and_keys_of_its_children() {
    let host = host();
    let cancel = Cancellation::default();
    let mut seed = session(json!([
        {"type":1,"instrument":{"kind":3}},
        {"type":1,"instrument":{"kind":3}},
        {"type":0,"name":"Key"},
        {"type":0,"name":"Old key","devices":[{"builtinKind":1}]}
    ]));
    for (track, name) in ["Moving", "Replaced"].into_iter().enumerate() {
        let track = seed.track_id(track).unwrap();
        let rack = seed.device_id(track, INSTRUMENT, 0).unwrap();
        let edits = [
            RackEdit::AddChain {
                instrument_kind: Some(6),
            },
            RackEdit::SetChainName {
                chain: 0,
                name: name.into(),
            },
            RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 1,
            },
        ];
        let edits = edits.map(|edit| Command::EditRack { rack, edit });
        seed.apply(seed.stamp(), &edits).unwrap();
    }
    let lane = |value: f64| {
        json!({"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,
            "points":[{"beat":1.0,"value":value}]})
    };
    let volume = json!({"target":0,"points":[{"beat":1.0,"value":0.75}]});
    let mut manifest = seed.document().manifest().clone();
    for (track, source, lanes) in [(0, 2, vec![lane(0.25)]), (1, 3, vec![lane(0.5), volume])] {
        manifest["tracks"][track]["automation"] = json!(lanes);
        manifest["tracks"][track]["nestedSidechains"] =
            json!([{"host":-1,"chain":0,"slot":0,"source":source}]);
    }
    let document = seed.document().clone().with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document);
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'destroy',run() {
            const [trackId,targetTrackId,,oldKey] = nota.get_overview().tracks.map(t=>t.id);
            const report = nota.move_device_to_track({trackId,chain:'instrument',index:0,targetTrackId});
            // The replaced rack listened to this track, so its key must be gone first.
            nota.set_device_sidechain({trackId:oldKey,deviceIndex:0,sourceTrackId:targetTrackId});
            return [report,nota.get_rack({trackId:targetTrackId}).chains.map(c=>c.name),
                nota.list_automation({trackId:targetTrackId})];
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let list = r#"tool({can:'read',run() {
        return nota.list_automation({trackId:nota.get_overview().tracks[0].id});
    }});"#;
    let listed = stage(&host, &session, list, &cancel).unwrap();
    let listed = host.commit(&mut session, listed, &cancel).unwrap().result;
    assert_eq!(
        result.result,
        json!([
            {"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":true},
            ["Moving"], listed
        ])
    );
    let track = &session.document().manifest()["tracks"][0];
    let lanes = track["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 2);
    assert_eq!(lanes[0]["points"][0]["value"], 0.75);
    assert_eq!(lanes[1]["points"][0]["value"], 0.25);
    let keys = track["nestedSidechains"].as_array().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["source"], 1);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

const INSTRUMENT: DeviceKind = DeviceKind::Instrument;

#[test]
fn an_instrument_copy_requires_confirmation_and_clears_its_destination_key() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"instrument":{"kind":11,"sidechainSource":1,"opaque":"keep"}},
        {"type":1,"instrument":{"kind":6}}
    ]));
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let original = session.device_id(from, INSTRUMENT, 0).unwrap();
    let replaced = session.device_id(to, INSTRUMENT, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"
        tool({can:'destroy',run() {
            const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
            const report = nota.move_device_to_track({trackId,chain:'instrument',index:-42,targetTrackId,atIndex:123,copy:true});
            return {
                report,
                kinds: nota.get_overview().tracks.map(t=>t.instrumentKind),
                keys: [trackId,targetTrackId].map(id=>nota.get_instrument_sidechain({trackId:id}).sourceTrackId)
            };
        }});
    "#;
    assert!(matches!(
        host.prepare(&session, source, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["move_device_to_track"]);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!({
            "report":{"index":0,"sidechainCleared":true,"linksDropped":false,"sourceTrackRemoved":false},
            "kinds":[11,11],"keys":[to,-1]
        })
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0], before["tracks"][0]);
    assert_eq!(tracks[1]["instrument"]["opaque"], "keep");
    assert_eq!(tracks[1]["instrument"]["sidechainSource"], -1);
    let copied = session.device_id(to, INSTRUMENT, 0).unwrap();
    assert_ne!(copied, original);
    assert_ne!(copied, replaced);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn an_instrument_move_replaces_automation_and_keeps_its_identity_in_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"name":"Source","instrument":{"kind":6,"name":"Moving Volt","bypassed":true,"opaque":"keep"},
            "midiClips":[{"start":0,"length":2,"notes":[]}],
            "automation":[{"target":2,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":4,"value":0.8}]},
                          {"target":3,"deviceIndex":-1,"pluginParamId":"volume","points":[{"beat":2,"value":0.5}]}]},
        {"type":1,"name":"Destination","instrument":{"kind":6,"name":"Replaced Volt"},
            "automation":[{"target":2,"deviceIndex":-1,"paramIndex":0,"points":[{"beat":1,"value":0.2}]},
                          {"target":0,"points":[{"beat":1,"value":0.75}]},
                          {"target":3,"deviceIndex":-1,"pluginParamId":"volume","points":[{"beat":1,"value":0.1}]}]}
    ]));
    let from = session.track_id(0).unwrap();
    let to = session.track_id(1).unwrap();
    let original = session.device_id(from, INSTRUMENT, 0).unwrap();
    let replaced = session.device_id(to, INSTRUMENT, 0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let source = r#"
        tool({can:'destroy',run() {
            const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
            const report = nota.move_device_to_track({trackId,chain:'instrument',index:99,targetTrackId});
            const tracks = nota.get_overview().tracks.map(t=>[t.id,t.instrumentOff]);
            const lanes = nota.list_automation({trackId:targetTrackId}).map(l=>[l.index,l.target,l.pointCount]);
            const points = [0,2].map(laneIndex=>nota.get_automation_points({trackId:targetTrackId,laneIndex}));
            const device = {track:targetTrackId,chain:'instrument'};
            const state = nota.set_device_params({device,raw:[{index:1,value:0.25}]});
            return {report,tracks,lanes,points,name:state.identity.name,value:state.parameters[1].value};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["move_device_to_track"]);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        result.result,
        json!({
            "report":{"index":0,"sidechainCleared":false,"linksDropped":false,"sourceTrackRemoved":true},
            "tracks":[[to,true]],
            "lanes":[[0,"device_param",1],[1,"volume",1],[2,"device_param",1]],
            "points":[[{"beat":1,"value":0.2,"curve":0}],[{"beat":2,"value":0.5,"curve":0}]],
            "name":"Moving Volt","value":0.25
        })
    );
    assert!(session.track_index(from).is_none());
    assert_eq!(session.track_index(to), Some(0));
    assert_eq!(session.device_id(to, INSTRUMENT, 0), Some(original));
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(track["instrument"]["opaque"], "keep");
    let saved = INSTRUMENT
        .builtin_parameter_values(session.document(), &track["instrument"])
        .unwrap();
    assert_eq!(saved[1], 0.25);
    assert_eq!(track["automation"][0], before["tracks"][1]["automation"][0]);
    assert_eq!(track["automation"][1], before["tracks"][1]["automation"][1]);
    assert_eq!(track["automation"][2], before["tracks"][0]["automation"][1]);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.device_id(from, INSTRUMENT, 0), Some(original));
    assert_eq!(session.device_id(to, INSTRUMENT, 0), Some(replaced));
    assert!(!session.can_undo());
}

#[test]
fn scripted_instrument_transfers_follow_the_named_control_across_different_indices() {
    let host = host();
    let cancel = Cancellation::default();
    for copy in [false, true] {
        let mut session = session(json!([
            {"type":1,"instrument":{"kind":6,"name":"Volt"}},
            {"type":1,"instrument":{"kind":7,"name":"Bass"},
                "automation":[{"target":3,"pluginParamId":"volume","points":[{"beat":1,"value":0.25}]}]}
        ]));
        let before = session.document().manifest().clone();
        let source = r#"
            tool({can:'destroy',run() {
                const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
                const laneIndex = nota.add_instrument_param_automation({trackId,paramId:'volume'});
                nota.set_automation_points({trackId,laneIndex,points:[{beat:1,value:0.75,curve:0}]});
                nota.move_device_to_track({trackId,chain:'instrument',index:0,targetTrackId,copy:COPY});
                const lanes = nota.list_automation({trackId:targetTrackId});
                return lanes.map(l=>[l.paramIndex,nota.get_automation_points({trackId:targetTrackId,laneIndex:l.index})[0].value]);
            }});
        "#.replace("COPY", &copy.to_string());
        let staged = stage(&host, &session, &source, &cancel).unwrap();
        let result = host
            .commit_with_destroy_confirmation(&mut session, staged, &cancel)
            .unwrap();
        let expected = if copy { 0.25 } else { 0.75 };
        assert_eq!(result.result, json!([[42, expected]]));
        let lanes = &session.document().manifest()["tracks"][usize::from(copy)]["automation"];
        assert_eq!(lanes.as_array().unwrap().len(), 1);
        assert_eq!(lanes[0]["pluginParamId"], "volume");
        assert_eq!(lanes[0]["points"][0]["value"], expected);
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

#[test]
fn instrument_transfers_stay_atomic_on_capability_and_snapshot_rejections() {
    let host = host();
    let cancel = Cancellation::default();
    let normal = json!({"type":1,"instrument":{"kind":6}});
    for (access, first, second, copy) in [
        ("change", normal.clone(), normal.clone(), false),
        ("change", normal.clone(), normal.clone(), true),
        ("destroy", normal.clone(), json!({"type":0}), false),
        (
            "destroy",
            json!({"type":1,"instrument":{"kind":6,"pluginId":"synthetic.hosted"}}),
            normal.clone(),
            true,
        ),
        (
            "destroy",
            normal.clone(),
            json!({"type":1,"instrument":{"kind":6},"frozenState":"synthetic"}),
            false,
        ),
    ] {
        let session = session(json!([first, second]));
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let source = format!(
            r#"
            tool({{can:'{access}',run() {{
                const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
                nota.rename_track({{trackId:targetTrackId,name:'must not commit'}});
                try {{ nota.move_device_to_track({{trackId,chain:'instrument',index:0,targetTrackId,copy:{copy}}}); }} catch {{}}
            }}}});
        "#
        );
        refused(&source, |source| stage(&host, &session, source, &cancel));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}

// EngineDeviceTransfer.cpp:119-120, 207-246 takes the lanes of the instrument as they are, and
// any instrument may be replaced.
#[test]
fn f2209_an_instrument_moves_with_suppressed_lanes_and_replaces_a_custom_one() {
    let host = host();
    let cancel = Cancellation::default();
    let lane = |value: f64, suppressed: bool| {
        json!({"target":3,"deviceIndex":-1,"pluginParamId":"volume",
            "points":[{"beat":1.0,"value":value}],"suppressRead":suppressed})
    };
    let volt = |lanes: Value| json!({"type":1,"instrument":{"kind":6},"automation":lanes});
    let source = |copy: bool| {
        format!(
            r#"tool({{can:'destroy',run() {{
                const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
                nota.move_device_to_track({{trackId,chain:'instrument',index:0,targetTrackId,copy:{copy}}});
                return nota.get_overview().tracks.map(t=>t.instrumentKind);
            }}}});"#
        )
    };
    for (first, second, copy, kinds) in [
        (
            volt(json!([])),
            json!({"type":1,"instrument":{"kind":19}}),
            true,
            json!([6, 6]),
        ),
        (
            volt(json!([])),
            json!({"type":1,"instrument":{"kind":19}}),
            false,
            json!([6]),
        ),
        (
            json!({"type":1,"instrument":{"kind":19}}),
            volt(json!([])),
            false,
            json!([19]),
        ),
        (
            volt(json!([lane(0.5, true)])),
            volt(json!([])),
            false,
            json!([6]),
        ),
        (
            volt(json!([lane(0.25, false), lane(0.5, false)])),
            volt(json!([])),
            false,
            json!([6]),
        ),
    ] {
        let mut session = session(json!([first, second]));
        let before = session.document().manifest().clone();
        let staged = stage(&host, &session, &source(copy), &cancel).unwrap();
        let result = host
            .commit_with_destroy_confirmation(&mut session, staged, &cancel)
            .unwrap();
        assert_eq!(result.result, kinds);
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        if first["automation"]
            .as_array()
            .is_some_and(|lanes| !lanes.is_empty())
        {
            // A second lane for the same parameter takes the place of the first.
            let lanes = tracks[0]["automation"].as_array().unwrap();
            assert_eq!(lanes.len(), 1, "{first}");
            assert_eq!(lanes[0]["points"], json!([{"beat":1.0,"value":0.5}]));
            assert_ne!(lanes[0]["suppressRead"], true);
        }
        session.undo(result.stamp).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn a_copied_instrument_rack_has_the_same_chains_and_independent_edits() {
    let host = host();
    let cancel = Cancellation::default();
    let mut seed = session(json!([
        {"type":1,"instrument":{"kind":3}},
        {"type":1,"instrument":{"kind":6}}
    ]));
    let owner = seed.track_id(0).unwrap();
    let rack = seed.device_id(owner, INSTRUMENT, 0).unwrap();
    seed.apply(
        seed.stamp(),
        &[
            Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: Some(6),
                },
            },
            Command::EditRack {
                rack,
                edit: RackEdit::SetChainName {
                    chain: 0,
                    name: "Original".into(),
                },
            },
        ],
    )
    .unwrap();
    let mut session = ProjectSession::new(seed.document().clone());
    let destination = session.track_id(1).unwrap();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:'destroy',run() {
            const [trackId,targetTrackId] = nota.get_overview().tracks.map(t=>t.id);
            nota.move_device_to_track({trackId,chain:'instrument',index:0,targetTrackId,copy:true});
            const names = id => nota.get_rack({trackId:id}).chains.map(c=>c.name);
            const copied = names(targetTrackId);
            nota.set_chain_name({trackId:targetTrackId,chain:0,name:'New'});
            return [copied,names(trackId),names(targetTrackId)];
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, json!([["Original"], ["Original"], ["New"]]));
    assert_eq!(
        session.document().manifest()["tracks"][0],
        before["tracks"][0]
    );
    let rack = session.device_id(destination, INSTRUMENT, 0).unwrap();
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].name, "New");
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn a_visual_instrument_transfer_uses_the_local_destroy_confirmation() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":1,"instrument":{"kind":6}},
        {"type":1,"instrument":{"kind":7}}
    ]));
    let track_id = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[{"id":"start","type":"event.run"},
            {"id":"move","type":"op.move_device_to_track",
             "params":{"trackId":track_id,"targetTrackId":destination,"chain":"instrument","index":0}}],
        "wires":[{"from":"start.fired","to":"move.run"}]
    });
    let source = patch.to_string();
    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
    session
        .apply(
            session.stamp(),
            &[Command::PutScript {
                asset: ScriptAsset {
                    id: "00000000-0000-4000-8000-000000000001".into(),
                    kind: ScriptAssetKind::ToolPatch,
                    name: "Move instrument".into(),
                    source,
                    version: 1,
                    enabled: true,
                    author: None,
                    description: None,
                },
            }],
        )
        .unwrap();
    let review = review_session_script(&session, 0).unwrap();
    host.approve(review.fingerprint());
    let before = session.document().manifest().clone();
    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(staged.destructive_operations(), ["move_device_to_track"]);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(session.track_index(track_id), None);
    assert_eq!(session.track_index(destination), Some(0));
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
