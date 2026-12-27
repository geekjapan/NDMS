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
use ndms_session::{Command, ProjectSession, SessionError, TrackId};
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

fn track_ids(session: &ProjectSession) -> Vec<TrackId> {
    (0..).map_while(|index| session.track_id(index)).collect()
}

#[test]
fn move_uses_regular_indices_and_updates_later_reads_and_clip_order() {
    let host = host();
    let mut session = session(json!([
        {"type": 1, "name": "A", "groupId": 2, "instrument": {"kind": 0},
         "midiClips": [{"startBeat": 0, "lengthBeats": 2, "notes": []}]},
        {"type": 2, "name": "Return A", "returnIndex": 0},
        {"type": 3, "name": "Parent"},
        {"type": 1, "name": "B", "groupId": 2, "instrument": {"kind": 0},
         "midiClips": [{"startBeat": 0, "lengthBeats": 2, "notes": []}]},
        {"type": 2, "name": "Return B", "returnIndex": 1}
    ]));
    let before = session.document().manifest().clone();
    let ids = track_ids(&session);
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"change", run() {
            const [a, ret, parent, b] = nota.get_overview().tracks;
            const added = nota.add_audio_track();
            const first = nota.move_track({trackId:b.id, toIndex:-9});
            const last = nota.move_track({trackId:a.id, toIndex:2147483647});
            const order = nota.get_overview().tracks.map(({id, groupId}) => [id, groupId]);
            const clips = nota.consolidate_clips({trackIds:[a.id, b.id], startBeat:0, endBeat:2});
            return {first, last, order, clips: clips.map(({trackId}) => trackId), added};
        }});
        "#,
        &cancel,
    )
    .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let added: TrackId = serde_json::from_value(result.result["added"].clone()).unwrap();
    assert_eq!(
        track_ids(&session),
        [ids[3], ids[2], added, ids[0], ids[1], ids[4]]
    );
    assert_eq!(
        result.result,
        json!({
            "first":null, "last":null, "added":added, "clips":[ids[3],ids[0]],
            "order":[[ids[3],ids[2]],[ids[2],-1],[added,-1],[ids[0],ids[2]],[ids[1],-1],[ids[4],-1]]
        })
    );
    assert_eq!(session.document().manifest()["tracks"][3]["groupId"], 1);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(track_ids(&session), ids);
    assert!(!session.can_undo());
}

#[test]
fn ungroup_promotes_direct_children_and_preserves_descendants_after_creation() {
    let host = host();
    let mut session = session(json!([
        {"type": 3, "name": "Parent"},
        {"type": 3, "name": "Inner", "groupId": 0},
        {"type": 3, "name": "Nested", "groupId": 1},
        {"type": 0, "name": "Grandchild", "groupId": 2}
    ]));
    let before = session.document().manifest().clone();
    let ids = track_ids(&session);
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"change", run() {
            const [parent, inner] = nota.get_overview().tracks;
            const added = nota.add_audio_track();
            nota.set_track_group({trackId:added, groupId:inner.id});
            const reply = nota.ungroup({groupId:inner.id});
            return {added, reply, order:nota.get_overview().tracks.map(({id, groupId}) => [id,groupId])};
        }});
        "#,
        &cancel,
    )
    .unwrap();
    assert!(staged.destructive_operations().is_empty());
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let added: TrackId = serde_json::from_value(result.result["added"].clone()).unwrap();
    assert_eq!(track_ids(&session), [ids[0], ids[2], ids[3], added]);
    assert_eq!(result.result.get("reply"), Some(&Value::Null));
    assert_eq!(
        result.result["order"],
        json!([
            [ids[0], -1],
            [ids[2], ids[0]],
            [ids[3], ids[2]],
            [added, ids[0]]
        ])
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["groupId"], 0);
    assert_eq!(tracks[2]["groupId"], 1);
    assert_eq!(tracks[3]["groupId"], 0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(track_ids(&session), ids);
    assert!(!session.can_undo());
}

