// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

impl Roll {
    fn transport_frame(
        &mut self,
        position: f64,
        events: Vec<Event>,
    ) -> (Option<f64>, Vec<Command>) {
        let (_, commands) = self.ruler_frame(position, events, Modifiers::NONE);
        (self.editor.take_seek(), commands)
    }

    fn ruler_frame(
        &mut self,
        position: f64,
        events: Vec<Event>,
        modifiers: Modifiers,
    ) -> (egui::FullOutput, Vec<Command>) {
        self.tick += 1;
        let mut commands = Vec::new();
        let song = Song::read(&self.session, &self.assets);
        let frame = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                time: Some(f64::from(self.tick) / 60.),
                events,
                modifiers,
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
        (frame, commands)
    }
}

#[test]
fn f2154_remapped_split_and_join_select_both_halves_and_round_trip_linked_clips() {
    let mut roll = Roll::new();
    let prefs = serde_json::from_value(json!({
        "shortcuts":{"roll.splitNotes":egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6)},
        "alternate_shortcuts":{"roll.joinNotes":egui::KeyboardShortcut::new(Modifiers::NONE, Key::F7)}
    })).unwrap();
    editor_keys::install(&roll.ctx, &prefs);
    let before = roll.session.document().manifest().clone();
    assert!(roll.click(roll.at(1.25, 58), Modifiers::NONE).is_empty());
    assert!(roll.transport_frame(1., vec![press(Key::I)]).1.is_empty());
    assert!(
        roll.transport_frame(0.75, vec![press(Key::F6)])
            .1
            .is_empty()
    );
    roll.key(Key::F6, Modifiers::NONE, false);
    let edits = roll.transport_frame(1., vec![press(Key::F6)]).1;
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    let split = roll.session.document().manifest().clone();
    for clip in [0, 1] {
        close(&roll.notes(clip)[1]["length"], 0.25);
        close(&roll.notes(clip)[3]["start"], 1.);
        assert_eq!(roll.notes(clip)[3]["muted"], true);
    }
    let edits = roll.transport_frame(1., vec![press(Key::F7)]).1;
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &split);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn f2154_split_interpolates_expression_and_join_rejects_expression_or_different_notes() {
    let mut roll = Roll::new();
    assert!(roll.click(roll.at(0.75, 60), Modifiers::NONE).is_empty());
    let edits = roll.transport_frame(1., vec![press(Key::I)]).1;
    roll.apply(&edits);
    assert_eq!(roll.notes(0)[3]["mpe"]["bend"], json!([0., 0.4, 0.5, 0.8]));
    assert!(roll.transport_frame(1., vec![press(Key::N)]).1.is_empty());
    roll.undo();
    roll.focus_grid();
    roll.key(Key::A, Modifiers::COMMAND, true);
    assert!(roll.transport_frame(1., vec![press(Key::N)]).1.is_empty());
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

#[test]
fn ruler_trims_the_active_midi_clip_without_seeking_or_editing_its_notes() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    roll.click(roll.at(1., 60), Modifiers::NONE);
    let selected = roll.editor.selected_notes.clone();
    let edge = roll.at(4., 64) - vec2(4., PITCH_ROW * 0.5 + TIME_HEADER - 3.);
    let end = edge - vec2(roll.reference.width() * 0.48, 0.);
    for cancel in [true, false] {
        for events in [
            vec![Event::PointerMoved(edge), click(edge, true)],
            vec![Event::PointerMoved(end)],
        ] {
            let (seek, edits) = roll.transport_frame(1., events);
            assert!(
                seek.is_none() && edits.is_empty(),
                "trimming sought to {seek:?}"
            );
        }
        if cancel {
            roll.transport_frame(1., vec![press(Key::Escape)]);
        }
        let (seek, edits) = roll.transport_frame(1., vec![click(end, false)]);
        assert!(seek.is_none());
        assert_eq!(roll.editor.selected_notes, selected);
        if cancel {
            assert!(edits.is_empty());
            assert!(!roll.session.can_undo());
            continue;
        }
        assert!(matches!(
            edits.as_slice(),
            [Command::ResizeMidiClip {
                length_beats: 3.5,
                ..
            }]
        ));
        roll.apply(&edits);
        let mut expected = before.clone();
        expected["tracks"][0]["midiClips"][0]["lengthBeats"] = json!(3.5);
        assert_eq!(roll.session.document().manifest(), &expected);
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &expected);
    }
}

