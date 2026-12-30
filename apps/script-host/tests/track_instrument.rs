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
use ndms_session::{
    ClipKind, Command, DeviceKind, ProjectSession, SessionError,
    rack_layout::{Chain, Child, Payload, RackKind, RackState},
};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn project(document: ProjectDocument, tracks: Value) -> ProjectSession {
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn stage(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    args: Value,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    host.execute(host.prepare(session, source, args)?, cancel)
}

const REPLACE: &str = r#"
    tool({can:"change",run(args) {
        return nota.set_track_instrument(args);
    }});
"#;

#[test]
fn replacement_preserves_indexed_automation_links_and_track_content() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = project(
        ProjectDocument::new(),
        json!([
            {
                "type":1,"name":"Original","volume":0.7,"pan":0.3,"mute":true,"mainOutput":1,
                "midiClips":[{"start":1.0,"length":4.0,"notes":[{"pitch":60,"start":0.0,"length":1.0,"velocity":0.9}]}],
                "sessionSlots":[{"lengthBeats":3.0,"name":"Synthetic slot"}],
                "instrument":{"kind":4,"bypassed":true,"future":"old instrument only"},
                "devices":[{"builtinKind":4, "future":"keep"}],
                "midiEffects":[{"kind":0,"ccDestDevice":-1,"ccDestParam":3}],
                "automation":[
                    {"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]},
                    {"target":3,"deviceIndex":-1,"pluginParamId":"old","points":[]},
                    {"target":2,"deviceIndex":-100000,"paramIndex":0,"chain":0,"slot":0,"points":[]},
                    {"target":0,"points":[{"beat":0,"value":0.5}]},
                    {"target":2,"deviceIndex":0,"paramIndex":0,"points":[]}
                ],
                "nestedSidechains":[
                    {"host":0,"chain":0,"slot":0,"source":1}
                ],
                "nestedCcRoutes":[
                    {"host":0,"chain":0,"slot":0,"destDevice":0}
                ]
            },
            {"type":0,"name":"Other","cvLinks":[
                {"targetTrack":0,"targetKind":1,"device":-1},
                {"targetTrack":0,"targetKind":0,"device":0}
            ]}
        ]),
    );
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let old = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let audio = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let midi = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let source = r#"
        tool({can:"change",run({trackId}) {
            const rule = nota.list().find(row => row.name === "set_track_instrument");
            const kindType = nota.describe(rule.name).properties.kind.type;
            const first = nota.set_track_instrument({trackId,kind:3});
            const chains = nota.get_rack({trackId}).chains;
            const second = nota.set_track_instrument({trackId,kind:1});
            const overview = nota.get_overview().tracks.find(row=>row.id===trackId);
            return [rule.safety,kindType,first,chains.length,second,overview.instrumentKind,
                    overview.instrumentOff,nota.get_sampler_info({trackId}).hasSample,
                    nota.list_automation({trackId}).map(row=>[row.index,row.target])];
        }});
    "#;
    let staged = stage(&host, &session, source, json!({"trackId":track}), &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(staged.destructive_operations(), &[] as &[&str]);

    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!([
            "change",
            "integer",
            true,
            0,
            true,
            1,
            false,
            false,
            // Nota lists every lane (AutomationTools.cs:35-50). Lane 0 was the rack's first macro.
            [[0, "device_param"], [3, "volume"], [4, "device_param"]]
        ])
    );
    let new = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert_ne!(old, new);
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(clip));
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(audio));
    assert_eq!(session.device_id(track, DeviceKind::Midi, 0), Some(midi));

    let mut expected = before.clone();
    let row = &mut expected["tracks"][0];
    row["instrument"] =
        json!({"kind":1,"sampler":{"sample":"","rootNote":60,"loop":false,"params":[]}});
    assert_eq!(session.document().manifest(), &expected);

    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &expected);
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(new)
    );
}

