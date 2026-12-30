// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn selected_roll(looped: bool, linked: bool) -> Roll {
    roll_with_clips(looped, linked, |_| [(0, 1), (1, 0)])
}

pub(super) fn roll_with_clips(
    looped: bool,
    linked: bool,
    edit: impl FnOnce(&mut Value) -> [(usize, usize); 2],
) -> Roll {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    let mut first = json!({
        "name": "Opening", "startBeat": 2, "lengthBeats": 4,
        "notes": [
            {"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.8},
            {"pitch": 62, "start": 3.5, "length": 0.5, "velocity": 0.7,
             "extension": {"seam": "untouched"}, "mpe": {"pressure": [0.25, 0.5]}}
        ]
    });
    let mut repeat = json!({
        "name": "Repeat", "startBeat": 6, "lengthBeats": 4,
        "notes": [{"pitch": 58, "start": 1.25, "length": 0.5, "velocity": 0.7}]
    });
    if looped {
        repeat["loop"] = json!({"begin":1, "end":3, "offset":1, "duration":4});
    }
    if linked {
        repeat["notes"] = first["notes"].clone();
        first["clipSourceId"] = json!(7);
        repeat["clipSourceId"] = json!(7);
    }
    manifest["tracks"][0]["midiClips"] = json!([first, repeat]);
    manifest["tracks"][1] = json!({
        "type": 1, "name": "Other track",
        "midiClips": [
            {"name":"Second","startBeat":8,"lengthBeats":3,"notes":[
                {"pitch":63,"start":0.25,"length":0.5,"velocity":0.7},
                {"pitch":59,"start":1.25,"length":0.25,"velocity":0.8}
            ]},
            {"name":"Untouched","startBeat":12,"lengthBeats":2,"notes":[
                {"pitch":60,"start":0.5,"length":0.5,"velocity":0.9}
            ]}
        ]
    });
    let additional = edit(&mut manifest);
    roll.session = ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
    let song = Song::read(&roll.session, &roll.assets);
    roll.selection = Selection {
        track: song.tracks[0].id,
        clip: Some(0),
    };
    roll.editor.tool_clips = additional
        .into_iter()
        .map(|(track, index)| {
            let track = &song.tracks[track];
            (
                clip_id(&roll.session, track, index).unwrap(),
                Selection {
                    track: track.id,
                    clip: Some(index),
                },
            )
        })
        .collect();
    roll
}

pub(super) fn grid(roll: &mut Roll) -> (Rect, Vec<egui::epaint::ClippedShape>) {
    let (output, commands) = roll.frame(Vec::new());
    assert!(commands.is_empty());
    let tree = output.platform_output.accesskit_update.unwrap();
    let bounds = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            node.label()
                .filter(|label| label.starts_with("Piano roll, 3 clips"))?;
            node.bounds()
        })
        .expect("the three-clip roll");
    (
        Rect::from_min_max(
            pos2(bounds.x0 as f32 + PIANO_GUTTER, bounds.y0 as f32),
            pos2(bounds.x1 as f32, bounds.y1 as f32),
        ),
        output.shapes,
    )
}

pub(super) fn at(grid: Rect, beat: f32, pitch: u8) -> Pos2 {
    pos2(
        grid.left() + beat / 11.0 * grid.width(),
        grid.top() + (f32::from(64 - pitch) + 0.5) * PITCH_ROW,
    )
}

fn key(roll: &mut Roll, key: Key, modifiers: Modifiers) -> Vec<Command> {
    let event = |pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    roll.frame(vec![event(true), event(false)]).1
}

#[test]
fn marquee_selects_on_the_arrangement_axis_and_group_motion_previews_and_undoes_once() {
    let mut roll = selected_roll(false, false);
    let before = roll.session.document().manifest().clone();
    let (grid, shapes) = grid(&mut roll);
    let first = at(grid, 2.625, 60);
    let second = at(grid, 8.375, 63);
    let song = Song::read(&roll.session, &roll.assets);
    for (pos, track) in [(first, 0), (second, 1)] {
        let tone = track_color(song.tracks[track].color).gamma_multiply(0.8);
        assert!(shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(note) if note.fill == tone && note.rect.contains(pos))
        }));
    }
    assert!(roll.click(first, Modifiers::NONE).is_empty());
    let marquee_start = at(grid, 8.0, 64);
    let marquee_end = at(grid, 8.95, 62);
    assert!(
        roll.button(
            marquee_start,
            PointerButton::Primary,
            true,
            Modifiers::SHIFT
        )
        .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerMoved(marquee_end)])
            .1
            .is_empty()
    );
    assert!(
        roll.button(marquee_end, PointerButton::Primary, false, Modifiers::SHIFT)
            .is_empty()
    );

    let stamp = roll.session.stamp();
    let dropped = at(grid, 3.125, 61);
    assert!(
        roll.button(first, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(dropped)]).1.is_empty());
    let (_, preview) = roll
        .editor
        .piano_preview(stamp)
        .expect("a live group preview");
    let candidate = roll.session.preview(stamp, preview).unwrap();
    let expected = candidate.document().manifest().clone();
    let mut renderer = ndms_engine::Renderer::prepare(roll.session.document(), 48_000).unwrap();
    let sounding = renderer.observe_instruments().unwrap().unwrap();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let (mut control, mut endpoint) = ndms_realtime::connect(renderer, graph);
    control
        .preview_midi(
            graph,
            ndms_engine::MidiPreview::prepare(candidate.document(), 48_000.0).unwrap(),
        )
        .unwrap();
    let mut audio = [[0.0; 2]; 128];
    endpoint.process(&mut audio);
    control.play();
    for (track, sample, note) in [(0, 75_000, [1 << 61, 0]), (1, 213_000, [0, 1])] {
        control.seek(sample);
        endpoint.process(&mut audio);
        assert_eq!(sounding.sounding_notes(track), Some(note));
        assert!(audio.iter().flatten().any(|sample| sample.abs() > 1e-3));
    }
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
    for (track, local_start, pitch) in [(0, 1.0, 61), (1, 0.75, 64)] {
        let notes = &expected["tracks"][track]["midiClips"][0]["notes"];
        assert_eq!(notes[0]["start"], local_start);
        assert_eq!(notes[0]["pitch"], pitch);
        assert_eq!(
            notes[1],
            before["tracks"][track]["midiClips"][0]["notes"][1]
        );
        assert_eq!(
            expected["tracks"][track]["midiClips"][1],
            before["tracks"][track]["midiClips"][1]
        );
    }
    let edits = roll.button(dropped, PointerButton::Primary, false, Modifiers::NONE);
    assert!(roll.editor.piano_preview(stamp).is_none());
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn seam_move_keeps_identity_and_seam_copy_selects_the_new_note() {
    let mut roll = selected_roll(false, false);
    let (grid, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    let source = roll.ids(0)[1];
    let anchor = at(grid, 5.625, 62);
    let dropped = at(grid, 6.625, 62);
    let edits = roll.stroke(&[anchor, dropped]);
    roll.apply(&edits);
    assert_eq!(roll.ids(1)[0], source);
    let mut expected = before["tracks"][0]["midiClips"][0]["notes"][1].clone();
    expected["start"] = json!(0.5);
    assert_eq!(roll.notes(1)[0], expected);
    assert_eq!(roll.notes(0).len(), 1);
    let edits = key(&mut roll, Key::ArrowUp, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(1)[0]["pitch"], 63);
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);

    assert!(roll.click(anchor, Modifiers::NONE).is_empty());
    let edits = key(&mut roll, Key::D, Modifiers::COMMAND);
    roll.apply(&edits);
    assert_eq!(roll.ids(0)[1], source);
    assert_eq!(roll.notes(1)[1]["start"], 0.0);
    assert_eq!(roll.notes(1)[1]["extension"], expected["extension"]);
    let edits = key(&mut roll, Key::Delete, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
}

#[test]
fn stale_drag_is_discarded_and_locked_notes_are_excluded_from_select_all() {
    let mut roll = selected_roll(false, false);
    let (grid, _) = grid(&mut roll);
    let stamp = roll.session.stamp();
    let before = roll.session.document().manifest().clone();
    let note = at(grid, 2.625, 60);
    let destination = at(grid, 3.625, 60);
    assert!(
        roll.button(note, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerMoved(destination)])
            .1
            .is_empty()
    );
    assert!(roll.editor.piano_preview(stamp).is_some());
    let other = roll.session.track_id(1).unwrap();
    roll.session
        .apply(
            stamp,
            &[Command::SetVolume {
                track: other,
                value: 0.5,
            }],
        )
        .unwrap();
    assert!(
        roll.button(destination, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert_eq!(
        roll.session.document().manifest()["tracks"][0],
        before["tracks"][0]
    );
    roll.undo();

    let tree = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    let lock = tree
        .nodes
        .iter()
        .filter_map(|(_, node)| {
            (node.label() == Some("Lock clip"))
                .then(|| node.bounds())
                .flatten()
        })
        .min_by(|a, b| a.x0.total_cmp(&b.x0))
        .unwrap();
    let lock = pos2(
        ((lock.x0 + lock.x1) * 0.5) as f32,
        ((lock.y0 + lock.y1) * 0.5) as f32,
    );
    assert!(roll.click(lock, Modifiers::NONE).is_empty());
    assert!(
        roll.stroke(&[at(grid, 5.625, 62), at(grid, 6.625, 62)])
            .is_empty()
    );
    assert!(roll.click(note, Modifiers::NONE).is_empty());
    key(&mut roll, Key::A, Modifiers::COMMAND);
    let edits = key(&mut roll, Key::Delete, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(
        roll.notes(1),
        array(&before["tracks"][0]["midiClips"][1]["notes"])
    );
    assert!(roll.notes(0).is_empty());
    assert_eq!(
        roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"],
        json!([])
    );
    roll.undo();
}

#[test]
fn a_loop_repetition_uses_its_local_beat_and_linked_note_sweeps_apply_once() {
    let mut roll = selected_roll(true, false);
    let (canvas, shapes) = grid(&mut roll);
    let tone =
        track_color(Song::read(&roll.session, &roll.assets).tracks[0].color).gamma_multiply(0.8);
    for beat in [7.5, 9.5] {
        let point = at(canvas, beat, 58);
        assert!(shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(note) if note.fill == tone && note.rect.contains(point))
        }));
    }
    assert!(roll.control("Repeat").1.is_empty());
    assert!(roll.frame(Vec::new()).1.is_empty());
    let before = roll.session.document().manifest().clone();
    let focus = at(canvas, 7.5, 58);
    assert!(roll.click(focus, Modifiers::NONE).is_empty());
    roll.choose(Key::Num2);
    let place = at(canvas, 6.5, 61);
    let edits = roll.click(place, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(1)[1]["start"], 2.5);
    assert_eq!(roll.notes(1)[1]["pitch"], 61);
    assert_eq!(
        roll.session.document().manifest()["tracks"][0]["midiClips"][0],
        before["tracks"][0]["midiClips"][0]
    );
    roll.undo();

    let mut roll = selected_roll(false, true);
    let (canvas, _) = grid(&mut roll);
    let first = at(canvas, 2.625, 60);
    let linked = at(canvas, 6.625, 60);
    assert!(roll.click(first, Modifiers::NONE).is_empty());
    roll.choose(Key::Num5);
    let edits = roll.stroke(&[first, linked]);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 1);
    assert_eq!(roll.notes(1).len(), 1);
    assert_eq!(roll.notes(0)[0]["pitch"], 62);
    assert_eq!(roll.notes(1)[0]["pitch"], 62);
    roll.undo();
}

