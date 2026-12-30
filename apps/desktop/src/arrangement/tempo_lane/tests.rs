// SPDX-License-Identifier: AGPL-3.0-only

use egui::{Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

struct Harness {
    app: Desktop,
    ctx: Context,
    time: f64,
}

impl Harness {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        let mut workspace = Workspace::new(document, &ctx, false);
        workspace.arrangement.pixels_per_beat = 48.0;
        app.workspace = Some(workspace);
        Self {
            app,
            ctx,
            time: 0.0,
        }
    }

    /// Points are placed by the pixel, so give the lanes more room than the defaults.
    fn rows_of_72(&mut self) {
        let ws = self.app.workspace.as_mut().unwrap();
        ws.arrangement.sizing.set_all_heights(&ws.song, 72.0);
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> FullOutput {
        self.time += 0.01;
        self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 960.0))),
                time: Some(self.time),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
                for action in actions {
                    self.app.dispatch(action, ctx);
                }
            },
        )
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.frame(
            vec![
                Event::PointerMoved(pos),
                pointer(pos, button, true, Modifiers::NONE),
            ],
            Modifiers::NONE,
        );
        self.frame(
            vec![pointer(pos, button, false, Modifiers::NONE)],
            Modifiers::NONE,
        );
    }

    fn double_click(&mut self, pos: Pos2) {
        self.time += 1.0;
        self.click(pos, PointerButton::Primary);
        self.click(pos, PointerButton::Primary);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        self.frame(
            vec![
                Event::PointerMoved(from),
                pointer(from, PointerButton::Primary, true, modifiers),
            ],
            modifiers,
        );
        self.frame(vec![Event::PointerMoved(to)], modifiers);
        self.frame(
            vec![pointer(to, PointerButton::Primary, false, modifiers)],
            modifiers,
        );
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn tempo_points(&self) -> &[Value] {
        let manifest = self.session().document().manifest();
        lane_index(manifest).map_or(&[], |index| {
            crate::song::array(&manifest["master"]["automation"][index]["points"])
        })
    }

    fn canvas(&mut self) -> Rect {
        rect(
            &self.frame(vec![], Modifiers::NONE),
            "Master tempo automation lane",
        )
    }
}

fn pointer(pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    }
}

fn rect(output: &FullOutput, label: &str) -> Rect {
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    let bounds = update
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
        .filter_map(|(_, node)| Some((node, node.bounds()?)))
        .max_by_key(|(node, _)| {
            let control = matches!(
                node.role(),
                egui::accesskit::Role::Button | egui::accesskit::Role::ComboBox
            );
            // A menu item comes before a lane whose target has the same name.
            (control, node.label() == Some(label))
        })
        .map(|(_, bounds)| bounds)
        .unwrap_or_else(|| panic!("missing {label}"));
    Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

fn position(ui: &Harness, canvas: Rect, beat: f64, bpm: f32) -> Pos2 {
    let y = egui::lerp(
        canvas.bottom() - 8.0..=canvas.top() + 8.0,
        (bpm - 80.0) / 80.0,
    );
    let tempo = ui.session().playback_tempo().unwrap();
    let first = ui.app.workspace.as_ref().unwrap().arrangement.first_beat;
    let offset = if tempo.has_tempo_lane() {
        (tempo.seconds_at(beat) - tempo.seconds_at(first)) * 96.0
    } else {
        (beat - first) * 48.0
    };
    pos2(canvas.left() + offset as f32, y)
}

#[test]
fn tempo_range_labels_edit_only_the_scale_and_survive_reopen_on_a_compact_row() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    let canvas = ui.canvas();
    let edge = canvas.center_bottom() - vec2(0., 1.);
    ui.double_click(edge);
    let small = ui.canvas();
    assert_eq!(small.height(), 30.);
    let labels = |ui: &mut Harness| {
        let frame = ui.frame(vec![], Modifiers::NONE);
        let low = rect(&frame, "Tempo lane minimum BPM");
        let high = rect(&frame, "Tempo lane maximum BPM");
        assert!(small.contains_rect(low) && small.contains_rect(high));
        assert!(low.top() >= high.bottom());
        [low.center(), high.center()]
    };
    let entry = |ui: &mut Harness, at, text: &str, key| {
        ui.click(at, PointerButton::Primary);
        ui.frame(vec![Event::Text(text.into())], Modifiers::NONE);
        for pressed in [true, false] {
            ui.frame(
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                Modifiers::NONE,
            );
        }
    };
    let stamp = ui.session().stamp();
    let [low, high] = labels(&mut ui);
    entry(&mut ui, high, "200", egui::Key::Enter);
    entry(&mut ui, low, "100", egui::Key::Enter);
    entry(&mut ui, high, "155", egui::Key::Escape);
    entry(&mut ui, low, "NaN", egui::Key::Enter);
    assert_eq!(ui.session().stamp(), stamp);
    assert!(!ui.session().can_undo());
    assert!(ui.tempo_points().is_empty());
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Scale.nota");
    assert!(ui.app.save_to(&ui.ctx, &bundle, false));
    let mut reopened = Harness::new(ProjectDocument::open(&bundle).unwrap());
    assert_eq!(labels(&mut reopened), [low, high]);
    reopened.double_click(small.center());
    let bpm = reopened.tempo_points()[0]["value"].as_f64().unwrap();
    assert!((bpm - 150.).abs() < 0.1, "got {bpm}");
    reopened.app.dispatch(Action::Undo, &reopened.ctx);
    assert!(reopened.tempo_points().is_empty());
    reopened.app.dispatch(Action::Redo, &reopened.ctx);
    assert_eq!(reopened.tempo_points()[0]["value"], bpm);
}

