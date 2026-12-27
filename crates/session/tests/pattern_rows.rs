// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::path::Path;

use ndms_project::{PATTERN_ROWS_SIDECAR, ProjectDocument};
use ndms_session::{
    ClipKind, Command, PatternRow, PatternRowEdit, PatternScale, ProjectSession, TrackId, TrackKind,
};
use ndms_storage::{SaveError, save_as};
use serde_json::{Value, json};

fn draft() -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 1, "name": "First", "midiClips": [{
            "lengthBeats": 4, "notes": [{"start": 0, "length": 0.25, "pitch": 36, "velocity": 0.8}]
        }]},
        {"type": 1, "name": "Second"}
    ]);
    document.with_manifest(manifest).unwrap()
}

fn opened(path: &Path, rows: &[u8]) -> ProjectSession {
    save_as(&draft(), path).unwrap();
    fs::write(path.join(PATTERN_ROWS_SIDECAR), rows).unwrap();
    ProjectSession::new(ProjectDocument::open(path).unwrap())
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn edit(track: TrackId, edit: PatternRowEdit) -> Command {
    Command::EditPatternRows { track, edit }
}

fn row(pitch: u8, name: Option<&str>) -> PatternRow {
    PatternRow {
        pitch,
        name: name.map(str::to_owned),
    }
}

fn read_rows(bundle: &Path) -> Value {
    serde_json::from_slice(&fs::read(bundle.join(PATTERN_ROWS_SIDECAR)).unwrap()).unwrap()
}

#[test]
fn edited_rows_follow_track_id_through_save_as_remove_and_history() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.nota");
    let original = br#"{
        "version":1,
        "lastPicked":"1/8T",
        "futureRoot":{"id":1234567890123456789012345},
        "tracks":[
            {"index":0,"rows":[{"pitch":36,"name":"Kick","futureRow":[4]},false,{"pitch":190}],
             "names":{"38":"Pad Label","?":false},
             "resolutions":{"36":"1/8T","41":"future division"},
             "scale":{"root":4,"mode":1,"futureScale":true},"futureTrack":77},
            {"index":1,"rows":[{"pitch":50,"name":"Tom"}]},
            "unrecognized",
            {"index":22,"futureIndex":true}
        ]
    }"#;
    let mut session = opened(&source, original);
    fs::write(source.join("unrelated.json"), b"unknown companion").unwrap();
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    assert_eq!(
        session.pattern_rows(first).unwrap().rows,
        Some(vec![row(36, Some("Kick"))])
    );
    assert_eq!(session.pattern_last_picked(), Some("1/8T"));

    apply(
        &mut session,
        &[
            Command::MoveTrack {
                track: second,
                index: 0,
            },
            edit(first, PatternRowEdit::Repitch { from: 36, to: 37 }),
            edit(
                first,
                PatternRowEdit::Rename {
                    pitch: 37,
                    name: Some("  Deep Kick  ".into()),
                    pad_row: false,
                },
            ),
            edit(
                first,
                PatternRowEdit::Rename {
                    pitch: 38,
                    name: Some("Rim".into()),
                    pad_row: true,
                },
            ),
            edit(
                first,
                PatternRowEdit::SetScale(Some(PatternScale { root: 5, mode: 8 })),
            ),
            edit(
                first,
                PatternRowEdit::SetResolution {
                    pitch: 37,
                    resolution: "1/32".into(),
                },
            ),
            edit(first, PatternRowEdit::AddRow(row(40, None))),
            Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "New".into(),
            },
        ],
    );
    assert_eq!(session.track_index(first), Some(1));
    assert_eq!(
        session.pattern_rows(first).unwrap().resolutions[&37],
        "1/32"
    );
    assert_eq!(session.pattern_rows(first).unwrap().names[&38], "Rim");
    assert_eq!(
        session.pattern_rows(second).unwrap().rows,
        Some(vec![row(50, Some("Tom"))])
    );
    let new = session.track_id(2).unwrap();
    assert_eq!(session.pattern_rows(new).unwrap().rows, None);

    apply(&mut session, &[Command::DeleteTrack { track: second }]);
    assert_eq!(session.track_index(first), Some(0));
    assert_eq!(session.track_index(new), Some(1));
    assert!(session.pattern_rows(second).is_err());

    let saved_path = scratch.path().join("edited.nota");
    let saved = save_as(session.document(), &saved_path).unwrap();
    session.mark_saved_as(saved).unwrap();
    let opened = ProjectDocument::open(&saved_path).unwrap();
    assert_eq!(
        opened.pattern_rows(0).rows,
        Some(vec![row(37, Some("Deep Kick")), row(40, None)])
    );
    assert_eq!(opened.pattern_last_picked(), Some("1/32"));
    assert_eq!(
        opened.pattern_rows(0).scale,
        Some(PatternScale { root: 5, mode: 8 })
    );
    let raw = read_rows(&saved_path);
    assert_eq!(
        raw["futureRoot"]["id"],
        json!(1234567890123456789012345_u128)
    );
    assert_eq!(raw["tracks"][0]["futureTrack"], 77);
    assert_eq!(raw["tracks"][0]["rows"][0]["futureRow"], json!([4]));
    assert_eq!(raw["tracks"][0]["rows"][1], false);
    assert_eq!(raw["tracks"][0]["rows"][2], json!({"pitch": 190}));
    assert_eq!(raw["tracks"][0]["names"]["?"], false);
    assert_eq!(raw["tracks"][0]["resolutions"]["41"], "future division");
    assert_eq!(raw["tracks"][0]["scale"]["futureScale"], true);
    assert_eq!(raw["tracks"][1], "unrecognized");
    assert_eq!(raw["tracks"][2], json!({"index": 22,"futureIndex": true}));
    assert_eq!(
        fs::read(saved_path.join("unrelated.json")).unwrap(),
        b"unknown companion"
    );
    assert_eq!(
        fs::read(source.join(PATTERN_ROWS_SIDECAR)).unwrap(),
        original
    );
    assert!(!session.is_dirty());

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.track_index(second), Some(0));
    assert_eq!(
        session.pattern_rows(second).unwrap().rows,
        Some(vec![row(50, Some("Tom"))])
    );
    assert_eq!(
        session.pattern_rows(first).unwrap().rows.as_ref().unwrap()[0].pitch,
        37
    );
    assert!(session.is_dirty());
    let undo_path = scratch.path().join("undo.nota");
    let reopened = save_as(session.document(), &undo_path).unwrap();
    assert_eq!(
        reopened.pattern_rows(0).rows,
        Some(vec![row(50, Some("Tom"))])
    );
    assert_eq!(reopened.pattern_rows(1).rows.as_ref().unwrap()[0].pitch, 37);

    session.redo(session.stamp()).unwrap();
    assert_eq!(session.track_index(first), Some(0));
    assert!(session.pattern_rows(second).is_err());
    assert!(!session.is_dirty());

    let stamp = session.stamp();
    assert!(
        session
            .apply(stamp, &[Command::DeleteTrack { track: first }])
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.track_index(first), Some(0));
}