#[test]
fn quantize_and_clip_transforms_share_canvas_note_selection_across_tracks() {
    let mut roll = selected_roll(false, false);
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    // Walk both notes by a 1/32 before using the independent 1/16 Quantize step.
    roll.editor.grid_settings =
        serde_json::from_value(json!({"auto":false,"fixed":0,"snap":false})).unwrap();
    let first = at(canvas, 2.625, 60);
    let second = at(canvas, 8.375, 63);
    assert!(roll.click(first, Modifiers::NONE).is_empty());
    assert!(roll.click(second, Modifiers::SHIFT).is_empty());
    let edits = key(&mut roll, Key::ArrowRight, Modifiers::NONE);
    roll.apply(&edits);
    for (track, start) in [(0, 0.625), (1, 0.375)] {
        assert_eq!(
            roll.session.document().manifest()["tracks"][track]["midiClips"][0]["notes"][0]["start"],
            start
        );
    }
    let edits = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&edits);
    for (track, start) in [(0, 0.5), (1, 0.5)] {
        let notes = &roll.session.document().manifest()["tracks"][track]["midiClips"][0]["notes"];
        assert_eq!(notes[0]["start"], start);
        assert_eq!(
            notes[1],
            before["tracks"][track]["midiClips"][0]["notes"][1]
        );
    }
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();

    roll.generate("Span", true);
    let stamp = roll.session.stamp();
    let (_, edits) = roll
        .editor
        .piano_preview(stamp)
        .expect("both selected notes are previewed");
    let preview = roll.session.preview(stamp, edits).unwrap();
    for (track, duration) in [(0, 3.5), (1, 2.75)] {
        let clip = &preview.document().manifest()["tracks"][track]["midiClips"][0];
        assert_eq!(clip["notes"][0]["length"], duration);
        assert_eq!(
            clip["notes"][1],
            before["tracks"][track]["midiClips"][0]["notes"][1]
        );
    }
    let (_, edits) = roll.control("Apply");
    roll.apply(&edits);
    assert_eq!(
        roll.session.document().manifest(),
        preview.document().manifest()
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn a_mute_stroke_previews_and_commits_cross_track_hits_as_one_edit() {
    let mut roll = selected_roll(false, false);
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    let first = at(canvas, 2.625, 60);
    let second = at(canvas, 8.375, 63);
    assert!(roll.click(first, Modifiers::NONE).is_empty());
    roll.choose(Key::Num7);
    let stamp = roll.session.stamp();
    assert!(
        roll.button(first, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    for point in [at(canvas, 2.625, 57), at(canvas, 8.375, 57), second] {
        assert!(roll.frame(vec![Event::PointerMoved(point)]).1.is_empty());
    }
    let (_, edits) = roll
        .editor
        .piano_preview(stamp)
        .expect("mute-stroke audition");
    let preview = roll.session.preview(stamp, edits).unwrap();
    let expected = preview.document().manifest();
    for track in [0, 1] {
        let notes = &expected["tracks"][track]["midiClips"][0]["notes"];
        assert_eq!(notes[0]["muted"], true);
        assert_eq!(
            notes[1],
            before["tracks"][track]["midiClips"][0]["notes"][1]
        );
        assert_eq!(
            expected["tracks"][track]["midiClips"][1],
            before["tracks"][track]["midiClips"][1]
        );
    }

    roll.choose(Key::Escape);
    assert!(roll.editor.piano_preview(stamp).is_none());
    assert!(
        roll.button(second, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
    let edits = roll.stroke(&[first, at(canvas, 2.625, 57), at(canvas, 8.375, 57), second]);
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), expected);
    roll.undo();
}

#[test]
fn the_arrangement_double_click_opens_selected_clips_in_the_dock_and_detached_editor() {
    let fixture = selected_roll(false, false);
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.set_embed_viewports(true);
    ctx.enable_accesskit();
    let mut app = crate::Desktop::empty(None, Vec::new());
    app.workspace = Some(crate::Workspace::new(
        fixture.session.document().clone(),
        &ctx,
        false,
    ));
    app.settings.current.open_detail_on_select = false;
    app.show_mixer = false;
    let mut tick = 0;
    let mut frame = |app: &mut crate::Desktop, events, modifiers| {
        tick += 1;
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 900.0))),
                time: Some(f64::from(tick) / 60.0),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.shortcuts(ctx, &mut actions);
                app.draw(ctx, &mut actions);
                for action in actions {
                    app.dispatch(action, ctx);
                }
            },
        )
    };
    let initial = frame(&mut app, Vec::new(), Modifiers::NONE)
        .platform_output
        .accesskit_update
        .unwrap();
    let clip = |name| {
        let bounds = initial
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(name))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        )
    };
    let mut click = |app: &mut crate::Desktop, pos, modifiers| {
        for pressed in [true, false] {
            frame(
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
                modifiers,
            );
        }
    };
    for (name, modifiers) in [
        ("Opening", Modifiers::NONE),
        ("Repeat", Modifiers::SHIFT),
        // This was a second Shift-click. Nota's replaces the selection (ArrangementView.cs
        // line 2058), and Command-click adds to it (ArrangementView.LaneControl.cs line 741).
        ("Second", Modifiers::COMMAND),
    ] {
        click(&mut app, clip(name), modifiers);
    }
    assert!(!app.editor_visible);
    click(&mut app, clip("Opening"), Modifiers::NONE);
    click(&mut app, clip("Opening"), Modifiers::NONE);
    assert!(app.editor_visible);
    let dock = frame(&mut app, Vec::new(), Modifiers::NONE)
        .platform_output
        .accesskit_update
        .unwrap();
    let multi = |tree: &TreeUpdate| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Piano roll, 3 clips, 0 notes selected"))
    };
    assert!(multi(&dock));
    let float = dock
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Float"))
        .unwrap()
        .0;
    frame(
        &mut app,
        vec![Event::AccessKitActionRequest(ActionRequest {
            target: float,
            action: Action::Click,
            data: None,
        })],
        Modifiers::NONE,
    );
    let detached = frame(&mut app, Vec::new(), Modifiers::NONE);
    assert!(app.workspace.as_ref().unwrap().editor.is_floating());
    assert!(
        detached
            .viewport_output
            .keys()
            .all(|id| *id == egui::ViewportId::ROOT)
    );
    assert!(multi(&detached.platform_output.accesskit_update.unwrap()));
    app.toggle_palette(&ctx);
    frame(&mut app, Vec::new(), Modifiers::NONE);
    frame(
        &mut app,
        vec![Event::Text("toggle clip editor track mode".into())],
        Modifiers::NONE,
    );
    frame(&mut app, vec![press(Key::Enter)], Modifiers::NONE);
    let track_mode = frame(&mut app, Vec::new(), Modifiers::NONE);
    let tree = track_mode.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Piano roll, 2 clips, 0 notes selected"))
    );
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Hide reference notes for Other track"))
    );
    assert!(app.settings.current.clip_panel.track_mode);
}

#[test]
fn seam_uses_the_active_destination_when_clips_overlap() {
    let mut roll = roll_with_clips(false, false, |manifest| {
        let clips = manifest["tracks"][0]["midiClips"].as_array_mut().unwrap();
        clips[1]["startBeat"] = json!(5);
        clips[1]["lengthBeats"] = json!(6);
        clips.push(json!({"name":"Overlap", "startBeat":6, "lengthBeats":5, "notes":[]}));
        [(0, 1), (0, 2)]
    });
    let (canvas, _) = grid(&mut roll);
    assert!(roll.control("Repeat").1.is_empty());
    let (canvas_after, _) = grid(&mut roll);
    assert_eq!(canvas_after, canvas);
    let previous = roll.notes(0)[1].clone();
    let edits = roll.stroke(&[at(canvas, 5.625, 62), at(canvas, 6.625, 62)]);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 1);
    assert_eq!(roll.notes(1)[0]["start"], 1.5);
    assert_eq!(roll.notes(1)[0]["length"], previous["length"]);
    assert!(roll.notes(2).is_empty());
    roll.undo();
}

#[test]
fn seam_arrow_steps_cross_in_both_directions_with_the_whole_selection() {
    let mut roll = selected_roll(false, false);
    roll.editor.grid_settings = serde_json::from_value(json!({"auto":false, "fixed":0})).unwrap();
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    let moved = roll.ids(0)[1];
    assert!(
        roll.click(at(canvas, 5.625, 62), Modifiers::NONE)
            .is_empty()
    );
    assert!(
        roll.click(at(canvas, 8.375, 63), Modifiers::SHIFT)
            .is_empty()
    );
    let edits = key(&mut roll, Key::ArrowRight, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.ids(1)[0], moved);
    assert_eq!(roll.notes(1)[0]["start"], 0.0);
    assert_eq!(roll.notes(1)[0]["length"], 0.5);
    let other = &roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"][0];
    assert_eq!(other["start"], 0.75);
    assert_eq!(other["length"], 0.5);
    let edits = key(&mut roll, Key::ArrowLeft, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.ids(0)[1], moved);
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
}

#[test]
fn draw_uses_the_unsnapped_clip_owner_and_rejects_gaps() {
    let mut roll = roll_with_clips(false, false, |manifest| {
        manifest["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(3.95);
        [(0, 1), (1, 0)]
    });
    roll.editor.grid_settings = serde_json::from_value(json!({"auto":false, "fixed":0})).unwrap();
    let (canvas, _) = grid(&mut roll);
    assert!(
        roll.click(at(canvas, 2.625, 60), Modifiers::NONE)
            .is_empty()
    );
    roll.choose(Key::Num2);
    assert!(roll.click(at(canvas, 5.97, 61), Modifiers::NONE).is_empty());
    let edits = roll.click(at(canvas, 5.94, 61), Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), 3);
    assert_eq!(roll.notes(1).len(), 1);
    let start = roll.notes(0)[2]["start"].as_f64().unwrap();
    let length = roll.notes(0)[2]["length"].as_f64().unwrap();
    assert!((start - 3.94).abs() < 1e-6);
    assert!((start + length - 3.95).abs() < 1e-6);
    roll.undo();
}

#[test]
fn quantize_uses_the_loop_occurrence_on_the_arrangement_axis() {
    let mut roll = roll_with_clips(true, false, |manifest| {
        let clip = &mut manifest["tracks"][0]["midiClips"][1];
        clip["loop"] = json!({"begin":0.1,"end":1.1,"offset":0,"duration":4});
        clip["notes"] = json!([
            {"pitch":58, "start":0.35, "length":0.25},
            {"pitch":59, "start":0.411, "length":0.25}
        ]);
        [(0, 1), (1, 0)]
    });
    let (canvas, _) = grid(&mut roll);
    assert!(
        roll.click(at(canvas, 6.25 + 0.03, 58), Modifiers::NONE)
            .is_empty()
    );
    assert!(key(&mut roll, Key::Q, Modifiers::NONE).is_empty());
    assert!(roll.click(at(canvas, 6.35, 59), Modifiers::NONE).is_empty());
    let edits = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(1)[0]["start"], 0.35);
    assert!((roll.notes(1)[1]["start"].as_f64().unwrap() - 0.35).abs() < 1e-9);
    roll.undo();
}

#[test]
fn short_phased_loop_select_all_deletes_only_arranged_source_notes() {
    let mut roll = roll_with_clips(true, false, |manifest| {
        let clip = &mut manifest["tracks"][0]["midiClips"][1];
        clip["lengthBeats"] = json!(1);
        clip["loop"] = json!({"begin":0,"end":4,"offset":2,"duration":1});
        clip["notes"] = json!([
            {"pitch":58,"start":0.5,"length":0.25},
            {"pitch":59,"start":2.5,"length":0.25},
            {"pitch":60,"start":3.5,"length":0.25}
        ]);
        [(0, 1), (1, 0)]
    });
    let original = roll.notes(1).to_vec();
    let (canvas, _) = grid(&mut roll);
    assert!(
        roll.click(at(canvas, 2.625, 60), Modifiers::NONE)
            .is_empty()
    );
    assert!(key(&mut roll, Key::A, Modifiers::COMMAND).is_empty());
    let edits = key(&mut roll, Key::Delete, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(1), &[original[0].clone(), original[2].clone()]);
    roll.undo();

    // The lanes stay below a repeated loop (PianoRollView.Controllers.cs:211-219).
    assert!(roll.control("Lanes").1.is_empty());
    assert!(roll.control("Repeat").1.is_empty());
    assert!(roll.control("+ lane").1.is_empty());
    let contains_controller = |output: &egui::FullOutput| {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.label()
                    .is_some_and(|label| label.contains("controller lane"))
            })
    };
    assert!(contains_controller(&roll.frame(Vec::new()).0));
    assert!(roll.control("MPE & CC").1.is_empty());
    assert!(contains_controller(&roll.frame(Vec::new()).0));
}

/// The lanes edit the active clip whatever the set is (PianoRollView.Controllers.cs:211-219). They
/// show the first pass of the loop, under its notes.
#[test]
fn f0706_the_controller_lane_of_a_shifted_loop_lines_up_with_the_notes() {
    let mut roll = roll_with_clips(true, false, |manifest| {
        manifest["tracks"][0]["midiClips"][0] = json!({
            "name": "Repeat", "startBeat": 2, "lengthBeats": 4,
            "loop": {"begin":0,"end":4,"offset":2,"duration":4},
            "notes": [{"pitch":60,"start":2.5,"length":0.5,"velocity":0.8}],
            "controllers": [{"ctl":1,"channel":0,"beats":[2.5],"values":[0.5]}]
        });
        [(0, 1), (1, 0)]
    });
    let other = roll.session.document().manifest()["tracks"][0]["midiClips"][1].clone();
    assert!(roll.control("Lanes").1.is_empty());
    assert!(roll.control("+ lane").1.is_empty());
    roll.editor.controller_lanes.resize(0, 56.0);
    let (canvas, _) = grid(&mut roll);
    let (output, _) = roll.frame(Vec::new());
    let lane = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(_, node)| {
            node.label()?
                .contains("controller lane")
                .then(|| node.bounds())?
        })
        .expect("the controller lane");
    let lane = Rect::from_min_max(
        pos2(lane.x0 as f32, lane.y0 as f32),
        pos2(lane.x1 as f32, lane.y1 as f32),
    );
    // The clip starts at beat 2, so source beat 2.5 is at beat 2.5 of the roll.
    let note = canvas.left() + canvas.width() * 2.5 / 11.0;
    let point = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Circle(mark)
                if lane.contains(mark.center) && (mark.center.x - note).abs() < 1.0 =>
            {
                Some(mark.center)
            }
            _ => None,
        })
        .expect("the controller point below its note");
    let edits = roll.stroke(&[point, point + vec2(canvas.width() * 0.5 / 11.0, 0.0)]);
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    let clips = &roll.session.document().manifest()["tracks"][0]["midiClips"];
    let beat = clips[0]["controllers"][0]["beats"][0].as_f64().unwrap();
    assert!((beat - 3.0).abs() < 0.01, "{beat}");
    assert_eq!(clips[1], other);
}

#[test]
fn changing_the_primary_arrangement_clip_keeps_other_selected_clips_locked() {
    let mut roll = selected_roll(false, false);
    grid(&mut roll);
    let tree = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    let lock = tree
        .nodes
        .iter()
        .filter_map(|(id, node)| {
            (node.label() == Some("Lock clip"))
                .then(|| Some((*id, node.bounds()?.x0)))
                .flatten()
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
        .0;
    assert!(
        roll.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: lock,
            action: Action::Click,
            data: None,
        })])
        .1
        .is_empty()
    );

    // Arrangement promotes Repeat to primary and keeps Opening and Second selected.
    let first = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    roll.editor.tool_clips[0] = (first, roll.selection);
    roll.selection.clip = Some(1);
    let output = roll.frame(Vec::new()).0;
    let tree = output.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Unlock clip"))
    );
    let grid = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Piano roll, 3 clips"))
        })
        .unwrap()
        .0;
    assert!(
        roll.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: grid,
            action: Action::Focus,
            data: None,
        })])
        .1
        .is_empty()
    );
    let before = roll.session.document().manifest().clone();
    assert!(key(&mut roll, Key::A, Modifiers::COMMAND).is_empty());
    let edits = key(&mut roll, Key::Delete, Modifiers::NONE);
    roll.apply(&edits);
    assert!(roll.notes(0).is_empty());
    assert!(roll.notes(1).is_empty());
    assert_eq!(
        roll.session.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    roll.undo();
}

