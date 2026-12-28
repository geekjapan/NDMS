// SPDX-License-Identifier: AGPL-3.0-only

use egui::{Context, Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

const SCREEN: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1440., 960.));

struct Harness {
    app: Desktop,
    ctx: Context,
}

impl Harness {
    fn new(zoom: f64) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["transport"] = json!({"bpm": 120, "meterMarkers": [
            {"bar": 0, "numerator": 4, "denominator": 4},
            {"bar": 2, "numerator": 3, "denominator": 8}
        ]});
        manifest["tracks"] = json!([
            {"type": 1, "name": "Lead", "mainOutput": 1, "midiClips": [
                {"name": "Phrase", "startBeat": 1, "lengthBeats": 4,
                 "notes": [{"pitch": 60, "start": 0.5, "length": 1}]}
            ]},
            {"type": 0, "name": "Bus"},
            {"type": 1, "name": "Other", "midiClips": [
                {"name": "Alternate", "startBeat": 1, "lengthBeats": 4}
            ]}
        ]);
        let mut app = Desktop::empty(None, vec![]);
        let mut workspace = Workspace::new(doc.with_manifest(manifest).unwrap(), &ctx, false);
        workspace.arrangement.pixels_per_beat = zoom;
        app.workspace = Some(workspace);
        Self { app, ctx }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.frame_with_modifiers(events, Modifiers::NONE)
    }

    fn frame_with_modifiers(&mut self, events: Vec<Event>, modifiers: Modifiers) -> FullOutput {
        self.ctx.run(
            RawInput {
                events,
                modifiers,
                screen_rect: Some(SCREEN),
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

    fn workspace(&self) -> &Workspace {
        self.app.workspace.as_ref().unwrap()
    }

    fn authored_start(&self) -> f64 {
        self.workspace().session.document().manifest()["tracks"][0]["midiClips"][0]["startBeat"]
            .as_f64()
            .unwrap()
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn paints(output: &FullOutput, predicate: impl Fn(&Shape, Rect) -> bool) -> bool {
    fn any(shape: &Shape, clip: Rect, predicate: &impl Fn(&Shape, Rect) -> bool) -> bool {
        match shape {
            Shape::Vec(children) => children.iter().any(|shape| any(shape, clip, predicate)),
            _ => predicate(shape, clip),
        }
    }
    output
        .shapes
        .iter()
        .any(|entry| any(&entry.shape, entry.clip_rect, &predicate))
}

fn assert_grid_line(output: &FullOutput, x: f32) {
    assert!(
        paints(output, |shape, clip| {
            matches!(shape, Shape::LineSegment { points: [top, bottom], stroke }
                if (stroke.color == GRID || stroke.color == GRID.gamma_multiply(0.55))
                    && (top.x - x).abs() < 0.05 && (bottom.x - x).abs() < 0.05
                    && bottom.y - top.y > ROW && clip.x_range().contains(x))
        }),
        "missing painted grid line at x={x}"
    );
}

#[test]
fn drag_across_meter_change_commits_to_the_grid_line_used_by_the_preview() {
    for (zoom, before_line, after_line) in [(48., 7.5, 9.5), (6., 8., 11.)] {
        let mut ui = Harness::new(zoom);
        let initial = ui.frame(vec![]);
        let ruler = bounds(control(&initial, "Seek using time ruler").1);
        let x = |beat: f32| ruler.left() + beat * zoom as f32;
        let y = bounds(control(&initial, "Phrase").1).center().y;
        let point = |beat| pos2(x(beat), y);
        assert_grid_line(&initial, x(before_line));
        assert_grid_line(&initial, x(after_line));
        let stamp = ui.workspace().session.stamp();
        let press = point(3.);
        ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);

        for (cursor_beat, snapped) in [(9.6, before_line), (11.6, after_line)] {
            let preview = ui.frame(vec![Event::PointerMoved(point(cursor_beat))]);
            assert_grid_line(&preview, x(snapped));
            assert!(
                paints(&preview, |shape, clip| {
                    matches!(shape, Shape::Rect(rect)
                        if rect.fill == AMBER.linear_multiply(0.22)
                            && (rect.rect.left() - x(snapped)).abs() < 0.05
                            && clip.contains(rect.rect.left_center()))
                }),
                "drag preview missed the line at beat {snapped} with zoom {zoom}"
            );
            assert_eq!(ui.workspace().session.stamp(), stamp);
            assert_eq!(ui.authored_start(), 1.);
        }

        ui.frame(vec![pointer(point(11.6), false)]);
        assert_eq!(ui.authored_start(), f64::from(after_line));
        assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);
        let committed = ui.frame(vec![]);
        assert_grid_line(&committed, x(after_line));
        assert!(paints(&committed, |shape, clip| {
            matches!(shape, Shape::Rect(rect)
                if (rect.rect.left() - x(after_line)).abs() < 0.05
                    && (rect.rect.right() - x(after_line + 4.)).abs() < 0.05
                    && rect.rect.y_range().contains(y) && clip.contains(rect.rect.left_center()))
        }));
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.authored_start(), 1.);
    }
}

fn control<'a>(
    output: &'a FullOutput,
    label: &str,
) -> (egui::accesskit::NodeId, &'a egui::accesskit::Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node)))
        .unwrap_or_else(|| panic!("missing control {label:?}"))
}

