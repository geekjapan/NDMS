// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, View, Workspace, theme::install_offscreen};
use egui::{Event, Modifiers, Pos2, RawInput, Rect, vec2};

pub(super) struct Grid {
    pub(super) app: Desktop,
    pub(super) ctx: egui::Context,
    time: f64,
}

impl Grid {
    pub(super) fn new() -> Self {
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion":39, "sceneCount":3,
            "session":{"scenes":[{"index":0,"name":"Opening"}]},
            "tracks":[
                {"type":1, "name":"Keys", "sessionSlots":[
                    {"scene":0, "name":"Lead", "lengthBeats":3, "launchMode":1, "followA":4, "notes":[]}
                ]},
                {"type":1, "name":"Bass", "sessionSlots":[
                    {"scene":1, "name":"Pad", "lengthBeats":8, "notes":[]}
                ], "sessionTakeLengths":[{"scene":1,"mode":1,"bars":2}]},
                {"type":0, "name":"Audio"}
            ]
        })).unwrap();
        Self::with_document(document)
    }

    fn with_document(document: ProjectDocument) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(document, &ctx, false));
        app.view = View::Session;
        app.show_mixer = false;
        app.settings.current.language = Language::English;
        Self { app, ctx, time: 0. }
    }

    pub(super) fn output(&mut self, events: Vec<Event>, modifiers: Modifiers) -> egui::FullOutput {
        self.time += 0.05;
        let mut actions = vec![];
        let output = self.ctx.run(
            RawInput {
                events,
                modifiers,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440., 1000.))),
                ..Default::default()
            },
            |ctx| {
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
            },
        );
        for action in actions {
            assert!(!matches!(action, Action::Studio(_)));
            self.app.dispatch(action, &self.ctx);
        }
        output
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> accesskit::TreeUpdate {
        self.output(events, modifiers)
            .platform_output
            .accesskit_update
            .unwrap()
    }

    pub(super) fn click(&mut self, label: &str) {
        let tree = self.frame(vec![], Modifiers::NONE);
        self.frame(activate(control(&tree, label).0), Modifiers::NONE);
    }

    pub(super) fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn assert_transfer(&mut self, before: Value, moved: bool) {
        self.frame(vec![], Modifiers::NONE);
        let session = self.session();
        let track = session.track_id(1).unwrap();
        assert_eq!(
            self.app.studio.selected_clip_slot(session),
            Some((track, 1))
        );
        assert_eq!(
            self.app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        let after = session.document().manifest().clone();
        let mut expected = before.clone();
        let mut clip = before["tracks"][0]["sessionSlots"][0].clone();
        clip["scene"] = json!(1);
        expected["tracks"][1]["sessionSlots"] = json!([clip]);
        if moved {
            expected["tracks"][0]["sessionSlots"] = json!([]);
        }
        assert_eq!(after, expected);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transfer.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
        self.app.dispatch(Action::Undo, &self.ctx);
        assert_eq!(self.session().document().manifest(), &before);
        assert!(!self.session().can_undo());
        self.app.dispatch(Action::Redo, &self.ctx);
        assert_eq!(self.session().document().manifest(), &after);
    }
}

#[test]
fn inspector_can_replace_a_slot_on_another_track_in_one_edit() {
    for moved in [false, true] {
        let mut grid = Grid::new();
        let before = grid.session().document().manifest().clone();
        grid.click("Edit slot on Keys in scene 1");
        grid.click("Destination track");
        grid.click("2 · Bass");
        grid.click(if moved {
            "Move and replace"
        } else {
            "Duplicate and replace"
        });
        grid.assert_transfer(before, moved);
    }
}

impl Grid {
    pub(super) fn point(&mut self, label: &str) -> Pos2 {
        let tree = self.frame(vec![], Modifiers::NONE);
        let bounds = control(&tree, label).1.bounds().unwrap();
        egui::pos2(
            bounds.x0.midpoint(bounds.x1) as f32,
            bounds.y0.midpoint(bounds.y1) as f32,
        )
    }