#[test]
fn track_mode_edits_the_whole_track_and_external_references_are_read_only() {
    let mut roll = selected_roll(false, false);
    roll.editor.reference_clips = std::mem::take(&mut roll.editor.tool_clips);
    let song = Song::read(&roll.session, &roll.assets);
    let own = track_color(song.tracks[0].color).gamma_multiply(0.8);
    let ghost = mix(themed(WELL), track_color(song.tracks[1].color), 0.25);
    let painted = |output: &egui::FullOutput, fill| {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(note) if note.fill == fill => Some(note.rect),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    assert!(roll.control("Track mode").1.is_empty());
    let frame = roll.frame(Vec::new()).0;
    let mut notes = painted(&frame, own);
    notes.sort_by(|a, b| a.left().total_cmp(&b.left()));
    assert_eq!(notes.len(), 3);
    assert_eq!(painted(&frame, ghost).len(), 2);
    let tree = frame.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Piano roll, 2 clips, 0 notes selected"))
    );
    let before = roll.session.document().manifest().clone();

    assert!(
        roll.control("Hide reference notes for Other track")
            .1
            .is_empty()
    );
    let hidden = roll.frame(Vec::new()).0;
    assert!(painted(&hidden, ghost).is_empty());
    assert_eq!(painted(&hidden, own).len(), 3);
    roll.control("Show reference notes for Other track");
    let shown = roll.frame(Vec::new()).0;
    let references = painted(&shown, ghost);
    assert_eq!(references.len(), 2);
    assert!(
        roll.click(references[0].center(), Modifiers::NONE)
            .is_empty()
    );
    assert!(key(&mut roll, Key::Delete, Modifiers::NONE).is_empty());
    assert_eq!(roll.session.document().manifest(), &before);

    let seam = notes[1].center();
    let beat = (notes[1].left() - notes[0].left()) / 3.0;
    let after_seam = seam + vec2(beat, 0.0);
    let original = roll.ids(0)[1];
    let commands = roll.stroke(&[seam, after_seam]);
    roll.apply(&commands);
    assert_eq!(roll.ids(1)[0], original);
    assert_eq!(roll.notes(1)[0]["start"], 0.5);
    assert_eq!(
        roll.session.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);

    assert!(
        roll.button(seam, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerMoved(after_seam)])
            .1
            .is_empty()
    );
    let stamp = roll.session.stamp();
    assert!(roll.editor.piano_preview(stamp).is_some());
    roll.session
        .apply(
            stamp,
            &[Command::CreateMidiClip {
                track: roll.selection.track,
                start_beat: 14.0,
                length_beats: 2.0,
            }],
        )
        .unwrap();
    assert!(
        roll.button(after_seam, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert_eq!(roll.ids(0)[1], original);
    let tree = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.starts_with("Piano roll, 3 clips"))
    }));
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.control("Lanes");
    let with_velocity = roll.frame(Vec::new()).0;
    let marker_count = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, Shape::Circle(marker) if marker.fill == ghost))
            .count()
    };
    assert_eq!(marker_count(&with_velocity), 2);
    roll.control("Hide reference notes for Other track");
    assert_eq!(marker_count(&roll.frame(Vec::new()).0), 0);
    roll.control("Lanes");

    roll.control("+");
    roll.control("+");
    let before_focus = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    let shows = |tree: &TreeUpdate, name| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some(name))
    };
    assert!(!shows(&before_focus, "Repeat"));
    roll.selection.clip = Some(1);
    let with_focus = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(shows(&with_focus, "Repeat"));

    roll.selection = Selection {
        track: song.tracks[1].id,
        clip: Some(0),
    };
    let other_track = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(shows(&other_track, "Second"));
    assert!(shows(&other_track, "Untouched"));
}

#[test]
fn track_mode_preference_round_trip_and_one_clip_use_the_arrangement_axis() {
    let mut roll = selected_roll(false, false);
    roll.editor.tool_clips.clear();
    roll.selection = Selection {
        track: roll.session.track_id(1).unwrap(),
        clip: Some(0),
    };
    let untouched = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 1)
        .unwrap();
    roll.apply(&[Command::DeleteClip { clip: untouched }]);
    assert!(roll.control("Track mode").1.is_empty());
    let preferences = serde_json::to_string(&roll.editor.clip_panel).unwrap();
    roll.editor = Editor::folded();
    roll.editor.clip_panel = serde_json::from_str(&preferences).unwrap();

    let output = roll.frame(Vec::new()).0;
    let tree = output.platform_output.accesskit_update.unwrap();
    let grid = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            node.label()?
                .starts_with("Piano roll, 1 clips")
                .then(|| node.bounds())?
        })
        .expect("Track mode keeps the clip strip and arrangement axis for one clip");
    let color = Song::read(&roll.session, &roll.assets).tracks[1].color;
    let first = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == track_color(color).gamma_multiply(0.8) => {
                Some(rect.rect)
            }
            _ => None,
        })
        .unwrap();
    let span = grid.x1 as f32 - (grid.x0 as f32 + PIANO_GUTTER);
    let offset = (first.left() - grid.x0 as f32 - PIANO_GUTTER) / span;
    assert!((offset - 8.25 / 11.0).abs() < 0.01);
    roll.control("Clip mode");
    let tree = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Piano roll"))
    );
}

#[test]
fn strip_cycles_overlapping_clips_and_shades_only_uncovered_beats() {
    let mut roll = roll_with_clips(false, false, |manifest| {
        manifest["tracks"][0]["midiClips"][1]["startBeat"] = json!(3.0);
        [(0, 1), (1, 0)]
    });
    let (canvas, shapes) = grid(&mut roll);
    let on_roll = |beat| at(canvas, beat, 60);
    // PianoRollView.cs:404
    let outside = role("SurfaceAbyss").gamma_multiply_u8(0xC8);
    for (beat, shaded) in [
        (1., true),
        (2.5, false),
        (4., false),
        (6.5, false),
        (7.5, true),
        (8.5, false),
    ] {
        assert_eq!(
            shapes
                .iter()
                .any(|shape| matches!(&shape.shape, Shape::Rect(rect)
            if rect.fill == outside && rect.rect.contains(on_roll(beat)))),
            shaded,
            "beat {beat}"
        );
    }
    let point = pos2(on_roll(4.0).x, canvas.top() - 30.);
    assert!(
        shapes
            .iter()
            .any(|shape| matches!(&shape.shape,Shape::Text(text)
        if text.galley.text()=="2" && (text.visual_bounding_rect().center().y-point.y).abs()<6.))
    );
    for index in [1, 0, 1] {
        assert!(roll.click(point, Modifiers::NONE).is_empty());
        roll.frame(vec![]);
        assert_eq!(
            roll.editor.multi_clip.active,
            roll.session
                .clip_id(roll.selection.track, ClipKind::Midi, index)
        );
    }
    assert!(!roll.session.can_undo());
}

#[test]
fn strip_overflow_toggles_reference_tracks_and_gutter_menu_reveals_a_clip_by_bar() {
    let mut roll = roll_with_clips(false, false, |manifest| {
        let tracks = manifest["tracks"].as_array_mut().unwrap();
        tracks.truncate(2);
        for name in ["Third", "Fourth", "Fifth"] {
            tracks.push(json!({"type":1,"name":name,"midiClips":[{"name":name,"startBeat":0,"lengthBeats":2,"notes":[{"pitch":61,"start":1,"length":0.25}]}]}));
        }
        [(0, 1), (1, 0)]
    });
    for number in 2..5 {
        let track = roll.session.track_id(number).unwrap();
        let clip = roll.session.clip_id(track, ClipKind::Midi, 0).unwrap();
        roll.editor.reference_clips.push((
            clip,
            Selection {
                track,
                clip: Some(0),
            },
        ));
    }
    let output = roll.frame(Vec::new()).0;
    assert!(
        output
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape,Shape::Text(text) if text.galley.text()=="+2"))
    );
    let fourth = roll.session.track_id(3).unwrap();
    for hidden in [true, false] {
        assert!(roll.control("More reference tracks").1.is_empty());
        assert!(roll.control("Fourth references").1.is_empty());
        assert_eq!(
            roll.editor.multi_clip.hidden_tracks.contains(&fourth),
            hidden
        );
    }
    roll.editor.zoom = 400.;
    assert!(roll.control("Go to a clip").1.is_empty());
    assert!(roll.control("Other track / Second · bar 3").1.is_empty());
    roll.frame(vec![]);
    assert_eq!(
        roll.editor.multi_clip.active,
        roll.session
            .clip_id(roll.session.track_id(1).unwrap(), ClipKind::Midi, 0)
    );
    assert_eq!(roll.editor.first, 8.);
    assert!(!roll.session.can_undo());
}

fn sized_roll(roll: &mut Roll, width: f32, height: f32) -> egui::FullOutput {
    roll.tick += 1;
    let song = Song::read(&roll.session, &roll.assets);
    roll.ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
            time: Some(f64::from(roll.tick) / 60.),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(
                    roll.editor
                        .show(
                            ui,
                            &roll.session,
                            &song,
                            &roll.assets,
                            Some(roll.selection),
                            0.
                        )
                        .is_empty()
                );
            });
        },
    )
}

fn roll_layout(roll: &mut Roll, width: f32) -> (Rect, Rect) {
    let output = sized_roll(roll, width, EDITOR_SCREEN.y);
    let tree = output.platform_output.accesskit_update.unwrap();
    let rect = |name: &str| {
        let bounds = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                node.label().filter(|label| label.starts_with(name))?;
                node.bounds()
            })
            .unwrap_or_else(|| panic!("missing {name}"));
        Rect::from_min_max(
            pos2(bounds.x0 as f32, bounds.y0 as f32),
            pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    };
    let bar = rect("Scroll piano roll");
    let notes = rect("Piano roll, 3 clips");
    assert_eq!(bar.x_range(), (notes.left() + PIANO_GUTTER)..=notes.right());
    assert!(bar.top() >= notes.bottom(), "{bar:?}, {notes:?}");
    let thumb = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(r)
                if bar.contains_rect(r.rect)
                    && r.rect.width() < bar.width()
                    && r.rect.height() == 8. =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("scroll thumb");
    (bar, thumb)
}

