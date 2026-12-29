// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::arrangement::{Arrangement, add_track::TrackMenu};

fn select_arrangement_clips(roll: &mut Roll) {
    let song = Song::read(&roll.session, &roll.assets);
    let mut arrangement = Arrangement::default();
    let mut render = |events, modifiers| {
        roll.tick += 1;
        roll.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 360.0))),
                time: Some(f64::from(roll.tick) / 60.0),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let input = arrangement.show(
                        ui,
                        &roll.session,
                        &song,
                        &roll.assets,
                        (0.0, false),
                        TrackMenu {
                            language: crate::settings::Language::English,
                            recent: &[],
                        },
                        &crate::mixer::CueOutput::Disabled,
                    );
                    assert!(input.commands.is_empty());
                });
            },
        )
    };
    let tree = render(Vec::new(), Modifiers::NONE)
        .platform_output
        .accesskit_update
        .unwrap();
    for (label, modifiers) in [
        ("Repeat", Modifiers::NONE),
        ("Second", Modifiers::SHIFT),
        ("Opening", Modifiers::SHIFT),
    ] {
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let point = pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        for pressed in [true, false] {
            render(
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
                modifiers,
            );
        }
    }
    roll.selection = arrangement.selection.unwrap();
    assert_eq!(roll.selection.track, song.tracks[0].id);
    assert_eq!(roll.selection.clip, Some(0));
    roll.editor.tool_clips = arrangement.additional_midi_selections(&roll.session, &song);
    assert_eq!(roll.editor.tool_clips.len(), 2);
}

fn selected_roll() -> Roll {
    selected_roll_with(|_| {})
}

fn selected_roll_with(setup: impl FnOnce(&mut Value)) -> Roll {
    let mut roll = Roll::new();
    let mut manifest = roll.session.document().manifest().clone();
    let first = &mut manifest["tracks"][0]["midiClips"][0];
    first["name"] = json!("Opening");
    let repeat = &mut manifest["tracks"][0]["midiClips"][1];
    repeat["name"] = json!("Repeat");
    manifest["tracks"][1] = json!({
        "type": 1, "name": "Other track",
        "midiClips": [
            {"name":"Second","startBeat":6,"lengthBeats":2,"notes":[
                {"pitch":67,"start":0.25,"length":0.25,"velocity":0.7},
                {"pitch":69,"start":1.5,"length":0.25,"velocity":0.8}
            ]},
            {"name":"Untouched","startBeat":9,"lengthBeats":2,"notes":[
                {"pitch":72,"start":0.5,"length":0.5,"velocity":0.9}
            ]}
        ]
    });
    setup(&mut manifest);
    let document = roll.session.document().with_manifest(manifest).unwrap();
    roll.session = ProjectSession::new(document);
    select_arrangement_clips(&mut roll);
    roll.frame(Vec::new());
    roll
}

