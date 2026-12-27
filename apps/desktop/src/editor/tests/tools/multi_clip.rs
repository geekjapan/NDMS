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