#[test]
fn roll_scrollbar_tracks_dock_width_and_the_strip_preserves_the_zoom_anchor() {
    let mut roll = selected_roll(false, false);
    let (canvas, _) = grid(&mut roll);
    let (bar, thumb) = roll_layout(&mut roll, 940.);
    assert!((thumb.width() / bar.width() - 1. / 3.).abs() < 0.001);
    let from = thumb.center();
    let to = from + vec2(50., 0.);
    assert!(
        roll.button(from, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    assert!(
        roll.button(to, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    let scrolled = roll.editor.first;
    assert!(scrolled > 0.);
    let (wide, wide_thumb) = roll_layout(&mut roll, 1320.);
    assert_eq!(roll.editor.first, scrolled);
    assert!(wide_thumb.width() / wide.width() > thumb.width() / bar.width());
    let (narrow, narrow_thumb) = roll_layout(&mut roll, 810.);
    assert_eq!(roll.editor.first, scrolled);
    assert!(narrow_thumb.width() / narrow.width() < thumb.width() / bar.width());
    roll_layout(&mut roll, 940.);
    let pointer = pos2(canvas.center().x, canvas.top() - 30.);
    let x = f64::from(pointer.x - canvas.left());
    let anchor = scrolled + x / roll.editor.zoom;
    let before = roll.editor.zoom;
    assert!(
        roll.frame(vec![Event::PointerMoved(pointer), Event::Zoom(0.5)])
            .1
            .is_empty()
    );
    assert!((roll.editor.zoom - before * 0.5).abs() < 1e-6);
    assert!((roll.editor.first + x / roll.editor.zoom - anchor).abs() < 1e-6);
    assert!(roll.editor.first < 0.);
    roll.editor.first = -1000.;
    let (bar, thumb) = roll_layout(&mut roll, 810.);
    assert!((roll.editor.first + f64::from(bar.width()) / roll.editor.zoom).abs() < 1e-6);
    assert_eq!(thumb.left(), bar.left());
    assert!(!roll.session.can_undo());
}

#[test]
fn velocity_drag_preserves_fractional_levels_and_cancels_without_an_undo_entry() {
    let mut roll = Roll::new();
    let original = roll.session.document().manifest().clone();
    let start = roll.at(1., 60) - vec2(0., 4.);
    let up = start - vec2(0., 20.);
    let stamp = roll.session.stamp();
    assert!(
        roll.button(start, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    let (output, edits) = roll.frame(vec![Event::PointerMoved(up)]);
    assert!(edits.is_empty());
    assert!(
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, Shape::Text(t) if t.galley.text() == "Velocity 112")
        )
    );
    let (_, live) = roll.editor.piano_preview(stamp).unwrap();
    assert!(
        matches!(live, [Command::SetNoteVelocity{velocity, ..}] if (*velocity-(0.8+10./127.)).abs()<1e-8)
    );
    roll.choose(Key::Escape);
    assert!(roll.editor.piano_preview(stamp).is_none());
    assert!(
        roll.button(up, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.stroke(&[start, up, start]).is_empty());
    assert!(roll.editor.piano_preview(stamp).is_none());
    assert!(!roll.session.can_undo());
    let edits = roll.stroke(&[start, up]);
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    let expected = roll.session.document().manifest().clone();
    for clip in [0, 1] {
        assert_eq!(roll.notes(clip)[0]["velocity"], json!(0.8 + 10. / 127.));
        assert_eq!(roll.notes(clip)[0]["pitch"], 60);
        assert_eq!(roll.notes(clip)[0]["extension"], json!({"tag":5+clip}));
    }
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &original);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &expected);
}

#[test]
fn velocity_drag_limits_the_whole_selection_across_tracks_and_leaves_no_change_at_the_limit() {
    let mut roll = selected_roll(false, false);
    let original = roll.session.document().manifest().clone();
    let (canvas, _) = grid(&mut roll);
    let a = at(canvas, 2.75, 60);
    let b = at(canvas, 8.5, 63);
    assert!(roll.click(a, Modifiers::NONE).is_empty());
    assert!(roll.click(b, Modifiers::SHIFT).is_empty());
    let anchor = b - vec2(0., 4.);
    let up = anchor - vec2(0., 80.);
    let edits = roll.stroke(&[anchor, up]);
    assert_eq!(edits.len(), 2);
    roll.apply(&edits);
    let result = roll.session.document().manifest().clone();
    let note = |track: usize| &result["tracks"][track]["midiClips"][0]["notes"][0];
    assert_eq!(note(0)["velocity"], 1.);
    assert!((note(1)["velocity"].as_f64().unwrap() - 0.9).abs() < 1e-8);
    assert_eq!(note(1)["start"], 0.25);
    assert!(roll.stroke(&[anchor, up]).is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &original);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &result);
}

#[test]
fn note_start_handle_keeps_the_end_fixed_and_cancel_restores_linked_note_data() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let edge = roll.at(0.5, 60) + vec2(2., -4.);
    let new_start = roll.at(0.75, 60) + vec2(2., -4.);
    let stamp = roll.session.stamp();
    assert!(
        roll.button(edge, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(
        roll.frame(vec![Event::PointerMoved(new_start)])
            .1
            .is_empty()
    );
    let (_, preview) = roll.editor.piano_preview(stamp).expect("note trim");
    let candidate = roll.session.preview(stamp, preview).unwrap();
    let expected = candidate.document().manifest().clone();
    assert_eq!(
        expected["tracks"][0]["midiClips"][0]["notes"][0]["length"],
        0.75
    );
    roll.choose(Key::Escape);
    assert!(
        roll.button(new_start, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(!roll.session.can_undo());
    assert!(roll.stroke(&[edge, new_start, edge]).is_empty());
    let commands = roll.stroke(&[edge, new_start]);
    roll.apply(&commands);
    assert_eq!(roll.session.document().manifest(), &expected);
    for clip in [0, 1] {
        let note = &roll.notes(clip)[0];
        assert_eq!(note["start"], 0.75);
        assert_eq!(note["length"], 0.75);
        assert_eq!(note["velocity"], 0.8);
        assert_eq!(note["mpe"]["bend"], json!([0., 0., 0.75, 0.8]));
        assert_eq!(note["mpe"]["pressure"], json!([0.1875, 0.4, 0.5625, 0.6]));
        assert_eq!(note["mpe"]["extra"], "keep");
        assert_eq!(note["extension"], json!({"tag":5+clip}));
    }
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &expected);
}

#[test]
fn note_handle_cursor_distinguishes_edges_velocity_and_a_cut_loop_repetition() {
    let mut roll = Roll::new();
    let hover = |roll: &mut Roll, point| {
        let (output, commands) = roll.frame(vec![Event::PointerMoved(point)]);
        assert!(commands.is_empty());
        output.platform_output.cursor_icon
    };
    let upper = roll.at(1., 60) - vec2(0., 4.);
    let start = roll.at(0.5, 60) + vec2(2., -4.);
    assert_eq!(hover(&mut roll, upper), egui::CursorIcon::ResizeVertical);
    assert_eq!(hover(&mut roll, start), egui::CursorIcon::ResizeHorizontal);
    let mut roll = roll_with_clips(true, false, |manifest| {
        manifest["tracks"][0]["midiClips"][1]["notes"][0]["length"] = json!(1.);
        [(0, 1), (1, 0)]
    });
    let (canvas, _) = grid(&mut roll);
    let full_end = at(canvas, 8.25, 58) - vec2(2., 0.);
    let clipped_end = at(canvas, 10., 58) - vec2(2., 0.);
    assert_eq!(
        hover(&mut roll, full_end),
        egui::CursorIcon::ResizeHorizontal
    );
    assert_ne!(
        hover(&mut roll, clipped_end),
        egui::CursorIcon::ResizeHorizontal
    );
    assert!(!roll.session.can_undo());
}

#[test]
fn both_note_edges_resize_across_clips_and_the_first_clip_start_limits_the_selection() {
    for left in [true, false] {
        let mut roll = selected_roll(false, false);
        let original = roll.session.document().manifest().clone();
        let (canvas, _) = grid(&mut roll);
        assert!(roll.click(at(canvas, 2.75, 60), Modifiers::NONE).is_empty());
        assert!(roll.click(at(canvas, 8.5, 63), Modifiers::SHIFT).is_empty());
        let (from, to) = if left { (2.5, 2.) } else { (3., 3.5) };
        let edge = |beat| at(canvas, beat, 60) + vec2(if left { 2. } else { -2. }, -4.);
        let edits = roll.stroke(&[edge(from), edge(to)]);
        assert_eq!(edits.len(), if left { 4 } else { 2 });
        roll.apply(&edits);
        let result = roll.session.document().manifest().clone();
        for (track, start) in [(0, 0.5), (1, 0.25)] {
            let note = &result["tracks"][track]["midiClips"][0]["notes"][0];
            assert_eq!(note["start"], if left { start - 0.25 } else { start });
            assert_eq!(note["length"], if left { 0.75 } else { 1. });
        }
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &original);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &result);
    }
}

#[test]
fn midi_header_swatch_and_picker_follow_the_active_clip() {
    let mut roll = selected_roll(false, false);
    let song = Song::read(&roll.session, &roll.assets);
    for (track, title) in [(0, "First / Opening"), (1, "Other track / Second")] {
        if track == 1 {
            assert!(roll.control("Open clips").1.is_empty());
            assert!(roll.control("Other track / Second · bar 3").1.is_empty());
        }
        let frame = roll.frame(vec![]).0;
        let label = frame
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == title => {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .expect("active clip title");
        assert!(
            frame.shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::Rect(swatch) if swatch.fill == track_color(song.tracks[track].color)
                    && swatch.rect.size() == vec2(4., 18.)
                    && swatch.rect.right() < label.left()
                    && label.left() - swatch.rect.right() < 15.
                    && swatch.rect.y_range().contains(label.center().y)
            )),
            "missing track colour beside {title}"
        );
    }
    assert!(!roll.session.can_undo());
}

#[test]
fn mpe_in_a_scrolled_loop_follows_each_onset_even_when_the_note_is_clipped() {
    let mut roll = roll_with_clips(true, false, |manifest| {
        manifest["tracks"][0]["midiClips"][1]["notes"][0]["mpe"] =
            json!({"bend": [0., 0., 0.5, 1.]});
        [(0, 1), (1, 0)]
    });
    grid(&mut roll);
    roll.editor.zoom = 300.;
    roll.editor.first = 7.5;
    let (canvas, shapes) = grid(&mut roll);
    for onset in [7.25, 9.25] {
        let start = pos2(canvas.left() + (onset - 7.5) * 300., at(canvas, 0., 58).y);
        let end = start + vec2(150., -PITCH_ROW);
        assert!(
            shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::Path(line) if line.points.len() == 2
                    && line.points[0].distance(start) < 0.1
                    && line.points[1].distance(end) < 0.1
                    && shape.clip_rect.left() >= canvas.left()
            )),
            "missing bend in occurrence at {onset}"
        );
    }
}

