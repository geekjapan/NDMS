// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn note_rect(output: &egui::FullOutput, fill: egui::Color32) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == fill => Some(rect.rect),
            _ => None,
        })
        .expect("visible fixture note")
}

fn has_label(output: &egui::FullOutput, name: &str) -> bool {
    output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == name))
}

#[test]
fn piano_row_zoom_wheel_and_pinch_keep_the_anchor_and_filter_short_labels() {
    let (session, ctx) = fixture();
    let assets = Assets::load(session.document(), &ctx);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let selection = Selection {
        track: track.id,
        clip: Some(0),
    };
    let color = track_color(track.color).gamma_multiply(0.8);
    let mut editor = Editor {
        label_all_notes: true,
        ..Default::default()
    };
    let mut tick = 0;
    let mut frame = |modifiers, events| {
        tick += 1;
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 360.0))),
                time: Some(f64::from(tick) / 60.0),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(
                        editor
                            .show(ui, &session, &song, &assets, Some(selection), 0.0)
                            .is_empty()
                    );
                });
            },
        )
    };

    let initial = frame(Modifiers::NONE, vec![]);
    let original = note_rect(&initial, color);
    assert_eq!(original.height(), 11.0);
    assert!(has_label(&initial, "C4"));
    assert!(has_label(&initial, "C♯4"));
    let pointer = original.center();
    frame(Modifiers::NONE, vec![Event::PointerMoved(pointer)]);

    let shrunk = frame(Modifiers::ALT, vec![Event::Zoom(0.7)]);
    let note = note_rect(&shrunk, color);
    assert!((note.height() - 7.1).abs() < 0.001);
    assert!((note.center().y - pointer.y).abs() < 0.001);
    assert_eq!(note.x_range(), original.x_range());
    assert!(has_label(&shrunk, "C4"));
    assert!(!has_label(&shrunk, "C♯4"));
    assert!(!has_label(&shrunk, "B3"));

    let modifiers = Modifiers::CTRL | Modifiers::ALT;
    let wheel = |notches| Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: vec2(0.0, notches),
        modifiers,
    };
    let first_step = frame(modifiers, vec![wheel(-1.0)]);
    assert!((note_rect(&first_step, color).height() - (9.1 / 1.2 - 2.0)).abs() < 0.001);
    let lower_bound = frame(modifiers, vec![wheel(-2.0)]);
    let smallest = note_rect(&lower_bound, color);
    assert_eq!(smallest.height(), 4.0);
    assert!((smallest.center().y - pointer.y).abs() < 0.001);
    assert_eq!(smallest.x_range(), original.x_range());

    let after_release = frame(Modifiers::NONE, vec![]);
    assert_eq!(note_rect(&after_release, color), smallest);

    for _ in 0..60 {
        frame(Modifiers::NONE, vec![]);
    }
    let row_zoom = note_rect(&frame(modifiers, vec![wheel(3.0)]), color);
    assert!(row_zoom.height() > smallest.height());
    assert_eq!(row_zoom.x_range(), smallest.x_range());
    let expanded = frame(Modifiers::ALT, vec![Event::Zoom(1.5)]);
    let row_zoom = note_rect(&expanded, color);
    assert!((row_zoom.center().y - pointer.y).abs() < 0.001);
    assert!(has_label(&expanded, "C4"));
    assert!(has_label(&expanded, "C♯4"));
    assert!(has_label(&expanded, "B3"));
    let time_zoom = note_rect(
        &frame(
            Modifiers::CTRL,
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -1.0),
                modifiers: Modifiers::CTRL,
            }],
        ),
        color,
    );
    assert!(time_zoom.width() < row_zoom.width());
    assert_eq!(time_zoom.y_range(), row_zoom.y_range());
    assert!(!session.can_undo());
}