fn bounds(node: &egui::accesskit::Node) -> Rect {
    let rect = node.bounds().unwrap();
    Rect::from_min_max(
        pos2(rect.x0 as f32, rect.y0 as f32),
        pos2(rect.x1 as f32, rect.y1 as f32),
    )
}

fn set_number(output: &FullOutput, label: &str, value: f64) -> Event {
    Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        target: control(output, label).0,
        action: egui::accesskit::Action::SetValue,
        data: Some(egui::accesskit::ActionData::NumericValue(value)),
    })
}

fn paints_text(output: &FullOutput, value: &str, area: Rect) -> bool {
    paints(output, |shape, clip| {
        matches!(shape, Shape::Text(text) if text.galley.text() == value
            && area.intersect(clip).contains_rect(text.visual_bounding_rect()))
    })
}

#[test]
fn stopped_tempo_edit_preserves_playhead_beat_and_ruler_position() {
    let mut ui = Harness::new(48.);
    let initial = ui.frame(vec![]);
    ui.frame(vec![set_number(&initial, "Playhead beat", 8.25)]);
    let before = ui.frame(vec![]);
    let old_seconds = ui.workspace().song.tempo.seconds_at(7.25);
    assert_eq!(old_seconds, 3.625);
    ui.frame(vec![set_number(&before, "Tempo in BPM", 150.)]);
    let after = ui.frame(vec![]);
    assert_eq!(
        ui.workspace().session.document().manifest()["transport"]["bpm"],
        150.
    );
    assert!((ui.workspace().song.tempo.seconds_at(7.25) - 2.9).abs() < 1e-12);
    assert!(!ui.app.playback.playing);
    assert_eq!(ui.app.playback.beat, 7.25);
    for output in [&before, &after] {
        let (_, field) = control(output, "Playhead beat");
        assert_eq!(field.numeric_value(), Some(8.25));
        assert!(paints_text(output, "8.25", bounds(field)));
        let ruler = bounds(control(output, "Seek using time ruler").1);
        let x = ruler.left() + 7.25 * 48.;
        assert!(paints(output, |shape, clip| {
            matches!(shape, Shape::LineSegment {points: [start, end], stroke}
                if stroke.color == AMBER && (start.x - x).abs() < 0.05
                    && (end.x - x).abs() < 0.05 && (ruler.top() - start.y).abs() < 0.05
                    && clip.contains(pos2(x, ruler.center().y)))
        }));
    }
}

#[test]
fn reorder_keeps_the_open_clip_and_output_destination() {
    let mut ui = Harness::new(48.);
    ui.app.editor_visible = true;
    let initial = ui.frame(vec![]);
    let clip_center = bounds(control(&initial, "Phrase").1).center();
    ui.frame(vec![
        Event::PointerMoved(clip_center),
        pointer(clip_center, true),
    ]);
    ui.frame(vec![pointer(clip_center, false)]);
    let selected = ui.frame(vec![]);
    assert!(paints_text(&selected, "Lead / Phrase", SCREEN));
    let workspace = ui.workspace();
    let lead = workspace.session.track_id(0).unwrap();
    let bus = workspace.session.track_id(1).unwrap();
    let original = clip_id(&workspace.session, &workspace.song.tracks[0], 0).unwrap();

    ui.app.dispatch(
        Action::Commands(vec![Command::MoveTrack {
            track: lead,
            index: 2,
        }]),
        &ui.ctx,
    );
    let reordered = ui.frame(vec![]);
    let workspace = ui.workspace();
    assert_eq!(workspace.session.track_id(2), Some(lead));
    let route = workspace.session.document().manifest()["tracks"][2]["mainOutput"]
        .as_u64()
        .unwrap() as usize;
    assert_eq!(route, 0);
    assert_eq!(workspace.session.track_id(route), Some(bus));
    let selection = workspace.arrangement.selection.unwrap();
    assert_eq!(selection.track, lead);
    assert_eq!(
        clip_id(
            &workspace.session,
            workspace.song.track(selection.track).unwrap(),
            selection.clip.unwrap()
        ),
        Some(original),
    );
    assert!(paints_text(&reordered, "Lead / Phrase", SCREEN));
}

