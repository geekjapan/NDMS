// SPDX-License-Identifier: AGPL-3.0-only
// Expected values come from Modulation.cpp:62-159, EngineModulation.cpp:69-90 and
// ModularView.cs:1064-1130 of Nota at ea4778c2.

use ndms_project::ProjectDocument;
use ndms_session::{Command, CvEdit, CvOwner, ModulatorField, ProjectSession};
use serde_json::{Value, json};

fn song(modulators: Value, links: Value) -> ProjectSession {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "devices": [{"builtinKind": 4}], "modulators": modulators, "cvLinks": links},
        {"type": 0, "modulators": [{"id": 1, "kind": 0}],
         "cvLinks": [{"source": 1, "targetTrack": 0, "device": 0, "param": 0}]}
    ]);
    ProjectSession::new(project.with_manifest(manifest).unwrap())
}

fn track(session: &ProjectSession) -> CvOwner {
    session.track_id(0).unwrap().into()
}

fn edit(session: &mut ProjectSession, edit: CvEdit) -> bool {
    let stamp = session.stamp();
    let applied = session.apply(stamp, &[Command::EditCv { edit }]).is_ok();
    assert!(applied || session.stamp() == stamp);
    applied
}

fn set(session: &mut ProjectSession, id: i32, field: ModulatorField, value: f64) -> bool {
    let owner = track(session);
    edit(
        session,
        CvEdit::SetModulator {
            owner,
            id,
            field,
            value,
        },
    )
}

fn row(session: &ProjectSession, index: usize) -> &Value {
    &session.document().manifest()["tracks"][0]["modulators"][index]
}

#[test]
fn every_setting_of_every_modulator_can_be_changed_and_undone() {
    use ModulatorField::*;
    let kinds: Vec<_> = (0..7)
        .map(|kind| json!({"id": kind, "kind": kind}))
        .collect();
    let mut session = song(json!(kinds), json!([]));
    // The field, the value in the file, and a value past the limit with what Nota keeps of it.
    type Setting<'a> = (i32, ModulatorField, &'a str, Value, Option<(f64, f64)>);
    let settings: [Setting<'_>; 24] = [
        (0, Choice, "waveform", json!(4), None),
        (0, TempoSync, "tempoSync", json!(false), None),
        (0, RateHz, "rateHz", json!(7.25), None),
        (0, RateBeats, "rateSyncBeats", json!(2.0), None),
        (0, Depth, "depth", json!(0.25), Some((3.0, 1.0))),
        (0, Phase, "phase", json!(0.5), None),
        (1, Attack, "attack", json!(25.0), Some((0.0, 0.1))),
        (1, Release, "release", json!(300.0), Some((0.0, 1.0))),
        (1, Depth, "depth", json!(0.5), Some((-1.0, 0.0))),
        (2, Choice, "waveform", json!(2), None),
        (2, Attack, "attack", json!(50.0), None),
        (2, Depth, "depth", json!(0.75), None),
        (3, Attack, "attack", json!(5.0), None),
        (3, Decay, "decay", json!(80.0), Some((0.0, 1.0))),
        (3, Sustain, "sustain", json!(0.4), Some((2.0, 1.0))),
        (3, Release, "release", json!(900.0), None),
        (3, Depth, "depth", json!(0.9), None),
        (4, Depth, "depth", json!(0.35), None),
        (5, Choice, "waveform", json!(6), None),
        (5, Depth, "depth", json!(1.5), Some((3.0, 2.0))),
        (5, Offset, "mathOffset", json!(-0.5), None),
        (0, Choice, "waveform", json!(0), None),
        (2, Choice, "waveform", json!(1), None),
        (5, Choice, "waveform", json!(3), None),
    ];
    for (id, field, key, value, limit) in settings {
        let before = session.document().manifest().clone();
        let number = value.as_f64().unwrap_or(f64::from(u8::from(value == true)));
        assert!(set(&mut session, id, field, number), "{id} {field:?}");
        assert_eq!(row(&session, id as usize)[key], value);
        let owner = track(&session);
        assert_eq!(session.modulator_value(owner, id, field), Some(number));
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        if let Some((past, kept)) = limit {
            assert!(set(&mut session, id, field, past));
            assert_eq!(session.modulator_value(owner, id, field), Some(kept));
        }
    }
}

