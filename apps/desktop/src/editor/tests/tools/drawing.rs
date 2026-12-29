// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::editor::tools::DrawLength;

/// A roll on a quarter-beat grid with the Draw tool.
fn draw_roll() -> Roll {
    let mut roll = Roll::new();
    roll.editor.grid_settings = serde_json::from_value(json!({"auto":false, "fixed":1})).unwrap();
    roll.focus();
    let step = {
        let song = Song::read(&roll.session, &roll.assets);
        let target = SelectedClip::resolve(&roll.session, &song, roll.selection).unwrap();
        roll.editor.edit_grid(target).step()
    };
    assert_eq!(step, 0.25);
    roll.choose(Key::Num2);
    roll
}

/// One frame with the modifiers held.
fn held(roll: &mut Roll, modifiers: Modifiers, events: Vec<Event>) -> Vec<Command> {
    roll.tick += 1;
    let song = Song::read(&roll.session, &roll.assets);
    let mut commands = Vec::new();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
        time: Some(f64::from(roll.tick) / 60.),
        modifiers,
        events,
        ..Default::default()
    };
    let _ = roll.ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            commands = roll.editor.show(
                ui,
                &roll.session,
                &song,
                &roll.assets,
                Some(roll.selection),
                0.,
            );
        });
    });
    commands
}

/// Presses at `from`, moves with each of `moves` held in turn, and releases. Returns the drawn
/// note as (pitch, start, length, velocity).
fn drag(roll: &mut Roll, from: Pos2, moves: &[(egui::Vec2, Modifiers)]) -> (u8, f64, f64, f64) {
    let button = |pos, pressed, modifiers| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    let first = moves.first().map_or(Modifiers::NONE, |(_, held)| *held);
    let press = vec![Event::PointerMoved(from), button(from, true, first)];
    assert!(held(roll, first, press).is_empty());
    let mut at = from;
    let mut last = first;
    for &(offset, modifiers) in moves {
        // A modifier changes before the pointer moves on.
        assert!(held(roll, modifiers, Vec::new()).is_empty());
        at += offset;
        last = modifiers;
        assert!(held(roll, modifiers, vec![Event::PointerMoved(at)]).is_empty());
    }
    let commands = held(roll, last, vec![button(at, false, last)]);
    let before = roll.notes(0).len();
    roll.apply(&commands);
    let notes = roll.notes(0);
    assert_eq!(notes.len(), before + 1, "{commands:?}");
    let note = notes.last().unwrap();
    let drawn = (
        note["pitch"].as_u64().unwrap() as u8,
        note["start"].as_f64().unwrap(),
        note["length"].as_f64().unwrap(),
        note["velocity"].as_f64().unwrap() * 127.,
    );
    roll.undo();
    drawn
}

fn assert_note(actual: (u8, f64, f64, f64), expected: (u8, f64, f64, f64)) {
    let near = |a: f64, b: f64| (a - b).abs() < 1e-4;
    assert!(
        actual.0 == expected.0
            && near(actual.1, expected.1)
            && near(actual.2, expected.2)
            && near(actual.3, expected.3),
        "{actual:?} != {expected:?}"
    );
}

// PianoRollView.cs:3284-3300: the drag moves the end of the note that the press put in, over the
// grid, and never leaves less than a grid step.
#[test]
fn a_draw_drag_moves_the_end_of_the_note_and_keeps_a_grid_step() {
    let mut roll = draw_roll();
    let beat = roll.reference.width();
    let at = roll.at(2.25, 55);
    let plain = Modifiers::NONE;
    assert_note(drag(&mut roll, at, &[]), (55, 2.25, 0.25, 100.));
    // Four points to the right stay in the grid step.
    assert_note(
        drag(&mut roll, at, &[(vec2(4., 0.), plain)]),
        (55, 2.25, 0.25, 100.),
    );
    assert_note(
        drag(&mut roll, at, &[(vec2(-0.5 * beat, 0.), plain)]),
        (55, 2.25, 0.25, 100.),
    );
    assert_note(
        drag(&mut roll, at, &[(vec2(0.5 * beat, 0.), plain)]),
        (55, 2.25, 0.75, 100.),
    );
    // The next notes take that length, and a click where less fits does not change it.
    let near_end = roll.at(3.75, 55);
    assert_note(drag(&mut roll, near_end, &[]), (55, 3.75, 0.25, 100.));
    assert_note(drag(&mut roll, at, &[]), (55, 2.25, 0.75, 100.));

    // The Length option of the tool, shortened to the left.
    roll.editor.tools.options.draw_step = Some(DrawLength::Beats(1.));
    assert_note(drag(&mut roll, at, &[]), (55, 2.25, 1., 100.));
    assert_note(
        drag(&mut roll, at, &[(vec2(-0.5 * beat, 0.), plain)]),
        (55, 2.25, 0.5, 100.),
    );
    // A bar follows the meter, as far as the clip goes.
    roll.editor.tools.options.draw_step = Some(DrawLength::Bar);
    assert_note(drag(&mut roll, at, &[]), (55, 2.25, 1.75, 100.));
    let start = roll.at(0., 55);
    assert_note(drag(&mut roll, start, &[]), (55, 0., 4., 100.));
}