#[test]
fn tempo_range_reads_the_original_track_view_and_ignores_invalid_bounds() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Legacy.nota");
    ndms_storage::save_as(&doc.with_manifest(manifest).unwrap(), &bundle).unwrap();
    for (low, high, expected) in [(50, 160, 105.), (250, 100, 120.), (15, 160, 120.)] {
        let view = json!({"tempoLaneMin":low,"tempoLaneMax":high}).to_string();
        let path = bundle.join("track-view.json");
        std::fs::write(&path, &view).unwrap();
        let mut ui = Harness::new(ProjectDocument::open(&bundle).unwrap());
        let canvas = ui.canvas();
        ui.double_click(canvas.center());
        let bpm = ui.tempo_points()[0]["value"].as_f64().unwrap();
        assert!((bpm - expected).abs() < 0.1, "got {bpm}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), view);
    }
}

#[test]
fn desktop_tempo_lane_adds_snapped_points_bends_moves_and_removes_with_undo() {
    let mut ui = Harness::new(ProjectDocument::new());
    ui.rows_of_72();
    // The target is on the lane, so the lane opens first (ArrangementView.Controls.cs:506).
    let initial = ui.frame(vec![], Modifiers::NONE);
    let switch = rect(&initial, "Master automation lane").center();
    ui.click(switch, PointerButton::Primary);
    let initial = ui.frame(vec![], Modifiers::NONE);
    ui.click(rect(&initial, "Volume").center(), PointerButton::Primary);
    let expanded = ui.frame(vec![], Modifiers::NONE);
    ui.click(rect(&expanded, "Tempo").center(), PointerButton::Primary);
    let canvas = ui.canvas();

    ui.double_click(position(&ui, canvas, 1.14, 100.0));
    ui.double_click(position(&ui, canvas, 4.13, 140.0));
    assert_eq!(ui.tempo_points()[0]["beat"], 1.0);
    assert_eq!(ui.tempo_points()[1]["beat"], 4.0);
    assert!((ui.session().playback_tempo().unwrap().bpm_at(2.5) - 120.0).abs() < 0.1);

    ui.drag(
        position(&ui, canvas, 2.5, 120.0),
        position(&ui, canvas, 2.5, 130.0),
        Modifiers::ALT,
    );
    assert!((ui.session().playback_tempo().unwrap().bpm_at(2.5) - 130.0).abs() < 0.1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.tempo_points()[0]["curve"], 0.0);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert!(ui.tempo_points()[0]["curve"].as_f64().unwrap() > 0.0);

    ui.drag(
        position(&ui, canvas, 4.0, 140.0),
        position(&ui, canvas, 5.21, 152.0),
        Modifiers::NONE,
    );
    assert_eq!(ui.tempo_points()[1]["beat"], 5.0);
    assert!((ui.tempo_points()[1]["value"].as_f64().unwrap() - 152.0).abs() < 0.1);
    ui.click(position(&ui, canvas, 5.0, 152.0), PointerButton::Secondary);
    assert_eq!(ui.tempo_points().len(), 1);

    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.tempo_points()[1]["beat"], 5.0);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.tempo_points()[1]["beat"], 4.0);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.tempo_points()[1]["beat"], 5.0);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.tempo_points().len(), 1);
}

