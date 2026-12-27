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
use ndms_session::{ClipKind, ProjectSession};
use serde_json::{Value, json};

fn note(pitch: u8, start: f64, length: f64, velocity: f64, articulation: u32) -> Value {
    json!({"pitch":pitch,"start":start,"length":length,"velocity":velocity,"articulation":articulation})
}

fn fixture() -> (ScriptHost, ProjectSession) {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let mut original = note(60, 0., 1., 0.5, 3);
    original["mpe"] = json!({"bend":[0.,0.,0.75,1.]});
    original["futureNoteData"] = json!({"keep":true});
    let clip = json!({
        "startBeat":8,"lengthBeats":2,"active":true,"name":"Pattern","clipSourceId":7,
        "notes":[original], "controllers":[{"ctl":64,"beats":[0],"values":[1]}]
    });
    manifest["sceneCount"] = json!(3);
    manifest["tracks"] = json!([
        {"type":1,"articulationMap":{"articulations":[{"id":3},{"id":4}]},
            "midiClips":[clip,{"startBeat":0,"lengthBeats":8,"notes":[original]}],
            "sessionSlots":[{"scene":1,"lengthBeats":2,"name":"Slot","notes":[original]}]},
        {"type":1,"articulationMap":{"articulations":[{"id":3}]},"midiClips":[clip]},
        {"type":0,"audioClips":[{"startBeat":0,"warpBeats":2}]}
    ]);
    (
        host,
        ProjectSession::new(document.with_manifest(manifest).unwrap()),
    )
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
fn notes_round_trip_through_the_worker_and_one_undo() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let track_id = session.track_id(0).unwrap();
    let linked_clip = session.clip_id(track_id, ClipKind::Midi, 0).unwrap();
    let original_note = session.note_id(linked_clip, 0);
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const [track, peer] = nota.get_overview().tracks;
            const clip = {trackId:track.id,clipIndex:0};
            const linked = {trackId:peer.id,clipIndex:0};
            const slot = {trackId:track.id,scene:1};
            const other = {trackId:track.id,scene:0};
            const replacement = {pitch:73,start:0.5,length:3,velocity:2,articulation:3};
            const written = nota.set_clip_notes({...clip,notes:[replacement]});
            const replaced = nota.get_clip_notes(linked);
            const cleared = nota.clear_notes(linked);
            const empty = nota.get_clip_notes(clip);
            nota.set_clip_notes({...linked,notes:[replacement]});
            nota.add_notes({...clip,notes:[{pitch:67,start:1,length:1,velocity:-1,articulation:-1}]});
            const slotWrite = nota.set_session_notes({...slot,notes:[{...replacement,pitch:72}]});
            nota.add_session_midi_clip(other);
            nota.set_session_notes({...other,notes:[replacement]});
            nota.set_session_notes({...other,notes:[]});
            const copiedIndex = nota.session_slot_to_arrangement({...slot,startBeat:16});
            nota.clear_notes({trackId:track.id,clipIndex:1});
            const keys = Object.keys(nota.describe('set_session_notes').properties).sort();
            const catalog = nota.list().filter(({name}) =>
                ['add_notes','clear_notes','set_clip_notes','set_session_notes'].includes(name))
                .map(({name,safety}) => ({name,safety})).sort((a,b) => a.name.localeCompare(b.name));
            return {written,replaced,cleared,empty,slotWrite,keys,catalog,copiedIndex,
                clip:nota.get_clip_notes(clip), linked:nota.get_clip_notes(linked),
                slot:nota.get_session_notes(slot), blank:nota.get_session_notes(other),
                copied:nota.get_clip_notes({trackId:track.id,clipIndex:copiedIndex}),
                placements:nota.get_overview().tracks[0].clips};
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let outcome = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let replacement = json!({"pitch":73,"start":0.5,"length":3,"velocity":1,"articulation":3});
    let slot_note = json!({"pitch":72,"start":0.5,"length":3,"velocity":1,"articulation":3});
    let authored =
        json!([replacement, {"pitch":67,"start":1,"length":1,"velocity":0,"articulation":0}]);
    assert_eq!(
        outcome.result,
        json!({
            "written":null,"replaced":[replacement],"cleared":null,"empty":[],
            "slotWrite":null,"keys":["notes","scene","trackId"],
            "catalog":[
                {"name":"add_notes","safety":"change"},
                {"name":"clear_notes","safety":"destroy"},
                {"name":"set_clip_notes","safety":"destroy"},
                {"name":"set_session_notes","safety":"destroy"}
            ],
            "copiedIndex":2,"clip":authored,"linked":authored,"slot":[slot_note],"blank":[],
            "copied":[slot_note],
            "placements":[
                {"index":0,"startBeat":8,"lengthBeats":2,"isMidi":true,"name":"Pattern"},
                {"index":1,"startBeat":0,"lengthBeats":8,"isMidi":true,"name":""},
                {"index":2,"startBeat":16,"lengthBeats":2,"isMidi":true,"name":"Slot"}
            ]
        })
    );
    let after = session.document().manifest();
    for index in 0..2 {
        let mut expected_clip = before["tracks"][index]["midiClips"][0].clone();
        let mut appended = note(67, 1., 1., 0., 0);
        appended.as_object_mut().unwrap().remove("articulation");
        expected_clip["notes"] = json!([note(73, 0.5, 3., 1., 3), appended]);
        assert_eq!(after["tracks"][index]["midiClips"][0], expected_clip);
    }
    let mut cleared_clip = before["tracks"][0]["midiClips"][1].clone();
    cleared_clip["notes"] = json!([]);
    assert_eq!(after["tracks"][0]["midiClips"][1], cleared_clip);
    let slot = &after["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["lengthBeats"], 2);
    assert_eq!(slot["name"], "Slot");
    let original_note_data = &before["tracks"][0]["sessionSlots"][0]["notes"][0];
    let mut expected_note = note(72, 0.5, 3., 1., 3);
    expected_note["mpe"] = original_note_data["mpe"].clone();
    expected_note["futureNoteData"] = original_note_data["futureNoteData"].clone();
    assert_eq!(slot["notes"][0], expected_note);
    assert_eq!(after["tracks"][0]["midiClips"][2]["notes"], slot["notes"]);
    assert_ne!(session.note_id(linked_clip, 0), original_note);
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.note_id(linked_clip, 0), original_note);
    assert!(!session.can_undo());
}

