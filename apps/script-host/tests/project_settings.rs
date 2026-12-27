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
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost};
use ndms_session::ProjectSession;
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

#[test]
fn song_and_track_settings_are_visible_in_order_and_commit_as_a_batch() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let before = session.document().manifest().clone();
    let source = r#"
        tool({can:"change", run() {
            const trackId = nota.add_instrument_track({kind: 6});
            const groupId = nota.add_group_track();
            if (nota.get_project_key() !== null || nota.get_group_link({trackId:groupId}) ||
                nota.get_piano_fold({trackId})) throw Error("initial state");
            const first = nota.set_project_key({key:" F# minor "});
            const cleared = nota.set_project_key({key:null});
            if (nota.get_project_key() !== null) throw Error("clear");
            nota.set_project_key({key:"Am"});
            nota.set_metronome({enabled:true});
            nota.set_time_signature({numerator:7, denominator:8});
            nota.set_master_volume({volume:.75});
            nota.set_master_pan({pan:-.25});
            nota.set_track_group({trackId, groupId});
            nota.set_piano_fold({trackId, on:true});
            const result = nota.set_group_link({trackId:groupId, on:true});
            const track = nota.get_overview().tracks.find(t => t.id === trackId);
            return {first, cleared, result, key:nota.get_project_key(),
                linked:nota.get_group_link({trackId:groupId}),
                folded:nota.get_piano_fold({trackId}), grouped:track.groupId === groupId};
        }})
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let staged = host
        .execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"first":"F#m","cleared":null,"result":true,"key":"Am","linked":true,"folded":true,"grouped":true})
    );
    let project = session.document().manifest();
    assert_eq!(project["transport"]["key"], "Am");
    assert_eq!(project["transport"]["metronomeOn"], true);
    assert_eq!(project["transport"]["timeSigNumerator"], 7);
    assert_eq!(project["transport"]["timeSigDenominator"], 8);
    assert_eq!(project["transport"]["masterVolume"], 0.75);
    assert_eq!(project["master"]["pan"], -0.25);
    assert_eq!(project["tracks"][0]["groupId"], 1);
    assert_eq!(project["tracks"][0]["pianoFold"], true);
    assert_eq!(project["tracks"][1]["editLink"], true);
    let read = r#"
        tool({can:"read", run() {
            const [track, group] = nota.get_overview().tracks;
            let denied = false;
            try { nota.get_piano_fold({trackId:track.id, other:true}); }
            catch (e) { denied = e.name === "NotaError" && e.tool === "get_piano_fold"; }
            return [nota.get_project_key(), nota.get_piano_fold({trackId:track.id}),
                nota.get_group_link({trackId:group.id}), denied];
        }})
    "#;
    host.approve(Fingerprint::of(read).unwrap());
    let staged = host
        .execute(host.prepare(&session, read, json!({})).unwrap(), &cancel)
        .unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!(["Am", true, true, true])
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn invalid_settings_do_not_partially_commit_or_discard_redo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 132.0 }],
        )
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let before = session.stamp();
    let host = host();
    let cancel = Cancellation::default();
    for edit in [
        "nota.set_project_key({})",
        "nota.set_project_key({key:'mystery'})",
        "nota.set_time_signature({numerator:0,denominator:8})",
        "nota.set_group_link({trackId, on:true})",
        "nota.set_track_group({trackId, groupId:trackId})",
        "nota.set_master_volume({volume:1.01})",
        "nota.set_master_pan({pan:-2})",
    ] {
        let source = format!(
            "tool({{can:'change',run() {{const trackId=nota.add_audio_track(); {edit};}}}})"
        );
        host.approve(Fingerprint::of(&source).unwrap());
        let run = host.prepare(&session, &source, json!({})).unwrap();
        let result = host
            .execute(run, &cancel)
            .and_then(|staged| host.commit(&mut session, staged, &cancel));
        assert!(result.is_err(), "{edit}");
        assert_eq!(session.stamp(), before);
        assert!(session.can_redo());
    }
}