#[test]
fn f1014_a_double_press_on_the_tempo_lane_keeps_hold_of_the_new_point() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[
        {"beat":0.0,"value":120.0,"curve":0.0},{"beat":8.0,"value":120.0,"curve":0.0}]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    let canvas = ui.canvas();
    let original = ui.session().document().manifest().clone();
    let hold = |ui: &mut Harness, from: Pos2, to: Pos2| {
        ui.time += 1.;
        ui.click(from, PointerButton::Primary);
        ui.frame(
            vec![pointer(from, PointerButton::Primary, true, Modifiers::NONE)],
            Modifiers::NONE,
        );
        ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
    };
    let release = |ui: &mut Harness, at: Pos2| {
        ui.frame(
            vec![pointer(at, PointerButton::Primary, false, Modifiers::NONE)],
            Modifiers::NONE,
        );
    };
    let (from, to) = (
        position(&ui, canvas, 4., 100.),
        position(&ui, canvas, 6., 150.),
    );
    hold(&mut ui, from, to);
    assert_eq!(ui.session().document().manifest(), &original);
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    release(&mut ui, to);
    assert_eq!(ui.session().document().manifest(), &original);

    hold(&mut ui, from, to);
    release(&mut ui, to);
    assert_eq!(ui.tempo_points().len(), 3);
    assert_eq!(ui.tempo_points()[1]["beat"], 6.);
    assert!((ui.tempo_points()[1]["value"].as_f64().unwrap() - 150.).abs() < 0.1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());

    let point = position(&ui, canvas, 8., 120.);
    let beat = ui.app.playback.beat;
    hold(&mut ui, point, point);
    assert_eq!(ui.tempo_points().len(), 1);
    release(&mut ui, point);
    assert_eq!(ui.tempo_points().len(), 1);
    assert_eq!(ui.app.playback.beat, beat);
}

#[test]
fn f1014_the_a_key_starts_no_draw_mode_on_a_lane() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Keys","volume":0.5,
        "automation":[{"target":0,"points":[{"beat":8.0,"value":0.5}]}]}]);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    let track = ui.session().track_id(0).unwrap();
    ui.app.dispatch(Action::SelectTrack(track), &ui.ctx);
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Keys automation · Volume",
    );
    let original = ui.session().document().manifest().clone();
    let at = |beat: f32, y: f32| pos2(canvas.left() + beat * 48., canvas.top() + y);
    ui.click(at(2., 12.), PointerButton::Primary);

    // KeyActionCatalog.cs:183 gives A to Note C4 alone, whatever FEATURES.md:1014 calls it.
    ui.frame(vec![key(egui::Key::A, Modifiers::NONE)], Modifiers::NONE);
    ui.time += 1.;
    ui.drag(at(1., 10.), at(5., 30.), Modifiers::NONE);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());
}