#[test]
fn a_fresh_rhythm_has_new_voice_ids_even_when_the_part_index_exists() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = project(
        ProjectDocument::new(),
        json!([
            {"type":1,"name":"Kit","instrument":{"kind":12}},
            {"type":1,"instrument":{"kind":11,"sidechainSource":0,"sidechainPart":7}},
            {"type":0,"devices":[{"builtinKind":1,"sidechainSource":0,"sidechainPart":4}],
             "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":0,"part":1}]}
        ]),
    );
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:"change",run({trackId,listener}) {
            const read = () => nota.get_instrument_sidechain({trackId:listener});
            const kept = read();
            nota.set_track_instrument({trackId,kind:12});
            const disconnected = read();
            return [kept.sourcePart,disconnected.sourcePart,disconnected.sourceName];
        }});
    "#;
    let args =
        json!({"trackId":session.track_id(0).unwrap(),"listener":session.track_id(1).unwrap()});
    let run = stage(&host, &session, source, args, &cancel).unwrap();
    let result = host.commit(&mut session, run, &cancel).unwrap();
    assert_eq!(result.result, json!([7, -2, "Kit · missing"]));
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["instrument"]["sidechainPart"], -2);
    assert_eq!(tracks[2]["devices"][0]["sidechainPart"], -2);
    assert_eq!(tracks[2]["nestedSidechains"][0]["part"], -2);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn replacing_volt_keeps_its_active_filter_lane_and_external_cv_route() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = project(
        ProjectDocument::new(),
        json!([
            {"type":1,"instrument":{"kind":6},"automation":[
                {"target":3,"deviceIndex":-1,"pluginParamId":"fil1freq",
                 "points":[{"beat":0.0,"value":0.4,"curve":0.0}]}]},
            {"type":0,"cvLinks":[{"targetTrack":0,"targetKind":1,"device":-1,"param":0}]}
        ]),
    );
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let old = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let staged = stage(
        &host,
        &session,
        REPLACE,
        json!({"trackId": track, "kind": 6}),
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_ne!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn a_new_track_can_be_replaced_repeatedly_including_an_identical_fresh_kind() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let source = r#"
        tool({can:"change",run() {
            const trackId=nota.add_instrument_track({kind:6});
            nota.set_track_instrument({trackId,kind:19});
            nota.set_track_instrument({trackId,kind:0});
            nota.set_track_instrument({trackId,kind:7});
            return trackId;
        }});
    "#;
    let staged = stage(&host, &session, source, json!({}), &cancel).unwrap();
    let first = host.commit(&mut session, staged, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    assert_eq!(first.result, json!(track));
    let before = session.document().manifest().clone();
    assert_eq!(before["tracks"][0]["instrument"], json!({"kind":7}));

    let old = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let args = json!({"trackId":track,"kind":7});
    let staged = stage(&host, &session, REPLACE, args, &cancel).unwrap();
    let replaced = host.commit(&mut session, staged, &cancel).unwrap();
    assert_ne!(replaced.stamp, first.stamp);
    assert_eq!(session.document().manifest(), &before);
    assert_ne!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
    session.undo(replaced.stamp).unwrap();
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(old)
    );
}