#[test]
fn generator_previews_distinct_selected_clips_with_their_own_length_and_one_undo() {
    let mut roll = selected_roll();
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    roll.generate("Euclidean", false);
    let (_, edits) = roll.editor.piano_preview(roll.session.stamp()).unwrap();
    let fallback = roll.session.preview(stamp, edits).unwrap();
    assert_eq!(
        fallback.document().manifest()["tracks"][1],
        before["tracks"][1]
    );
    assert_ne!(
        fallback.document().manifest()["tracks"][0],
        before["tracks"][0]
    );

    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("Whole selected clips").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("More…").1.is_empty());
    let (_, edits) = roll.editor.piano_preview(roll.session.stamp()).unwrap();
    let candidate = roll.session.preview(stamp, edits).unwrap();
    let result = candidate.document().manifest();
    for (track, count, len) in [(0, 5, 4.0), (1, 3, 2.0)] {
        let clip = &result["tracks"][track]["midiClips"][0];
        let notes = array(&clip["notes"]);
        assert_eq!(notes.len(), count);
        assert_eq!(notes[0]["start"], 0.0);
        assert!(notes.iter().all(|note| {
            let start = note["start"].as_f64().unwrap();
            let length = note["length"].as_f64().unwrap();
            note["pitch"] == 36 && start >= 0.0 && start + length <= len
        }));
    }
    assert_eq!(
        result["tracks"][0]["midiClips"][0]["notes"],
        result["tracks"][0]["midiClips"][1]["notes"]
    );
    assert_eq!(
        result["tracks"][1]["midiClips"][1],
        before["tracks"][1]["midiClips"][1]
    );
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
    let expected = result.clone();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(roll.session.document(), 48_000).unwrap();
    let instruments = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut endpoint) = ndms_realtime::connect(renderer, graph);
    control
        .preview_midi(
            graph,
            ndms_engine::MidiPreview::prepare(candidate.document(), 48_000.0).unwrap(),
        )
        .unwrap();
    let mut block = [[0.0; 2]; 128];
    control.play();
    for (track, sample) in [(0, 0), (1, 144_000)] {
        control.seek(sample);
        endpoint.process(&mut block);
        assert_eq!(instruments.sounding_notes(track), Some([1 << 36, 0]));
        assert!(block.iter().flatten().any(|sample| sample.abs() > 1e-3));
    }
    roll.choose(Key::Escape);
    assert!(roll.editor.piano_preview(stamp).is_none());
    control.cancel_midi_preview();
    endpoint.process(&mut block);
    assert_eq!(instruments.sounding_notes(1), Some([0, 0]));
    control.seek(150_001);
    endpoint.process(&mut block);
    assert_eq!(instruments.sounding_notes(1), Some([0, 1 << (67 - 64)]));
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());

    roll.generate("Euclidean", false);
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("Whole selected clips").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("More…").1.is_empty());
    let (_, edits) = roll.control("Apply");
    let mut app = crate::Desktop::empty(None, vec![]);
    let mut workspace =
        crate::Workspace::new(ndms_project::ProjectDocument::new(), &roll.ctx, false);
    std::mem::swap(&mut workspace.session, &mut roll.session);
    app.workspace = Some(workspace);
    app.dispatch(crate::Action::PanelCommands(stamp, edits), &roll.ctx);
    let mut workspace = app.workspace.unwrap();
    assert_eq!(workspace.session.document().manifest(), &expected);
    workspace.session.undo(workspace.session.stamp()).unwrap();
    assert_eq!(workspace.session.document().manifest(), &before);
    assert!(!workspace.session.can_undo());
}

#[test]
fn transform_changes_only_the_notes_selected_in_each_clip_and_cancels_without_history() {
    let mut roll = selected_roll();
    let before = roll.session.document().manifest().clone();
    let stamp = roll.session.stamp();
    roll.generate("Span", true);
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("C4 · beat 0.500").1.is_empty());
    let song = Song::read(&roll.session, &roll.assets);
    let first = format!("{} · Opening · beat 0.000", song.tracks[0].title);
    assert!(roll.control(&first).1.is_empty());
    assert!(
        roll.control("Other track · Second · beat 6.000")
            .1
            .is_empty()
    );
    assert!(roll.control("G4 · beat 0.250").1.is_empty());
    assert!(roll.control("Clip scope").1.is_empty());
    assert!(roll.control("More…").1.is_empty());

    let (_, edits) = roll.editor.piano_preview(roll.session.stamp()).unwrap();
    let preview = roll.session.preview(stamp, edits).unwrap();
    let expected = preview.document().manifest().clone();
    let first = &expected["tracks"][0]["midiClips"][0]["notes"];
    let second = &expected["tracks"][1]["midiClips"][0]["notes"];
    close(&first[0]["length"], 3.5);
    close(&second[0]["length"], 1.75);
    for track in 0..2 {
        let original = &before["tracks"][track]["midiClips"][0]["notes"];
        let actual = &expected["tracks"][track]["midiClips"][0]["notes"];
        assert_eq!(array(actual).get(1..), array(original).get(1..));
    }
    let (_, edits) = roll.control("Apply");
    roll.apply(&edits);
    assert_eq!(roll.session.document().manifest(), &expected);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);

    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("New seed").1.is_empty());
    roll.choose(Key::Escape);
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert_eq!(roll.session.document().manifest(), &before);
    assert!(!roll.session.can_undo());
}