#[test]
fn desktop_tempo_step_and_range_paste_survive_save_and_reopen() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] =
        json!({"automation":[{"target":6,"points":[{"beat":0.0,"value":120.0,"curve":0.0}]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.rows_of_72();
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();

    ui.double_click(position(&ui, canvas, 4.0, 120.0));
    ui.double_click(position(&ui, canvas, 4.0, 150.0));
    assert_eq!(ui.tempo_points().len(), 3);
    let tempo = ui.session().playback_tempo().unwrap();
    assert!((tempo.bpm_before(4.0) - 120.0).abs() < 0.1);
    assert!((tempo.bpm_at(4.0) - 150.0).abs() < 0.1);

    ui.drag(
        position(&ui, canvas, 3.0, 90.0),
        position(&ui, canvas, 5.0, 90.0),
        Modifiers::SHIFT,
    );
    ui.frame(vec![Event::Copy], Modifiers::NONE);
    ui.app.dispatch(Action::Seek(8.0), &ui.ctx);
    ui.frame(vec![Event::Paste(String::new())], Modifiers::NONE);
    let tempo = ui.session().playback_tempo().unwrap();
    assert!(ui.tempo_points().iter().any(|p| p["beat"] == 9.0));
    assert!((tempo.bpm_at(9.0) - 150.0).abs() < 0.1);

    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("Tempo.nota");
    let authored = ui.session().document().manifest();
    ndms_storage::save_as(ui.session().document(), &destination).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(
        reopened.manifest()["master"]["automation"],
        authored["master"]["automation"]
    );
    let map = TempoMap::from_manifest(reopened.manifest()).unwrap();
    assert!((map.bpm_before(9.0) - 120.0).abs() < 0.1);
    assert!((map.bpm_at(9.0) - 150.0).abs() < 0.1);
}

#[test]
fn one_tempo_edit_keeps_unwarped_seconds_and_warped_and_midi_beats() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    manifest["tracks"] = json!([
        {"type":0,"audioClips":[
            {"startBeat":8.0,"lengthFrames":48000,"warpEnabled":0},
            {"startBeat":8.0,"lengthFrames":48000,"warpEnabled":1}]},
        {"type":1,"midiClips":[{"startBeat":8.0,"lengthBeats":4.0}]}
    ]);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let at = position(&ui, canvas, 1.0, 90.0);
    ui.double_click(at);

    let candidate = ui.session().document().manifest();
    let map = ui.session().playback_tempo().unwrap();
    let beat = candidate["tracks"][0]["audioClips"][0]["startBeat"]
        .as_f64()
        .unwrap();
    assert!((map.bpm_at(1.0) - 90.0).abs() < 0.1);
    assert!((map.seconds_at(beat) - 4.0).abs() < 1e-9);
    assert_eq!(candidate["tracks"][0]["audioClips"][1]["startBeat"], 8.0);
    assert_eq!(candidate["tracks"][1]["midiClips"][0]["startBeat"], 8.0);
    assert!(candidate["tracks"][1].get("audioClips").is_none());

    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(ui.tempo_points().is_empty());
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["audioClips"][0]["startBeat"],
        8.0
    );
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["audioClips"][0]["startBeat"],
        beat
    );
}

fn mapping_document(looped: bool) -> (tempfile::TempDir, ProjectDocument) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Mapping.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 24_000,
        frames: vec![[0.5, -0.25]; 24_000],
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    let mut audio = json!({"name":"Fixed audio","sample":"samples/input.wav","startBeat":2,"lengthFrames":24000});
    if looped {
        audio["loop"] = json!({"begin":0,"end":2,"duration":4});
    }
    std::fs::write(root.join("project.json"), json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "master":{"automation":[{"target":6,"points":[{"beat":0.0,"value":120.0,"curve":0.0}]}]},
        "tracks":[
            {"type":0,"name":"Audio","audioClips":[audio]},
            {"type":1,"name":"MIDI","midiClips":[{"name":"Moving MIDI","startBeat":2,"lengthBeats":3}]}
        ]
    }).to_string()).unwrap();
    (temp, ProjectDocument::open(&root).unwrap())
}

fn key(key: egui::Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.2, "{actual} != {expected}");
}

