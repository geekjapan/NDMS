// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn same_pitch_hits_shorten_linked_notes_in_add_and_selected_replace() {
    for add in [false, true] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            notes[0]["pitch"] = json!(36);
            notes[2]["pitch"] = json!(36);
            notes[2]["start"] = json!(1.75);
        });
        let before = roll.session.document().manifest().clone();
        let ids = [roll.ids(0), roll.ids(1)];
        if !add {
            roll.editor.selected_notes.insert(ids[0][1]);
        }
        roll.generate("Euclidean", false);
        if add {
            for label in ["More…", "Add", "More…"] {
                assert!(roll.control(label).1.is_empty());
            }
        }

        let stamp = roll.session.stamp();
        let (_, commands) = roll.editor.piano_preview(stamp).unwrap();
        let preview = roll.session.preview(stamp, commands).unwrap();
        let expected = preview.document().manifest().clone();
        assert_eq!(roll.session.document().manifest(), &before);
        assert!(!roll.session.can_undo());
        let (_, commands) = roll.control("Apply");
        roll.apply(&commands);
        assert_eq!(roll.session.document().manifest(), &expected);
        for (clip, ids) in ids.iter().enumerate() {
            let original = &before["tracks"][0]["midiClips"][clip]["notes"];
            let notes = roll.notes(clip);
            assert_eq!(notes.len(), if add { 7 } else { 6 });
            assert_eq!(roll.ids(clip)[0], ids[0]);
            close(&notes[0]["length"], 0.5);
            assert_eq!(notes[0]["extension"], original[0]["extension"]);
            assert_eq!(notes[0]["mpe"]["bend"], json!([0.0, 0.0, 0.5, 0.8]));
            assert_eq!(notes[0]["mpe"]["pressure"], json!([0.125, 0.4, 0.375, 0.6]));
            assert_eq!(notes[1 + usize::from(add)], original[2]);
            if add {
                assert_eq!(notes[1], original[1]);
            }
            for (note, beat) in notes[notes.len() - 4..].iter().zip([0., 1., 2.5, 3.25]) {
                assert_eq!(note["pitch"], 36);
                close(&note["start"], beat);
                close(&note["length"], 0.125);
            }
        }
        roll.undo();
        assert_eq!(roll.session.document().manifest(), &before);
        roll.session.redo(roll.session.stamp()).unwrap();
        assert_eq!(roll.session.document().manifest(), &expected);
        let dir = tempfile::tempdir().unwrap();
        let saved =
            ndms_storage::save_as(roll.session.document(), &dir.path().join("hits.nota")).unwrap();
        let reopened = ProjectDocument::open(saved.root()).unwrap();
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
    }
}

#[test]
fn quantize_add_keeps_the_original_id_when_the_copy_moves_earlier() {
    let mut roll = Roll::with_note_fixture(false, |notes| notes[0]["start"] = json!(0.6));
    let id = roll.ids(0)[0];
    let original = roll.notes(0).to_vec();
    roll.editor.selected_notes.insert(id);
    roll.generate("Quantize", true);
    for label in ["More…", "Add", "More…"] {
        assert!(roll.control(label).1.is_empty());
    }
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    assert_eq!(roll.ids(0)[0], id);
    assert_eq!(&roll.notes(0)[..3], original);
    let copy = &roll.notes(0)[3];
    close(&copy["start"], 0.5);
    close(&copy["length"], 0.1);
    close(&copy["mpe"]["bend"][2], 0.1);
    assert_eq!(copy["extension"], original[0]["extension"]);
    roll.undo();
    assert_eq!(roll.notes(0), original);
}