#[test]
fn confirmation_is_required_to_commit_and_change_tools_cannot_stage_destroy_edits() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.move_clip({trackId,clipIndex:1,newStartBeat:5});
            nota.clear_notes({trackId,clipIndex:0});
        }})
    "#;
    let staged = stage(&host, &session, source, &cancel).unwrap();
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    let lower_access = source.replace("'destroy'", "'change'");
    assert!(stage(&host, &session, &lower_access, &cancel).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn note_validation_rolls_back_every_edit_in_the_batch() {
    let (host, mut session) = fixture();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    for denial in [
        "nota.set_clip_notes({...clip,notes:[{...note,pitch:128}]})",
        "nota.set_clip_notes({...clip,notes:[{...note,length:0}]})",
        "nota.set_clip_notes({...clip,notes:[{...note,articulation:4}]})",
        "nota.set_session_notes({...slot,notes:[]})",
        "nota.set_session_notes({...slot,notes:[{...note,length:0.5}]})",
        "nota.set_session_notes({...slot,notes:[{...note,start:100000000}]})",
    ] {
        let source = format!(
            r#"tool({{can:'destroy',run(){{
                const trackId = nota.get_overview().tracks[0].id;
                const clip = {{trackId,clipIndex:0}}, slot = {{trackId,scene:1}};
                const note = {{pitch:64,start:0,length:1,velocity:0.5}};
                nota.clear_notes({{trackId,clipIndex:1}});
                {denial};
            }}}})"#
        );
        let staged = stage(&host, &session, &source, &cancel).unwrap();
        assert!(
            matches!(
                host.commit_with_destroy_confirmation(&mut session, staged, &cancel),
                Err(ScriptError::Session(_))
            ),
            "{denial}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
    for denial in [
        "nota.clear_notes({trackId,clipIndex:2})",
        "nota.clear_notes({trackId:audioId,clipIndex:0})",
        "nota.set_session_notes({trackId:audioId,scene:1,notes:[]})",
        "nota.set_session_notes({trackId,scene:0,notes:[]})",
        "nota.set_session_notes({trackId,scene:3,notes:[]})",
        "nota.set_clip_notes({trackId,clipIndex:0,notes:[{...note,mpe:{}}]})",
    ] {
        let source = format!(
            r#"tool({{can:'destroy',run(){{
                const tracks = nota.get_overview().tracks;
                const trackId = tracks[0].id, audioId = tracks[2].id;
                const note = {{pitch:64,start:0,length:1,velocity:0.5}};
                nota.clear_notes({{trackId,clipIndex:1}});
                try {{ {denial}; }} catch (_) {{}}
            }}}})"#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{denial}"
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}