#[test]
fn control_drag_previews_the_grid_and_midi_against_audio_and_commits_once() {
    let (_temp, doc) = mapping_document(false);
    let mut ui = Harness::new(doc);
    ui.app.workspace.as_mut().unwrap().arrangement.first_beat = 0.75;
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let from = position(&ui, canvas, 2.0, 110.0);
    let to = from + vec2(24.0, 0.0);
    let original = ui.session().document().manifest().clone();
    let stamp = ui.session().stamp();
    let bypass = Modifiers::CTRL | Modifiers::ALT;

    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, bypass),
        ],
        bypass,
    );
    let preview = ui.frame(vec![Event::PointerMoved(to)], bypass);
    near(rect(&preview, "Fixed audio").left(), from.x);
    near(rect(&preview, "Moving MIDI").left(), to.x);
    assert!(preview.shapes.iter().any(
        |shape| matches!(&shape.shape, Shape::LineSegment { points, stroke }
        if stroke.color == role_color("GridBeat", Color32::PLACEHOLDER)
            && (points[0].x - to.x).abs() < 0.2 && points[1].y - points[0].y > ROW)
    ));
    assert_eq!(ui.session().stamp(), stamp);
    assert_eq!(ui.session().document().manifest(), &original);

    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, bypass)],
        bypass,
    );
    let after = ui.frame(vec![], Modifiers::NONE);
    near(rect(&after, "Fixed audio").left(), from.x);
    near(rect(&after, "Moving MIDI").left(), to.x);
    assert!((ui.session().playback_tempo().unwrap().seconds_at(2.0) - 1.25).abs() < 1e-6);
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &original);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert!((ui.session().playback_tempo().unwrap().seconds_at(2.0) - 1.25).abs() < 1e-6);
}

/// TempoAxis is true while a boundary is held (ArrangementView.TimeAxis.cs 16 and 64-65),
/// so an unmarked 7/8 song shows its written bars only during the drag.
#[test]
fn a_mapping_drag_shows_the_written_bars_of_an_unmarked_song() {
    let (_temp, doc) = mapping_document(false);
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(7);
    manifest["transport"]["timeSigDenominator"] = json!(8);
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let boundary = position(&ui, canvas, 3.5, 110.0);
    let bar_line = |output: &FullOutput| {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::LineSegment { points, stroke }
                if stroke.color == role_color("GridBar", Color32::PLACEHOLDER) && (points[0].x - boundary.x).abs() < 0.2
                    && points[1].y - points[0].y > ROW)
        })
    };
    let still = ui.frame(vec![Event::PointerMoved(boundary)], Modifiers::CTRL);
    assert!(!bar_line(&still));
    let press = pointer(boundary, PointerButton::Primary, true, Modifiers::CTRL);
    ui.frame(vec![press], Modifiers::CTRL);
    let held = ui.frame(
        vec![Event::PointerMoved(boundary + vec2(12.0, 0.0))],
        Modifiers::CTRL | Modifiers::ALT,
    );
    let moved = boundary.x + 12.0;
    assert!(held.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::LineSegment { points, stroke }
            if stroke.color == role_color("GridBar", Color32::PLACEHOLDER) && (points[0].x - moved).abs() < 0.2
                && points[1].y - points[0].y > ROW)
    }));
    let escaped = ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert!(!bar_line(&escaped));
}

#[test]
fn control_drag_escape_preserves_the_manifest_and_keyboard_mapping_uses_focused_lane() {
    let (_temp, doc) = mapping_document(false);
    let mut ui = Harness::new(doc);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let from = position(&ui, canvas, 2.0, 110.0);
    let to = from + vec2(28.0, 0.0);
    let before = ui.session().document().manifest().clone();
    let stamp = ui.session().stamp();

    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, Modifiers::CTRL),
        ],
        Modifiers::CTRL,
    );
    let snapped = ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
    near(rect(&snapped, "Moving MIDI").left(), from.x + 24.0);
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, Modifiers::CTRL)],
        Modifiers::CTRL,
    );
    let cancelled = ui.frame(vec![], Modifiers::NONE);
    near(rect(&cancelled, "Moving MIDI").left(), from.x);
    assert_eq!(ui.session().document().manifest(), &before);
    assert_eq!(ui.session().stamp(), stamp);
    assert!(!ui.session().can_undo());

    ui.click(from, PointerButton::Primary);
    ui.app.dispatch(Action::Seek(2.0), &ui.ctx);
    ui.frame(
        vec![key(egui::Key::ArrowRight, Modifiers::CTRL)],
        Modifiers::CTRL,
    );
    assert!(ui.session().playback_tempo().unwrap().seconds_at(2.0) > 1.0);
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
}