#[test]
fn new_sidecar_and_note_pitch_share_one_undo_and_survive_rebasing() {
    let scratch = tempfile::tempdir().unwrap();
    let mut session = ProjectSession::new(draft());
    let first = session.track_id(0).unwrap();
    let clip = session.clip_id(first, ClipKind::Midi, 0).unwrap();
    let note = session.note_id(clip, 0).unwrap();
    let change = [
        edit(first, PatternRowEdit::SeedRows(vec![row(36, None)])),
        edit(first, PatternRowEdit::Repitch { from: 36, to: 45 }),
        Command::SetNotePitch { note, pitch: 45 },
    ];
    let mut rejected = change.to_vec();
    rejected.push(edit(first, PatternRowEdit::AddRow(row(190, None))));
    let stamp = session.stamp();
    assert!(session.apply(stamp, &rejected).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.pattern_rows(first).unwrap().rows, None);
    assert!(!session.can_undo());

    apply(&mut session, &change);
    let path = scratch.path().join("edited.nota");
    let saved = save_as(session.document(), &path).unwrap();
    session.mark_saved_as(saved).unwrap();
    let alternate = ProjectDocument::new()
        .with_manifest(session.document().manifest().clone())
        .unwrap();
    let foreign = save_as(&alternate, &scratch.path().join("foreign.nota")).unwrap();
    assert!(session.mark_saved_as(foreign).is_err());
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
        45
    );
    assert_eq!(
        session.pattern_rows(first).unwrap().rows,
        Some(vec![row(45, None)])
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
        36
    );
    assert!(session.is_dirty());
    let clean_path = scratch.path().join("undo.nota");
    let clean = save_as(session.document(), &clean_path).unwrap();
    assert!(!clean_path.join(PATTERN_ROWS_SIDECAR).exists());
    session.mark_saved_as(clean).unwrap();

    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.pattern_rows(first).unwrap().rows,
        Some(vec![row(45, None)])
    );
    assert!(session.is_dirty());
    let restored = save_as(session.document(), &scratch.path().join("redo.nota")).unwrap();
    assert_eq!(restored.pattern_rows(0).rows, Some(vec![row(45, None)]));
    assert_eq!(
        restored.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
        45
    );
}

