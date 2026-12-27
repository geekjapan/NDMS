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

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun};
use ndms_session::{Command, DeviceKind, ProjectSession, SessionError};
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
fn unsupported_addresses_and_hidden_affected_lanes_reject_even_if_caught() {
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
    for args in [
        "{trackId,chain:'audio',index:0,targetTrackId}",
        "{trackId,chain:'audio',index:0,targetTrackId,atIndex:0,copy:true}",
        "{trackId,chain:'audio',index:1,targetTrackId}",
        "{trackId,chain:'audio',index:2,targetTrackId}",
        "{trackId,chain:'audio',index:3,targetTrackId}",
        "{trackId,chain:'audio',index:4,targetTrackId}",
        "{trackId,chain:'audio',index:-1,targetTrackId}",
        "{trackId,chain:'audio',index:0,targetTrackId:trackId}",
        "{trackId:0,chain:'audio',index:0,targetTrackId}",
        "{trackId,chain:'audio',index:0,targetTrackId:99999}",
        "{trackId:targetTrackId,chain:'instrument',index:0,targetTrackId:trackId}",
        "{trackId:targetTrackId,chain:'midi',index:0,targetTrackId:trackId}",
        "{trackId:empty,chain:'audio',index:added,targetTrackId}",
    ] {
        let source = format!(
            r#"tool({{can:'change',run() {{
                const [trackId,targetTrackId,empty] = nota.get_overview().tracks.map(t=>t.id);
                const added=nota.add_device({{trackId:empty,kind:4}});
                try {{ nota.move_device_to_track({args}); }} catch (e) {{}}
            }}}});"#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{args}"
        );
    }
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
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
        assert!(
            matches!(
                stage(&host, &session, &source, &Cancellation::default()),
                Err(ScriptError::Rejected(_))
            ),
            "{value}"
        );
    }
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn cancellation_stale_revision_and_dependent_modulation_prevent_commit() {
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

    let mut dependent = self::session(json!([
        {"type":0,"devices":[{"builtinKind":4}],
         "cvLinks":[{"sourceKind":0,"targetTrack":-1,"targetKind":0,"device":0}]},
        {"type":0}
    ]));
    let before = dependent.document().manifest().clone();
    let result = stage(&host, &dependent, MOVE, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut dependent, result, &cancel),
        Err(ScriptError::Session(SessionError::InvalidEdit(_)))
    ));
    assert_eq!(dependent.document().manifest(), &before);
    assert!(!dependent.can_undo());
}