#[test]
fn control_drag_maps_looped_audio_on_the_original_source_clock() {
    let (_temp, doc) = mapping_document(true);
    let mut ui = Harness::new(doc);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let from = position(&ui, canvas, 2.0, 110.0);
    let to = from + vec2(24.0, 0.0);
    let stamp = ui.session().stamp();

    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, Modifiers::CTRL),
        ],
        Modifiers::CTRL,
    );
    let preview = ui.frame(vec![Event::PointerMoved(to)], Modifiers::CTRL);
    near(rect(&preview, "Moving MIDI").left(), to.x);
    near(rect(&preview, "Fixed audio").left(), from.x);
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, Modifiers::CTRL)],
        Modifiers::CTRL,
    );
    let audio = &ui.session().document().manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(audio["retainedTiming"]["startSeconds"], 1.);
    assert_eq!(audio["retainedTiming"]["endSeconds"], 2.);
    assert_eq!(audio["loop"]["duration"], 4);
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert!((ui.session().playback_tempo().unwrap().seconds_at(2.) - 1.25).abs() < 1e-6);
}

#[test]
fn control_drag_resumes_the_held_tempo_lane_even_when_cancelled() {
    for cancel in [true, false] {
        let (_temp, doc) = mapping_document(false);
        let mut ui = Harness::new(doc);
        let session = &mut ui.app.workspace.as_mut().unwrap().session;
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 90. }])
            .unwrap();
        assert!(session.tempo_overridden());
        let original = session.document().manifest().clone();
        ui.frame(vec![], Modifiers::NONE);
        let canvas = ui.canvas();
        let from = position(&ui, canvas, 2.0, 110.0);
        let to = from + vec2(24.0, 0.0);
        ui.frame(
            vec![
                Event::PointerMoved(from),
                pointer(from, PointerButton::Primary, true, Modifiers::CTRL),
            ],
            Modifiers::CTRL,
        );
        ui.frame(vec![Event::PointerMoved(to)], Modifiers::CTRL);
        assert!(ui.session().tempo_automated());
        assert_eq!(ui.session().document().manifest(), &original);
        if cancel {
            ui.frame(
                vec![key(egui::Key::Escape, Modifiers::NONE)],
                Modifiers::NONE,
            );
        }
        ui.frame(
            vec![pointer(to, PointerButton::Primary, false, Modifiers::CTRL)],
            Modifiers::CTRL,
        );
        assert!(ui.session().tempo_automated());
        if !cancel {
            assert!((ui.session().playback_tempo().unwrap().seconds_at(2.) - 1.25).abs() < 1e-6);
            ui.app.dispatch(Action::Undo, &ui.ctx);
        }
        assert_eq!(ui.session().document().manifest(), &original);
    }
}

#[test]
fn mcp_bulk_edits_paint_the_tempo_jump_and_play_at_the_saved_time() {
    use ndms_midi::{MidiEventKind, MidiTimeline};

    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":6},
        "midiClips":[{"startBeat":0,"lengthBeats":320,"notes":[]}]}]);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.app.mcp.port = 0;
    ui.app.mcp.toolsets = "arrangement".into();
    ui.app.dispatch(Action::StartMcp, &ui.ctx);
    let track = ui.session().track_id(0).unwrap();
    let mut call = |name, args| {
        let reply = crate::mcp_host::test_call(&mut ui.app, &ui.ctx, name, args, |_| {});
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    };
    let notes = (4..304)
        .map(|beat| json!({"pitch":60,"start":beat,"length":0.125,"velocity":0.5}))
        .collect::<Vec<_>>();
    call(
        "set_clip_notes",
        json!({"trackId":track,"clipIndex":0,"notes":notes}),
    );
    let mut cc = (4..304)
        .map(|beat| json!({"beat":beat,"value":0}))
        .collect::<Vec<_>>();
    cc.push(json!({"beat":4,"value":1}));
    call(
        "set_clip_controller",
        json!({"trackId":track,"clipIndex":0,"ctl":"mod","points":cc}),
    );
    let mut points = (3..303)
        .map(|beat| json!({"beat":beat,"value":150,"curve":0}))
        .collect::<Vec<_>>();
    points.extend([
        json!({"beat":2,"value":120,"curve":0}),
        json!({"beat":0,"value":120,"curve":0}),
        json!({"beat":2,"value":150,"curve":0}),
    ]);
    call(
        "set_automation_points",
        json!({"trackId":0,"laneIndex":0,"points":points}),
    );
    ui.app.stop_mcp();
    assert_eq!(ui.tempo_points().len(), 303);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let incoming = position(&ui, canvas, 2., 120.);
    let outgoing = position(&ui, canvas, 2., 150.);
    let frame = ui.frame(vec![], Modifiers::NONE);
    assert!(frame.shapes.iter().any(|s| matches!(
        &s.shape,
        Shape::LineSegment { points, .. }
            if points[0].distance(incoming) < 1. && points[1].distance(outgoing) < 1.
    )));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(ui.tempo_points().is_empty());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("MCP.nota");
    ndms_storage::save_as(ui.session().document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    for doc in [ui.session().document(), &reopened] {
        let tempo = TempoMap::from_manifest(doc.manifest()).unwrap();
        assert_eq!(tempo.bpm_before(2.), 120.);
        assert_eq!(tempo.bpm_at(2.), 150.);
        assert_eq!(
            doc.manifest()["master"]["automation"][0]["points"]
                .as_array()
                .unwrap()
                .len(),
            303
        );
        let timeline = MidiTimeline::prepare(doc, &tempo, 48000).unwrap();
        let mut starts = vec![];
        let mut wheel = vec![];
        timeline.arrangement_events(0, 48000 * 130, |event| {
            match event.kind.with_wire_controller() {
                MidiEventKind::NoteOn { pitch: 60, .. } => starts.push(event.frame_offset),
                MidiEventKind::ControlChange {
                    controller: 1,
                    value,
                } if event.frame_offset <= 86400 => wheel.push((event.frame_offset, value)),
                _ => {}
            }
        });
        // Two beats at 120 BPM, then two at 150 BPM, put beat four at 1.8 s.
        assert_eq!(starts.len(), 300);
        assert_eq!(starts[0], 86400);
        assert_eq!(wheel, [(86400, 127)]);
    }
}