#[test]
fn malformed_sidecars_and_other_positional_sidecars_keep_their_guards() {
    let scratch = tempfile::tempdir().unwrap();
    for (index, opaque) in [
        &b"not json"[..],
        br#"{"version":77,"tracks":[{"index":0,"rows":[]}]}"#,
        br#"{"version":1,"tracks":[{"index":0,"index":1,"rows":[]}]}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let source = scratch.path().join(format!("opaque-{index}.nota"));
        let mut session = opened(&source, opaque);
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        assert_eq!(session.pattern_rows(track).unwrap().rows, None);
        assert!(
            session
                .apply(stamp, &[edit(track, PatternRowEdit::AddRow(row(40, None)))])
                .is_err()
        );
        assert!(
            session
                .apply(stamp, &[Command::MoveTrack { track, index: 1 }])
                .is_err()
        );
        let copy = scratch.path().join(format!("opaque-copy-{index}.nota"));
        save_as(session.document(), &copy).unwrap();
        assert_eq!(fs::read(copy.join(PATTERN_ROWS_SIDECAR)).unwrap(), opaque);
    }

    let source = scratch.path().join("guarded.nota");
    let original = br#"{"version":1,"tracks":[{"index":0,"rows":[{"pitch":36}]}]}"#;
    let mut session = opened(&source, original);
    let mut direct_manifest = session.document().manifest().clone();
    direct_manifest["tracks"].as_array_mut().unwrap().swap(0, 1);
    let direct = session.document().with_manifest(direct_manifest).unwrap();
    let output = scratch.path().join("guarded-copy.nota");
    assert!(
        matches!(save_as(&direct, &output), Err(SaveError::Metadata(name)) if name == PATTERN_ROWS_SIDECAR)
    );
    assert!(!output.exists());

    fs::write(
        source.join("track-view.json"),
        br#"{"trackHeights":[{"index":0,"height":44}]}"#,
    )
    .unwrap();
    let first = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[Command::MoveTrack {
            track: first,
            index: 1,
        }],
    );
    assert!(
        matches!(save_as(session.document(), &output), Err(SaveError::Metadata(name)) if name == "track-view.json")
    );
    assert!(!output.exists());
    assert_eq!(
        fs::read(source.join(PATTERN_ROWS_SIDECAR)).unwrap(),
        original
    );
}

#[test]
fn stale_source_or_an_invalid_index_cannot_be_reassigned() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.nota");
    let rows = br#"{"version":1,"tracks":[{"index":0,"rows":[{"pitch":36}]},{"index":2,"rows":[{"pitch":48}]}]}"#;
    let mut session = opened(&source, rows);
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "New".into()
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    apply(
        &mut session,
        &[edit(track, PatternRowEdit::AddRow(row(40, None)))],
    );

    let target = scratch.path().join("copy.nota");
    let manifest_path = source.join("project.json");
    let original = fs::read(&manifest_path).unwrap();
    let mut replacement: Value = serde_json::from_slice(&original).unwrap();
    replacement["tracks"].as_array_mut().unwrap().swap(0, 1);
    fs::write(&manifest_path, replacement.to_string()).unwrap();
    assert!(save_as(session.document(), &target).is_err());
    assert!(!target.exists());

    fs::write(&manifest_path, &original).unwrap();
    fs::write(
        source.join(PATTERN_ROWS_SIDECAR),
        br#"{"version":1,"tracks":[]}"#,
    )
    .unwrap();
    assert!(save_as(session.document(), &target).is_err());
    assert!(!target.exists());
    assert_eq!(read_rows(&source)["tracks"], json!([]));

    fs::write(source.join(PATTERN_ROWS_SIDECAR), rows).unwrap();
    let saved = save_as(session.document(), &target).unwrap();
    assert_eq!(
        saved.pattern_rows(0).rows,
        Some(vec![row(36, None), row(40, None)])
    );
    assert_eq!(read_rows(&target)["tracks"][1]["index"], 2);
}

#[test]
fn a_new_or_replaced_external_sidecar_stops_publication_even_without_row_edits() {
    let scratch = tempfile::tempdir().unwrap();
    for old in [None, Some(b"opaque rows".as_slice())] {
        let source = scratch.path().join(if old.is_some() {
            "opaque.nota"
        } else {
            "missing.nota"
        });
        let target = scratch.path().join("target.nota");
        save_as(&draft(), &source).unwrap();
        let path = source.join(PATTERN_ROWS_SIDECAR);
        if let Some(bytes) = old {
            fs::write(&path, bytes).unwrap();
        }
        let mut session = ProjectSession::new(ProjectDocument::open(&source).unwrap());
        apply(&mut session, &[Command::SetTempo { bpm: 137.0 }]);
        let external = br#"{"version":1,"tracks":[{"index":0,"rows":[{"pitch":66}]}]}"#;
        fs::write(&path, external).unwrap();
        assert!(save_as(session.document(), &target).is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(&path).unwrap(), external);
    }
}