#[test]
fn clip_end_and_close_retriggers_keep_the_minimum_length_and_drop_duplicates() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        *notes = json!([
            {"pitch":60,"start":3.49,"length":0.61,"velocity":0.8},
            {"pitch":60,"start":3.493,"length":0.9,"velocity":0.5},
            {"pitch":60,"start":3.4930004,"length":0.09,"velocity":0.6},
            {"pitch":65,"start":3.999,"length":0.4,"velocity":0.9},
            {"pitch":69,"start":4.0,"length":0.25,"velocity":0.8}
        ]);
    });
    let original = roll.notes(0).to_vec();
    roll.generate("Velocity Shaper", true);
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    let notes = roll.notes(0);
    assert_eq!(notes.len(), 3);
    close(&notes[0]["length"], 1.0 / 64.0);
    close(&notes[1]["length"], 4.0 - 3.493);
    close(&notes[2]["length"], 1.0 / 64.0);
    roll.undo();
    assert_eq!(roll.notes(0), original);
}

#[test]
fn arpeggio_decay_uses_the_full_chord_at_the_clip_end() {
    let mut roll = Roll::with_note_fixture(false, |notes| {
        *notes = json!([{"pitch":60,"start":3.5,"length":1.0,"velocity":0.8}]);
    });
    roll.generate("Arpeggiate", true);
    assert!(roll.control("More…").1.is_empty());
    multi_clip::set_numeric(&mut roll, "0.00×", 1.0);
    assert!(roll.control("More…").1.is_empty());
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    let notes = roll.notes(0);
    assert_eq!(notes.len(), 2);
    close(&notes[1]["start"], 3.75);
    close(&notes[1]["velocity"], 0.6);
}

#[test]
fn shape_snaps_before_clamping_the_pitch_to_the_midi_range() {
    let mut roll = Roll::new();
    roll.editor.scale.enabled = true;
    roll.editor.scale.root = 4;
    roll.generate("Shape", false);
    assert!(roll.control("More…").1.is_empty());
    multi_clip::set_numeric(&mut roll, "C4 (60)", 127.0);
    assert!(roll.control("More…").1.is_empty());
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    let notes = roll.notes(0);
    assert_eq!(notes.len(), 16);
    assert_eq!(notes[2]["pitch"], 127);
    assert_eq!(notes[12]["pitch"], 126);
}

#[test]
fn simultaneous_hits_match_nota_after_blending_and_keep_original_metadata() {
    for (tool, selected, index, length, velocity) in [
        ("Arpeggiate", false, 5, 0.225, 0.4),
        ("Arpeggiate", true, 1, 0.225, 0.675),
        ("Connect", false, 3, 0.25, 0.375),
    ] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            *notes = json!([
                {"pitch":36,"start":0.25,"length":1.25,"velocity":0.5},
                {"pitch":60,"start":0.5,"length":0.75,"velocity":0.75},
                {"pitch":67,"start":0.5,"length":0.3,"velocity":0.6},
                {"pitch":60,"start":1.62,"length":0.56,"velocity":0.375},
                {"pitch":36,"start":1.995,"length":0.45,"velocity":0.9},
                {"pitch":62,"start":2.7,"length":0.9,"velocity":0.4},
                {"pitch":62,"start":3.995,"length":0.2,"velocity":0.6}
            ]);
            notes[index]["marker"] = json!("retained");
        });
        let original = roll.notes(0).to_vec();
        let ids = roll.ids(0);
        if selected {
            roll.editor
                .selected_notes
                .extend([1, 2, 3, 5].map(|i| ids[i]));
        }
        roll.generate(tool, true);
        for label in ["More…", "Add", "More…"] {
            assert!(roll.control(label).1.is_empty());
        }
        let (_, commands) = roll.control("Apply");
        roll.apply(&commands);
        assert_eq!(&roll.ids(0)[..ids.len()], ids);
        let hit = &roll.notes(0)[index];
        assert_eq!(hit["marker"], "retained");
        close(&hit["length"], length);
        close(&hit["velocity"], velocity);
        roll.undo();
        assert_eq!(roll.notes(0), original);
    }
}

fn preview(roll: &Roll) -> Value {
    let stamp = roll.session.stamp();
    let (_, commands) = roll
        .editor
        .piano_preview(stamp)
        .expect("pending MIDI preview");
    roll.session
        .preview(stamp, commands)
        .unwrap()
        .document()
        .manifest()["tracks"][0]["midiClips"][0]["notes"]
        .clone()
}

