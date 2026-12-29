// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use ndms_transport::MeterMap;
use serde_json::{Value, json};

fn set(from_bar: Option<u32>, bar: u32, numerator: u32, denominator: u32) -> Command {
    Command::SetMeterMarker {
        from_bar,
        bar,
        numerator,
        denominator,
    }
}

fn document(markers: Value) -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({
        "bpm": 120, "timeSigNumerator": 7, "timeSigDenominator": 8,
        "loopStart": 2.5, "loopEnd": 13.25, "meterMarkers": markers
    });
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120},
        {"beat": 4, "value": 120},
        {"beat": 4, "value": 60}
    ]}]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn marker_edits_preserve_extensions_and_beat_anchors_through_undo_and_redo() {
    let doc = document(json!([
        {"bar": 0, "numerator": 7, "denominator": 8, "gridCount": 4, "gridAccents": 5},
        {"bar": 2, "numerator": 3, "denominator": 4, "clickCount": 3, "clickAccents": 26,
         "extension": "retain"},
        {"bar": 5, "numerator": 4, "denominator": 4}
    ]));
    let mut session = ProjectSession::new(doc.clone());
    let apply = |session: &mut ProjectSession, command| {
        session.apply(session.stamp(), &[command]).unwrap();
    };

    apply(&mut session, set(None, 1, 5, 8));
    apply(&mut session, set(Some(2), 4, 6, 8));
    let moved = session.document().manifest().clone();
    assert_eq!(moved["transport"]["meterMarkers"][2]["extension"], "retain");
    assert_eq!(moved["transport"]["meterMarkers"][2]["clickAccents"], 26);
    assert_eq!(
        moved["transport"]["meterMarkers"][0],
        doc.manifest()["transport"]["meterMarkers"][0]
    );
    assert_eq!(moved["transport"]["meterMarkers"][1]["gridAccents"], 5);
    assert_eq!(
        moved["transport"]["meterMarkers"][3],
        doc.manifest()["transport"]["meterMarkers"][2]
    );
    assert_eq!(moved["master"], doc.manifest()["master"]);
    assert_eq!(moved["transport"]["loopEnd"], 13.25);
    let meter = MeterMap::from_manifest(&moved).unwrap();
    assert_eq!(meter.beat_at_bar(4), 11.0);
    assert_eq!(meter.at_beat(10.999).marker.bar, 1);
    assert_eq!(meter.at_beat(11.0).marker.numerator, 6);

    apply(&mut session, Command::DeleteMeterMarker { bar: 1 });
    assert_eq!(
        MeterMap::from_manifest(session.document().manifest())
            .unwrap()
            .beat_at_bar(4),
        14.0
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &moved);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), doc.manifest());
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &moved);
}

#[test]
fn implicit_base_survives_first_add_and_invalid_edits_leave_history_intact() {
    let doc = document(json!([]));
    let mut session = ProjectSession::new(doc.clone());
    session
        .apply(session.stamp(), &[set(None, 2, 3, 4)])
        .unwrap();
    let before = session.document().manifest().clone();
    let meter = MeterMap::from_manifest(&before).unwrap();
    assert_eq!(meter.beat_at_bar(2), 7.0);
    assert_eq!(meter.at_beat(6.999).marker.numerator, 7);
    let stamp = session.stamp();
    for invalid in [
        set(None, 2, 6, 8),
        set(Some(2), 0, 6, 8),
        set(Some(0), 1, 4, 4),
        set(Some(2), 2, 4, 6),
        set(None, 3, 33, 4),
        set(None, u32::MAX, 4, 4),
        Command::DeleteMeterMarker { bar: 0 },
        Command::DeleteMeterMarker { bar: 1 },
    ] {
        assert!(session.apply(stamp, &[invalid]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
    assert_eq!(
        session.apply(stamp, &[set(Some(2), 2, 3, 4)]).unwrap(),
        stamp
    );
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), doc.manifest());

    let malformed = document(json!([{"bar": 2, "numerator": 3, "denominator": 4}]));
    let mut session = ProjectSession::new(malformed.clone());
    assert!(
        session
            .apply(session.stamp(), &[set(None, 4, 3, 4)])
            .is_err()
    );
    assert_eq!(session.document().manifest(), malformed.manifest());
    assert!(!session.can_undo());
}

fn row(bar: u32, numerator: u32, denominator: u32) -> Value {
    json!({
        "bar": bar, "numerator": numerator, "denominator": denominator,
        "clickCount": 0, "clickAccents": 0, "gridCount": 0, "gridAccents": 0
    })
}

#[test]
fn first_marker_at_bar_one_is_stored_even_when_it_repeats_the_base_signature() {
    for markers in [Value::Null, json!([])] {
        for (numerator, denominator) in [(3, 4), (7, 8)] {
            let doc = document(markers.clone());
            let mut session = ProjectSession::new(doc.clone());
            session
                .apply(session.stamp(), &[set(None, 0, numerator, denominator)])
                .unwrap();
            let mut expected = doc.manifest().clone();
            expected["transport"]["meterMarkers"] = json!([row(0, numerator, denominator)]);
            assert_eq!(session.document().manifest(), &expected);

            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), doc.manifest());
            assert!(!session.can_undo());
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &expected);
        }
    }
}