/// Dragging a tempo point sets its BPM to the pointer's Y value (not a delta from the grab
/// offset), and Shift scales from the grabbed point value at quarter sensitivity
/// (Nota ArrangementView.AutoEditor.cs:370-374).
#[test]
fn f1014_tempo_point_drag_moves_to_pointer_value_and_shift_fine_tunes() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[{"beat":2.0,"value":120.0}]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    let canvas = ui.canvas();
    let center = position(&ui, canvas, 2.0, 120.0);
    // Grab 5 px below the center (still inside the 7 px hit radius) and drag to 140 BPM.
    let grab = center + vec2(0.0, 5.0);
    let target = position(&ui, canvas, 2.0, 140.0);
    ui.drag(grab, target, Modifiers::NONE);
    let value = ui.tempo_points()[0]["value"].as_f64().unwrap();
    assert!(
        (value - 140.0).abs() < 0.2,
        "expected pointer BPM 140.0, got {value}"
    );

    // Shift fine-drag from 140.0 BPM toward 100.0 BPM (grabbed 4 px above center):
    // start the drag without Shift (Shift+press starts a range selection), then hold Shift
    // during the drag for quarter sensitivity from the grabbed point value:
    // 140 + (100 - 140) * 0.25 = 130.0 BPM.
    // Wait past the double-click window before starting the second drag.
    ui.time += 1.0;
    let start = position(&ui, canvas, 2.0, value as f32);
    let grab = start - vec2(0.0, 4.0);
    let fine_target = position(&ui, canvas, 2.0, 100.0);
    ui.frame(
        vec![
            Event::PointerMoved(grab),
            pointer(grab, PointerButton::Primary, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    ui.frame(
        vec![Event::PointerMoved(grab + vec2(0.0, 10.0))],
        Modifiers::NONE,
    );
    ui.frame(vec![Event::PointerMoved(fine_target)], Modifiers::SHIFT);
    ui.frame(
        vec![pointer(
            fine_target,
            PointerButton::Primary,
            false,
            Modifiers::SHIFT,
        )],
        Modifiers::SHIFT,
    );
    let fine = ui.tempo_points()[0]["value"].as_f64().unwrap();
    let expected_fine = value + (100.0 - value) * 0.25;
    assert!(
        (fine - expected_fine).abs() < 0.2,
        "expected fine BPM {expected_fine}, got {fine}"
    );
}

mod automation;
mod device_preview;
mod hosted;
mod lane_gestures;