#[test]
fn ruler_start_handle_tracks_alt_and_preserves_the_source_on_undo() {
    let mut roll = Roll::new();
    roll.selection.clip = Some(1);
    let before = roll.session.document().manifest().clone();
    let (frame, _) = roll.ruler_frame(5., vec![], Modifiers::NONE);
    let edge = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.size() == vec2(5., 7.) => Some(r.rect.center()),
            _ => None,
        })
        .expect("left edge");
    let moved = edge + vec2(roll.reference.width() * 0.29, 0.);
    roll.transport_frame(5., vec![Event::PointerMoved(edge), click(edge, true)]);
    let (draft, edits) = roll.ruler_frame(5., vec![Event::PointerMoved(moved)], Modifiers::NONE);
    assert!(edits.is_empty() && roll.editor.take_seek().is_none());
    assert!(
        draft
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "0.3.3"))
    );
    let (free, edits) = roll.ruler_frame(5., vec![], Modifiers::ALT);
    assert!(edits.is_empty());
    assert!(free.shapes.iter().any(|s| matches!(&s.shape,
        Shape::Rect(r) if r.rect.size() == vec2(5., 7.) && (r.rect.center().x - moved.x).abs() < 3.
    )));
    let (_, edits) = roll.ruler_frame(5., vec![click(moved, false)], Modifiers::ALT);
    assert!(
        matches!(edits.as_slice(), [Command::TrimMidiClipStart {start_beat, ..}] if (*start_beat - 4.29).abs() < 1e-5)
    );
    roll.apply(&edits);
    let clip = &roll.session.document().manifest()["tracks"][0]["midiClips"][1];
    assert!((clip["lengthBeats"].as_f64().unwrap() - 3.71).abs() < 1e-5);
    assert!((clip["notes"][0]["start"].as_f64().unwrap() - 0.21).abs() < 1e-5);
    assert_eq!(
        roll.notes(0)[0],
        before["tracks"][0]["midiClips"][0]["notes"][0]
    );
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
}

#[test]
fn scrolled_track_ruler_discards_a_stale_drag_and_trims_only_the_active_clip() {
    let mut roll = Roll::new();
    roll.selection.clip = Some(1);
    roll.editor.clip_panel.track_mode = true;
    roll.transport_frame(5., vec![]);
    roll.editor.zoom = 240.;
    roll.editor.first = 3.;
    let (frame, _) = roll.ruler_frame(5., vec![], Modifiers::NONE);
    let handles = frame
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.size() == vec2(5., 7.) => Some(r.rect.center()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(handles.len(), 1, "only the active clip start is visible");
    let edge = handles[0];
    let moved = edge + vec2(60., 0.);
    for stale in [true, false] {
        roll.transport_frame(5., vec![Event::PointerMoved(edge)]);
        roll.transport_frame(5., vec![click(edge, true)]);
        let (draft, _) = roll.ruler_frame(5., vec![Event::PointerMoved(moved)], Modifiers::NONE);
        assert!(
            draft
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "0.3.3")),
            "no trim preview, stale={stale}"
        );
        if stale {
            roll.session
                .apply(
                    roll.session.stamp(),
                    &[Command::SetNoteVelocity {
                        note: roll.ids(0)[0],
                        velocity: 0.65,
                    }],
                )
                .unwrap();
        }
        let (seek, edits) = roll.transport_frame(5., vec![click(moved, false)]);
        assert!(seek.is_none());
        if stale {
            assert!(edits.is_empty());
            roll.undo();
            continue;
        }
        let before = roll.session.document().manifest().clone();
        roll.apply(&edits);
        let clips = &roll.session.document().manifest()["tracks"][0]["midiClips"];
        assert_eq!(clips[0], before["tracks"][0]["midiClips"][0]);
        assert_eq!(clips[1]["startBeat"], 4.25);
        assert_eq!(clips[1]["lengthBeats"], 3.75);
        roll.undo();
    }
}

