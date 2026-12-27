// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_midi::{ExpressionDimension, MidiEventKind, MidiTimeline};

fn bend_events(roll: &Roll, pitch: u8) -> Vec<(u32, f32)> {
    let tempo = roll.session.playback_tempo().unwrap();
    let timeline = MidiTimeline::prepare(roll.session.document(), &tempo, 48_000).unwrap();
    let mut bends = Vec::new();
    timeline.arrangement_events(0, 48_000, |event| {
        if let MidiEventKind::Expression {
            pitch: key,
            dimension: ExpressionDimension::Pitch,
            value,
            ..
        } = event.kind
            && key == pitch
        {
            bends.push((event.frame_offset, value));
        }
    });
    bends
}

#[test]
fn note_inspector_generates_playable_vibrato_and_undoes_one_linked_selection() {
    let mut roll = Roll::with_chord(true);
    let before = roll.session.document().manifest().clone();
    let original_bend = bend_events(&roll, 60);
    assert!(bend_events(&roll, 64).is_empty());
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.click(roll.at(0.875, 64), Modifiers::SHIFT).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let commands = roll.control("Generate vibrato").1;
    roll.apply(&commands);

    let generated = bend_events(&roll, 64);
    assert!(generated.iter().any(|(_, bend)| *bend > 0.20));
    assert!(generated.iter().any(|(_, bend)| *bend < -0.20));
    assert_eq!(bend_events(&roll, 60), original_bend);
    assert_eq!(
        &roll.notes(0)[..3],
        &array(&before["tracks"][0]["midiClips"][0]["notes"])[..3]
    );
    assert_eq!(roll.notes(0)[3]["mpe"], roll.notes(1)[3]["mpe"]);

    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(bend_events(&roll, 64).is_empty());
}

#[test]
fn replacing_bend_preserves_route_and_pressure_and_vibrato_retimes_on_resize() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let source = &before["tracks"][0]["midiClips"][0]["notes"][0]["mpe"];
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let commands = roll.control("Replace bend with vibrato").1;
    roll.apply(&commands);
    let original = bend_events(&roll, 60);
    assert!(original.iter().any(|(_, bend)| *bend < -0.20));

    roll.apply(&[Command::SetNoteLength {
        note: roll.ids(0)[0],
        length: 0.875,
    }]);
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["pressure"], source["pressure"]);
    assert_eq!(mpe["bendRoute"], source["bendRoute"]);
    assert_eq!(mpe["extra"], source["extra"]);
    let curve = array(&mpe["bend"]);
    assert_eq!(curve[curve.len() - 2], 0.875);
    assert_eq!(curve[curve.len() - 1], 0.0);
    let resized = bend_events(&roll, 60);
    let before_fade_out = |points: &[(u32, f32)]| {
        points
            .iter()
            .copied()
            .filter(|(frame, _)| *frame < 20_000)
            .collect::<Vec<_>>()
    };
    assert_eq!(before_fade_out(&resized), before_fade_out(&original));
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), original);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

fn lilt_fixture(notes: &mut Value) {
    let mpe = &mut notes[0]["mpe"];
    mpe["bend"] = json!([0, 0.5, 0.25, 0.4375, 0.5, 0.625, 0.75, 0.4375, 1, 0.5]);
    mpe["bendRoute"] = json!([0, 1536]);
    mpe["liltVibrato"] = json!([0, 0, 0.5, 0.25, 1, 0]);
    mpe["liltExpression"] = json!([0, 0.25, 0.25, 0, 1, 0]);
    mpe["liltRelease"] = json!([0, 0, 0.75, 0, 1, 0.25]);
    mpe["liltDrift"] = json!([0, 0, 0.5, 0.125, 1, 0]);
    mpe["liltSettings"] = json!([
        0, 5, 1, 11, 2, 12, 3, 13, 4, 14, 5, 5.5, 6, 35, 7, 0.7, 8, 0.2, 9, 0.15, 10, 0.35, 11,
        0.25, 12, 0.75, 13, 1, 14, 0.15, 15, 1536, 16, 0, 17, 0
    ]);
    notes[3]["mpe"] = json!({"bend": [0, -0.5, 1, -0.25]});
}

fn lilt_control(roll: &mut Roll, label: &str) {
    assert!(roll.control("Pitch expression").1.is_empty());
    let (_, commands) = roll.control(label);
    assert_eq!(commands.len(), 1);
    roll.apply(&commands);
}