#[test]
fn editing_preferences_open_selected_arrangement_detail_and_persist_keyboard_labels() {
    #[derive(Default)]
    struct Profile(std::collections::BTreeMap<String, String>);

    impl eframe::Storage for Profile {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }

        fn flush(&mut self) {}
    }

    fn click(ui: &mut Harness, point: Pos2) {
        ui.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
        ui.frame(vec![pointer(point, false)]);
    }

    fn activate(ui: &mut Harness, label: &str) {
        let frame = ui.frame(vec![]);
        ui.frame(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                target: control(&frame, label).0,
                action: egui::accesskit::Action::Click,
                data: None,
            },
        )]);
    }

    let mut profile = Profile::default();
    eframe::Storage::set_string(&mut profile, "preferences", "(classic:false)".into());
    let mut ui = Harness::new(48.);
    ui.app.settings.current = crate::settings::Preferences::load(Some(&profile));
    assert!(ui.app.settings.current.fade_audio_on_split);
    ui.app.show_inspector = false;

    let stamp = ui.workspace().session.stamp();
    let initial = ui.frame(vec![]);
    let track = bounds(control(&initial, "Bus").1).center();
    click(&mut ui, track);
    assert!(!paints_text(&ui.frame(vec![]), "Add audio effect", SCREEN));
    click(&mut ui, track);
    let track_details = ui.frame(vec![]);
    assert!(!ui.app.show_inspector);
    assert!(paints_text(&track_details, "Add audio effect", SCREEN));
    let clip = bounds(control(&track_details, "Phrase").1).center();
    click(&mut ui, clip);
    assert!(!ui.app.editor_visible);
    click(&mut ui, clip);
    let clip_details = ui.frame(vec![]);
    assert!(paints_text(&clip_details, "Lead / Phrase", SCREEN));
    assert!(paints_text(&clip_details, "C4", SCREEN));
    assert!(!paints_text(&clip_details, "C♯4", SCREEN));
    assert!(!paints_text(&clip_details, "D4", SCREEN));
    assert_eq!(ui.workspace().session.stamp(), stamp);

    ui.app.settings.open();
    for label in [
        "Editing",
        "Single click",
        "Label every note in the piano roll",
        "Open the detail panel when you select a track or clip",
        "Apply",
    ] {
        activate(&mut ui, label);
    }
    assert!(!ui.app.settings.is_open());
    eframe::App::save(&mut ui.app, &mut profile);

    let mut restarted = Harness::new(48.);
    restarted.app.settings.current = crate::settings::Preferences::load(Some(&profile));
    restarted.app.show_inspector = false;
    assert!(restarted.app.settings.current.fade_audio_on_split);
    let initial = restarted.frame(vec![]);
    let track = bounds(control(&initial, "Bus").1).center();
    click(&mut restarted, track);
    let track_details = restarted.frame(vec![]);
    assert!(paints_text(&track_details, "Add audio effect", SCREEN));
    let clip = bounds(control(&track_details, "Phrase").1).center();
    click(&mut restarted, clip);
    let clip_details = restarted.frame(vec![]);
    assert!(paints_text(&clip_details, "Lead / Phrase", SCREEN));
    assert!(paints_text(&clip_details, "C4", SCREEN));
    assert!(paints_text(&clip_details, "C♯4", SCREEN));
    assert!(paints_text(&clip_details, "D4", SCREEN));
    assert!(
        restarted
            .app
            .settings
            .current
            .piano_roll_single_click_adds_note
    );
    let grid = clip_details
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Piano roll"))
        .map(|(_, node)| bounds(node))
        .max_by(|a, b| a.width().total_cmp(&b.width()))
        .unwrap();
    let input = pos2(grid.left() + grid.width() * 0.65, grid.top() + 24.);
    click(&mut restarted, input);
    assert_eq!(
        restarted.workspace().session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[path = "meter_track/tests.rs"]
mod meter_track;

#[path = "track_order_tests.rs"]
mod track_order_tests;

#[path = "sizing_tests.rs"]
mod sizing_tests;

#[path = "header_routing_tests.rs"]
mod header_routing_tests;