#[test]
fn invalid_unauthorized_cancelled_and_stale_runs_leave_the_project_intact() {
    let host = host();
    let cancel = Cancellation::default();
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        instrument: Child {
            kind: -1,
            plugin_id: "synthetic".into(),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut session = project(
        document,
        json!([
            {"type":1,"name":"Replaceable","instrument":{"kind":6}},
            {"type":1,"instrument":{"kind":6,"pluginId":"synthetic"}},
            {"type":0,"name":"Audio"},
            {"type":1,"instrument":{"kind":20}},
            {"type":1,"instrument":{"kind":3,"state":state}}
        ]),
    );
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let args = json!({"trackId":track,"kind":2});
    assert!(matches!(
        host.prepare(&session, REPLACE, args.clone()),
        Err(ScriptError::Unapproved(_))
    ));
    let invalid = r#"
        tool({can:"change",run({valid,args}) {
            nota.set_track_instrument({trackId:valid,kind:2});
            try { nota.set_track_instrument(args); } catch {}
        }});
    "#;
    for invalid_args in [
        json!({"trackId":track,"kind":20}),
        json!({"trackId":track,"kind":4294967297_u64}),
        json!({"trackId":track,"kind":2.5}),
        json!({"trackId":track,"kind":"2"}),
        json!({"trackId":track,"kind":2,"sampleFile":"outside"}),
        json!({"trackId":track,"kind":2,"pluginId":"synthetic"}),
        json!({"trackId":track}),
        json!({"trackId":u32::MAX,"kind":2}),
        json!({"trackId":0,"kind":2}),
        json!({"trackId":session.track_id(1).unwrap(),"kind":2}),
        json!({"trackId":session.track_id(2).unwrap(),"kind":2}),
    ] {
        let input = json!({"valid":track,"args":invalid_args});
        let stage = |source: &str| stage(&host, &session, source, input.clone(), &cancel);
        match stage(&refused::unhandled(invalid)) {
            Err(ScriptError::Rejected(_)) => drop(refused(invalid, stage)),
            Ok(staged) => assert!(
                matches!(
                    host.commit(&mut session, staged, &cancel),
                    Err(ScriptError::Session(SessionError::InvalidEdit(_)))
                ),
                "{input}"
            ),
            Err(error) => panic!("{input}: {error}"),
        }
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
    // Nota replaces a custom instrument and a rack that holds plug-ins (EngineDevices.cpp:768).
    for index in [3, 4] {
        let mut session = project(session.document().clone(), before["tracks"].clone());
        let args = json!({"trackId":session.track_id(index).unwrap(),"kind":2});
        let staged = stage(&host, &session, REPLACE, args, &cancel).unwrap();
        host.commit(&mut session, staged, &cancel).unwrap();
        let after = &session.document().manifest()["tracks"][index]["instrument"];
        assert_eq!(after["kind"], 2, "{index}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before, "{index}");
    }
    let read = r#"
        tool({can:"read",run(args) {try { nota.set_track_instrument(args); } catch {}}});
    "#;
    assert!(matches!(
        stage(&host, &session, read, args.clone(), &cancel),
        Err(ScriptError::Rejected(_))
    ));

    let cancelled = Cancellation::default();
    let staged = stage(&host, &session, REPLACE, args.clone(), &cancelled).unwrap();
    cancelled.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancelled),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);

    let staged = stage(&host, &session, REPLACE, args, &cancel).unwrap();
    let edited = session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track,
                name: "Concurrent".into(),
            }],
        )
        .unwrap();
    let current = session.document().manifest().clone();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), edited);
    assert_eq!(session.document().manifest(), &current);
}

#[test]
fn f1600_a_rack_goes_with_the_links_of_its_children() {
    // Nota checks nothing here (EngineDevices.cpp:768-800).
    let host = host();
    let cancel = Cancellation::default();
    let mut session = project(
        ProjectDocument::new(),
        json!([
            {"type":0,"name":"Key"},
            {"type":1,"instrument":{"kind":3},
             "nestedSidechains":[{"host":-1,"chain":0,"slot":0,"source":0}],
             "automation":[
                {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[]},
                {"target":0,"points":[{"beat":0,"value":0.5}]}]},
            {"type":1,"instrument":{"kind":4},"nestedCcRoutes":[{"host":-1000,"chain":0,"index":0,
                "destDevice":-100000,"destChain":0,"destSlot":0,"param":0}]},
            {"type":1,"instrument":{"kind":4}},
            {"type":0,"cvLinks":[{"targetTrack":3,"targetKind":0,"device":-100000,"targetChain":0,"targetSlot":0}]}
        ]),
    );
    let before = session.document().manifest().clone();
    let tracks: Vec<_> = (1..4)
        .map(|index| session.track_id(index).unwrap())
        .collect();
    let source = r#"
        tool({can:"change",run({tracks}) {
            const free = nota.list_sidechain_sources().routesFree;
            for (const trackId of tracks) nota.set_track_instrument({trackId,kind:2});
            return {freed:nota.list_sidechain_sources().routesFree - free,
                lanes:nota.list_automation({trackId:tracks[0]}).length};
        }});
    "#;
    let staged = stage(&host, &session, source, json!({"tracks":tracks}), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!({"freed":1,"lanes":1}));
    let after = &session.document().manifest()["tracks"];
    assert_eq!(after[1]["nestedSidechains"], json!([]));
    assert_eq!(after[1]["automation"], before["tracks"][1]["automation"]);
    assert_eq!(after[2]["nestedCcRoutes"], json!([]));
    assert_eq!(after[4]["cvLinks"], json!([]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