    fn drag(&mut self, from: &str, to: &str, modifiers: Modifiers) {
        let start = self.point(from);
        let end = self.point(to);
        let button = |pos, pressed, modifiers| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        };
        self.frame(
            vec![
                Event::PointerMoved(start),
                button(start, true, Modifiers::NONE),
            ],
            Modifiers::NONE,
        );
        self.frame(vec![Event::PointerMoved(end)], Modifiers::NONE);
        self.frame(vec![button(end, false, modifiers)], modifiers);
    }
}

#[test]
fn dragging_clip_bodies_moves_or_alt_copies_in_both_orientations() {
    use crate::settings::SessionGridOrientation::{Across, Down};
    for orientation in [Down, Across] {
        for moved in [false, true] {
            let mut grid = Grid::new();
            grid.app.settings.current.session_grid = orientation;
            let before = grid.session().document().manifest().clone();
            grid.drag(
                "Lead · Keys · Scene 1",
                "Pad · Bass · Scene 2",
                if moved {
                    Modifiers::NONE
                } else {
                    Modifiers::ALT
                },
            );
            grid.assert_transfer(before, moved);
        }
    }
}

#[test]
fn incompatible_drop_keeps_both_slots_and_selects_the_source() {
    let mut grid = Grid::new();
    let before = grid.session().document().manifest().clone();
    grid.drag(
        "Lead · Keys · Scene 1",
        "Edit slot on Audio in scene 1",
        Modifiers::NONE,
    );
    let session = grid.session();
    assert_eq!(
        grid.app.studio.selected_clip_slot(session),
        Some((session.track_id(0).unwrap(), 0))
    );
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
}

#[test]
fn dragging_the_scene_handle_moves_the_row_and_selects_it() {
    let mut grid = Grid::new();
    let before = grid.session().document().manifest().clone();
    grid.drag("Edit scene 1", "Edit scene 2", Modifiers::NONE);
    let session = grid.session();
    assert_eq!(
        grid.app.studio.session_selection(session),
        Some(SessionSelection::Scene(1))
    );
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[0]["sessionSlots"][0]["scene"], 1);
    assert_eq!(tracks[1]["sessionSlots"][0]["scene"], 0);
    grid.app.dispatch(Action::Undo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &before);
}

impl Grid {
    fn menu(&mut self, cell: &str, item: &str) {
        self.open_menu(cell);
        self.click(item);
    }

    pub(super) fn open_menu(&mut self, cell: &str) {
        let pos = self.point(cell);
        for pressed in [true, false] {
            self.frame(
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                Modifiers::NONE,
            );
        }
    }
}

#[test]
fn cut_waits_for_paste_then_copies_from_the_successful_destination() {
    let mut grid = Grid::new();
    let before = grid.session().document().manifest().clone();
    grid.menu("Lead · Keys · Scene 1", "Cut");
    assert_eq!(grid.session().document().manifest(), &before);
    grid.menu("Pad · Bass · Scene 2", "Paste and replace");
    let moved = grid.session().document().manifest().clone();
    assert_eq!(moved["tracks"][0]["sessionSlots"], json!([]));
    assert_eq!(moved["tracks"][1]["sessionSlots"][0]["name"], "Lead");
    grid.menu("Edit slot on Keys in scene 3", "Paste");
    let tracks = &grid.session().document().manifest()["tracks"];
    assert_eq!(tracks[0]["sessionSlots"][0]["scene"], 2);
    assert_eq!(tracks[0]["sessionSlots"][0]["name"], "Lead");
    assert_eq!(tracks[1]["sessionSlots"][0]["name"], "Lead");
    grid.app.dispatch(Action::Undo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &moved);
    grid.app.dispatch(Action::Undo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &before);
}