#[test]
fn notes_lilt_gestures_preserve_authored_bend_and_other_notes_through_save_and_undo() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    let before = roll.session.document().manifest().clone();
    let initial_bend = bend_events(&roll, 60);
    let neighboring_bend = bend_events(&roll, 64);
    let original = roll.notes(0)[0]["mpe"].clone();
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    lilt_control(&mut roll, "Bypass LILT");
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["liltSettings"][33], 1);
    for key in [
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "liltDrift",
        "pressure",
        "bendRoute",
        "extra",
    ] {
        assert_eq!(mpe[key], original[key]);
    }
    let authored_bend = bend_events(&roll, 60);
    assert!(!authored_bend.is_empty());
    assert!(authored_bend.iter().all(|(_, value)| *value == 0.25));
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    assert_eq!(roll.notes(0)[0]["mpe"], roll.notes(1)[0]["mpe"]);
    assert_eq!(
        &roll.notes(0)[1..],
        &array(&before["tracks"][0]["midiClips"][0]["notes"])[1..]
    );

    let scratch = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(roll.session.document(), &scratch.path().join("pitch.nota")).unwrap();
    assert_eq!(
        saved.manifest()["tracks"][0]["midiClips"][0]["notes"][0]["mpe"],
        *mpe
    );

    lilt_control(&mut roll, "Restore LILT");
    assert_eq!(bend_events(&roll, 60), initial_bend);
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    assert_eq!(
        roll.notes(0)[0]["mpe"]["liltSettings"],
        original["liltSettings"]
    );

    lilt_control(&mut roll, "Remove LILT");
    assert_eq!(bend_events(&roll, 60), authored_bend);
    assert_eq!(bend_events(&roll, 64), neighboring_bend);
    let mpe = &roll.notes(0)[0]["mpe"];
    assert_eq!(mpe["pressure"], original["pressure"]);
    assert_eq!(mpe["bendRoute"], original["bendRoute"]);
    assert_eq!(mpe["extra"], original["extra"]);
    for key in [
        "liltVibrato",
        "liltExpression",
        "liltRelease",
        "liltDrift",
        "liltSettings",
    ] {
        assert!(mpe.get(key).is_none());
    }

    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), initial_bend);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(bend_events(&roll, 60), authored_bend);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn lilt_edit_rejects_notes_from_a_different_clip_without_changing_either() {
    let mut roll = Roll::with_note_fixture(true, lilt_fixture);
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    let command = Command::RemoveNoteLilt {
        clip,
        notes: vec![roll.ids(0)[0], roll.ids(1)[0]],
    };
    assert!(roll.session.apply(stamp, &[command]).is_err());
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(roll.session.stamp(), stamp);
    assert!(!roll.session.can_undo());
}

#[test]
fn notes_lilt_keeps_a_clipped_take_when_the_authored_bend_cannot_be_recovered() {
    let mut roll = Roll::with_note_fixture(true, |notes| {
        lilt_fixture(notes);
        notes[0]["mpe"]["bend"] = json!([0, 96, 0.5, 96, 1, 96]);
    });
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());
    assert!(roll.control("Pitch expression").1.is_empty());
    let (_, commands) = roll.control("Bypass LILT");
    assert_eq!(commands.len(), 1);
    assert!(roll.session.apply(stamp, &commands).is_err());
    assert_eq!(roll.session.document().manifest(), &before);
    assert_eq!(roll.session.stamp(), stamp);
    assert!(!roll.session.can_undo());
}

#[test]
fn notes_lilt_restores_a_saved_baked_only_take_and_removes_it_in_one_undo_step() {
    let mut roll = Roll::with_note_fixture(true, |notes| {
        lilt_fixture(notes);
        let mpe = notes[0]["mpe"].as_object_mut().unwrap();
        mpe.remove("bend");
        mpe.remove("bendRoute");
        mpe.get_mut("liltSettings").unwrap()[33] = json!(1);
    });
    let before = roll.session.document().manifest().clone();
    assert!(bend_events(&roll, 60).is_empty());
    assert!(roll.click(roll.at(0.875, 60), Modifiers::NONE).is_empty());

    lilt_control(&mut roll, "Restore LILT");
    assert_eq!(roll.notes(0)[0]["mpe"]["bendRoute"], json!([0, 1536]));
    assert!(
        bend_events(&roll, 60)
            .iter()
            .any(|(_, value)| *value == 0.375)
    );
    lilt_control(&mut roll, "Remove LILT");
    assert!(roll.notes(0)[0]["mpe"].get("bendRoute").is_none());
    assert!(roll.notes(0)[0]["mpe"].get("liltSettings").is_none());
    assert!(bend_events(&roll, 60).is_empty());

    roll.session.undo(roll.session.stamp()).unwrap();
    assert!(
        bend_events(&roll, 60)
            .iter()
            .any(|(_, value)| *value == 0.375)
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}
