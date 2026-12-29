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

mod common;

use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, ToolAccess, review_bundle_script,
};
use ndms_session::{Command, ProjectSession, SessionError, TrackId, TrackKind};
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

fn ids(session: &ProjectSession) -> Vec<TrackId> {
    (0..).map_while(|index| session.track_id(index)).collect()
}

#[test]
fn grouping_matches_typed_edits_and_keeps_reserved_ids_for_followup_edits_and_history() {
    let tracks = json!([
        {"type":0,"name":"A"},
        {"type":2,"name":"Return","returnIndex":0},
        {"type":3,"name":"Parent"},
        {"type":1,"name":"B","groupId":2,"midiFrom":0,"instrument":{"kind":0}},
        {"type":0,"name":"Reference","mainOutput":2,
         "devices":[{"builtinKind":0,"sidechainSource":0}]}
    ]);
    let mut expected = session(tracks.clone());
    let mut session = session(tracks);
    let before = session.document().manifest().clone();
    let original = ids(&session);
    let direct = ids(&expected);
    expected
        .apply(
            expected.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: String::new(),
            }],
        )
        .unwrap();
    let new_track = expected.track_id(5).unwrap();
    expected
        .apply(
            expected.stamp(),
            &[Command::GroupTracks {
                tracks: vec![direct[3], new_track, direct[0], direct[3]],
            }],
        )
        .unwrap();
    let group = expected.track_id(0).unwrap();
    expected
        .apply(
            expected.stamp(),
            &[Command::GroupTracks {
                tracks: vec![new_track],
            }],
        )
        .unwrap();
    expected
        .apply(
            expected.stamp(),
            &[Command::RenameTrack {
                track: group,
                name: "Bus".into(),
            }],
        )
        .unwrap();

    let host = host();
    let cancel = Cancellation::default();
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"change", run() {
            const [a, ret, parent, b] = nota.get_overview().tracks;
            const added = nota.add_audio_track();
            const group = nota.group_tracks({trackIds:[b.id, added, a.id, b.id]});
            const inner = nota.group_tracks({trackIds:[added]});
            nota.rename_track({trackId:group, name:"Bus"});
            const order = nota.get_overview().tracks.map(({id, groupId}) => [id, groupId]);
            return {added, group, inner, order, clips:nota.get_overview().tracks[0].clips};
        }});
    "#,
        &cancel,
    )
    .unwrap();
    assert!(staged.destructive_operations().is_empty());
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let final_ids = ids(&session);
    assert_eq!(
        final_ids,
        [
            final_ids[0],
            original[0],
            original[1],
            original[2],
            original[3],
            original[4],
            final_ids[6],
            final_ids[7]
        ]
    );
    assert_eq!(
        result.result,
        json!({
            "added":final_ids[7],"group":final_ids[0],"inner":final_ids[6],"clips":[],
            "order":[[final_ids[0],original[2]],[original[0],final_ids[0]],[original[1],-1],
                     [original[2],-1],[original[3],final_ids[0]],[original[4],-1],
                     [final_ids[6],final_ids[0]],[final_ids[7],final_ids[6]]]
        })
    );
    assert_eq!(
        session.document().manifest(),
        expected.document().manifest()
    );
    let undone = session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(ids(&session), original);
    assert!(!session.can_undo());
    session.redo(undone).unwrap();
    assert_eq!(ids(&session), final_ids);
    assert_eq!(
        session.document().manifest(),
        expected.document().manifest()
    );
}