#[test]
fn seed_and_warp_use_the_saved_quantize_step_independently_of_zoom() {
    for (prefs, step) in [
        (json!({}), 0.25),
        (json!({"quantize_step":2}), 0.5),
        (
            json!({"quantize_step":2,"quantize_triplet":true}),
            1.0 / 3.0,
        ),
    ] {
        let prefs: crate::editor::ClipPanelPreferences = serde_json::from_value(prefs).unwrap();
        let saved = serde_json::to_string(&prefs).unwrap();
        for warp in [false, true] {
            let mut roll = Roll::with_note_fixture(false, |notes| {
                if warp {
                    notes[1]["start"] = json!(1.14);
                } else {
                    notes[1]["start"] = json!(0.5);
                    notes.as_array_mut().unwrap().truncate(2);
                }
            });
            roll.editor.clip_panel = serde_json::from_str(&saved).unwrap();
            roll.editor.zoom = 40.0;
            if warp {
                roll.generate("Time Warp", true);
                for label in ["More…", "Curve", "Snap to Grid", "More…"] {
                    assert!(roll.control(label).1.is_empty());
                }
            } else {
                roll.generate("Seed", false);
            }
            let notes = preview(&roll);
            let expected = if warp {
                (0.64_f64 / step).round() * step
            } else {
                step
            };
            close(&notes[1]["start"], 0.5 + expected);
            roll.editor.zoom = 800.0;
            assert!(roll.frame(Vec::new()).1.is_empty());
            assert_eq!(preview(&roll), notes);
            let (_, commands) = roll.control("Apply");
            roll.apply(&commands);
            assert_eq!(roll.notes(0), array(&notes));
            assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
            roll.undo();
        }
    }
}