#[test]
fn a_modulator_starts_with_the_values_of_nota_and_refuses_what_its_node_does_not_offer() {
    use ModulatorField::*;
    let mut session = song(json!([]), json!([]));
    let owner = track(&session);
    let ids: Vec<_> = (0..7)
        .map(|kind| session.add_modulator(session.stamp(), owner, kind).unwrap())
        .collect();
    assert_eq!(ids, [0, 1, 2, 3, 4, 5, 6]);
    let expected = [
        vec![
            (Choice, 0.0),
            (TempoSync, 1.0),
            (RateHz, 1.0),
            (RateBeats, 0.5),
            (Depth, 1.0),
            (Phase, 0.0),
        ],
        vec![(Attack, 10.0), (Release, 120.0), (Depth, 1.0)],
        vec![(Choice, 0.0), (Attack, 10.0), (Depth, 1.0)],
        vec![
            (Attack, 10.0),
            (Decay, 200.0),
            (Sustain, 0.7),
            (Release, 120.0),
            (Depth, 1.0),
        ],
        vec![(Depth, 1.0)],
        vec![(Choice, 0.0), (Depth, 1.0), (Offset, 0.0)],
        vec![],
    ];
    for (id, expected) in ids.into_iter().zip(expected) {
        let fields = ModulatorField::of(id as u8);
        let values: Vec<_> = fields
            .iter()
            .map(|&field| (field, session.modulator_value(owner, id, field).unwrap()))
            .collect();
        assert_eq!(values, expected);
    }
    for (id, field, value) in [
        (0, Choice, 5.0),
        (0, Choice, -1.0),
        (2, Choice, 3.0),
        (5, Choice, 7.0),
        (0, Attack, 10.0),
        (4, RateHz, 1.0),
        (6, Depth, 1.0),
        (0, RateHz, f64::NAN),
        (0, RateHz, f64::MAX),
        (9, Depth, 1.0),
    ] {
        assert!(
            !set(&mut session, id, field, value),
            "{id} {field:?} {value}"
        );
    }
    // The value that is already there is no edit.
    let before = session.stamp();
    assert!(set(&mut session, 0, RateHz, 1.0));
    assert_eq!(session.stamp(), before);
}

#[test]
fn a_removed_modulator_takes_its_cables_and_inputs_along() {
    let links = json!([
        {"source": 1, "device": 0, "param": 0},
        {"source": 2, "device": 0, "param": 0, "depth": 0.5},
        {"sourceKind": 1, "source": 1, "sourceDevice": 0, "sourceParam": 1, "device": 0, "param": 0},
    ]);
    let modulators = json!([
        {"id": 1, "kind": 0},
        {"id": 2, "kind": 5, "inputA": 1, "inputB": 3},
        {"id": 3, "kind": 6, "inputA": 1},
    ]);
    let mut session = song(modulators, links.clone());
    let before = session.document().manifest().clone();
    let owner = track(&session);
    assert!(edit(&mut session, CvEdit::RemoveModulator { owner, id: 1 }));
    let track = &session.document().manifest()["tracks"][0];
    assert_eq!(
        track["modulators"],
        json!([
            {"id": 2, "kind": 5, "inputA": -1, "inputB": 3},
            {"id": 3, "kind": 6, "inputA": -1},
        ])
    );
    // Only the cables of this modulator go. Another track also has a modulator 1.
    assert_eq!(track["cvLinks"], json!([links[1], links[2]]));
    assert_eq!(
        session.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    assert!(!edit(
        &mut session,
        CvEdit::RemoveModulator { owner, id: 1 }
    ));
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before);
}

#[test]
fn master_has_modulators_too() {
    let mut session = song(json!([]), json!([]));
    let master = CvOwner::Master;
    let id = session.add_modulator(session.stamp(), master, 4).unwrap();
    let change = CvEdit::SetModulator {
        owner: master,
        id,
        field: ModulatorField::Depth,
        value: 0.25,
    };
    assert!(edit(&mut session, change));
    let rows = &session.document().manifest()["master"]["modulators"];
    assert_eq!(*rows, json!([{"id": 0, "kind": 4, "depth": 0.25}]));
    assert!(edit(
        &mut session,
        CvEdit::RemoveModulator { owner: master, id }
    ));
    assert_eq!(
        session.document().manifest()["master"]["modulators"],
        json!([])
    );
}

#[test]
fn a_song_without_a_master_entry_takes_a_master_modulator() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest.as_object_mut().unwrap().remove("master");
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let id = session
        .add_modulator(session.stamp(), ndms_session::TrackId::MASTER, 0)
        .unwrap();
    assert_eq!(
        session.document().manifest()["master"]["modulators"],
        json!([{"id": id, "kind": 0}])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before);
}