fn expression_lane(roll: &mut Roll, name: &str) -> Rect {
    grid(roll);
    for label in ["Lanes", "MPE", name] {
        assert!(roll.control(label).1.is_empty());
    }
    let (canvas, shapes) = grid(roll);
    let lane = shapes
        .into_iter()
        .find_map(|s| match s.shape {
            Shape::Rect(r)
                if r.fill == themed(WELL)
                    && r.rect.top() > canvas.bottom()
                    && r.rect.height() > 15. =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("MPE lane below the roll");
    assert_eq!(lane.x_range(), canvas.x_range());
    lane.shrink2(vec2(0., 6.))
}

fn lane_at(lane: Rect, beat: f32, value: f32) -> Pos2 {
    pos2(at(lane, beat, 60).x, lane.bottom() - lane.height() * value)
}

#[test]
fn mpe_lane_follows_the_loop_even_outside_the_visible_pitch_rows() {
    let mut roll = roll_with_clips(true, false, |manifest| {
        let note = &mut manifest["tracks"][0]["midiClips"][1]["notes"][0];
        note["pitch"] = json!(1);
        note["mpe"] = json!({"pressure": [0.125, 0.25, 0.375, 0.75]});
        [(0, 1), (1, 0)]
    });
    let before = roll.session.document().manifest().clone();
    let lane = expression_lane(&mut roll, "Pressure");
    let point = |beat, value| lane_at(lane, beat, value);
    let frame = roll.frame(vec![]).0;
    for onset in [7.25, 9.25] {
        let expected = [
            point(onset, 0.25),
            point(onset + 0.125, 0.25),
            point(onset + 0.375, 0.75),
            point(onset + 0.5, 0.75),
        ];
        assert!(frame.shapes.iter().any(|s| matches!(&s.shape, Shape::Path(p) if p.points.len() == 4 && p.points.iter().zip(expected).all(|(a,b)| a.distance(b) < 0.1))));
    }
    assert!(roll.click(point(7.5, 0.5), Modifiers::NONE).is_empty());
    assert_eq!(roll.editor.selected_notes, BTreeSet::from([roll.ids(1)[0]]));
    let edits = roll.stroke(&[point(9.375, 0.25), point(9.5, 1.2)]);
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    let pressure = &roll.notes(1)[0]["mpe"]["pressure"];
    assert!((pressure[0].as_f64().unwrap() - 0.25).abs() < 1e-5);
    assert_eq!(pressure[1], 1.);
    assert_eq!(pressure[2], 0.375);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}
fn mpe_chord() -> Roll {
    roll_with_clips(false, false, |manifest| {
        let clips = &mut manifest["tracks"][0]["midiClips"];
        clips[0]["notes"][0]["length"] = json!(1.5);
        clips[0]["notes"][0]["mpe"] = json!({"bend":[0,1],"extra":123});
        clips[1]["startBeat"] = json!(2.0);
        clips[1]["notes"][0]["start"] = json!(0.75);
        clips[1]["notes"][0]["length"] = json!(0.5);
        let other = &mut manifest["tracks"][1]["midiClips"][0];
        other["startBeat"] = json!(2.);
        other["lengthBeats"] = json!(9.);
        other["notes"][0]["start"] = json!(0.75);
        other["notes"][0]["length"] = json!(1.);
        [(0, 1), (1, 0)]
    })
}

// PianoRollView.Expression.cs:48-53 with VizInk and BorderStrong from themes/studio-dark.json.
#[test]
fn a_selected_expression_curve_wears_the_neutral_viz_ink() {
    let viz = egui::Color32::from_rgb(0xD6, 0xD8, 0xDC);
    let mut roll = mpe_chord();
    let (canvas, _) = grid(&mut roll);
    assert!(roll.click(at(canvas, 2.8, 60), Modifiers::NONE).is_empty());
    expression_lane(&mut roll, "Bend");
    let (output, _) = roll.frame(vec![]);
    let painted = |test: &dyn Fn(&Shape) -> bool| output.shapes.iter().any(|s| test(&s.shape));
    let solid = |stroke: &egui::epaint::PathStroke| match stroke.color {
        egui::epaint::ColorMode::Solid(ink) => Some(ink),
        _ => None,
    };
    assert!(painted(
        &|s| matches!(s, Shape::Path(p) if solid(&p.stroke) == Some(viz) && p.stroke.width == 1.5)
    ));
    assert!(painted(
        &|s| matches!(s, Shape::Rect(r) if r.fill == viz && r.rect.size() == vec2(5., 5.))
    ));
    assert!(painted(
        &|s| matches!(s, Shape::Rect(r) if r.fill == viz.gamma_multiply(0.08))
    ));
    let zero = crate::theme::role_color("BorderStrong", egui::Color32::PLACEHOLDER);
    assert_ne!(zero, egui::Color32::PLACEHOLDER);
    assert!(painted(
        &|s| matches!(s, Shape::LineSegment { stroke, .. } if stroke.color == zero)
    ));
    // Without a curve the resting value is a dashed line in the same ink, at 0x70 of 0xFF.
    assert!(roll.control("Slide").1.is_empty());
    let (output, _) = roll.frame(vec![]);
    let resting = viz.gamma_multiply(112. / 255.);
    let dashes = output.shapes.iter().filter(
        |s| matches!(&s.shape, Shape::LineSegment { stroke, .. } if stroke.color == resting),
    );
    assert!(dashes.count() > 3);
}

// PianoRollView.cs:427-430 and 2107.
#[test]
fn f1898_bars_beats_and_finer_lines_differ_over_the_notes_and_the_curves() {
    let mut roll = mpe_chord();
    let (canvas, _) = grid(&mut roll);
    assert!(roll.click(at(canvas, 2.8, 60), Modifiers::NONE).is_empty());
    let lane = expression_lane(&mut roll, "Bend");
    let (canvas, shapes) = grid(&mut roll);
    for area in [canvas, lane] {
        let inks: Vec<_> = shapes
            .iter()
            .filter_map(|entry| match entry.shape {
                Shape::LineSegment {
                    points: [a, b],
                    stroke,
                } if a.x == b.x
                    && area.x_range().contains(a.x)
                    && egui::Rangef::new(a.y, b.y).contains(area.center().y) =>
                {
                    Some(stroke.color)
                }
                _ => None,
            })
            .collect();
        for token in ["BorderStrong", "GraphBorder", "GridSubBeat"] {
            assert!(inks.contains(&crate::theme::role(token)), "{token}");
        }
        assert!(!inks.contains(&themed(GRID)));
    }
}

#[test]
fn mpe_draw_edits_only_the_selected_spans_at_press_across_tracks_as_one_undo() {
    let mut roll = mpe_chord();
    let before = roll.session.document().manifest().clone();
    let (canvas, _) = grid(&mut roll);
    for (beat, pitch, mods) in [
        (2.8, 60, Modifiers::NONE),
        (3., 63, Modifiers::SHIFT),
        (5.7, 62, Modifiers::SHIFT),
    ] {
        assert!(roll.click(at(canvas, beat, pitch), mods).is_empty());
    }
    let selection = roll.editor.selected_notes.clone();
    assert_eq!(selection.len(), 3);
    roll.choose(Key::Num2);
    let lane = expression_lane(&mut roll, "Slide");
    let point = |beat, value| lane_at(lane, beat, value);
    assert!(roll.stroke(&[point(6.4, 0.3), point(3., 0.5)]).is_empty());
    let a = point(3., 0.25);
    let b = point(3.5, 0.75);
    let c = point(3.125, 1.);
    for cancel in [true, false] {
        assert!(
            roll.button(a, PointerButton::Primary, true, Modifiers::NONE)
                .is_empty()
        );
        let (_, commands) = roll.frame(vec![
            Event::PointerMoved(point(3.25, 0.8)),
            Event::PointerMoved(b),
            Event::PointerMoved(c),
        ]);
        assert!(commands.is_empty());
        if cancel {
            roll.choose(Key::Escape);
        }
        let (_, commands) = roll.frame(vec![click(c, false), Event::PointerMoved(point(4., 0.))]);
        assert_eq!(roll.editor.selected_notes, selection);
        if cancel {
            assert!(commands.is_empty());
        } else {
            assert_eq!(commands.len(), 2);
            roll.apply(&commands);
        }
    }
    let after = roll.session.document().manifest().clone();
    for (track, relative) in [(0, 0.5), (1, 0.25)] {
        let mpe = &after["tracks"][track]["midiClips"][0]["notes"][0]["mpe"];
        let expected = [
            relative - 0.001,
            0.5,
            relative,
            0.25,
            relative + 0.125,
            1.,
            relative + 0.5,
            0.75,
        ];
        assert_eq!(array(&mpe["slide"]).len(), expected.len(), "{mpe}");
        for (v, want) in array(&mpe["slide"]).iter().zip(expected) {
            assert!((v.as_f64().unwrap() - want).abs() < 1e-5, "{mpe}");
        }
    }
    assert_eq!(roll.notes(0)[0]["mpe"]["extra"], 123);
    assert_eq!(roll.notes(0)[0]["mpe"]["bend"], json!([0, 1]));
    assert_eq!(
        roll.notes(0)[1],
        before["tracks"][0]["midiClips"][0]["notes"][1]
    );
    assert_eq!(
        roll.notes(1)[0],
        before["tracks"][0]["midiClips"][1]["notes"][0]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
    let dir = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(roll.session.document(), &dir.path().join("set.nota")).unwrap();
    let reopened = ProjectDocument::open(saved.root()).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
}

#[test]
fn mpe_line_alt_and_paint_stay_inside_the_highest_note_and_shift_adds_to_selection() {
    for (key, mods) in [
        (Key::Num4, Modifiers::NONE),
        (Key::Num2, Modifiers::ALT),
        (Key::Num3, Modifiers::NONE),
    ] {
        let mut roll = mpe_chord();
        let (canvas, _) = grid(&mut roll);
        roll.click(at(canvas, 5.75, 62), Modifiers::NONE);
        roll.choose(key);
        let lane = expression_lane(&mut roll, "Pressure");
        let a = lane_at(lane, 2.875, 0.25);
        let b = lane_at(lane, 4., 1.);
        assert!(
            roll.button(a, PointerButton::Primary, true, mods | Modifiers::SHIFT)
                .is_empty()
        );
        assert!(
            roll.frame(vec![Event::PointerMoved(lane_at(lane, 3.2, 0.))])
                .1
                .is_empty()
        );
        let commands = roll.button(b, PointerButton::Primary, false, mods);
        assert_eq!(commands.len(), 1);
        roll.apply(&commands);
        assert_eq!(roll.editor.selected_notes.len(), 2);
        let mpe =
            &roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"][0]["mpe"];
        let pressure = array(&mpe["pressure"]);
        assert_eq!(pressure[pressure.len() - 2], 1.);
        assert_eq!(pressure[pressure.len() - 1], 1.);
        if key == Key::Num3 {
            assert!(pressure.len() >= 10);
            assert_eq!(pressure[0], 0.);
            assert_eq!(pressure[1], 0.25);
            assert_eq!(pressure[3], 0.25);
        } else {
            assert_eq!(pressure.len(), 6);
            assert_eq!(pressure[3], 0.25);
        }
        roll.undo();
    }
}

fn lane_chord() -> Roll {
    let mut roll = mpe_chord();
    let track = roll.session.track_id(1).unwrap();
    let clip = roll.session.clip_id(track, ClipKind::Midi, 0).unwrap();
    let other = roll.session.note_id(clip, 0).unwrap();
    let source = roll.ids(0)[0];
    roll.apply(&[
        Command::SetNoteExpression {
            note: source,
            dimension: ndms_session::ExpressionDimension::Pressure,
            points: vec![[0.5, 0.4], [1., 0.7]],
        },
        Command::SetNoteExpression {
            note: other,
            dimension: ndms_session::ExpressionDimension::Pressure,
            points: vec![[0.25, 0.4], [0.5, 0.1]],
        },
    ]);
    let (canvas, _) = grid(&mut roll);
    roll.click(at(canvas, 2.8, 60), Modifiers::NONE);
    roll.click(at(canvas, 3., 63), Modifiers::SHIFT);
    assert_eq!(roll.editor.selected_notes.len(), 2);
    roll
}

#[test]
fn mpe_box_moves_overlapping_points_across_tracks_and_keeps_their_order_on_undo() {
    let mut roll = lane_chord();
    let before = roll.session.document().manifest().clone();
    let lane = expression_lane(&mut roll, "Pressure");
    let at = |t, v| lane_at(lane, t, v);
    assert!(roll.stroke(&[at(2.8, 0.15), at(3.15, 0.55)]).is_empty());
    let commands = roll.stroke(&[at(3., 0.4), at(3.9, 1.)]);
    assert_eq!(commands.len(), 2);
    roll.apply(&commands);
    let after = roll.session.document().manifest().clone();
    let read = |track: usize| {
        array(&after["tracks"][track]["midiClips"][0]["notes"][0]["mpe"]["pressure"])
    };
    for (track, want) in [(0, [1., 0.7, 1.4, 1.]), (1, [0.5, 0.1, 1., 1.])] {
        for (actual, want) in read(track).iter().zip(want) {
            assert!(
                (actual.as_f64().unwrap() - want).abs() < 1e-5,
                "{actual} and {want}"
            );
        }
    }
    let edits = roll.stroke(&[at(3.9, 1.), at(3.8, 0.8)]);
    assert_eq!(edits.len(), 2);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
}

#[test]
fn mpe_erase_sweeps_only_crossed_points_and_stale_gestures_do_not_commit() {
    let mut roll = lane_chord();
    let lane = expression_lane(&mut roll, "Pressure");
    let at = |t, v| lane_at(lane, t, v);
    roll.click(at(3., 0.4), Modifiers::NONE);
    roll.choose(Key::Num5);
    let a = at(2.8, 0.4);
    let b = at(3.3, 0.4);
    assert!(
        roll.button(a, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    roll.apply(&[Command::SetTempo { bpm: 98. }]);
    assert!(
        roll.button(b, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    let before = roll.session.document().manifest().clone();
    let edits = roll.stroke(&[a, b]);
    assert_eq!(edits.len(), 2);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[0]["mpe"]["pressure"], json!([1., 0.7]));
    assert_eq!(
        roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"][0]["mpe"]["pressure"],
        json!([0.5, 0.1])
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn mpe_double_click_adds_and_deletes_one_point_then_clear_acts_on_the_selection() {
    let mut roll = lane_chord();
    let lane = expression_lane(&mut roll, "Pressure");
    let pos = lane_at(lane, 3.25, 0.9);
    let before = roll.session.document().manifest().clone();
    for expected in [6, 4] {
        assert!(roll.click(pos, Modifiers::NONE).is_empty());
        let edits = roll.click(pos, Modifiers::NONE);
        assert_eq!(edits.len(), 1);
        roll.apply(&edits);
        assert_eq!(array(&roll.notes(0)[0]["mpe"]["pressure"]).len(), expected);
        roll.tick += 60;
    }
    assert_eq!(roll.session.document().manifest(), &before);
    for label in ["Clear Pressure", "Clear All Expression"] {
        let click = lane_at(lane, 3.1, 0.2);
        for down in [true, false] {
            assert!(
                roll.button(click, PointerButton::Secondary, down, Modifiers::NONE)
                    .is_empty()
            );
        }
        let edits = roll.control(label).1;
        roll.apply(&edits);
        let mpe = &roll.notes(0)[0]["mpe"];
        assert!(mpe.get("pressure").is_none());
        assert_eq!(mpe.get("bend").is_none(), label == "Clear All Expression");
        assert_eq!(mpe["extra"], 123);
        assert!(
            roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"][0]["mpe"]
                .is_null()
        );
        assert_eq!(
            roll.notes(0)[1],
            before["tracks"][0]["midiClips"][0]["notes"][1]
        );
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &before);
    }
}

#[test]
fn mpe_ignores_locked_notes_and_deduplicates_linked_sources_at_release() {
    let mut roll = roll_with_clips(false, true, |manifest| {
        manifest["tracks"][0]["midiClips"][1]["startBeat"] = json!(2.);
        let other = &mut manifest["tracks"][1]["midiClips"][0];
        other["startBeat"] = json!(2.);
        other["lengthBeats"] = json!(9.);
        other["notes"][0]["start"] = json!(0.5);
        other["notes"][0]["mpe"] = json!({"pressure":[0.,0.2]});
        [(0, 1), (1, 0)]
    });
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    let locked = roll
        .session
        .clip_id(roll.session.track_id(1).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    roll.editor.multi_clip.locked.insert(locked);
    roll.click(at(canvas, 2.75, 60), Modifiers::NONE);
    key(&mut roll, Key::A, Modifiers::COMMAND);
    assert_eq!(roll.editor.selected_notes.len(), 4);
    roll.choose(Key::Num2);
    let lane = expression_lane(&mut roll, "Pressure");
    let edits = roll.stroke(&[lane_at(lane, 2.625, 0.25), lane_at(lane, 2.875, 0.75)]);
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    assert!(roll.notes(0)[0]["mpe"]["pressure"].is_array());
    assert_eq!(roll.notes(0)[0]["mpe"], roll.notes(1)[0]["mpe"]);
    assert_eq!(
        roll.session.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

fn sustained_notes() -> Roll {
    roll_with_clips(false, false, |manifest| {
        for track in [0, 1] {
            manifest["tracks"][track]["midiClips"][0]["notes"][0]["length"] = json!(1.0);
        }
        [(0, 1), (1, 0)]
    })
}

#[test]
fn pitch_expression_tracks_the_selection_across_clips_even_without_an_active_note() {
    let mut roll = sustained_notes();
    let (canvas, _) = grid(&mut roll);
    let first = at(canvas, 2.75, 60);
    let second = at(canvas, 8.5, 63);
    let before = roll.session.document().manifest().clone();
    roll.click(second, Modifiers::NONE);
    for with_first in [false, true] {
        if with_first {
            roll.click(first, Modifiers::SHIFT);
        }
        assert!(roll.control("Pitch expression").1.is_empty());
        let commands = roll.control("Generate vibrato").1;
        assert_eq!(commands.len(), if with_first { 2 } else { 1 });
        roll.apply(&commands);
        let tracks = &roll.session.document().manifest()["tracks"];
        assert_eq!(
            tracks[0]["midiClips"][0]["notes"][0]["mpe"]["bend"].is_array(),
            with_first
        );
        assert!(tracks[1]["midiClips"][0]["notes"][0]["mpe"]["bend"].is_array());
        assert_eq!(
            tracks[0]["midiClips"][1],
            before["tracks"][0]["midiClips"][1]
        );
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
    }
}

#[test]
fn lilt_generation_and_bypass_are_atomic_for_the_selected_notes_in_multiple_clips() {
    let mut roll = sustained_notes();
    roll.editor.pitch_expression.lilt.decoder = Some(super::pitch_expression::fixture_decoders);
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest().clone();
    roll.click(at(canvas, 2.75, 60), Modifiers::NONE);
    roll.click(at(canvas, 8.5, 63), Modifiers::SHIFT);
    for label in ["Pitch expression", "LILT ⏵"] {
        assert!(roll.control(label).1.is_empty());
    }
    let mut commands = roll.control("Generate LILT").1;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while commands.is_empty() && std::time::Instant::now() < end {
        std::thread::yield_now();
        commands = roll.frame(vec![]).1;
    }
    assert_eq!(commands.len(), 2);
    roll.apply(&commands);
    let generated = roll.session.document().manifest().clone();
    for track in [0, 1] {
        let notes = &generated["tracks"][track]["midiClips"][0]["notes"];
        assert!(notes[0]["mpe"]["liltVibrato"].is_array());
        assert_eq!(
            notes[1],
            before["tracks"][track]["midiClips"][0]["notes"][1]
        );
    }
    for label in ["Bypass LILT", "Remove LILT"] {
        roll.control("Pitch expression");
        let commands = roll.control(label).1;
        assert_eq!(commands.len(), 2);
        roll.apply(&commands);
        for track in [0, 1] {
            let settings = &roll.session.document().manifest()["tracks"][track]["midiClips"][0]["notes"]
                [0]["mpe"]["liltSettings"];
            if label == "Bypass LILT" {
                assert_eq!(settings[33], 1.);
            } else {
                assert!(settings.is_null());
            }
        }
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &generated);
    }
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn mpe_stays_below_the_keys_in_a_small_dock_and_cancels_when_the_lane_disappears() {
    let mut roll = mpe_chord();
    roll.choose(Key::Num2);
    let lane = expression_lane(&mut roll, "Pressure");
    let from = pos2(lane.left() + lane.width() * 3. / 11., lane.center().y);
    assert!(
        roll.button(from, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    let mut visible = 0;
    for (width, height) in [(280., 145.), (460., 210.), (680., 300.), (940., 360.)] {
        let frame = sized_roll(&mut roll, width, height);
        let tree = frame.platform_output.accesskit_update.unwrap();
        let bounds = |label: &str| {
            tree.nodes.iter().find_map(|(_, node)| {
                node.label().filter(|name| name.starts_with(label))?;
                node.bounds()
            })
        };
        if let Some(lane) = bounds("Pressure expression lane") {
            let keys = bounds("Piano roll, 3 clips").unwrap();
            assert!(lane.y0 >= keys.y1 && lane.y1 <= f64::from(height));
            assert!(lane.x0 < lane.x1 && lane.y0 < lane.y1);
            visible += 1;
        }
        for primitive in roll.ctx.tessellate(frame.shapes, frame.pixels_per_point) {
            if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                assert!(mesh.vertices.iter().all(|v| v.pos.is_finite()));
            }
        }
    }
    assert!((1..4).contains(&visible));
    assert!(
        roll.button(
            from + vec2(12., 5.),
            PointerButton::Primary,
            false,
            Modifiers::NONE
        )
        .is_empty()
    );
    assert!(!roll.session.can_undo());
}

#[test]
fn f0611_right_click_assigns_only_the_hit_track_in_open_clips_and_track_mode() {
    for track_mode in [false, true] {
        let mut roll = roll_with_clips(false, false, |manifest| {
            manifest["tracks"][0]["articulationMap"] = json!({
                "format":"nota-articulation-map","version":1,"name":"Synthetic","id":"test",
                "articulations":[{"id":2,"name":"Short","colorArgb":0xffa3427cu32,"trigger":"momentary","triggerLeadMs":20,"actions":[{"kind":"keyswitch","channel":2,"data1":24,"data2":99}]}]
            });
            manifest["tracks"][0]["midiClips"][0]["controllers"] =
                json!([{"ctl":11,"beats":[0.2],"values":[0.7]}]);
            [(0, 1), (1, 0)]
        });
        roll.editor.clip_panel.track_mode = track_mode;
        let initial = roll.session.document().manifest().clone();
        let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
            .gamma_multiply(0.8);
        let rects: Vec<_> = roll
            .frame(vec![])
            .0
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r)
                    if r.fill == tone && r.rect.height() <= PITCH_ROW && r.rect.width() > 10.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        let hit = rects[2].center();
        roll.click(rects[0].center(), Modifiers::NONE);
        key(&mut roll, Key::A, Modifiers::COMMAND);
        for down in [true, false] {
            assert!(
                roll.button(hit, PointerButton::Secondary, down, Modifiers::NONE)
                    .is_empty()
            );
        }
        let mut click_menu = |label: &str| {
            let pos = roll
                .frame(vec![])
                .0
                .shapes
                .into_iter()
                .find_map(|s| match s.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            roll.click(pos, Modifiers::NONE)
        };
        assert!(click_menu("Articulation").is_empty());
        let edits = click_menu("Short");
        assert_eq!(edits.len(), 3);
        roll.apply(&edits);
        let mut expected = initial.clone();
        for clip in expected["tracks"][0]["midiClips"].as_array_mut().unwrap() {
            for note in clip["notes"].as_array_mut().unwrap() {
                note["articulation"] = json!(2);
            }
        }
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            expected["tracks"]
        );
        roll.undo();
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            initial["tracks"]
        );
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            expected["tracks"]
        );
        let dir = tempfile::tempdir().unwrap();
        let saved = ndms_storage::save_as(
            roll.session.document(),
            &dir.path().join("right-click.nota"),
        )
        .unwrap();
        let reopened = ProjectDocument::open(saved.root()).unwrap();
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
        let timeline = ndms_midi::MidiTimeline::prepare(
            &reopened,
            &roll.session.playback_tempo().unwrap(),
            1000,
        )
        .unwrap();
        let mut events = Vec::new();
        timeline.arrangement_track_events(0, 0, 4000, |e| match e.kind {
            ndms_midi::MidiEventKind::ArticulationAction {
                action:
                    ndms_midi::ArticulationAction::KeyOn {
                        pitch: 24,
                        velocity: 99,
                        ..
                    },
                ..
            } => events.push((e.frame_offset, 24)),
            ndms_midi::MidiEventKind::NoteOn { pitch, .. } => events.push((e.frame_offset, pitch)),
            _ => {}
        });
        assert_eq!(
            events,
            [
                (1230, 24),
                (1250, 60),
                (2730, 24),
                (2750, 62),
                (3605, 24),
                (3625, 58)
            ]
        );
    }
}

/// PianoRollView.cs:3799: the roll copies, cuts and pastes with the keys these commands have now.
#[test]
fn f2043_the_roll_copies_cuts_and_pastes_with_rebound_keys() {
    use crate::settings::Shortcut;
    let mut roll = Roll::new();
    let mut prefs = crate::settings::Preferences::default();
    for (id, key) in [
        (Shortcut::EditCopy, Key::J),
        (Shortcut::EditCut, Key::K),
        (Shortcut::EditPaste, Key::U),
    ] {
        prefs.set_test_shortcut(id, egui::KeyboardShortcut::new(Modifiers::SHIFT, key));
    }
    crate::settings::editor_keys::install(&roll.ctx, &prefs);
    let selection = [roll.at(0.3, 61), roll.at(2.35, 57)];
    roll.stroke(&selection);
    assert_eq!(roll.editor.selected_notes.len(), 2);
    let count = roll.notes(0).len();
    // The keys that these commands had do nothing here any more.
    for event in [Event::Copy, Event::Cut] {
        assert!(roll.frame(vec![event]).1.is_empty());
    }
    assert!(key(&mut roll, Key::X, Modifiers::COMMAND).is_empty());
    assert!(roll.frame(vec![Event::Paste("text".into())]).1.is_empty());
    assert!(key(&mut roll, Key::J, Modifiers::SHIFT).is_empty());
    let edits = key(&mut roll, Key::U, Modifiers::SHIFT);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), count + 2);
    let edits = key(&mut roll, Key::K, Modifiers::SHIFT);
    roll.apply(&edits);
    assert_eq!(roll.notes(0).len(), count);
}

#[test]
fn f0495_marquee_copy_cut_and_paste_are_local_and_preserve_linked_expression() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let selection = [roll.at(0.3, 61), roll.at(2.35, 57)];
    assert!(roll.stroke(&selection).is_empty());
    assert_eq!(roll.editor.selected_notes.len(), 2);
    let (copied, edits) = roll.frame(vec![Event::Copy]);
    assert!(edits.is_empty());
    let marker = copied
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .expect("Native paste requires non-empty clipboard text");
    assert_eq!(marker, "NDMS piano roll (2)");
    let edits = roll.frame(vec![Event::Paste(marker)]).1;
    assert!(!edits.is_empty());
    roll.apply(&edits);
    for i in [0, 1] {
        assert_eq!(&roll.notes(i)[3..], &roll.notes(i)[..2]);
    }
    assert_eq!(
        roll.editor.selected_notes,
        roll.ids(0)[3..].iter().copied().collect()
    );
    let edits = key(&mut roll, Key::ArrowUp, Modifiers::NONE);
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[3]["pitch"], 61);
    assert_eq!(roll.notes(0)[4]["pitch"], 59);
    let moved = roll.session.document().manifest().clone();
    let edits = key(&mut roll, Key::X, Modifiers::COMMAND);
    roll.apply(&edits);
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        before["tracks"]
    );
    assert!(roll.editor.selected_notes.is_empty());
    let edits = key(&mut roll, Key::V, Modifiers::COMMAND);
    roll.apply(&edits);
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        moved["tracks"]
    );
    for _ in 0..4 {
        roll.session.undo(roll.session.stamp()).unwrap();
    }
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        before["tracks"]
    );
    for _ in 0..4 {
        roll.session.redo(roll.session.stamp()).unwrap();
    }
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        moved["tracks"]
    );
}