#[test]
fn ruler_right_edge_hides_later_notes_and_does_not_snap_a_stationary_click() {
    let mut roll = Roll::new();
    let before = roll.session.document().manifest().clone();
    let notes = roll.notes(0).to_vec();
    let edge = roll.at(4., 64) - vec2(4., PITCH_ROW * 0.5 + TIME_HEADER - 3.);
    let beat = roll.reference.width();
    let drag = |roll: &mut Roll, from: Pos2, to: Pos2, modifiers: Modifiers| {
        roll.ruler_frame(
            1.,
            vec![Event::PointerMoved(from), click(from, true)],
            Modifiers::NONE,
        );
        roll.ruler_frame(1., vec![Event::PointerMoved(to)], modifiers);
        let (_, edits) = roll.ruler_frame(1., vec![click(to, false)], modifiers);
        let [Command::ResizeMidiClip { length_beats, .. }] = edits.as_slice() else {
            panic!("{edits:?}")
        };
        let length = *length_beats;
        roll.apply(&edits);
        length
    };
    // PianoRollView.cs:2275-2278 bounds the right edge by LoopResize.MinTrimLength alone.
    // The last note ends at 3.25, and the clip may still end before it.
    let end = edge - vec2(beat * 2., 0.);
    assert_eq!(drag(&mut roll, edge, end, Modifiers::NONE), 2.);
    // ClipArrangementOps.cpp:430 trimClip keeps every note.
    assert_eq!(roll.notes(0), &notes);
    let dir = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(roll.session.document(), &dir.path().join("trim.nota")).unwrap();
    let shorter = std::mem::replace(
        &mut roll.session,
        ProjectSession::new(ProjectDocument::open(saved.root()).unwrap()),
    );
    let clip = &roll.session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 2.);
    assert_eq!(clip["notes"].as_array().unwrap().len(), 3);
    roll.session = shorter;

    // Extending the clip again shows the notes it hid.
    assert_eq!(drag(&mut roll, end, edge, Modifiers::NONE), 4.);
    assert_eq!(roll.notes(0), &notes);
    roll.session.undo(roll.session.stamp()).unwrap();
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);

    // LoopResize.cs:12 leaves one grid step with snap and 1/10000 beat without it.
    // The adaptive grid steps by 1/8 beat at this zoom.
    let past_start = edge - vec2(beat * 6., 0.);
    assert_eq!(drag(&mut roll, edge, past_start, Modifiers::NONE), 0.125);
    roll.undo();
    let free = drag(&mut roll, edge, past_start, Modifiers::ALT);
    assert!((free - 0.0001).abs() < 1e-9, "{free}");
    roll.undo();

    roll.transport_frame(1., vec![Event::PointerMoved(edge), click(edge, true)]);
    let (seek, edits) = roll.transport_frame(1., vec![click(edge, false)]);
    assert!(edits.is_empty() && seek.is_none());
}

#[test]
fn f0495_i_splits_on_the_playhead_and_n_joins_only_compatible_notes() {
    for (pitch, join) in [(60, false), (58, true)] {
        let mut roll = Roll::new();
        roll.click(roll.at(1., pitch), Modifiers::NONE);
        let before = roll.session.document().manifest().clone();
        let (seek, edits) = roll.transport_frame(1., vec![press(Key::I)]);
        assert!(seek.is_none());
        assert_eq!(edits.len(), 1);
        roll.apply(&edits);
        assert_eq!(roll.notes(0)[3]["start"], 1.);
        assert_eq!(roll.editor.selected_notes.len(), 2);
        let (_, edits) = roll.transport_frame(1., vec![press(Key::N)]);
        if join {
            assert!(!edits.is_empty());
            roll.apply(&edits);
            assert_eq!(roll.editor.selected_notes.len(), 1);
            assert_eq!(
                roll.session.document().manifest()["tracks"],
                before["tracks"]
            );
            roll.session.undo(roll.session.stamp()).unwrap();
        } else {
            assert!(edits.is_empty());
            assert_eq!(
                roll.notes(0)[3]["mpe"]["pressure"],
                json!([0.0, 0.5, 0.25, 0.6])
            );
        }
        roll.undo();
    }
}