#[test]
fn hiding_generate_stops_audition_and_reopens_the_tool_on_current_notes() {
    let mut roll = Roll::new();
    roll.generate("Span", true);
    let initial = preview(&roll);
    assert!(roll.control("Display").1.is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert!(!roll.session.can_undo());
    roll.apply(&[Command::SetNoteVelocity {
        note: roll.ids(0)[0],
        velocity: 0.42,
    }]);
    assert!(roll.control("Generate").1.is_empty());
    let refreshed = preview(&roll);
    assert_ne!(refreshed, initial);
    close(&refreshed[0]["velocity"], 0.42);
    close(&refreshed[0]["length"], 0.25);
    assert!(roll.control("Cancel").1.is_empty());
    assert!(roll.control("Generate").1.is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert!(roll.control("Choose tool").1.is_empty());
    assert!(roll.control("Span").1.is_empty());
    assert_eq!(preview(&roll), refreshed);
    roll.selection.clip = Some(1);
    assert!(roll.frame(Vec::new()).1.is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    roll.undo();
}

#[test]
fn palette_randomize_resets_an_out_of_range_seed_before_the_first_preview() {
    let mut roll = Roll::with_chord(true);
    roll.generate("Rhythm", false);
    assert!(roll.control("More…").1.is_empty());
    multi_clip::set_numeric(&mut roll, "Seed 1", 5000.);
    assert!(roll.control("More…").1.is_empty());
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    roll.editor
        .queue_palette_transform(roll.session.stamp(), clip, "Randomize");
    assert!(roll.frame(Vec::new()).1.is_empty());
    let first = preview(&roll);
    let pitches: Vec<_> = array(&first)
        .iter()
        .map(|n| n["pitch"].as_u64().unwrap())
        .collect();
    assert_eq!(pitches, [60, 55, 62, 69]);
    assert!(roll.control("More…").1.is_empty());
    // Zero is valid for manual entry, but never drawn by New seed.
    multi_clip::set_numeric(&mut roll, "Seed 1", 0.0);
    assert!(roll.control("New seed").1.is_empty());
    let (output, edits) = roll.frame(Vec::new());
    assert!(edits.is_empty());
    let tree = output.platform_output.accesskit_update.unwrap();
    let seed = tree
        .nodes
        .iter()
        .find_map(|(_, node)| node.value()?.strip_prefix("Seed "))
        .unwrap();
    assert!((1..=999).contains(&seed.parse::<i32>().unwrap()));
    multi_clip::set_numeric(&mut roll, &format!("Seed {seed}"), 1.0);
    assert_eq!(preview(&roll), first);
    assert!(!roll.session.can_undo());
}

#[test]
fn applying_a_selection_uses_the_whole_clip_for_the_next_preview() {
    let mut roll = Roll::new();
    let id = roll.ids(0)[0];
    roll.editor.selected_notes.insert(id);
    roll.generate("Span", true);
    close(&preview(&roll)[0]["length"], 3.5);
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    assert!(roll.editor.selected_notes.is_empty());
    assert!(roll.control("Apply").1.is_empty());
    assert!(roll.editor.piano_preview(roll.session.stamp()).is_none());
    assert!(roll.control("More…").1.is_empty());
    assert!(roll.control("New seed").1.is_empty());
    close(&preview(&roll)[0]["length"], 0.25);
    assert!(roll.control("Cancel").1.is_empty());
    close(&roll.notes(0)[0]["length"], 3.5);
    roll.undo();
    close(&roll.notes(0)[0]["length"], 1.0);
    assert!(!roll.session.can_undo());
}

#[test]
fn whole_clip_replacement_matches_notas_winners_in_a_dense_chord() {
    for tool in ["Connect", "Quantize", "Span", "Strum", "Velocity Shaper"] {
        let mut roll = Roll::with_note_fixture(false, |notes| {
            *notes = Value::Array(
                (0..17)
                    .map(|i| {
                        json!({
                            "pitch": 60 + i % 5, "start": 0.5, "length": 0.05 * (i + 1) as f64,
                            "velocity": 0.3 + 0.01 * i as f64, "marker": i,
                        })
                    })
                    .collect(),
            );
        });
        let before = roll.notes(0).to_vec();
        roll.generate(tool, true);
        let (_, commands) = roll.control("Apply");
        roll.apply(&commands);
        let mut notes: Vec<_> = roll.notes(0).iter().collect();
        notes.sort_by(|a, b| {
            number(&a["start"], 0.)
                .total_cmp(&number(&b["start"], 0.))
                .then_with(|| a["pitch"].as_u64().cmp(&b["pitch"].as_u64()))
        });
        let expected: &[u64] = match tool {
            "Connect" | "Quantize" => &[0, 11, 2, 3, 9],
            "Span" | "Velocity Shaper" => &[0, 11, 7, 3, 14],
            "Strum" => &[0, 10, 15, 5, 11, 6, 16, 1, 12, 7, 2, 3, 13, 8, 14, 9, 4],
            _ => unreachable!(),
        };
        let markers: Vec<_> = notes
            .iter()
            .map(|n| n["marker"].as_u64().unwrap())
            .collect();
        assert_eq!(markers, expected, "{tool}");
        roll.undo();
        assert_eq!(roll.notes(0), before);
    }
}

// MidiToolsView.cs:175 and MainWindow.Detail.cs:859: the tools move notes at the tempo that plays,
// not at the tempo where the clip starts.
#[test]
fn randomize_measures_milliseconds_at_the_playing_tempo() {
    let shifted = |points: Value| {
        let mut roll = Roll::new();
        let mut manifest = roll.session.document().manifest().clone();
        manifest["transport"]["bpm"] = json!(60);
        manifest["master"]["automation"] = json!([{"target": 6, "points": points}]);
        roll.session =
            ProjectSession::new(roll.session.document().with_manifest(manifest).unwrap());
        roll.selection = Selection {
            track: roll.session.track_id(0).unwrap(),
            clip: Some(1),
        };
        roll.generate("Randomize", true);
        assert!(roll.control("More…").1.is_empty());
        multi_clip::set_numeric(&mut roll, "0 ms", 80.0);
        preview(&roll)
    };
    let steady = shifted(json!([]));
    assert_ne!(steady[0]["start"], 0.5);
    let rising =
        json!([{"beat": 0, "value": 60}, {"beat": 3, "value": 60}, {"beat": 4, "value": 240}]);
    assert_eq!(shifted(rising), steady);
}

/// The first clip repeats four beats over `length`, and holds a note after the loop.
fn looped(length: f64) -> Roll {
    let mut roll = Roll::with_note_fixture(false, |_| {});
    let mut manifest = roll.session.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0, "lengthBeats": length,
        "loop": {"begin": 0, "end": 4, "offset": 0, "duration": length},
        "notes": [
            {"pitch": 60, "start": 0.5, "length": 1.0, "velocity": 0.8},
            {"pitch": 62, "start": 3.0, "length": 0.5, "velocity": 0.8},
            {"pitch": 64, "start": 6.0, "length": 1.0, "velocity": 0.8}
        ]
    }]);
    roll.session
        .replace(roll.session.document().with_manifest(manifest).unwrap());
    roll.selection.track = roll.session.track_id(0).unwrap();
    assert!(roll.frame(Vec::new()).1.is_empty());
    roll
}