#[test]
fn reopened_markers_change_and_delete_without_touching_the_base_signature() {
    let mut session = ProjectSession::new(document(Value::Null));
    session
        .apply(session.stamp(), &[set(None, 0, 3, 4)])
        .unwrap();
    session
        .apply(session.stamp(), &[set(None, 2, 5, 8)])
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("meters.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();

    let reopened = ProjectDocument::open(&bundle).unwrap();
    let transport = |session: &ProjectSession| session.document().manifest()["transport"].clone();
    let mut expected = document(Value::Null).manifest()["transport"].clone();
    expected["meterMarkers"] = json!([row(0, 3, 4), row(2, 5, 8)]);
    let mut session = ProjectSession::new(reopened);
    let saved = transport(&session);
    assert_eq!(saved, expected);

    session
        .apply(session.stamp(), &[set(Some(0), 0, 2, 4)])
        .unwrap();
    expected["meterMarkers"] = json!([row(0, 2, 4), row(2, 5, 8)]);
    assert_eq!(transport(&session), expected);
    session
        .apply(session.stamp(), &[Command::DeleteMeterMarker { bar: 2 }])
        .unwrap();
    expected["meterMarkers"] = json!([row(0, 2, 4)]);
    assert_eq!(transport(&session), expected);
    assert!(
        session
            .apply(session.stamp(), &[Command::DeleteMeterMarker { bar: 0 }])
            .is_err()
    );

    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(transport(&session), saved);
    assert!(!session.can_undo());
}

#[test]
fn a_project_without_markers_has_no_marker_to_edit() {
    let doc = document(Value::Null);
    let mut session = ProjectSession::new(doc.clone());
    for command in [set(Some(0), 0, 3, 4), Command::DeleteMeterMarker { bar: 0 }] {
        assert!(session.apply(session.stamp(), &[command]).is_err());
        assert_eq!(session.document().manifest(), doc.manifest());
    }
    assert!(!session.can_undo());
}

#[test]
fn initial_marker_edit_keeps_the_base_signature_and_imported_meter_can_move() {
    let mut session = ProjectSession::new(document(json!([
        {"bar": 0, "numerator": 7, "denominator": 8},
        {"bar": 2, "numerator": 5, "denominator": 6}
    ])));
    session
        .apply(
            session.stamp(),
            &[set(Some(0), 0, 5, 4), set(Some(2), 3, 5, 6)],
        )
        .unwrap();
    let manifest = session.document().manifest();
    assert_eq!(manifest["transport"]["timeSigNumerator"], 7);
    assert_eq!(manifest["transport"]["timeSigDenominator"], 8);
    assert_eq!(manifest["transport"]["meterMarkers"][0]["numerator"], 5);
    let map = MeterMap::from_manifest(manifest).unwrap();
    assert_eq!(map.beat_at_bar(3), 15.0);
    assert_eq!(map.at_beat(15.0).marker.denominator, 6);
}

#[test]
fn marker_edits_with_unknown_fields_save_and_reopen() {
    let marker = |bar: u32, numerator: u32, tag: &str| json!({"bar": bar, "numerator": numerator, "denominator": 4, "extension": {"tag": tag}});
    let plain = |bar: u32, numerator: u32, denominator: u32| {
        json!({"bar": bar, "numerator": numerator, "denominator": denominator,
            "clickCount": 0, "clickAccents": 0, "gridCount": 0, "gridAccents": 0})
    };
    let first = marker(0, 4, "first");
    let cases = [
        (
            "change",
            vec![set(Some(2), 2, 5, 4)],
            json!([first, marker(2, 5, "a"), marker(5, 2, "b")]),
        ),
        (
            "move",
            vec![set(Some(2), 3, 3, 4)],
            json!([first, marker(3, 3, "a"), marker(5, 2, "b")]),
        ),
        (
            "move past a changed marker",
            vec![set(Some(2), 7, 6, 4), set(Some(5), 5, 7, 4)],
            json!([first, marker(5, 7, "b"), marker(7, 6, "a")]),
        ),
        (
            "delete",
            vec![Command::DeleteMeterMarker { bar: 2 }],
            json!([first, marker(5, 2, "b")]),
        ),
        (
            "delete and change the next one",
            vec![Command::DeleteMeterMarker { bar: 2 }, set(Some(5), 5, 7, 4)],
            json!([first, marker(5, 7, "b")]),
        ),
        (
            "delete and place another in its bar",
            vec![Command::DeleteMeterMarker { bar: 2 }, set(None, 2, 7, 8)],
            json!([first, plain(2, 7, 8), marker(5, 2, "b")]),
        ),
        (
            "move, delete and place another in the first bar",
            vec![
                set(Some(2), 3, 3, 4),
                Command::DeleteMeterMarker { bar: 3 },
                set(None, 2, 7, 8),
            ],
            json!([first, plain(2, 7, 8), marker(5, 2, "b")]),
        ),
    ];
    let root = tempfile::tempdir().unwrap();
    let draft = document(json!([first, marker(2, 3, "a"), marker(5, 2, "b")]));
    let source = ndms_storage::save_as(&draft, &root.path().join("source.nota")).unwrap();
    for (name, commands, expected) in cases {
        let mut session = ProjectSession::new(source.clone());
        for command in commands {
            session.apply(session.stamp(), &[command]).unwrap();
        }
        let copy = root.path().join(format!("{name}.nota"));
        ndms_storage::save_as(session.document(), &copy)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let reopened = ProjectDocument::open(&copy).unwrap();
        assert_eq!(
            reopened.manifest()["transport"]["meterMarkers"],
            expected,
            "{name}"
        );
    }
    assert_eq!(
        ProjectDocument::open(source.root()).unwrap().manifest(),
        source.manifest()
    );
}

#[test]
fn unreadable_markers_survive_other_edits_and_refuse_their_own() {
    let markers = json!([{"bar": 2, "numerator": 3, "denominator": 4, "extension": "retain"}]);
    let root = tempfile::tempdir().unwrap();
    let source =
        ndms_storage::save_as(&document(markers.clone()), &root.path().join("a.nota")).unwrap();
    let mut session = ProjectSession::new(source);
    let stamp = session.stamp();
    for command in [
        set(None, 0, 3, 4),
        set(None, 4, 3, 4),
        set(Some(2), 2, 5, 4),
        Command::DeleteMeterMarker { bar: 2 },
        Command::SetClickPattern {
            bar: 0,
            count: 4,
            accents: 18,
        },
        Command::SetGridAccents {
            bar: 0,
            count: 4,
            accents: 1,
        },
    ] {
        let error = session.apply(stamp, &[command]).unwrap_err();
        assert!(error.to_string().contains("could not be loaded"), "{error}");
        assert_eq!(session.stamp(), stamp);
    }
    session
        .apply(
            stamp,
            &[Command::SetTimeSignature {
                numerator: 5,
                denominator: 4,
            }],
        )
        .unwrap();
    let copy = root.path().join("b.nota");
    ndms_storage::save_as(session.document(), &copy).unwrap();
    let reopened = ProjectDocument::open(&copy).unwrap();
    let transport = &reopened.manifest()["transport"];
    assert_eq!(transport["meterMarkers"], markers);
    assert_eq!(transport["timeSigNumerator"], 5);
    let meter = MeterMap::from_manifest(reopened.manifest()).unwrap();
    assert_eq!(meter.beat_at_bar(3), 15.0);
}