#[test]
fn confirmed_removals_compact_sends_and_clear_track_reads_in_one_batch() {
    let host = host();
    let mut session = session(json!([
        {"type": 0, "name": "Send source", "sends": [0.25, 0.75, 0.5, 0],
         "sendPre": [true, false, true, false],
         "automation": [{"target":5,"deviceIndex":0,"points":[]},
                        {"target":5,"deviceIndex":1,"points":[{"beat":0,"value":0.6}]}]},
        {"type": 2, "name": "A", "returnIndex": 0},
        {"type": 2, "name": "B", "returnIndex": 1},
        {"type": 2, "name": "C", "returnIndex": 2}
    ]));
    let before = session.document().manifest().clone();
    let ids = track_ids(&session);
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:"destroy", run() {
            const [source, a, b, c] = nota.get_overview().tracks;
            const temporary = nota.add_instrument_track({kind:0});
            nota.add_session_midi_clip({trackId:temporary, scene:0, lengthBeats:2});
            const clipIndex = nota.add_midi_clip({trackId:temporary, startBeat:0, lengthBeats:2});
            nota.add_notes({trackId:temporary, clipIndex, notes:[{pitch:61,start:0,length:1,velocity:0.75}]});
            const readClip = () => nota.get_clip_notes({trackId:temporary, clipIndex}).length;
            const clipBefore = readClip();
            nota.set_session_notes({trackId:temporary, scene:0, notes:[{pitch:60,start:0,length:1,velocity:0.75}]});
            const before = nota.get_session_notes({trackId:temporary, scene:0}).length;
            const dropped = nota.remove_track({trackId:temporary});
            let missingDevice = false;
            try { nota.list_devices({trackId:temporary}); }
            catch(e) { missingDevice = e.name === "NotaError" && e.tool === "list_devices"; }
            const clipAfter = readClip();
            const removed = nota.remove_track({trackId:a.id});
            const missing = nota.remove_track({trackId:a.id});
            const after = nota.get_session_notes({trackId:temporary, scene:0}).length;
            let staleLanes = false;
            try { nota.list_automation({trackId:source.id}); }
            catch(e) { staleLanes = e.name === "NotaError" && e.tool === "list_automation"; }
            const following = nota.add_return_track();
            const sends = [0,1,2,3].map(bus => nota.get_send({trackId:source.id,bus}));
            return {before, after, dropped, removed, missing, missingDevice, staleLanes, clipBefore, clipAfter, temporary, following, sends,
                returns:nota.list_returns().map(({id,bus}) => [id,bus])};
        }});
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        ["set_session_notes", "remove_track", "remove_track"]
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(track_ids(&session), ids);
    let staged = stage(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let following: TrackId = serde_json::from_value(result.result["following"].clone()).unwrap();
    let temporary: TrackId = serde_json::from_value(result.result["temporary"].clone()).unwrap();
    assert_eq!(
        result.result,
        json!({"before":1,"after":0,"dropped":true,"removed":true,"missing":false,
                "missingDevice":true,"staleLanes":true,"clipBefore":1,"clipAfter":0,"temporary":temporary,"following":following,
                "sends":[0.75,0.5,0,0],"returns":[[ids[2],0],[ids[3],1],[following,2]]})
    );
    assert_eq!(session.track_index(temporary), None);
    assert_eq!(track_ids(&session), [ids[0], ids[2], ids[3], following]);
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["returnIndex"], 0);
    assert_eq!(tracks[2]["returnIndex"], 1);
    assert_eq!(tracks[3]["returnIndex"], 2);
    assert_eq!(tracks[0]["sends"], json!([0.75, 0.5, 0, 0]));
    assert_eq!(tracks[0]["sendPre"], json!([false, true, false, false]));
    assert_eq!(
        tracks[0]["automation"],
        json!([{"target":5,"deviceIndex":0,"points":[{"beat":0,"value":0.6}]}])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(track_ids(&session), ids);
    assert!(!session.can_undo());
}

#[test]
fn a_send_lane_index_cannot_be_reused_after_removing_a_return() {
    let host = host();
    let session = session(json!([
        {"type":0,"automation":[{"target":5,"deviceIndex":0,"points":[]},{"target":0,"points":[]}]},
        {"type":2,"returnIndex":0}
    ]));
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:"destroy",run(){
            const [track, send] = nota.get_overview().tracks;
            nota.remove_track({trackId:send.id});
            try {
                nota.set_automation_points({trackId:track.id,laneIndex:0,points:[{beat:0,value:0.5}]});
            } catch {}
        }});
    "#;
    assert!(stage(&host, &session, source, &cancel).is_err());
    assert!(!session.can_undo());
}

#[test]
fn rejected_edit_and_invalid_resulting_routing_preserve_redo() {
    let host = host();
    let mut session = session(json!([
        {"type": 3, "name": "Parent", "mainOutput": 2},
        {"type": 3, "name": "Inner", "groupId": 0, "mainOutput": -1},
        {"type": 0, "name": "Child", "groupId": 1},
        {"type": 2, "name": "Return", "returnIndex": 0}
    ]));
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 132. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let ids = track_ids(&session);
    let cancel = Cancellation::default();
    for operation in [
        "nota.move_track({trackId:ret.id,toIndex:0})",
        "nota.ungroup({groupId:child.id})",
        "nota.remove_track({trackId:child.id})",
    ] {
        let source = format!(
            r#"
            tool({{can:"change", run() {{
                const [parent, inner, child, ret] = nota.get_overview().tracks;
                nota.rename_track({{trackId:child.id,name:"Must not commit"}});
                try {{ {operation}; }} catch (error) {{}}
            }}}});
            "#
        );
        assert!(matches!(
            stage(&host, &session, &source, &cancel),
            Err(ScriptError::Rejected(_))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(session.can_redo());
    }
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"change", run() {
            const [parent, inner, child] = nota.get_overview().tracks;
            nota.rename_track({trackId:child.id,name:"Must not commit"});
            nota.ungroup({groupId:inner.id});
        }});
        "#,
        &cancel,
    )
    .unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::InvalidEdit(_)))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(track_ids(&session), ids);
    assert!(session.can_redo());
    session.redo(stamp).unwrap();
    assert_eq!(session.document().manifest()["transport"]["bpm"], 132.);
}

#[test]
fn removing_tracks_releases_their_instrument_snapshot_slots() {
    let host = host();
    let tracks: Vec<_> = [12, 18]
        .into_iter()
        .flat_map(|kind| vec![json!({"type":1,"instrument":{"kind":kind}}); 8])
        .collect();
    let mut session = session(json!(tracks));
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"destroy", run() {
            const tracks = nota.get_overview().tracks;
            nota.remove_track({trackId:tracks[0].id});
            nota.remove_track({trackId:tracks[8].id});
            const trackId = nota.add_instrument_track({kind:12});
            const twin = nota.add_instrument_track({kind:18});
            nota.set_rhythm_step({trackId,voice:0,step:1,on:true});
            if (!nota.get_twin_pattern({trackId:twin})) throw Error("missing replacement");
            return nota.get_rhythm({trackId}).voices[0].pattern;
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_ne!(result.result.as_str().unwrap().as_bytes()[1], b'.');
    let rhythm = session.track_id(14).unwrap();
    assert!(session.rhythm_state(rhythm).unwrap().banks[0][0][1].on);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}