#[test]
fn f0495_cut_restores_each_source_clip_or_uses_the_active_clip_and_trims() {
    for fallback in [false, true] {
        let mut roll = roll_with_clips(false, false, |m| {
            m["tracks"][0]["midiClips"][0]["controllers"] =
                json!([{"ctl":11,"beats":[0.2],"values":[0.7]}]);
            m["tracks"][0]["midiClips"][1]["lengthBeats"] = json!(3.75);
            [(0, 1), (1, 0)]
        });
        let before = roll.session.document().manifest().clone();
        let (canvas, _) = grid(&mut roll);
        roll.click(at(canvas, 5.625, 62), Modifiers::NONE);
        roll.click(at(canvas, 8.375, 63), Modifiers::SHIFT);
        let cut = roll.frame(vec![Event::Cut]).1;
        assert_eq!(cut.len(), 2);
        roll.apply(&cut);
        if fallback {
            roll.editor.tool_clips.clear();
            roll.selection.clip = Some(1);
            let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
                .gamma_multiply(0.8);
            let point = roll
                .frame(vec![])
                .0
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.fill == tone => Some(r.rect.center()),
                    _ => None,
                })
                .unwrap();
            roll.click(point, Modifiers::NONE);
        }
        let edits = key(&mut roll, Key::V, Modifiers::COMMAND);
        assert!(
            !edits.is_empty(),
            "fallback={fallback}, selected={:?}",
            roll.editor.selected_notes
        );
        roll.apply(&edits);
        assert_eq!(roll.editor.selected_notes.len(), 2);
        if fallback {
            assert_eq!(roll.notes(1)[1]["length"], 0.25);
            assert_eq!(roll.notes(1)[1]["mpe"]["pressure"], json!([0.125, 0.5]));
            assert_eq!(roll.notes(1)[2]["start"], 0.25);
        } else {
            assert_eq!(
                roll.notes(0)[1],
                before["tracks"][0]["midiClips"][0]["notes"][1]
            );
            assert_eq!(roll.notes(1).len(), 1);
            assert_eq!(
                roll.session.document().manifest()["tracks"][1]["midiClips"][0]["notes"][1]["pitch"],
                63
            );
        }
        assert_eq!(
            roll.session.document().manifest()["tracks"][0]["midiClips"][0]["controllers"],
            before["tracks"][0]["midiClips"][0]["controllers"]
        );
        roll.session.undo(roll.session.stamp()).unwrap();
        roll.undo();
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            before["tracks"]
        );
    }
}

#[test]
fn f0495_q_ignores_pointer_snap_and_bounds_the_grid_to_the_source() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[1]["start"] = json!(0.71);
        notes[2]["start"] = json!(3.37);
        notes[2]["length"] = json!(0.6);
    });
    roll.editor.grid_settings.snap = false;
    roll.click(roll.at(1., 58), Modifiers::NONE);
    roll.click(roll.at(3.5, 62), Modifiers::SHIFT);
    let changes = key(&mut roll, Key::Q, Modifiers::NONE);
    assert_eq!(changes.len(), 2);
    roll.apply(&changes);
    assert_eq!(roll.notes(0)[1]["start"], 0.75);
    assert_eq!(roll.notes(0)[2]["start"], 3.25);
    roll.undo();
}

#[test]
fn f0495_command_drag_copies_linked_expression_or_crosses_a_clip_seam() {
    for multi in [false, true] {
        let mut roll = if multi {
            selected_roll(false, false)
        } else {
            Roll::new()
        };
        let before = roll.session.document().manifest().clone();
        let (from, to, source, dest, pitch) = if multi {
            let (canvas, _) = grid(&mut roll);
            (at(canvas, 5.75, 62), at(canvas, 6.75, 63), 1, 1, 63)
        } else {
            (roll.at(1., 60), roll.at(2., 61), 0, 0, 61)
        };
        let id = roll.ids(0)[source];
        let index = roll.ids(dest).len();
        let primary = PointerButton::Primary;
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        assert!(roll.button(from, primary, true, ctrl).is_empty());
        assert!(roll.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let stamp = roll.session.stamp();
        let (_, pending) = roll.editor.piano_preview(stamp).unwrap();
        let expected = roll
            .session
            .preview(stamp, pending)
            .unwrap()
            .document()
            .manifest()
            .clone();
        assert_eq!(roll.session.document().manifest(), &before);
        let commands = roll.button(to, primary, false, ctrl);
        roll.apply(&commands);
        assert_eq!(roll.session.document().manifest(), &expected);
        assert!(roll.editor.piano_preview(stamp).is_none());
        let copy = roll.ids(dest)[index];
        assert_ne!(copy, id);
        assert_eq!(roll.editor.selected_notes, BTreeSet::from([copy]));
        assert_eq!(roll.notes(dest)[index]["pitch"], pitch);
        assert_eq!(
            roll.notes(dest)[index]["start"],
            if multi { 0.5 } else { 1.5 }
        );
        let original = &before["tracks"][0]["midiClips"][0]["notes"][source];
        assert_eq!(&roll.notes(0)[source], original);
        assert_eq!(roll.notes(dest)[index]["mpe"], original["mpe"]);
        if !multi {
            assert_eq!(roll.notes(1)[index]["extension"]["tag"], 6);
        }
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &expected);
    }
}