#[test]
fn grouping_rejects_invalid_arguments_and_routes_without_touching_history() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(json!([
        {"type":3,"name":"Parent","mainOutput":1},
        {"type":0,"name":"Independent"},
        {"type":0,"name":"Member","groupId":0,"mainOutput":-1},
        {"type":2,"name":"Return","returnIndex":0}
    ]));
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 132. }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let original = ids(&session);
    for arguments in [
        "{}",
        "{trackIds:[]}",
        "{trackIds:[member.id, 4294967295]}",
        "{trackIds:[member.id, ret.id]}",
        "{trackIds:[member.id, parent.id]}",
        "{trackIds:[String(member.id)]}",
        "{trackIds:[member.id], groupId:parent.id}",
        "{trackIds:Array(257).fill(member.id)}",
    ] {
        let source = format!(
            r#"
            tool({{can:"change", run(){{
                const [parent, independent, member, ret] = nota.get_overview().tracks;
                nota.rename_track({{trackId:member.id,name:"Must not commit"}});
                try {{ nota.group_tracks({arguments}); }} catch {{}}
            }}}});
        "#
        );
        assert!(
            matches!(
                stage(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{arguments}"
        );
    }
    let staged = stage(
        &host,
        &session,
        r#"
        tool({can:"change", run(){
            const [, independent, member] = nota.get_overview().tracks;
            nota.group_tracks({trackIds:[member.id, independent.id]});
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
    assert_eq!(ids(&session), original);
    assert!(session.can_redo());
}

#[test]
fn grouping_accepts_the_full_catalog_member_count() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session(Value::Array(vec![json!({"type":0}); 256]));
    let staged = stage(&host, &session, r#"
        tool({can:"change", run(){
            const schema = nota.describe("group_tracks");
            const ids = nota.get_overview().tracks.map(track => track.id);
            return {max:schema.properties.trackIds.maxItems, group:nota.group_tracks({trackIds:ids})};
        }});
    "#, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"max":256,"group":session.track_id(0)})
    );
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 257);
    assert!(tracks[1..].iter().all(|track| track["groupId"] == 0));
}

#[test]
fn grouping_is_a_published_patch_run_action_and_cannot_run_from_a_listener() {
    let host = host();
    let cancel = Cancellation::default();
    let scratch = tempfile::tempdir().unwrap();
    let package = scratch.path().join("synthetic.nota");
    fs::create_dir_all(package.join("scripting")).unwrap();
    let patch_path = package.join("scripting/group.patch.json");
    let listener_path = package.join("scripting/watch.js");
    fs::write(
        &listener_path,
        r#"
        on("beat",() => {
            const [track] = nota.get_overview().tracks;
            try { nota.group_tracks({trackIds:[track.id]}); } catch {}
        });
    "#,
    )
    .unwrap();
    fs::write(package.join("project.json"), json!({
        "formatVersion":38,"tracks":[{"type":0,"name":"Member"}],
        "scripting":{"items":[
            {"id":"patch","kind":"toolPatch","name":"Group","file":"scripting/group.patch.json","enabled":true},
            {"id":"watch","kind":"script","name":"Watch","file":"scripting/watch.js","enabled":true}
        ]}
    }).to_string()).unwrap();
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Group"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"group","type":"op.group_tracks","params":{"trackIds":[]}},
            {"id":"rename","type":"op.rename_track","params":{"name":"Patch group"}}
        ],
        "wires":[
            {"from":"start.fired","to":"group.run"},
            {"from":"group.done","to":"rename.run"},
            {"from":"group.result","to":"rename.trackId"}
        ]
    });
    fs::write(&patch_path, patch.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&package).unwrap());
    patch["blocks"][1]["params"]["trackIds"] = json!([session.track_id(0).unwrap()]);
    fs::write(&patch_path, patch.to_string()).unwrap();
    let before = session.document().manifest().clone();

    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = host.prepare_bundle_inspection(&session, &review).unwrap();
    let tool = host
        .finish_inspection(host.execute(inspection, &cancel).unwrap(), &cancel)
        .unwrap()
        .tool
        .unwrap();
    assert_eq!(tool.can, ToolAccess::Change);
    let run = host
        .prepare_published_tool(&session, &review, &tool, json!({}))
        .unwrap();
    let result = host
        .commit(&mut session, host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Patch group"
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);

    patch["blocks"][0]["type"] = json!("event.beat");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
    let review = review_bundle_script(session.document(), 1).unwrap();
    host.approve(review.fingerprint());
    let run = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    let watch = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let result = common::in_time(|| {
        let run = watch
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(run, watch.cancellation())
    })
    .map(|_| ());
    assert!(
        matches!(result, Err(ScriptError::Rejected(_))),
        "{result:?}"
    );
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
}

#[test]
fn group_reservations_are_local_stamp_bound_and_cannot_be_used_twice() {
    let mut session = session(json!([{"type":0}]));
    let member = session.track_id(0).unwrap();
    let reservation = session.reserve_track();
    let track = reservation.id();
    let group = Command::GroupReservedTracks {
        reservation,
        tracks: vec![member],
    };
    let stamp = session.stamp();
    assert!(serde_json::to_value(&group).is_err());
    assert!(serde_json::from_value::<Command>(json!({
        "op":"group_reserved_tracks", "reservation":{"id":track,"stamp":stamp}, "tracks":[member],
    })).is_err());
    assert!(matches!(
        session.apply(
            stamp,
            &[
                group.clone(),
                Command::DeleteTrack { track },
                Command::CreateReservedTrack {
                    reservation,
                    kind: TrackKind::Group,
                    name: "Duplicate".into()
                }
            ]
        ),
        Err(SessionError::InvalidEdit("duplicate track reservation"))
    ));
    let changed = session.apply(stamp, std::slice::from_ref(&group)).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    let undone = session.undo(changed).unwrap();
    assert!(matches!(
        session.apply(undone, &[group]),
        Err(SessionError::Stale { .. })
    ));
    assert!(session.can_redo());
}