fn apply_tool(roll: &mut Roll, tool: &str, transform: bool) -> Vec<Value> {
    roll.generate(tool, transform);
    let (_, commands) = roll.control("Apply");
    roll.apply(&commands);
    roll.notes(0).to_vec()
}

fn starts(notes: &[Value], pitch: u64) -> Vec<f64> {
    notes
        .iter()
        .filter(|note| note["pitch"] == pitch)
        .map(|note| note["start"].as_f64().unwrap())
        .collect()
}

// MidiToolsView.cs:158-160 and MidiToolCatalog.cs:73-80: a tool fills the clip, not its loop.
#[test]
fn f0641_a_tool_fills_the_whole_length_of_a_repeated_clip() {
    let mut roll = looped(16.);
    let notes = apply_tool(&mut roll, "Euclidean", false);
    let hits = starts(&notes, 36);
    assert!(hits.iter().any(|&start| start >= 12.), "{hits:?}");
    assert!(hits.iter().all(|&start| start < 16.), "{hits:?}");

    // A note behind the loop stays when another one is transformed.
    let mut roll = looped(16.);
    let id = roll.ids(0)[0];
    let before = roll.notes(0).to_vec();
    roll.editor.selected_notes.insert(id);
    let notes = apply_tool(&mut roll, "Velocity Shaper", true);
    assert_eq!(notes.len(), 3);
    assert_eq!(notes[1..], before[1..]);
}

// In a clip that is shorter than its loop, a tool ends at the clip's end. The notes behind it can
// still play when the clip gets longer, so they stay.
#[test]
fn f0641_a_tool_leaves_the_part_of_a_loop_behind_the_clip() {
    let mut roll = looped(2.);
    let before = roll.notes(0).to_vec();
    let notes = apply_tool(&mut roll, "Euclidean", false);
    let hits = starts(&notes, 36);
    assert!(
        !hits.is_empty() && hits.iter().all(|&start| start < 2.),
        "{hits:?}"
    );
    assert!(notes.contains(&before[1]), "{notes:?}");
}

// PianoRollView shows and edits all of a clip: past the loop as well.
#[test]
fn f0641_the_roll_of_a_repeated_clip_reaches_its_end() {
    let mut roll = looped(16.);
    roll.editor.grid_settings = serde_json::from_value(json!({"auto":false, "fixed":0})).unwrap();
    roll.focus_grid();
    let ids = roll.ids(0);
    roll.editor.selected_notes.insert(ids[1]);
    roll.editor.note = Some(ids[1]);
    assert!(roll.frame(Vec::new()).1.is_empty());
    for expected in [3.5, 4.0] {
        let commands = roll
            .frame(vec![Event::Key {
                key: Key::D,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }])
            .1;
        roll.apply(&commands);
        assert!(roll.frame(Vec::new()).1.is_empty());
        assert_eq!(roll.notes(0).last().unwrap()["start"], expected);
    }
}