#[test]
fn omitted_pattern_indices_use_nota_defaults_and_follow_a_moved_track() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("implicit.nota");
    let mut session = opened(
        &source,
        br#"{"tracks":[{"rows":[{"name":"Low"},{"pitch":36,"name":"Kick"}],"scale":{}}]}"#,
    );
    let track = session.track_id(0).unwrap();
    let before = session.pattern_rows(track).unwrap();
    assert_eq!(
        before.rows,
        Some(vec![row(0, Some("Low")), row(36, Some("Kick"))])
    );
    assert_eq!(before.scale, Some(PatternScale { root: 0, mode: 0 }));
    apply(
        &mut session,
        &[
            edit(
                track,
                PatternRowEdit::Rename {
                    pitch: 0,
                    name: Some("Bass".into()),
                    pad_row: false,
                },
            ),
            Command::MoveTrack { track, index: 1 },
        ],
    );
    let path = scratch.path().join("moved.nota");
    let saved = save_as(session.document(), &path).unwrap();
    assert_eq!(read_rows(&path)["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(
        saved.pattern_rows(1).rows,
        Some(vec![row(0, Some("Bass")), row(36, Some("Kick"))])
    );
    assert!(saved.pattern_rows(0).rows.is_none());
}
#[test]
fn clearing_a_scale_accepts_omitted_defaults_but_preserves_unknown_fields() {
    let scratch = tempfile::tempdir().unwrap();
    for (i, scale) in [
        json!({}),
        json!({"root":4}),
        json!({"root":4,"futureScale":true}),
    ]
    .into_iter()
    .enumerate()
    {
        let source = scratch.path().join(format!("scale-{i}.nota"));
        let rows = json!({"version":1,"tracks":[{"scale":scale,"rows":[{"pitch":36}]}]});
        let mut session = opened(&source, rows.to_string().as_bytes());
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let clear = edit(track, PatternRowEdit::SetScale(None));
        let future = scale.get("futureScale").is_some();
        if future {
            assert!(session.apply(stamp, &[clear]).is_err());
            assert!(
                session
                    .apply(stamp, &[Command::DeleteTrack { track }])
                    .is_err()
            );
            assert_eq!(session.stamp(), stamp);
        } else {
            apply(&mut session, &[clear]);
        }
        let copy = scratch.path().join(format!("copy-{i}.nota"));
        save_as(session.document(), &copy).unwrap();
        assert_eq!(
            read_rows(&copy)["tracks"][0].get("scale"),
            future.then_some(&scale)
        );
    }
}

#[test]
fn moving_a_row_overwrites_only_an_unambiguous_known_step_size() {
    let scratch = tempfile::tempdir().unwrap();
    for (i, divisions) in [
        json!({"48":"1/8T","036":"1/16"}),
        json!({"48":"1/8T","36":"future"}),
        json!({"48":"1/8T","36":"1/16","036":"1/4"}),
    ]
    .into_iter()
    .enumerate()
    {
        let source = scratch.path().join(format!("move-{i}.nota"));
        let rows = json!({"version":1,"tracks":[{"rows":[{"pitch":48}],"resolutions":divisions}]});
        let mut session = opened(&source, rows.to_string().as_bytes());
        let track = session.track_id(0).unwrap();
        let change = edit(track, PatternRowEdit::Repitch { from: 48, to: 36 });
        if i == 0 {
            apply(&mut session, &[change]);
            let moved = session.pattern_rows(track).unwrap();
            assert_eq!(moved.rows, Some(vec![row(36, None)]));
            assert_eq!(moved.resolutions.len(), 1);
            assert_eq!(moved.resolutions[&36], "1/8T");
            let copy = scratch.path().join("moved.nota");
            save_as(session.document(), &copy).unwrap();
            assert_eq!(
                read_rows(&copy)["tracks"][0]["resolutions"],
                json!({"036":"1/8T"})
            );
            session.undo(session.stamp()).unwrap();
        } else {
            assert!(session.apply(session.stamp(), &[change]).is_err());
        }
        assert_eq!(
            session.pattern_rows(track).unwrap().rows,
            Some(vec![row(48, None)])
        );
    }
}