/// Nota gives a slot no meter grid (MainWindow.axaml.cs 451), so its roll counts bars by the project
/// numerator (PianoRollView.cs 748-752, 2079-2093) and draws no accents.
#[test]
fn f0061_f0073_a_session_slot_ignores_the_meter_markers_of_the_song() {
    let draw = |markers: Value| {
        let mut roll = Roll::new();
        let mut manifest = roll.session.document().manifest().clone();
        let notes = manifest["tracks"][0]["midiClips"][0]["notes"].clone();
        manifest["sceneCount"] = json!(1);
        manifest["tracks"][0]["sessionSlots"] = json!([
            {"scene": 0, "name": "Loop", "lengthBeats": 8, "loop": true, "notes": notes}
        ]);
        manifest["transport"]["timeSigNumerator"] = json!(4);
        manifest["transport"]["timeSigDenominator"] = json!(4);
        manifest["transport"]["meterMarkers"] = markers;
        roll.session =
            ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
        roll.editor = Editor::default();
        let track = roll.session.track_id(0).unwrap();
        let row = &roll.session.document().manifest()["tracks"][0]["sessionSlots"][0];
        let clip = Clip::session_slot(row);
        let song = Song::read(&roll.session, &roll.assets);
        let mut shapes = Vec::new();
        for tick in 0..3 {
            let output = roll.ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
                    time: Some(f64::from(tick) / 60.),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        roll.editor.show_session_slot(
                            ui,
                            &roll.session,
                            &song,
                            &roll.assets,
                            (track, 0, &clip, row),
                            None,
                        );
                    });
                },
            );
            shapes = output
                .shapes
                .into_iter()
                .filter_map(|shape| match shape.shape {
                    Shape::LineSegment { points, stroke } if points[0].x == points[1].x => {
                        Some(format!("{points:?} {stroke:?}"))
                    }
                    Shape::Text(text) => Some(format!("{:?} {}", text.pos, text.galley.text())),
                    _ => None,
                })
                .collect();
        }
        let target = SelectedClip {
            session_slot: Some(0),
            id: roll.session.session_clip_id(track, 0).unwrap(),
            clip: &clip,
            track: song.track(track).unwrap(),
            track_data: &roll.session.document().manifest()["tracks"][0],
            data: row,
            song: &song,
            session: &roll.session,
        };
        // Auto picks one bar at 6 px a beat.
        roll.editor.zoom = 6.;
        let bars = [1.7, 2.9, 5.7, 6.4].map(|beat| roll.editor.snap(target, beat));
        (shapes, bars)
    };
    let plain = draw(json!([]));
    assert!(plain.0.len() > 40, "{}", plain.0.len());
    assert_eq!(plain.1, [0., 4., 4., 8.]);
    let marked = draw(json!([
        {"bar": 0, "numerator": 3, "denominator": 4, "gridCount": 3, "gridAccents": 5},
        {"bar": 1, "numerator": 5, "denominator": 8}
    ]));
    assert_eq!(marked.1, plain.1);
    assert_eq!(marked.0, plain.0);
}