fn tool_preview(roll: &Roll) -> Option<Value> {
    let stamp = roll.session.stamp();
    let (_, commands) = roll.editor.piano_preview(stamp)?;
    Some(
        roll.session
            .preview(stamp, commands)
            .unwrap()
            .document()
            .manifest()
            .clone(),
    )
}

pub(super) fn set_numeric(roll: &mut Roll, display: &str, value: f64) {
    use eframe::egui::accesskit::ActionData;

    let tree = roll
        .frame(Vec::new())
        .0
        .platform_output
        .accesskit_update
        .unwrap();
    let target = tree
        .nodes
        .iter()
        .find(|(_, node)| node.value() == Some(display))
        .unwrap_or_else(|| {
            panic!(
                "missing numeric control {display}: {:?}",
                tree.nodes
                    .iter()
                    .filter_map(|(_, node)| node.value())
                    .collect::<Vec<_>>()
            )
        })
        .0;
    assert!(
        roll.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value)),
        })])
        .1
        .is_empty()
    );
}

#[test]
fn all_clip_tools_preview_and_apply_to_the_selected_notes_in_two_clips() {
    for (tool, transform) in [
        ("Rhythm", false),
        ("Seed", false),
        ("Stacks", false),
        ("Euclidean", false),
        ("Melodic Steps", false),
        ("Shape", false),
        ("Arpeggiate", true),
        ("Connect", true),
        ("Ornament", true),
        ("Quantize", true),
        ("Randomize", true),
        ("Recombine", true),
        ("Span", true),
        ("Strum", true),
        ("Time Warp", true),
        ("Velocity Shaper", true),
    ] {
        let mut roll = selected_roll_with(|manifest| {
            for (track, chord, landing, shift) in [(0, [60, 65], 69, 0.0), (1, [63, 67], 70, 0.05)]
            {
                let notes = json!([
                    {"pitch": chord[0], "start": 0.53 + shift, "length": 0.6, "velocity": 0.75},
                    {"pitch": chord[1], "start": 0.53 + shift, "length": 0.06, "velocity": 0.62},
                    {"pitch": landing, "start": 1.38 + shift, "length": 0.2, "velocity": 0.8},
                    {"pitch": 56, "start": 1.8, "length": 0.15, "velocity": 0.6, "marker": "untouched"}
                ]);
                manifest["tracks"][track]["midiClips"][0]["notes"] = notes.clone();
                if track == 0 {
                    manifest["tracks"][track]["midiClips"][1]["notes"] = notes;
                }
            }
        });
        let before = roll.session.document().manifest().clone();
        for track in 0..2 {
            let track = roll.session.track_id(track).unwrap();
            let clip = roll.session.clip_id(track, ClipKind::Midi, 0).unwrap();
            roll.editor
                .selected_notes
                .extend(&roll.session.note_ids(clip).unwrap()[..3]);
        }
        let selected = roll.editor.selected_notes.clone();
        roll.generate(tool, transform);
        assert!(roll.control("More…").1.is_empty());
        match tool {
            "Randomize" => {
                set_numeric(&mut roll, "50.0%", 100.0);
                assert!(roll.control("Stay in scale").1.is_empty());
            }
            "Recombine" => {
                assert!(roll.control("Shuffle Pitch").1.is_empty());
                assert!(roll.control("Mirror Pitch").1.is_empty());
            }
            _ => {}
        }
        assert!(roll.control("More…").1.is_empty());
        let original_tuning = tool_preview(&roll);
        for control in ["Set Scale", "D", "Harmonic Minor", "Set Scale"] {
            assert!(roll.control(control).1.is_empty(), "{tool}: {control}");
        }
        assert!(roll.control("More…").1.is_empty());
        let replace = tool_preview(&roll).unwrap_or_else(|| panic!("{tool}: no Replace preview"));
        set_numeric(&mut roll, "Seed 1", 2.0);
        let rerolled = tool_preview(&roll);
        if matches!(tool, "Rhythm" | "Seed" | "Melodic Steps" | "Randomize") {
            assert_ne!(rerolled.as_ref(), Some(&replace), "{tool}: seed 2");
        } else {
            assert_eq!(
                rerolled.as_ref(),
                Some(&replace),
                "{tool}: deterministic settings"
            );
        }
        set_numeric(&mut roll, "Seed 2", 1.0);
        assert_eq!(
            tool_preview(&roll).as_ref(),
            Some(&replace),
            "{tool}: fixed seed"
        );

        if matches!(
            tool,
            "Seed" | "Stacks" | "Melodic Steps" | "Shape" | "Connect" | "Ornament"
        ) {
            assert_ne!(
                original_tuning.as_ref(),
                Some(&replace),
                "{tool}: scale preview"
            );
        }

        assert!(roll.control("Add").1.is_empty());
        let add = tool_preview(&roll).unwrap_or_else(|| before.clone());
        assert!(roll.control("More…").1.is_empty());
        for (track, clip_len) in [(0, 4.0), (1, 2.0)] {
            let original = array(&before["tracks"][track]["midiClips"][0]["notes"]);
            let replace_notes = array(&replace["tracks"][track]["midiClips"][0]["notes"]);
            let add_notes = array(&add["tracks"][track]["midiClips"][0]["notes"]);
            assert_ne!(replace_notes, original, "{tool}, track {track}: Replace");
            // Nota 0.64.1 shortens the earlier note when Add retriggers its pitch.
            let lengths = match tool {
                "Arpeggiate" => [0.5, 0.06, 0.2],
                "Ornament" => [0.125, 0.03, 0.1],
                "Quantize" => [0.6, 0.06, if track == 0 { 0.12 } else { 0.07 }],
                _ => [0.6, 0.06, 0.2],
            };
            for (index, length) in lengths.into_iter().enumerate() {
                let mut updated = add_notes[index].clone();
                close(&updated["length"], length);
                updated["length"] = original[index]["length"].clone();
                assert_eq!(updated, original[index], "{tool}, track {track}: Add");
            }
            assert_eq!(add_notes[3], original[3]);
            assert!(
                replace_notes.contains(&original[3]),
                "{tool}, track {track}: unselected note"
            );
            for note in replace_notes.iter().chain(add_notes) {
                let start = note["start"].as_f64().unwrap();
                let len = note["length"].as_f64().unwrap();
                assert!(
                    start >= 0.0 && len > 0.0 && start + len <= clip_len,
                    "{tool}: {note}"
                );
                if matches!(
                    tool,
                    "Seed"
                        | "Stacks"
                        | "Melodic Steps"
                        | "Shape"
                        | "Connect"
                        | "Ornament"
                        | "Randomize"
                        | "Recombine"
                ) && !original.iter().any(|old| old["pitch"] == note["pitch"])
                {
                    let pitch = note["pitch"].as_u64().unwrap();
                    assert!(
                        matches!(pitch % 12, 1 | 2 | 4 | 5 | 7 | 9 | 10),
                        "{tool}: {note}"
                    );
                }
                if matches!(tool, "Rhythm" | "Euclidean") && !original.contains(note) {
                    assert_eq!(note["pitch"], 36, "{tool}");
                }
            }
            if matches!(
                tool,
                "Rhythm"
                    | "Seed"
                    | "Stacks"
                    | "Euclidean"
                    | "Melodic Steps"
                    | "Shape"
                    | "Connect"
                    | "Ornament"
                    | "Quantize"
                    | "Strum"
            ) {
                assert!(
                    add_notes.len() > original.len(),
                    "{tool}, track {track}: Add produced no notes"
                );
            }
        }
        assert_eq!(
            replace["tracks"][1]["midiClips"][1],
            before["tracks"][1]["midiClips"][1]
        );
        assert_eq!(
            add["tracks"][1]["midiClips"][1],
            before["tracks"][1]["midiClips"][1]
        );

        let (_, commands) = roll.control("Apply");
        if add == before {
            assert!(
                commands.is_empty(),
                "{tool}: Add would duplicate existing notes"
            );
        } else {
            assert!(roll.editor.selected_notes.is_empty());
            roll.apply(&commands);
            assert_eq!(roll.session.document().manifest(), &add, "{tool}: Add");
            roll.undo();
            assert_eq!(
                roll.session.document().manifest(),
                &before,
                "{tool}: undo Add"
            );
            roll.editor.selected_notes = selected.clone();
        }

        assert!(roll.control("More…").1.is_empty());
        assert!(roll.control("Replace").1.is_empty());
        assert!(roll.control("More…").1.is_empty());
        assert_eq!(roll.session.document().manifest(), &before);
        assert!(!roll.session.can_undo());
        let (_, commands) = roll.control("Apply");
        assert!(roll.editor.selected_notes.is_empty());
        roll.apply(&commands);
        assert_eq!(roll.session.document().manifest(), &replace, "{tool}");
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before, "{tool}");
        roll.editor.selected_notes = selected;

        assert!(roll.control("More…").1.is_empty());
        assert!(roll.control("New seed").1.is_empty());
        assert!(roll.control("More…").1.is_empty());
        assert!(tool_preview(&roll).is_some(), "{tool}: rearmed preview");
        assert!(roll.control("Cancel").1.is_empty());
        assert!(tool_preview(&roll).is_none(), "{tool}: canceled audition");
        assert_eq!(roll.session.document().manifest(), &before, "{tool}");
        assert!(!roll.session.can_undo());
    }
}

