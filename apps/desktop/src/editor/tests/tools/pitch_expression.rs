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