// PianoRollView.Tools.cs:162-166 and PianoRollView.cs:3184: Command sets the velocity by two points
// a step, Shift moves the note, and another modifier goes on from the note as it is.
#[test]
fn modifiers_of_a_draw_drag_go_on_from_the_note_as_it_is() {
    let mut roll = draw_roll();
    let beat = roll.reference.width();
    let at = roll.at(2.25, 55);
    let louder = (vec2(0., -20.), Modifiers::COMMAND);
    assert_note(drag(&mut roll, at, &[louder]), (55, 2.25, 0.25, 110.));
    let moved = (vec2(-beat, 2. * PITCH_ROW), Modifiers::SHIFT);
    assert_note(drag(&mut roll, at, &[moved]), (53, 1.25, 0.25, 100.));
    let longer = (vec2(0.5 * beat, 0.), Modifiers::NONE);
    assert_note(
        drag(&mut roll, at, &[longer, louder, moved]),
        (53, 1.25, 0.75, 110.),
    );
}

// The chord follows its root as it was stamped.
#[test]
fn a_moved_chord_keeps_its_shape() {
    let mut roll = draw_roll();
    let major = crate::editor::tools::CHORDS
        .iter()
        .position(|(name, _)| *name == "Major")
        .unwrap();
    roll.editor.tools.options.chord = major;
    let at = roll.at(2.25, 50);
    let to = roll.at(1.25, 52);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::SHIFT,
    };
    held(
        &mut roll,
        Modifiers::SHIFT,
        vec![Event::PointerMoved(at), button(at, true)],
    );
    held(&mut roll, Modifiers::SHIFT, vec![Event::PointerMoved(to)]);
    let commands = held(&mut roll, Modifiers::SHIFT, vec![button(to, false)]);
    roll.apply(&commands);
    let drawn: Vec<_> = roll.notes(0)[3..]
        .iter()
        .map(|note| (note["pitch"].as_u64().unwrap(), note["start"].as_f64()))
        .collect();
    assert_eq!(
        drawn,
        [(52, Some(1.25)), (56, Some(1.25)), (59, Some(1.25))]
    );
}

// ClipToolPrefs.cs:44-67: the secondary tool, the options and Keep in scale are settings that
// every clip editor shares. The tool in use starts as Select.
#[test]
fn tool_options_are_settings_that_the_editors_share() {
    let mut roll = draw_roll();
    roll.key(Key::Num5, Modifiers::SHIFT, true);
    roll.key(Key::Num5, Modifiers::SHIFT, false);
    roll.editor.tools.options.draw_step = Some(DrawLength::Beats(0.5));
    roll.editor.tools.options.keep_scale = true;
    let saved = serde_json::to_value(roll.editor.tool_options()).unwrap();
    assert_eq!(saved["secondary"], "Erase");
    assert_eq!(saved["draw_step"], json!({"Beats": 0.5}));

    let mut next = Roll::new();
    let options: crate::editor::ToolOptions = serde_json::from_value(saved).unwrap();
    next.editor.set_tool_options(options);
    assert!(next.editor.tools.current(false) == crate::editor::tools::Tool::Select);
    assert!(next.editor.tools.current(true) == crate::editor::tools::Tool::Erase);
    assert!(next.editor.tools.options.keep_scale);
    // The audio editor and the MIDI lanes read the same Line options.
    let line = json!({"line_shape":"Steps", "line_step":0.5});
    let options: crate::editor::ToolOptions = serde_json::from_value(line).unwrap();
    next.editor.set_tool_options(options);
    assert_eq!(next.editor.tool_options(), options);
    let (_, shape, step) = next.editor.audio_tools.options();
    assert!(shape == next.editor.lanes.cc_line_shape && step == 0.5);

    // Values that no menu offers fall back.
    let broken = json!({
        "draw_step":{"Beats":0.3}, "draw_velocity":0, "chord":99, "paint_step":-1, "paint_velocity":200,
        "line_step":0
    });
    let options: crate::editor::ToolOptions = serde_json::from_value(broken).unwrap();
    next.editor.set_tool_options(options);
    let expected: crate::editor::ToolOptions =
        serde_json::from_value(json!({"draw_velocity":1, "paint_velocity":127})).unwrap();
    assert_eq!(next.editor.tool_options(), expected);
}