#[test]
fn slot_and_scene_context_actions_undo_without_losing_clips() {
    for (cell, action) in [
        ("Lead · Keys · Scene 1", "Delete clip"),
        ("Lead · Keys · Scene 1", "Bypass follow actions"),
        ("Lead · Keys · Scene 1", "Duplicate below"),
        ("Edit slot on Keys in scene 3", "New MIDI clip"),
        ("Edit slot on Keys in scene 3", "Remove stop button"),
        ("Edit scene 1", "Delete scene"),
        ("Edit scene 1", "Insert scene below"),
        ("Edit scene 1", "Duplicate scene"),
    ] {
        let mut grid = Grid::new();
        let before = grid.session().document().manifest().clone();
        grid.menu(cell, action);
        let after = grid.session().document().manifest();
        let slots = &after["tracks"][0]["sessionSlots"];
        match action {
            "Delete clip" => assert_eq!(slots, &json!([])),
            "Bypass follow actions" => assert_eq!(slots[0]["followBypass"], true),
            "Duplicate below" => {
                assert_eq!(slots[1]["scene"], 1);
                assert_eq!(slots[1]["name"], "Lead");
            }
            "New MIDI clip" => assert_eq!(slots[1]["scene"], 2),
            "Remove stop button" => assert_eq!(after["tracks"][0]["sessionNoStop"], json!([2])),
            "Delete scene" => assert_eq!(after["sceneCount"], 2),
            "Insert scene below" => assert_eq!(after["tracks"][1]["sessionSlots"][0]["scene"], 2),
            "Duplicate scene" => assert_eq!(slots[1]["name"], "Lead"),
            _ => unreachable!(),
        }
        grid.app.dispatch(Action::Undo, &grid.ctx);
        assert_eq!(grid.session().document().manifest(), &before);
    }
}

#[test]
fn audio_transfer_to_a_vacant_slot_keeps_trim_gain_and_project_sample_after_reopen() {
    let source = tempfile::tempdir().unwrap();
    let saved = tempfile::tempdir().unwrap();
    let root = source.path().canonicalize().unwrap();
    let sample = root.join("synthetic.wav");
    let signal = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 1200],
    };
    signal.write_wav(&sample).unwrap();
    let slot = json!({
        "scene":0, "name":"Pulse", "lengthBeats":1,
        "audio":{"sample":sample, "gain":0.5, "sourceOffsetFrames":200,
                 "lengthFrames":800, "reversed":true}
    });
    let document = ProjectDocument::new()
        .with_sample_file(&root, &sample)
        .unwrap()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":2,
            "tracks":[{"type":0,"name":"Source","sessionSlots":[slot]},
                      {"type":0,"name":"Destination"}]
        }))
        .unwrap();
    let mut grid = Grid::with_document(document);
    let before = grid.session().document().manifest().clone();
    grid.drag(
        "Pulse · Source · Scene 1",
        "Edit slot on Destination in scene 1",
        Modifiers::NONE,
    );
    let session = grid.session();
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"][0]["sessionSlots"], json!([]));
    assert_eq!(
        after["tracks"][1]["sessionSlots"],
        before["tracks"][0]["sessionSlots"]
    );
    assert_eq!(
        grid.app.studio.selected_clip_slot(session),
        Some((session.track_id(1).unwrap(), 0))
    );
    let path = saved.path().join("moved.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    grid.app.dispatch(Action::Undo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &before);
    grid.app.dispatch(Action::Redo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &after);
    drop(source);
    let reopened = ProjectDocument::open(&path).unwrap();
    let audio = &reopened.manifest()["tracks"][1]["sessionSlots"][0]["audio"];
    for key in ["gain", "sourceOffsetFrames", "lengthFrames", "reversed"] {
        assert_eq!(audio[key], slot["audio"][key]);
    }
    let embedded = reopened
        .resolve_sample(audio["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        ndms_media::Audio::read(&embedded).unwrap().frames,
        signal.frames
    );
}

#[test]
fn f2228_take_slot_moves_onto_a_filled_slot_of_another_track() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":2,
            "tracks":[
                {"type":0,"name":"Source","sessionSlots":[
                    {"scene":0,"name":"Take","audio":{"sample":"recording.wav","active":true,"takeId":3}}
                ]},
                {"type":0,"name":"Destination","sessionSlots":[
                    {"scene":0,"name":"Existing","audio":{"sample":"existing.wav"}}
                ]}
            ]
        }))
        .unwrap();
    let mut grid = Grid::with_document(document);
    let before = grid.session().document().manifest().clone();
    grid.drag(
        "Take · Source · Scene 1",
        "Existing · Destination · Scene 1",
        Modifiers::NONE,
    );
    // EngineSessionSlots.cpp:673-691 has no take or articulation refusal.
    let session = grid.session();
    let after = &session.document().manifest()["tracks"];
    assert_eq!(after[0]["sessionSlots"], json!([]));
    assert_eq!(
        after[1]["sessionSlots"],
        json!([{"scene":0,"name":"Take","audio":{"sample":"recording.wav","active":true}}])
    );
    assert_eq!(
        grid.app.studio.selected_clip_slot(session),
        Some((session.track_id(1).unwrap(), 0))
    );
    grid.app.dispatch(Action::Undo, &grid.ctx);
    assert_eq!(grid.session().document().manifest(), &before);
    assert!(!grid.session().can_undo());
}

