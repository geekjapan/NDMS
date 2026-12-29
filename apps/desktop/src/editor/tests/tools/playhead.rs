// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

impl Roll {
    fn transport_frame(
        &mut self,
        position: f64,
        events: Vec<Event>,
    ) -> (Option<f64>, Vec<Command>) {
        self.tick += 1;
        let mut commands = Vec::new();
        let song = Song::read(&self.session, &self.assets);
        let _ = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
                time: Some(f64::from(self.tick) / 60.),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &self.assets,
                        Some(self.selection),
                        EditorTransport {
                            beat: position,
                            arrangement: Some(&mut Arrangement::default()),
                            recording: None,
                        },
                    );
                });
            },
        );
        (self.editor.take_seek(), commands)
    }
}

#[test]
fn playhead_scrubs_only_empty_space_and_preserves_selected_notes_and_history() {
    let mut roll = Roll::new();
    let note = roll.at(1., 60);
    let empty = roll.at(1., 61);
    let end = roll.at(2.03, 61);
    roll.click(note, Modifiers::NONE);
    let selected = roll.editor.selected_notes.clone();
    assert!(!selected.is_empty());
    let mut scrub = |events| {
        let (seek, edits) = roll.transport_frame(1., events);
        assert!(edits.is_empty());
        seek
    };
    assert_eq!(
        scrub(vec![Event::PointerMoved(empty), click(empty, true)]),
        None
    );
    assert_eq!(
        scrub(vec![Event::PointerMoved(empty + vec2(2., 12.))]),
        None
    );
    assert_eq!(scrub(vec![Event::PointerMoved(end)]), Some(2.));
    assert_eq!(
        scrub(vec![Event::PointerMoved(pos2(1800., end.y))]),
        Some(4.)
    );
    assert_eq!(scrub(vec![click(pos2(0., end.y), false)]), Some(0.));
    assert_eq!(roll.editor.selected_notes, selected);
    assert!(!roll.session.can_undo());
    roll.transport_frame(1., vec![Event::PointerMoved(note), click(note, true)]);
    assert_eq!(
        roll.transport_frame(1., vec![Event::PointerMoved(end)]).0,
        None
    );
    let (seek, edits) = roll.transport_frame(1., vec![click(end, false)]);
    assert_eq!(seek, None);
    assert!(
        edits
            .iter()
            .any(|edit| matches!(edit, Command::MoveNote { .. }))
    );
}

#[test]
fn playhead_alt_bypasses_snap_and_escape_ends_capture_without_drawing() {
    let mut roll = Roll::new();
    roll.editor.single_click_adds_note = true;
    let empty = roll.at(2., 61);
    let target = roll.at(2.04, 61);
    let mut down = click(empty, true);
    if let Event::PointerButton { modifiers, .. } = &mut down {
        *modifiers = Modifiers::ALT;
    }
    roll.transport_frame(2., vec![Event::PointerMoved(empty), down]);
    let (seek, _) = roll.transport_frame(2., vec![Event::PointerMoved(target)]);
    assert!((seek.unwrap() - 2.04).abs() < 1e-5);
    roll.transport_frame(2., vec![press(Key::Escape)]);
    assert_eq!(
        roll.transport_frame(2., vec![Event::PointerMoved(empty), click(empty, false)]),
        (None, vec![])
    );
    roll.transport_frame(2., vec![click(empty, true)]);
    let (seek, edits) = roll.transport_frame(2., vec![click(empty, false)]);
    assert_eq!(seek, None);
    assert!(matches!(
        edits.as_slice(),
        [Command::CreateNote { pitch: 61, .. }]
    ));
}

#[test]
fn ruler_seeks_in_arrangement_beats_and_shift_keeps_marquee_on_the_line() {
    let mut roll = Roll::new();
    roll.selection.clip = Some(1);
    roll.transport_frame(5., vec![]);
    let line = roll.at(1., 61);
    let mut down = click(line, true);
    if let Event::PointerButton { modifiers, .. } = &mut down {
        *modifiers = Modifiers::SHIFT;
    }
    roll.transport_frame(5., vec![Event::PointerMoved(line), down]);
    let end = roll.at(2., 58);
    assert_eq!(
        roll.transport_frame(5., vec![Event::PointerMoved(end)]).0,
        None
    );
    assert_eq!(roll.transport_frame(5., vec![click(end, false)]).0, None);
    let ruler = roll.at(2., 64) - vec2(0., PITCH_ROW * 0.5 + TIME_HEADER * 0.5);
    assert_eq!(
        roll.transport_frame(5., vec![Event::PointerMoved(ruler), click(ruler, true)])
            .0,
        Some(6.)
    );
    assert_eq!(roll.transport_frame(6., vec![click(ruler, false)]).0, None);
}