#[test]
fn f1880_remove_out_of_scale_honours_scale_and_locks_and_undoes_linked_notes_together() {
    use crate::settings::Shortcut::RollRemoveOutOfScale;
    let mut roll = selected_roll_with(|manifest| {
        manifest["tracks"][1]["midiClips"][0]["notes"][0]["pitch"] = json!(66);
    });
    let song = Song::read(&roll.session, &roll.assets);
    let before = roll.session.document().manifest().clone();
    let available = |r: &Roll| {
        r.editor
            .has_out_of_scale_notes(&r.session, &song, r.selection.into())
    };
    let remove = |r: &mut Roll| {
        r.editor
            .roll_command(&r.session, &song, r.selection, RollRemoveOutOfScale)
    };
    assert!(!available(&roll));
    assert!(remove(&mut roll).is_err());
    roll.editor.scale.enabled = true;
    let clip = roll
        .session
        .clip_id(roll.session.track_id(1).unwrap(), ClipKind::Midi, 0)
        .unwrap();
    assert_eq!(remove(&mut roll).unwrap().len(), 2);
    roll.editor.multi_clip.locked.insert(clip);
    assert!(available(&roll));
    let edits = remove(&mut roll).unwrap();
    assert_eq!(edits.len(), 1);
    roll.apply(&edits);
    for i in 0..2 {
        assert_eq!(roll.notes(i).len(), 2);
        assert_eq!(
            roll.notes(i)[0],
            before["tracks"][0]["midiClips"][i]["notes"][0]
        );
        assert_eq!(roll.notes(i)[1]["pitch"], 62);
    }
    let after = roll.session.document().manifest().clone();
    assert_eq!(after["tracks"][1], before["tracks"][1]);
    roll.undo();
    assert_eq!(roll.session.document().manifest(), &before);
    roll.session.redo(roll.session.stamp()).unwrap();
    assert_eq!(roll.session.document().manifest(), &after);
}