#[test]
fn master_header_selects_the_real_mixer_bus_without_editing_or_launching() {
    let mut grid = Grid::new();
    let stamp = grid.session().stamp();
    grid.click("Lead · Keys · Scene 1");
    assert!(grid.app.studio.selected_clip_slot(grid.session()).is_some());
    grid.click("Master");
    assert!(
        grid.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .master_selected
    );
    assert!(grid.app.studio.session_selection(grid.session()).is_none());
    grid.click("Mixer · Master");
    assert!(grid.app.show_mixer);
    assert_eq!(grid.session().stamp(), stamp);
}

impl Grid {
    fn press_heading(&mut self, label: &str, line: f32) {
        let tree = self.frame(vec![], Modifiers::NONE);
        let bounds = control(&tree, label).1.bounds().unwrap();
        let pos = egui::pos2(bounds.x0 as f32 + 8., bounds.y0 as f32 + line);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(
            vec![Event::PointerMoved(pos), button(true)],
            Modifiers::NONE,
        );
        self.frame(vec![button(false)], Modifiers::NONE);
    }
}

/// SessionView.Grid.cs 328-342: the name of a track or group renames it, every other part of
/// a heading and the whole heading of a Return or Master opens its devices.
#[test]
fn f1992_session_headings_open_the_devices_by_double_click() {
    const NAME: f32 = 7.;
    const KIND: f32 = 21.;
    for (label, line) in [
        ("Keys", KIND),
        ("Family", KIND),
        ("Echo", NAME),
        ("Echo", KIND),
        ("Master", NAME),
        ("Master", KIND),
    ] {
        let mut grid = Grid::with_document(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "sceneCount":2,
                    "session":{"scenes":[]},
                    "tracks":[
                        {"type":1, "name":"Keys"},
                        {"type":3, "name":"Family"},
                        {"type":2, "name":"Echo"}
                    ]
                }))
                .unwrap(),
        );
        let stamp = grid.session().stamp();
        grid.press_heading(label, line);
        assert!(
            !grid.app.devices_detail_visible,
            "{label}: one click selects"
        );
        grid.press_heading(label, line);
        assert!(grid.app.devices_detail_visible, "{label} at {line}");
        assert!(!grid.app.show_mixer, "{label} at {line}");
        let workspace = grid.app.workspace.as_ref().unwrap();
        if label == "Master" {
            assert!(workspace.arrangement.master_selected);
        } else {
            let track = ["Keys", "Family", "Echo"]
                .iter()
                .position(|name| *name == label)
                .unwrap();
            assert_eq!(
                workspace.selected_track(),
                workspace.session.track_id(track),
                "{label}"
            );
        }
        assert_eq!(grid.session().stamp(), stamp);
    }
}