#[test]
fn f0495_session_ruler_has_only_a_loop_end_and_never_seeks() {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    let notes = manifest["tracks"][0]["midiClips"][0]["notes"].clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"][0]["sessionSlots"] = json!([{"scene":0,"name":"Loop","lengthBeats":4,"loop":true,"notes":notes,"controllers":[{"ctl":11,"beats":[0.75],"values":[0.3]}]}]);
    roll.session = ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
    roll.editor = Editor::default();
    let track = roll.session.track_id(0).unwrap();
    let before = roll.session.document().manifest().clone();
    let frame = |roll: &mut Roll, events: Vec<Event>| {
        roll.tick += 1;
        let row = &roll.session.document().manifest()["tracks"][0]["sessionSlots"][0];
        let clip = Clip::session_slot(row);
        let song = Song::read(&roll.session, &roll.assets);
        let mut edits = Vec::new();
        let output = roll.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                time: Some(f64::from(roll.tick) / 60.),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edits = roll.editor.show_session_slot(
                        ui,
                        &roll.session,
                        &song,
                        &roll.assets,
                        (track, 0, &clip, row),
                        None,
                    );
                });
            },
        );
        assert!(roll.editor.take_seek().is_none());
        (output, edits)
    };
    let output = frame(&mut roll, vec![]).0;
    let handles: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == themed(MUTED) && r.rect.size() == vec2(5., 7.) => {
                Some(r.rect.center())
            }
            _ => None,
        })
        .collect();
    assert_eq!(handles.len(), 1);
    let edge = handles[0];
    let width = roll.editor.zoom as f32;
    let left = edge - vec2(4. * width - 6., 0.);
    let end = edge - vec2(1.5 * width, 0.);
    for (from, cancel) in [(left, false), (edge, true), (edge, false)] {
        assert!(
            frame(
                &mut roll,
                vec![Event::PointerMoved(from), click(from, true)]
            )
            .1
            .is_empty()
        );
        assert!(
            frame(&mut roll, vec![Event::PointerMoved(end)])
                .1
                .is_empty()
        );
        if cancel {
            assert!(frame(&mut roll, vec![press(Key::Escape)]).1.is_empty());
        }
        let edits = frame(&mut roll, vec![click(end, false)]).1;
        if from == left || cancel {
            assert!(edits.is_empty());
            continue;
        }
        assert!(matches!(
            edits.as_slice(),
            [Command::SetSessionSlotLength {
                scene: 0,
                length_beats: 2.5,
                ..
            }]
        ));
        roll.session.apply(roll.session.stamp(), &edits).unwrap();
    }
    let mut expected = before.clone();
    expected["tracks"][0]["sessionSlots"][0]["lengthBeats"] = json!(2.5);
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        expected["tracks"]
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(
        roll.session.document().manifest()["tracks"],
        expected["tracks"]
    );
}

#[test]
fn f2154_join_must_not_drop_distinct_note_extensions() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        *notes = json!([
            {"pitch":60, "start":0.5, "length":1.0, "velocity":0.8, "extension":{"tag":5}},
            {"pitch":60, "start":1.5, "length":1.0, "velocity":0.8, "extension":{"tag":7}}
        ]);
    });
    roll.focus_grid();
    roll.key(Key::A, Modifiers::COMMAND, true);
    assert_eq!(roll.editor.selected_notes.len(), 2);
    let edits = roll.transport_frame(1., vec![press(Key::N)]).1;
    assert!(edits.is_empty(), "{edits:?}");
}

/// PianoRollView pans both axes with the middle button and edits nothing.
#[test]
fn f2154_middle_drag_pans_time_and_pitch_without_edits() {
    let mut roll = Roll::new();
    let from = roll.at(2.0, 60);
    let note = |roll: &mut Roll| {
        let tone = track_color(Song::read(&roll.session, &roll.assets).tracks[0].color)
            .gamma_multiply(0.8);
        roll.frame(Vec::new())
            .0
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(shape) if shape.fill == tone => Some(shape.rect.min),
                _ => None,
            })
            .unwrap()
    };
    let before = note(&mut roll);
    let delta = vec2(-30.0, 24.0);
    let to = from + delta;
    let stamp = roll.session.stamp();
    assert!(
        roll.button(from, PointerButton::Middle, true, Modifiers::NONE)
            .is_empty()
    );
    assert!(roll.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    assert!(
        roll.button(to, PointerButton::Middle, false, Modifiers::NONE)
            .is_empty()
    );
    let moved = note(&mut roll) - before;
    assert!((moved - delta).length() < 1.0, "{moved:?}");
    assert_eq!(roll.session.stamp(), stamp);
}