#[test]
fn f0495_save_shortcut_settles_a_fresh_paste_before_the_project_snapshot() {
    let mut roll = selected_roll(false, false);
    let (canvas, _) = grid(&mut roll);
    let before = roll.session.document().manifest()["tracks"].clone();
    let at_note = at(canvas, 5.75, 62);
    assert!(roll.click(at_note, Modifiers::NONE).is_empty());
    assert!(key(&mut roll, Key::C, Modifiers::COMMAND).is_empty());
    let paste = key(&mut roll, Key::V, Modifiers::COMMAND);
    roll.apply(&paste);
    assert_eq!(roll.notes(0).len(), 3);
    let placed = roll.ids(0)[2];

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Placement.nota");
    let ctx = roll.ctx;
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(roll.session.document().clone(), &ctx);
    let workspace = app.workspace.as_mut().unwrap();
    workspace.session = roll.session;
    workspace.editor = roll.editor;
    let modifiers = Modifiers::COMMAND;
    let mut input = egui::RawInput {
        modifiers,
        events: [true, false]
            .map(|pressed| Event::Key {
                key: Key::S,
                physical_key: Some(Key::S),
                pressed,
                repeat: false,
                modifiers,
            })
            .into(),
        ..Default::default()
    };
    eframe::App::raw_input_hook(&mut app, &ctx, &mut input);
    let mut actions = Vec::new();
    let _ = ctx.run(input, |ctx| app.shortcuts(ctx, &mut actions));
    assert!(matches!(actions.as_slice(), [crate::Action::Save]));
    crate::files::TEST_DESTINATION.with_borrow_mut(|dest| *dest = Some(path.clone()));
    app.dispatch(actions.pop().unwrap(), &ctx);
    assert_eq!(app.path(), Some(path.as_path()));
    let saved = crate::ProjectDocument::open(&path).unwrap();
    assert_eq!(saved.manifest()["tracks"], before);
    assert!(!app.dirty());
    let workspace = app.workspace.as_mut().unwrap();
    assert!(
        workspace
            .editor
            .settle_note_placement(workspace.session.stamp())
            .is_empty()
    );
    assert!(workspace.editor.selected_notes.contains(&placed));
    app.dispatch(crate::Action::Undo, &ctx);
    assert!(app.dirty());
    app.dispatch(crate::Action::Redo, &ctx);
    assert!(!app.dirty());
}

#[test]
fn f0495_placed_notes_cover_only_their_owner_when_released_or_saved() {
    for save in [false, true] {
        let mut roll = selected_roll(false, false);
        let (canvas, _) = grid(&mut roll);
        let before = roll.session.document().manifest().clone();
        let at_note = at(canvas, 5.75, 62);
        assert!(roll.click(at_note, Modifiers::NONE).is_empty());
        assert!(key(&mut roll, Key::C, Modifiers::COMMAND).is_empty());
        let paste = key(&mut roll, Key::V, Modifiers::COMMAND);
        roll.apply(&paste);
        let placed = roll.ids(0)[2];
        assert_eq!(roll.notes(0).len(), 3);
        let stacked = roll.session.document().manifest().clone();
        let edits = if save {
            roll.editor.settle_note_placement(roll.session.stamp())
        } else {
            key(&mut roll, Key::Escape, Modifiers::NONE)
        };
        assert!(!edits.is_empty());
        roll.apply(&edits);
        assert_eq!(roll.ids(0)[1], placed);
        assert_eq!(roll.notes(0).len(), 2);
        assert_eq!(
            roll.session.document().manifest()["tracks"],
            before["tracks"]
        );
        assert!(
            roll.editor
                .settle_note_placement(roll.session.stamp())
                .is_empty()
        );
        roll.session.undo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &stacked);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.ids(0)[1], placed);
    }
}

#[test]
fn f0495_move_then_click_truncates_linked_mpe_and_undo_restores_it() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let edits = roll.stroke(&[roll.at(3., 62), roll.at(1.25, 60)]);
    assert!(!edits.is_empty());
    roll.apply(&edits);
    let stacked = roll.session.document().manifest().clone();
    assert_eq!(roll.notes(0)[0]["length"], 1.);
    let edits = roll.click(roll.at(3., 58), Modifiers::NONE);
    assert!(!edits.is_empty());
    roll.apply(&edits);
    for i in [0, 1] {
        let note = &roll.notes(i)[0];
        close(&note["length"], 0.5);
        assert_eq!(note["extension"]["tag"], 5 + i);
        assert_eq!(note["mpe"]["extra"], "keep");
        close(&note["mpe"]["pressure"][2], 0.375);
    }
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &stacked);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0495_auto_expand_restores_edges_notes_and_control_messages_in_one_undo() {
    for left in [true, false] {
        let mut roll = roll_with_clips(false, false, |m| {
            m["tracks"][0]["midiClips"][0]["controllers"] =
                json!([{"ctl":11,"beats":[0.2],"values":[0.7]}]);
            [(0, 1), (1, 0)]
        });
        roll.editor.tool_clips.clear();
        roll.editor.clip_panel.expand_notes = true;
        let before = roll.session.document().manifest().clone();
        let original = roll.ids(0);
        roll.frame(Vec::new());
        roll.editor.first = -1.;
        roll.editor.zoom = 95.;
        let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
            .gamma_multiply(0.8);
        let notes: Vec<_> = roll
            .frame(Vec::new())
            .0
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r)
                    if r.fill == tone && r.rect.height() <= PITCH_ROW && r.rect.width() > 40. =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(notes.len(), 2);
        let edits = if left {
            let pos = notes[0].left_center() - vec2(95., PITCH_ROW);
            assert!(roll.click(pos, Modifiers::NONE).is_empty());
            roll.click(pos, Modifiers::NONE)
        } else {
            let edge = notes[1].right_center() - vec2(2., 0.);
            roll.stroke(&[edge, edge + vec2(47.5, 0.)])
        };
        assert_eq!(edits.len(), 2, "{edits:?}");
        roll.apply(&edits);
        let after = roll.session.document().manifest().clone();
        let clip = &after["tracks"][0]["midiClips"][0];
        close(&clip["lengthBeats"], 4.5);
        if left {
            close(&clip["startBeat"], 1.5);
            close(&clip["notes"][0]["start"], 1.);
            close(&clip["notes"][2]["start"], 0.);
            close(&clip["controllers"][0]["beats"][0], 0.7);
            assert_eq!(roll.editor.note, Some(roll.ids(0)[2]));
        } else {
            close(&clip["startBeat"], 2.);
            close(&clip["notes"][1]["length"], 1.);
            close(&clip["controllers"][0]["beats"][0], 0.2);
        }
        assert_eq!(
            clip["notes"][1]["mpe"],
            before["tracks"][0]["midiClips"][0]["notes"][1]["mpe"]
        );
        assert_eq!(&roll.ids(0)[..2], original);
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &after);
    }
}

#[test]
fn f0495_repeated_paste_keeps_the_last_copy_selected_and_undo_drops_old_overlap() {
    let mut roll = Roll::new();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    let before = roll.session.document().manifest().clone();
    assert!(key(&mut roll, Key::C, Modifiers::COMMAND).is_empty());
    let mut last = roll.ids(0)[0];
    for _ in 0..3 {
        let edits = key(&mut roll, Key::V, Modifiers::COMMAND);
        roll.apply(&edits);
        assert_eq!(roll.notes(0).len(), 4);
        assert_eq!(roll.ids(0)[3], roll.editor.note.unwrap());
        assert_ne!(roll.ids(0)[3], last);
        last = roll.ids(0)[3];
    }
    for _ in 0..3 {
        roll.session.undo(roll.session.stamp()).unwrap();
        assert!(roll.frame(vec![]).1.is_empty());
    }
    assert!(key(&mut roll, Key::Escape, Modifiers::NONE).is_empty());
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0138_q_and_strength_restart_on_the_roll_bar_even_across_meter_changes() {
    for markers in [false, true] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            notes[1]["start"] = json!(2.78);
            notes[1]["length"] = json!(0.5);
            notes[2]["start"] = json!(3.24);
        });
        let mut manifest = roll.session.document().manifest().clone();
        let transport = &mut manifest["transport"];
        transport["timeSigNumerator"] = json!(3);
        transport["timeSigDenominator"] = json!(4);
        if markers {
            transport["meterMarkers"] = json!([
                {"bar":0,"numerator":3,"denominator":4},
                {"bar":1,"numerator":7,"denominator":8}
            ]);
        }
        manifest["tracks"][0]["midiClips"][0]["startBeat"] = json!(3.5);
        manifest["tracks"][0]["midiClips"][1]["startBeat"] = json!(8);
        roll.session =
            ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
        roll.selection.track = roll.session.track_id(0).unwrap();
        roll.editor.grid_settings.snap = false;
        roll.editor.clip_panel.quantize_strength = 50;
        let before = roll.session.document().manifest().clone();
        let ids = roll.ids(0);
        roll.frame(Vec::new());
        roll.focus();
        assert!(key(&mut roll, Key::Q, Modifiers::NONE).is_empty());
        assert!(roll.control("Quantize").1.is_empty());
        assert!(roll.control("1/2").1.is_empty());
        roll.choose(Key::Escape);
        roll.click(roll.at(3., 58), Modifiers::NONE);
        roll.click(roll.at(3.5, 62), Modifiers::SHIFT);
        let changes = key(&mut roll, Key::Q, Modifiers::NONE);
        roll.apply(&changes);
        let after = roll.session.document().manifest().clone();
        for clip in 0..2 {
            let notes = roll.notes(clip);
            assert_eq!(notes[0], before["tracks"][0]["midiClips"][clip]["notes"][0]);
            close(&notes[1]["start"], 3.);
            close(&notes[2]["start"], 3.);
        }
        assert_eq!(roll.editor.selected_notes, BTreeSet::from([ids[1], ids[2]]));
        assert!(key(&mut roll, Key::Q, Modifiers::NONE).is_empty());
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &after);
        roll.undo();
        assert!(roll.control("Quantize").1.is_empty());
        let (_, half) = roll.control("Quantize notes");
        roll.apply(&half);
        close(&roll.notes(0)[1]["start"], 2.89);
        close(&roll.notes(0)[2]["start"], 3.12);
        roll.undo();
    }
}

#[test]
fn f0268_the_roll_zooms_out_to_six_pixels_a_beat() {
    let mut roll = Roll::new();
    roll.editor.zoom = 1.0;
    roll.frame(vec![]);
    assert_eq!(roll.editor.zoom, 6.0);
}

#[test]
fn f0268_the_project_numerator_picks_the_roll_step_in_every_meter_region() {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    let transport = &mut manifest["transport"];
    transport["timeSigNumerator"] = json!(4);
    transport["timeSigDenominator"] = json!(4);
    transport["meterMarkers"] = json!([{"bar":0,"numerator":2,"denominator":4}]);
    roll.session = ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
    roll.selection.track = roll.session.track_id(0).unwrap();
    let assets = Assets::empty(false);
    let song = Song::read(&roll.session, &assets);
    let target = SelectedClip::resolve(&roll.session, &song, roll.selection).unwrap();
    // At 6 px per beat Auto picks one bar from 4/4. A 2/4 bar would need two.
    roll.editor.zoom = 6.0;
    let at = |beat: f64| roll.editor.snap(target, beat - target.clip.start);
    assert_eq!(at(1.7) + target.clip.start, 2.0);
    assert_eq!(at(5.7) + target.clip.start, 6.0);
}

#[test]
fn f0138_q_ignores_detailed_transform_amount_swing_and_ends() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[2]["start"] = json!(2.69);
        notes[2]["length"] = json!(0.42);
    });
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(2.9, 62), Modifiers::NONE);
    roll.generate("Quantize", true);
    assert!(roll.control("More…").1.is_empty());
    super::multi_clip::set_numeric(&mut roll, "100.0%", 50.);
    super::multi_clip::set_numeric(&mut roll, "0.000×", 0.5);
    assert!(roll.control("Quantize Ends").1.is_empty());
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_some());
    roll.choose(Key::Escape);
    roll.frame(Vec::new());
    roll.click(roll.at(2.9, 62), Modifiers::NONE);
    assert_eq!(roll.editor.selected_notes, BTreeSet::from([roll.ids(0)[2]]));
    let changes = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&changes);
    let mut expected = before.clone();
    for clip in 0..2 {
        expected["tracks"][0]["midiClips"][clip]["notes"][2]["start"] = json!(2.75);
    }
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0138_multi_clip_q_uses_the_numerator_and_nearest_grid_inside_each_owner() {
    let mut roll = roll_with_clips(false, false, |m| {
        m["transport"]["timeSigNumerator"] = json!(7);
        m["transport"]["timeSigDenominator"] = json!(8);
        m["tracks"][0]["midiClips"][0]["startBeat"] = json!(4.25);
        m["tracks"][0]["midiClips"][1]["startBeat"] = json!(9);
        [(0, 1), (1, 0)]
    });
    let before = roll.session.document().manifest().clone();
    roll.editor.clip_panel.quantize_step = 4;
    let (canvas, _) = grid(&mut roll);
    let other = roll.session.track_id(1).unwrap();
    roll.editor
        .multi_clip
        .locked
        .insert(roll.session.clip_id(other, ClipKind::Midi, 0).unwrap());
    roll.click(canvas.center(), Modifiers::NONE);
    assert!(key(&mut roll, Key::A, Modifiers::COMMAND).is_empty());
    assert_eq!(roll.editor.selected_notes.len(), 3);
    let commands = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&commands);
    // Onsets 4.75 and 7.75. Beat 4 precedes the clip, so use beats 6 and 7.
    close(&roll.notes(0)[0]["start"], 1.75);
    close(&roll.notes(0)[1]["start"], 2.75);
    close(&roll.notes(1)[0]["start"], 2.);
    assert_eq!(
        roll.session.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0138_q_does_not_erase_an_unselected_note_when_the_selection_is_released() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[0]["start"] = json!(0.61);
        notes[1] = json!({"pitch":60, "start":1.68, "length":0.5, "velocity":0.7});
    });
    roll.editor.clip_panel.quantize_step = 3;
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    let changes = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&changes);
    assert!(key(&mut roll, Key::Escape, Modifiers::NONE).is_empty());
    for clip in 0..2 {
        assert_eq!(
            roll.notes(clip)[1],
            before["tracks"][0]["midiClips"][clip]["notes"][1]
        );
    }
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0138_palette_quantize_settles_paste_once_and_rejects_stale_actions() {
    use crate::{Action, Desktop, settings::Shortcut};
    for (original, needs_move) in [(2.69, true), (2.75, false)] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            notes[2]["start"] = json!(original);
        });
        roll.click(roll.at(2.9, 62), Modifiers::NONE);
        assert!(key(&mut roll, Key::C, Modifiers::COMMAND).is_empty());
        let paste = key(&mut roll, Key::V, Modifiers::COMMAND);
        roll.apply(&paste);
        let stacked = roll.session.document().manifest().clone();
        let copy = roll.ids(0)[3];
        let clip = roll
            .session
            .clip_id(roll.selection.track, ClipKind::Midi, 0)
            .unwrap();
        let ctx = roll.ctx;
        let mut app = Desktop::empty(None, vec![]);
        app.replace(roll.session.document().clone(), &ctx);
        let ws = app.workspace.as_mut().unwrap();
        ws.session = roll.session;
        ws.editor = roll.editor;
        ws.refresh();
        ws.arrangement.selection = Some(roll.selection);
        let stamp = ws.session.stamp();
        let mut stale = stamp;
        stale.revision -= 1;
        let request = app
            .command_action(Shortcut::RollQuantize, &ctx, egui::ViewportId::ROOT)
            .unwrap();
        assert!(matches!(&request, Action::RollCommand(s, c, _) if *s == stamp && *c == clip));
        app.dispatch(
            Action::RollCommand(stale, clip, Shortcut::RollQuantize),
            &ctx,
        );
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        app.dispatch(request, &ctx);
        assert_eq!(
            app.workspace.as_ref().unwrap().session.stamp().revision,
            stamp.revision + if needs_move { 2 } else { 1 }
        );
        let check = |app: &Desktop, expected| {
            let ws = app.workspace.as_ref().unwrap();
            let notes = ws.session.note_ids(clip).unwrap();
            assert_eq!(notes.len(), 3);
            assert_eq!(notes[2], copy);
            close(
                &ws.session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][2]["start"],
                expected,
            );
        };
        check(&app, 2.75);
        if needs_move {
            app.dispatch(Action::Undo, &ctx);
            check(&app, original);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &stacked
        );
        app.dispatch(Action::Redo, &ctx);
        if needs_move {
            app.dispatch(Action::Redo, &ctx);
        }
        check(&app, 2.75);
    }
}