#[test]
fn piano_row_zoom_key_drag_and_note_drag_use_the_same_row_geometry() {
    let (session, ctx) = fixture();
    let assets = Assets::load(session.document(), &ctx);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let selection = Selection {
        track: track.id,
        clip: Some(0),
    };
    let color = track_color(track.color).gamma_multiply(0.8);
    let mut editor = Editor::default();
    let mut tick = 0;
    let mut frame = |events| {
        tick += 1;
        edit_frame(
            &ctx,
            tick,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            events,
        )
    };

    let (initial, _) = frame(vec![]);
    let original = note_rect(&initial, color);
    let key = initial
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.rect.width() == PIANO_GUTTER - 1.0
                    && (rect.rect.center().y - original.center().y).abs() < 1.0 =>
            {
                Some(pos2(rect.rect.center().x, original.center().y))
            }
            _ => None,
        })
        .expect("C4 piano key");
    frame(vec![Event::PointerMoved(key)]);
    assert!(frame(vec![click(key, true)]).1.is_empty());

    let (before_slop, edits) = frame(vec![Event::PointerMoved(key + vec2(0.0, 3.0))]);
    assert!(edits.is_empty());
    assert_eq!(note_rect(&before_slop, color), original);

    let end = key + vec2(0.0, 140.0);
    let (during, edits) = frame(vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    assert_eq!(
        during.platform_output.cursor_icon,
        egui::CursorIcon::ResizeVertical
    );
    let taller = note_rect(&during, color);
    assert_eq!(taller.height(), 34.0);
    assert!((taller.center().y - original.center().y).abs() < 0.001);

    let (up, edits) = frame(vec![click(end, false)]);
    assert!(edits.is_empty());
    assert_ne!(
        up.platform_output.cursor_icon,
        egui::CursorIcon::ResizeVertical
    );
    assert_eq!(note_rect(&up, color), taller);

    frame(vec![Event::PointerMoved(taller.center())]);
    let (point_scroll, edits) = frame(vec![Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 3.0),
        modifiers: Modifiers::NONE,
    }]);
    assert!(edits.is_empty());
    let after_point = note_rect(&point_scroll, color);
    assert!((after_point.top() - taller.top() - 3.0).abs() < 0.001);

    let (line_scroll, edits) = frame(vec![
        Event::PointerMoved(pos2(key.x, after_point.center().y)),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            modifiers: Modifiers::NONE,
        },
    ]);
    assert!(edits.is_empty());
    assert!(note_rect(&line_scroll, color).top() > after_point.top());
    let mut settled = line_scroll;
    for _ in 0..60 {
        settled = frame(vec![]).0;
    }
    let settled_note = note_rect(&settled, color);
    assert!((settled_note.top() - after_point.top() - 40.0).abs() < 0.01);
    assert_eq!(settled_note.height(), taller.height());
    assert_eq!(settled_note.x_range(), taller.x_range());

    let note = settled_note.center();
    frame(vec![Event::PointerMoved(note)]);
    assert!(frame(vec![click(note, true)]).1.is_empty());
    let move_to = note + vec2(0.0, -36.0);
    assert!(frame(vec![Event::PointerMoved(move_to)]).1.is_empty());
    let (_, edits) = frame(vec![click(move_to, false)]);
    assert!(matches!(
        edits.as_slice(),
        [Command::SetNotePitch { pitch: 61, .. }]
    ));
}

#[test]
fn piano_row_zoom_keeps_folded_drum_names_and_limits_note_placement() {
    use ndms_racks::{Chain, RackKind, RackState};

    let (source, ctx) = fixture();
    let mut rack = RackState::empty(RackKind::Drum);
    rack.chains = vec![Chain {
        trigger: 61,
        name: "Test pad".into(),
        ..Default::default()
    }];
    let (document, state) = source
        .document()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({"kind": 4, "state": state});
    manifest["tracks"][0]["pianoFold"] = json!(true);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let assets = Assets::load(session.document(), &ctx);
    let song = Song::read(&session, &assets);
    let track = &song.tracks[0];
    let selection = Selection {
        track: track.id,
        clip: Some(0),
    };
    let color = track_color(track.color).gamma_multiply(0.8);
    let mut editor = Editor {
        single_click_adds_note: true,
        label_all_notes: true,
        ..Default::default()
    };
    let mut tick = 0;
    let mut frame = |events| {
        tick += 1;
        edit_frame(
            &ctx,
            tick,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            events,
        )
    };

    let loaded = (0..100)
        .find_map(|_| {
            let (output, _) = frame(vec![]);
            if has_label(&output, "Test pad") {
                Some(output)
            } else {
                std::thread::sleep(std::time::Duration::from_millis(1));
                None
            }
        })
        .expect("folded drum pad is visible");
    let key = loaded
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.rect.width() == 95.0
                    && rect.fill == role_color("KeyBlack", themed(WELL)) =>
            {
                Some(rect.rect.center())
            }
            _ => None,
        })
        .expect("named pad on its own row");
    frame(vec![Event::PointerMoved(key)]);
    assert!(frame(vec![click(key, true)]).1.is_empty());
    let end = key - vec2(0.0, 90.0);
    let (shrunk, commands) = frame(vec![Event::PointerMoved(end)]);
    assert!(commands.is_empty());
    assert!(has_label(&shrunk, "Test pad"));
    let note = note_rect(&shrunk, color);
    assert_eq!(note.height(), 4.0);
    assert!(frame(vec![click(end, false)]).1.is_empty());

    let below = note.center() + vec2(0.0, 13.0);
    frame(vec![Event::PointerMoved(below), click(below, true)]);
    assert!(frame(vec![click(below, false)]).1.is_empty());

    let pad = pos2(note.right() + 30.0, note.center().y - 6.0);
    frame(vec![Event::PointerMoved(pad), click(pad, true)]);
    let (_, edits) = frame(vec![click(pad, false)]);
    assert!(matches!(
        edits.as_slice(),
        [Command::CreateNote { pitch: 61, .. }]
    ));
}