#[test]
fn f1055_a_controller_button_quantizes_the_selected_notes() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[0]["start"] = json!(0.61);
    });
    roll.click(roll.at(0.7, 60), Modifiers::NONE);
    assert!(roll.editor.has_note_selection());
    let before = roll.session.document().manifest().clone();
    let ctx = roll.ctx;
    let mut app = crate::Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.replace(roll.session.document().clone(), &ctx);
    let ws = app.workspace.as_mut().unwrap();
    ws.session = roll.session;
    ws.editor = roll.editor;
    ws.refresh();
    ws.arrangement.selection = Some(roll.selection);
    let start = |app: &crate::Desktop| {
        let session = &app.workspace.as_ref().unwrap().session;
        session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["start"].clone()
    };
    app.press_controller_command("roll.quantize", &ctx);
    close(&start(&app), 0.5);
    app.press_controller_command("edit.undo", &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest(), &before);
    app.press_controller_command("edit.redo", &ctx);
    close(&start(&app), 0.5);
}

#[test]
fn f0138_q_settles_a_paste_before_quantizing_the_copy_as_a_separate_edit() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[2]["start"] = json!(2.69);
    });
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(2.9, 62), Modifiers::NONE);
    assert!(key(&mut roll, Key::C, Modifiers::COMMAND).is_empty());
    let paste = key(&mut roll, Key::V, Modifiers::COMMAND);
    roll.apply(&paste);
    let stacked = roll.session.document().manifest().clone();
    let copy = roll.ids(0)[3];
    let settle = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.session.apply(roll.session.stamp(), &settle).unwrap();
    let settled = roll.session.document().manifest().clone();
    assert_eq!(roll.notes(0).len(), 3);
    close(&roll.notes(0)[2]["start"], 2.69);
    let (_, changes) = roll.frame(Vec::new());
    roll.apply(&changes);
    close(&roll.notes(0)[2]["start"], 2.75);
    assert_eq!(roll.ids(0)[2], copy);
    assert_eq!(roll.editor.selected_notes, BTreeSet::from([copy]));
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &settled);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &stacked);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0495_auto_expand_follows_arrows_resize_and_duplicate_on_the_original_clip() {
    for (shortcut, modifiers) in [
        (Key::ArrowRight, Modifiers::NONE),
        (Key::ArrowRight, Modifiers::SHIFT),
        (Key::D, Modifiers::COMMAND),
    ] {
        for multi in [false, true] {
            let mut roll = selected_roll(false, false);
            if !multi {
                roll.editor.tool_clips.clear();
            }
            let before = roll.session.document().manifest().clone();
            let ids = roll.ids(0);
            let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
                .gamma_multiply(0.8);
            let note = roll
                .frame(Vec::new())
                .0
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r)
                        if r.fill == tone
                            && r.rect.height() <= PITCH_ROW
                            && r.rect.width() > 8. =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .unwrap();
            let start = if multi {
                let (canvas, _) = grid(&mut roll);
                at(canvas, 5.75, 62)
            } else {
                note.center() + vec2(6. * note.width(), -2. * PITCH_ROW)
            };
            roll.editor.grid_settings =
                serde_json::from_value(json!({"auto":false,"fixed":1,"snap":false})).unwrap();
            roll.editor.clip_panel.expand_notes = true;
            roll.click(start, Modifiers::NONE);
            assert_eq!(roll.editor.note, Some(ids[1]));
            let edits = key(&mut roll, shortcut, modifiers);
            assert!(
                !edits.is_empty(),
                "{shortcut:?} {modifiers:?} multi={multi}"
            );
            roll.apply(&edits);
            let after = roll.session.document().manifest().clone();
            let clips = &after["tracks"][0]["midiClips"];
            assert_eq!(clips[1], before["tracks"][0]["midiClips"][1]);
            let notes = &clips[0]["notes"];
            let last = if shortcut == Key::D { 2 } else { 1 };
            let start = notes[last]["start"].as_f64().unwrap();
            let length = notes[last]["length"].as_f64().unwrap();
            close(
                &notes[last]["length"],
                if modifiers.shift { 0.625 } else { 0.5 },
            );
            close(&clips[0]["lengthBeats"], start + length);
            close(
                &notes[last]["start"],
                if shortcut == Key::D {
                    4.
                } else if modifiers.shift {
                    3.5
                } else {
                    3.75
                },
            );
            assert_eq!(
                notes[last]["extension"],
                before["tracks"][0]["midiClips"][0]["notes"][1]["extension"]
            );
            assert_eq!(roll.editor.note, Some(roll.ids(0)[last]));
            roll.undo();
            assert_eq!(roll.session.document().manifest(), &before);
            roll.session.redo(roll.session.stamp()).unwrap();
            assert_eq!(roll.session.document().manifest(), &after);
        }
    }
}

#[test]
fn f0495_auto_expand_drag_and_left_handle_rebase_the_preview_and_keep_cc_in_time() {
    for (resize, copy) in [(false, false), (true, false), (false, true)] {
        let mut roll = roll_with_clips(false, false, |m| {
            m["tracks"][0]["midiClips"][0]["controllers"] =
                json!([{"ctl":11,"beats":[0.2],"values":[0.7]}]);
            [(0, 1), (1, 0)]
        });
        let before = roll.session.document().manifest().clone();
        let ids = roll.ids(0);
        let (canvas, _) = grid(&mut roll);
        roll.editor.clip_panel.expand_notes = true;
        let from = at(canvas, if resize { 2.53 } else { 2.75 }, 60);
        let to = from - vec2(canvas.width() / 11., 0.);
        let mods = if copy {
            Modifiers::COMMAND
        } else {
            Modifiers::NONE
        };
        assert!(
            roll.button(from, PointerButton::Primary, true, mods)
                .is_empty()
        );
        assert!(roll.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        let stamp = roll.session.stamp();
        let (_, commands) = roll.editor.piano_preview(stamp).unwrap();
        let preview = roll.session.preview(stamp, commands).unwrap();
        let expected = preview.document().manifest().clone();
        let clip = &expected["tracks"][0]["midiClips"][0];
        close(&clip["startBeat"], 1.5);
        close(&clip["lengthBeats"], 4.5);
        close(&clip["controllers"][0]["beats"][0], 0.7);
        close(&clip["notes"][1]["start"], 4.);
        let moved = if copy { 2 } else { 0 };
        close(&clip["notes"][moved]["start"], 0.);
        close(
            &clip["notes"][moved]["length"],
            if resize { 1.5 } else { 0.5 },
        );
        assert_eq!(roll.session.document().manifest(), &before);
        let edits = roll.button(to, PointerButton::Primary, false, mods);
        roll.apply(&edits);
        assert_eq!(roll.session.document().manifest(), &expected);
        assert_eq!(&roll.ids(0)[..2], &ids);
        assert_eq!(roll.editor.note, Some(roll.ids(0)[moved]));
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &expected);
    }
}

#[test]
fn f0495_auto_expand_keeps_multiple_clips_on_their_own_tracks_and_cancels_cleanly() {
    let mut roll = selected_roll(false, false);
    let before = roll.session.document().manifest().clone();
    let (canvas, _) = grid(&mut roll);
    roll.editor.clip_panel.expand_notes = true;
    let first = at(canvas, 2.75, 60);
    let second = at(canvas, 8.5, 63);
    roll.click(first, Modifiers::NONE);
    roll.click(second, Modifiers::SHIFT);
    let end = at(canvas, 1.75, 60);
    assert!(
        roll.button(first, PointerButton::Primary, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    assert!(key(&mut roll, Key::Escape, Modifiers::NONE).is_empty());
    assert!(
        roll.button(end, PointerButton::Primary, false, Modifiers::NONE)
            .is_empty()
    );
    assert!(!roll.session.can_undo());
    let edits = roll.stroke(&[first, end]);
    roll.apply(&edits);
    let after = roll.session.document().manifest().clone();
    for (track, start, length) in [(0, 1.5, 4.5), (1, 7.25, 3.75)] {
        let clip = &after["tracks"][track]["midiClips"][0];
        close(&clip["startBeat"], start);
        close(&clip["lengthBeats"], length);
        close(&clip["notes"][0]["start"], 0.);
        assert_eq!(
            after["tracks"][track]["midiClips"][1],
            before["tracks"][track]["midiClips"][1]
        );
    }
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
}

#[test]
fn f0495_auto_expand_draw_targets_the_active_clip_and_preserves_the_preference() {
    let mut roll = selected_roll(false, false);
    let before = roll.session.document().manifest().clone();
    let (canvas, _) = grid(&mut roll);
    assert!(roll.control("Clip").1.is_empty());
    assert!(roll.control("Auto expand").1.is_empty());
    let saved = serde_json::to_string(&roll.editor.clip_panel).unwrap();
    roll.editor.clip_panel = serde_json::from_str(&saved).unwrap();
    let start = at(canvas, 6.5, 61);
    roll.click(start, Modifiers::NONE);
    let edits = roll.click(start, Modifiers::NONE);
    roll.apply(&edits);
    close(&roll.notes(0)[2]["start"], 4.5);
    let after = roll.session.document().manifest().clone();
    let clips = &after["tracks"][0]["midiClips"];
    close(
        &clips[0]["lengthBeats"],
        4.5 + roll.notes(0)[2]["length"].as_f64().unwrap(),
    );
    assert_eq!(clips[1], before["tracks"][0]["midiClips"][1]);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
}

#[test]
fn f0138_triplet_q_falls_back_inside_the_clip_and_skips_a_trimmed_note() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        notes[1]["start"] = json!(3.85);
        notes[1]["length"] = json!(0.5);
        notes[2]["start"] = json!(3.45);
        notes[2]["length"] = json!(0.4);
    });
    let before = roll.session.document().manifest().clone();
    roll.editor.clip_panel.quantize_step = 4;
    roll.editor.clip_panel.quantize_triplet = true;
    roll.click(roll.at(3.65, 62), Modifiers::NONE);
    roll.click(roll.at(3.95, 58), Modifiers::SHIFT);
    let edits = key(&mut roll, Key::Q, Modifiers::NONE);
    roll.apply(&edits);
    close(&roll.notes(0)[2]["start"], 8. / 3.);
    assert_eq!(
        roll.notes(0)[1],
        before["tracks"][0]["midiClips"][0]["notes"][1]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f0495_arrows_preserve_an_off_grid_offset_and_resize_by_the_roll_minimum() {
    for snap in [true, false] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            notes[0]["start"] = json!(0.61);
        });
        roll.editor.grid_settings =
            serde_json::from_value(json!({"auto":false,"fixed":1,"snap":snap})).unwrap();
        let before = roll.session.document().manifest().clone();
        roll.click(roll.at(1., 60), Modifiers::NONE);
        let move_right = key(&mut roll, Key::ArrowRight, Modifiers::NONE);
        roll.apply(&move_right);
        close(&roll.notes(0)[0]["start"], 0.86);
        roll.undo();
        let shorten = key(&mut roll, Key::ArrowLeft, Modifiers::SHIFT);
        roll.apply(&shorten);
        let after = roll.session.document().manifest().clone();
        for clip in 0..2 {
            let length = if snap { 0.75 } else { 0.875 };
            let n = &roll.notes(clip)[0];
            close(&n["start"], 0.61);
            close(&n["length"], length);
            close(&n["mpe"]["bend"][2], length);
            close(&n["mpe"]["pressure"][0], length * 0.25);
            assert_eq!(n["mpe"]["extra"], "keep");
            assert_eq!(n["extension"], json!({"tag": 5+clip}));
        }
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &after);
    }
}

#[test]
fn f0495_pitch_expression_label_stays_readable_beside_the_quantize_selection() {
    let mut roll = Roll::new();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    for multi in [false, true] {
        if multi {
            roll.click(roll.at(3., 62), Modifiers::SHIFT);
        }
        let output = roll.frame(Vec::new()).0;
        let label = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Pitch expression" => Some(&t.galley),
                _ => None,
            })
            .expect("expression menu for the selected notes");
        assert_eq!(label.rows.len(), 1, "multi={multi}");
    }
    assert!(!roll.session.can_undo());
}
