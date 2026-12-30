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
    screen: Rect,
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
        Self {
            app,
            ctx,
            screen: SCREEN,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.frame_with_modifiers(events, Modifiers::NONE)
    }

    fn frame_with_modifiers(&mut self, events: Vec<Event>, modifiers: Modifiers) -> FullOutput {
        self.ctx.run(
            RawInput {
                events,
                modifiers,
                screen_rect: Some(self.screen),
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

/// The worn palette file's colour for a grid role. A role it lacks matches no paint.
fn grid_ink(role: &str) -> Color32 {
    role_color(role, Color32::PLACEHOLDER)
}

fn assert_grid_line(output: &FullOutput, x: f32, role: &str) {
    let expected = grid_ink(role);
    assert!(
        paints(output, |shape, clip| {
            matches!(shape, Shape::LineSegment { points: [top, bottom], stroke }
                if stroke.color == expected
                    && (top.x - x).abs() < 0.05 && (bottom.x - x).abs() < 0.05
                    && bottom.y - top.y > ROW && clip.x_range().contains(x))
        }),
        "missing painted {role} line at x={x}"
    );
}

#[test]
fn drag_across_meter_change_commits_to_the_grid_line_used_by_the_preview() {
    // Nota picks one bar from the 4/4 at the playhead, so 3/8 also snaps every bar
    // (ArrangementView.TimeAxis.cs 65, ArrangementView.cs 568 and 1556-1558).
    for (zoom, before_line, before_role, after_line) in
        [(48., 7.5, "GridSubBeat", 9.5), (6., 8., "GridBar", 9.5)]
    {
        let mut ui = Harness::new(zoom);
        let initial = ui.frame(vec![]);
        let ruler = bounds(control(&initial, "Seek using time ruler").1);
        let x = |beat: f32| ruler.left() + beat * zoom as f32;
        let y = bounds(control(&initial, "Phrase").1).center().y;
        let point = |beat| pos2(x(beat), y);
        assert_grid_line(&initial, x(before_line), before_role);
        assert_grid_line(&initial, x(after_line), "GridBar");
        let stamp = ui.workspace().session.stamp();
        let press = point(3.);
        ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);

        for (cursor_beat, snapped, role) in [
            (9.6, before_line, before_role),
            (11.6, after_line, "GridBar"),
        ] {
            let preview = ui.frame(vec![Event::PointerMoved(point(cursor_beat))]);
            assert_grid_line(&preview, x(snapped), role);
            // The clip itself moves along its track (ArrangementView.LaneControl.cs 568).
            let tone = track_color(ui.workspace().song.tracks[0].color);
            assert!(
                paints(&preview, |shape, clip| {
                    matches!(shape, Shape::Rect(rect)
                        if rect.fill == mix(crate::theme::role("BgApp"), tone, 0.20)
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
        assert_grid_line(&committed, x(after_line), "GridBar");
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
fn stopped_tempo_edit_keeps_the_playhead_time_and_moves_it_on_the_ruler() {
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
    // The playhead keeps its 3.625 seconds: reference Transport.h 47-59.
    assert!((ui.workspace().song.tempo.seconds_at(9.0625) - 3.625).abs() < 1e-12);
    assert!(!ui.app.playback.playing);
    assert_eq!(ui.app.playback.beat, 9.0625);
    for (output, beat, text) in [(&before, 7.25, "8.25"), (&after, 9.0625, "10.06")] {
        let (_, field) = control(output, "Playhead beat");
        assert_eq!(field.numeric_value(), Some(beat + 1.));
        assert!(paints_text(output, text, bounds(field)));
        let ruler = bounds(control(output, "Seek using time ruler").1);
        let x = ruler.left() + beat as f32 * 48.;
        assert!(paints(output, |shape, clip| {
            matches!(shape, Shape::LineSegment {points: [start, end], stroke}
                if stroke.color == themed(AMBER) && (start.x - x).abs() < 0.05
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

fn folded_lanes() -> crate::editor::ControllerLanePreferences {
    serde_json::from_value(serde_json::json!({"collapsed": true})).unwrap()
}

#[test]
fn editing_preferences_open_selected_arrangement_detail_and_persist_keyboard_labels() {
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
    ui.app.settings.current.controller_lanes = folded_lanes();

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
    ui.frame(vec![]);
    ui.app.workspace.as_mut().unwrap().editor.scroll_to_key(62);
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
    restarted.app.settings.current.controller_lanes = folded_lanes();
    assert!(restarted.app.settings.current.fade_audio_on_split);
    let initial = restarted.frame(vec![]);
    let track = bounds(control(&initial, "Bus").1).center();
    click(&mut restarted, track);
    let track_details = restarted.frame(vec![]);
    assert!(paints_text(&track_details, "Add audio effect", SCREEN));
    let clip = bounds(control(&track_details, "Phrase").1).center();
    click(&mut restarted, clip);
    // One click follows with the devices, a double-click opens the clip
    // (DetailDecision.cs 20-23, MainWindow.Detail.cs 155).
    assert!(restarted.app.devices_detail_visible && !restarted.app.editor_visible);
    click(&mut restarted, clip);
    restarted.frame(vec![]);
    restarted
        .app
        .workspace
        .as_mut()
        .unwrap()
        .editor
        .scroll_to_key(62);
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

#[path = "detail_follow_tests.rs"]
mod detail_follow_tests;
#[path = "track_order_tests.rs"]
mod track_order_tests;

#[path = "loop_outline_tests.rs"]
mod loop_outline_tests;
#[path = "overview_tests.rs"]
mod overview_tests;
#[path = "sizing_tests.rs"]
mod sizing_tests;

#[path = "clip_content_tests.rs"]
mod clip_content_tests;

#[path = "header_routing_tests.rs"]
mod header_routing_tests;

fn follow_ruler(output: &FullOutput) -> Rect {
    bounds(control(output, "Seek using time ruler").1)
}

fn assert_playhead_at(output: &FullOutput, fraction: f32) {
    let ruler = follow_ruler(output);
    let x = ruler.left() + ruler.width() * fraction;
    assert!(
        paints(output, |shape, clip| {
            matches!(shape, Shape::LineSegment { points: [start, end], stroke }
                if stroke.color == themed(AMBER) && (start.x - x).abs() < 0.05
                    && (end.x - x).abs() < 0.05 && (start.y - ruler.top()).abs() < 0.05
                    && clip.contains(pos2(x, ruler.center().y)))
        }),
        "playhead should be at {fraction} of the ruler"
    );
}

fn click_control(ui: &mut Harness, output: &FullOutput, label: &str) {
    let at = bounds(control(output, label).1).center();
    ui.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    ui.frame(vec![pointer(at, false)]);
}

fn press_show_playhead(ui: &mut Harness) {
    let key = |pressed| Event::Key {
        key: egui::Key::P,
        physical_key: Some(egui::Key::P),
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    ui.frame(vec![key(true), key(false)]);
}

#[test]
fn f0120_show_playhead_by_shortcut_menu_and_ruler_preserves_transport_and_edits() {
    let mut ui = Harness::new(48.0);
    let initial = ui.frame(vec![]);
    click_control(&mut ui, &initial, "Phrase");
    let selection = ui.workspace().arrangement.selection;
    assert!(selection.is_some());
    let stamp = ui.workspace().session.stamp();
    let zoom = ui.workspace().arrangement.pixels_per_beat;

    ui.app.playback.beat = 240.0;
    ui.frame(vec![]);
    press_show_playhead(&mut ui);
    assert_playhead_at(&ui.frame(vec![]), 0.25);
    let start = ui.workspace().arrangement.first_beat;
    press_show_playhead(&mut ui);
    ui.frame(vec![]);
    assert_eq!(ui.workspace().arrangement.first_beat, start);

    ui.app.playback.beat = 96.0;
    let output = ui.frame(vec![]);
    let arrow = bounds(control(&output, "Show playhead").1);
    assert_eq!(arrow.left(), follow_ruler(&output).left());
    click_control(&mut ui, &output, "Show playhead");
    assert_playhead_at(&ui.frame(vec![]), 0.25);
    assert_eq!(ui.app.playback.beat, 96.0);

    ui.app.settings.current.show_menu_bar = true;
    ui.app.playback.beat = 160.0;
    let output = ui.frame(vec![]);
    let arrow = bounds(control(&output, "Show playhead").1);
    assert_eq!(arrow.right(), follow_ruler(&output).right());
    click_control(&mut ui, &output, "View");
    let menu = ui.frame(vec![]);
    click_control(&mut ui, &menu, "Show playhead P");
    assert_playhead_at(&ui.frame(vec![]), 0.25);
    assert_eq!(ui.app.playback.beat, 160.0);
    assert!(!ui.app.playback.playing);
    assert!(!ui.workspace().arrangement.follow);
    assert_eq!(ui.workspace().arrangement.pixels_per_beat, zoom);
    assert_eq!(ui.workspace().arrangement.selection, selection);
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0120_follow_centers_beyond_content_and_resumes_after_manual_navigation() {
    let mut ui = Harness::new(48.0);
    let initial = ui.frame(vec![]);
    let original_end = ui.workspace().song.end_beat;
    let zoom = ui.workspace().arrangement.pixels_per_beat;
    ui.app.playback.beat = 120.0;
    ui.app.playback.playing = true;
    click_control(&mut ui, &initial, "Follow");
    let following = ui.frame(vec![]);
    assert_playhead_at(&following, 0.5);

    let ruler = follow_ruler(&following);
    let pointer = ruler.center() + vec2(0.0, 42.0);
    let wheel = |delta| {
        vec![
            Event::PointerMoved(pointer),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers: Modifiers::NONE,
            },
        ]
    };
    ui.frame(wheel(vec2(0.0, -80.0)));
    assert!(!ui.workspace().arrangement.follow_suspended());
    ui.frame(wheel(vec2(-196.0, 0.0)));
    let scrolled = ui.workspace().arrangement.first_beat;
    ui.app.playback.beat = 240.0;
    ui.frame(vec![]);
    assert!(ui.workspace().arrangement.follow_suspended());
    assert_eq!(ui.workspace().arrangement.first_beat, scrolled);

    press_show_playhead(&mut ui);
    assert_playhead_at(&ui.frame(vec![]), 0.25);
    assert_playhead_at(&ui.frame(vec![]), 0.5);
    assert!(!ui.workspace().arrangement.follow_suspended());

    let overview = ui.frame(vec![]);
    click_control(&mut ui, &overview, "Scroll arrangement overview");
    let paused = ui.frame(vec![]);
    assert!(ui.workspace().arrangement.follow_suspended());
    click_control(&mut ui, &paused, "Follow paused");
    assert_playhead_at(&ui.frame(vec![]), 0.5);

    ui.frame(wheel(vec2(196.0, 0.0)));
    ui.app.playback.playing = false;
    let stopped_view = ui.workspace().arrangement.first_beat;
    ui.frame(vec![]);
    assert_eq!(ui.workspace().arrangement.first_beat, stopped_view);
    ui.app.playback.playing = true;
    ui.app.playback.beat = 480.0;
    assert_playhead_at(&ui.frame(vec![]), 0.5);
    assert_eq!(ui.app.playback.beat, 480.0);
    assert_eq!(ui.workspace().song.end_beat, original_end);
    assert_eq!(ui.workspace().arrangement.pixels_per_beat, zoom);

    ui.app.replace(ProjectDocument::new(), &ui.ctx);
    ui.frame(vec![]);
    assert_eq!(ui.workspace().arrangement.first_beat, 0.0);
    assert!(!ui.workspace().arrangement.follow_suspended());
}

#[test]
fn f0120_follow_uses_tempo_axis_with_a_narrow_viewport() {
    let mut ui = Harness::new(48.0);
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    ui.screen = Rect::from_min_size(Pos2::ZERO, vec2(420.0, 440.0));
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0.0,"value":120.0,"curve":0.0},
        {"beat":80.0,"value":240.0,"curve":0.0}
    ]}]);
    ui.app
        .replace(document.with_manifest(manifest).unwrap(), &ui.ctx);
    assert!(ui.workspace().song.tempo.has_tempo_lane());
    ui.app.playback.beat = 100.0;
    ui.frame(vec![]);
    press_show_playhead(&mut ui);
    assert_playhead_at(&ui.frame(vec![]), 0.25);
    ui.app.dispatch(Action::ToggleFollowPlayhead, &ui.ctx);
    ui.app.playback.playing = true;
    assert_playhead_at(&ui.frame(vec![]), 0.5);
}

#[path = "section_tests.rs"]
mod section_tests;
#[path = "take_lane_tests.rs"]
mod take_lane_tests;

fn clip_press(ui: &mut Harness, pos: Pos2, modifiers: Modifiers) {
    ui.frame_with_modifiers(
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            },
        ],
        modifiers,
    );
}

#[path = "command_key_tests.rs"]
mod command_key_tests;

#[test]
fn move_drag_lifts_automation_and_carves_the_destination_in_one_edit() {
    let mut ui = Harness::new(48.);
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["tracks"] = json!([
        {"type":1,"name":"Source","instrument":{"kind":0},
         "midiClips":[{"name":"Moving","startBeat":1,"lengthBeats":2}],
         "automation":[
             {"target":0,"points":[{"beat":1.5,"value":0.3,"curve":0.2},{"beat":5,"value":0.6}]},
             {"target":2,"deviceIndex":-1,"paramIndex":1,"points":[{"beat":2,"value":0.5}]}]},
        {"type":1,"name":"Destination","instrument":{"kind":1},
         "midiClips":[{"name":"Bed","startBeat":0,"lengthBeats":8}],
         "automation":[{"target":0,"points":[{"beat":1,"value":0.1},{"beat":5,"value":0.8}]}]}
    ]);
    ui.app.replace(doc.with_manifest(data).unwrap(), &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Moving").1).center();
    let b = a + vec2(3. * 48., ROW);
    let before = ui.workspace().session.document().manifest().clone();
    clip_press(&mut ui, a, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(b)]);
    ui.frame(vec![pointer(b, false)]);
    ui.frame(vec![]);
    let workspace = ui.workspace();
    let after = workspace.session.document().manifest().clone();
    let src = &after["tracks"][0];
    let dst = &after["tracks"][1];
    assert_eq!(src["midiClips"], json!([]));
    assert_eq!(
        src["automation"][0]["points"],
        json!([{"beat":5,"value":0.6}])
    );
    assert_eq!(src["automation"][1], before["tracks"][0]["automation"][1]);
    assert!(
        ui.app
            .notice
            .as_ref()
            .is_some_and(|n| !n.error && n.message.contains("Device automation stayed"))
    );
    assert_eq!(
        dst["automation"][0]["points"],
        json!([{"beat":1,"value":0.1},{"beat":4.5,"value":0.3,"curve":0.2}])
    );
    assert_eq!(dst["automation"].as_array().unwrap().len(), 1);
    let mut spans: Vec<_> = workspace.song.tracks[1]
        .clips
        .iter()
        .map(|clip| (clip.start, clip.end))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(spans, [(0., 4.), (4., 6.), (6., 8.)]);
    let selected = workspace
        .arrangement
        .selected_scope(&workspace.session, &workspace.song);
    assert_eq!(selected[0].clip.title, "Moving");
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &after);
}

#[test]
fn dragging_below_the_last_row_previews_then_moves_in_source_order() {
    let mut ui = Harness::new(48.);
    // Keep the two new rows in view above the measured mixer without scrolling.
    ui.screen.max.y = 1120.;
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Phrase").1);
    let b = bounds(control(&initial, "Alternate").1);
    let before = ui.workspace().session.document().manifest().clone();
    clip_press(&mut ui, a.center(), Modifiers::NONE);
    ui.frame(vec![pointer(a.center(), false)]);
    clip_press(&mut ui, b.center(), Modifiers::COMMAND);
    ui.frame_with_modifiers(vec![pointer(b.center(), false)], Modifiers::COMMAND);
    let end = b.center() + vec2(3.125 * 48., ROW);
    clip_press(&mut ui, b.center(), Modifiers::NONE);
    let preview = ui.frame_with_modifiers(vec![Event::PointerMoved(end)], Modifiers::ALT);
    let landing = a.translate(vec2(3.125 * 48., end.y - a.center().y));
    assert!(paints_text(&preview, "Phrase", landing));
    assert!(paints_text(
        &preview,
        "Alternate",
        landing.translate(vec2(0., ROW))
    ));
    assert_eq!(ui.workspace().session.document().manifest(), &before);
    ui.frame_with_modifiers(vec![pointer(end, false)], Modifiers::ALT);
    ui.frame(vec![]);
    let workspace = ui.workspace();
    assert_eq!(workspace.song.tracks.len(), 5);
    assert_eq!(workspace.song.tracks[3].clips[0].title, "Phrase");
    assert_eq!(workspace.song.tracks[4].clips[0].title, "Alternate");
    let selected = workspace
        .arrangement
        .selected_scope(&workspace.session, &workspace.song);
    assert_eq!(selected.len(), 2);
    assert!(selected.iter().all(|s| s.clip.start == 4.125));
    let ids = selected.iter().map(|item| item.id).collect::<Vec<_>>();
    let after = workspace.session.document().manifest().clone();
    for (action, state) in [(Action::Undo, &before), (Action::Redo, &after)] {
        ui.app.dispatch(action, &ui.ctx);
        ui.frame(vec![]);
        let workspace = ui.workspace();
        assert_eq!(workspace.session.document().manifest(), state);
        let selected = workspace
            .arrangement
            .selected_scope(&workspace.session, &workspace.song);
        assert_eq!(selected.iter().map(|item| item.id).collect::<Vec<_>>(), ids);
    }
}

#[test]
fn a_refused_new_track_drop_preserves_selection_and_leaves_no_preview_or_undo_step() {
    let mut ui = Harness::new(48.);
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["tracks"] = json!([
        {"type":1,"midiClips":[{"startBeat":1,"lengthBeats":2,"name":"Phrase"}],
         "automation":[{"target":0,"points":[{"beat":1.5,"value":0.3}]},
                       {"target":0,"points":[{"beat":2.0,"value":0.6}]}]}
    ]);
    ui.app.replace(doc.with_manifest(data).unwrap(), &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    let a = bounds(control(&ui.frame(vec![]), "Phrase").1);
    let end = a.center() + vec2(96., ROW);
    let before = ui.workspace().session.document().manifest().clone();
    let stamp = ui.workspace().session.stamp();
    clip_press(&mut ui, a.center(), Modifiers::NONE);
    let preview = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(paints_text(
        &preview,
        "Phrase",
        a.translate(end - a.center())
    ));
    ui.frame(vec![pointer(end, false)]);
    let restored = ui.frame(vec![]);
    assert!(paints_text(&restored, "Phrase", a));
    assert!(!paints_text(
        &restored,
        "Phrase",
        a.translate(end - a.center())
    ));
    let workspace = ui.workspace();
    assert_eq!(workspace.session.stamp(), stamp);
    assert_eq!(workspace.session.document().manifest(), &before);
    assert!(!workspace.session.can_undo());
    assert_eq!(
        workspace
            .arrangement
            .selected_scope(&workspace.session, &workspace.song)
            .len(),
        1
    );
}

#[test]
fn leaving_or_cancelling_a_new_track_preview_never_creates_rows() {
    let mut ui = Harness::new(48.);
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Phrase").1).center();
    let b = bounds(control(&initial, "Alternate").1).center();
    let end = b + vec2(96., ROW);
    let stamp = ui.workspace().session.stamp();
    for cancel in [
        Event::PointerGone,
        Event::WindowFocused(false),
        Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::PointerMoved(a),
    ] {
        clip_press(&mut ui, a, Modifiers::NONE);
        ui.frame(vec![Event::PointerMoved(end)]);
        let release = if matches!(cancel, Event::PointerMoved(_)) {
            a
        } else {
            end
        };
        ui.frame(vec![cancel]);
        ui.frame(vec![pointer(release, false)]);
        assert_eq!(ui.workspace().session.stamp(), stamp);
    }
    clip_press(&mut ui, a, Modifiers::COMMAND);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);
}

#[test]
fn copy_drag_uses_press_modifiers_and_live_snap_then_selects_only_the_new_clip() {
    for linked in [false, true] {
        let mut ui = Harness::new(48.);
        let initial = ui.frame(vec![]);
        let press = bounds(control(&initial, "Phrase").1).center();
        let end = press + vec2(6.125 * 48., 0.);
        let stamp = ui.workspace().session.stamp();
        let modifiers = Modifiers {
            shift: linked,
            ..Modifiers::COMMAND
        };
        clip_press(&mut ui, press, modifiers);
        let live = if linked {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        let preview = ui.frame_with_modifiers(vec![Event::PointerMoved(end)], live);
        let start = if linked { 7.125 } else { 7. };
        let left = bounds(control(&initial, "Phrase").1).left() + (start as f32 - 1.) * 48.;
        // The copy itself, half transparent (ArrangementView.LaneControl.cs 1600-1613).
        let tone = track_color(ui.workspace().song.tracks[0].color);
        let body = mix(crate::theme::role("BgApp"), tone, 0.20).gamma_multiply(0.5);
        assert!(paints(
            &preview,
            |shape, _| matches!(shape, Shape::Rect(r) if r.fill == body && (r.rect.left()-left).abs() < 0.05)
        ));
        assert_eq!(ui.workspace().session.stamp(), stamp);
        ui.frame_with_modifiers(vec![pointer(end, false)], live);
        ui.frame(vec![]);
        let workspace = ui.workspace();
        assert_eq!(workspace.session.stamp().revision, stamp.revision + 1);
        let clips = &workspace.session.document().manifest()["tracks"][0]["midiClips"];
        assert_eq!(clips.as_array().unwrap().len(), 2);
        assert_eq!(ui.authored_start(), 1.);
        assert_eq!(clips[1]["startBeat"], start);
        assert_eq!(clips[0]["clipSourceId"], clips[1]["clipSourceId"]);
        assert_eq!(clips[1]["clipSourceId"].is_u64(), linked);
        let selected = workspace
            .arrangement
            .selected_scope(&workspace.session, &workspace.song);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].index, 1);
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.workspace().song.tracks[0].clips.len(), 1);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(ui.workspace().song.tracks[0].clips.len(), 2);
    }
}

#[test]
fn copy_drag_respects_group_selection_and_rejects_partial_placement() {
    let mut ui = Harness::new(48.);
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Phrase").1).center();
    let b = bounds(control(&initial, "Alternate").1).center();
    clip_press(&mut ui, a, Modifiers::NONE);
    ui.frame(vec![pointer(a, false)]);
    clip_press(&mut ui, b, Modifiers::COMMAND);
    ui.frame_with_modifiers(vec![pointer(b, false)], Modifiers::COMMAND);
    let stamp = ui.workspace().session.stamp();
    for (end, cancel) in [
        (a + vec2(48., 0.), false),
        (a + vec2(288., (b.y - a.y) / 2.), false),
        (b + vec2(288., 0.), false),
        (a + vec2(288., 0.), true),
    ] {
        clip_press(&mut ui, a, Modifiers::COMMAND);
        ui.frame(vec![Event::PointerMoved(end)]);
        if cancel {
            ui.frame(vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
        ui.frame(vec![pointer(end, false)]);
        assert_eq!(
            ui.workspace().session.stamp(),
            stamp,
            "end {end:?}, cancel={cancel}"
        );
    }
    let end = a + vec2(288., 0.);
    clip_press(&mut ui, a, Modifiers::COMMAND);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    ui.frame(vec![]);
    let workspace = ui.workspace();
    assert_eq!(workspace.session.stamp().revision, stamp.revision + 1);
    let selected = workspace
        .arrangement
        .selected_scope(&workspace.session, &workspace.song);
    assert_eq!(selected.len(), 2);
    assert!(
        selected
            .iter()
            .all(|item| item.index == 1 && item.clip.start == 7.)
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    for row in [0, 2] {
        assert_eq!(ui.workspace().song.tracks[row].clips.len(), 1);
    }
}

#[test]
fn primary_click_toggles_selection_and_a_cancelled_or_stale_press_cannot_copy() {
    let mut ui = Harness::new(48.);
    let initial = ui.frame(vec![]);
    let clip = bounds(control(&initial, "Phrase").1);
    let press = clip.center();
    let end = press + vec2(288., 0.);
    for selected in [true, false] {
        clip_press(&mut ui, press, Modifiers::COMMAND);
        ui.frame(vec![pointer(press, false)]);
        assert_eq!(ui.workspace().arrangement.selected_clip.is_some(), selected);
    }
    let edge = clip.left_center() + vec2(1., 0.);
    clip_press(&mut ui, edge, Modifiers::COMMAND);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    assert!(!ui.workspace().session.can_undo());

    clip_press(&mut ui, press, Modifiers::COMMAND);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![Event::PointerGone]);
    ui.frame(vec![Event::PointerMoved(end), pointer(end, false)]);
    assert!(!ui.workspace().session.can_undo());

    clip_press(&mut ui, press, Modifiers::COMMAND);
    let track = ui.workspace().session.track_id(0).unwrap();
    ui.app.dispatch(
        Action::Commands(vec![Command::RenameTrack {
            track,
            name: "X".into(),
        }]),
        &ui.ctx,
    );
    let stamp = ui.workspace().session.stamp();
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);
}

#[test]
fn f1933_clip_menu_orders_edits_before_clipboard_then_delete_and_duplicates_once() {
    let mut ui = Harness::new(28.0);
    let initial = ui.frame(vec![]);
    let at = bounds(control(&initial, "Phrase").1).center();
    let secondary = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    ui.frame(vec![Event::PointerMoved(at), secondary(true)]);
    ui.frame(vec![secondary(false)]);
    let menu = ui.frame(vec![]);
    let rows = [
        // "Make unique" is only offered for a linked source (LaneControl.cs:1349).
        "Rename",
        "Copy clip",
        "Cut clip",
        "Paste",
        "Duplicate clip",
        "Delete clip",
    ]
    .map(|label| bounds(control(&menu, label).1).center().y);
    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "{rows:?}");
    assert!(control(&menu, "Paste").1.is_disabled());
    for (label, key) in [
        ("Copy clip", egui::Key::C),
        ("Cut clip", egui::Key::X),
        ("Paste", egui::Key::V),
    ] {
        let chord = ui
            .ctx
            .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, key));
        assert_eq!(
            control(&menu, label).1.keyboard_shortcut(),
            Some(chord.as_str())
        );
    }
    let before = ui.workspace().session.document().manifest().clone();
    click_control(&mut ui, &menu, "Duplicate clip");
    let after = ui.workspace().session.document().manifest().clone();
    assert_eq!(after["tracks"][0]["midiClips"].as_array().unwrap().len(), 2);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &after);
}

#[test]
fn f1933_the_menu_pastes_on_the_grid_and_the_keys_at_the_playhead() {
    let mut ui = Harness::new(28.0);
    let initial = ui.frame(vec![]);
    let clip = bounds(control(&initial, "Phrase").1);
    let secondary = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let open = |ui: &mut Harness, at| {
        ui.frame(vec![Event::PointerMoved(at), secondary(at, true)]);
        ui.frame(vec![secondary(at, false)]);
        ui.frame(vec![])
    };
    let start = |ui: &Harness| {
        let tracks = &ui.workspace().session.document().manifest()["tracks"];
        let clips = tracks[0]["midiClips"].as_array().unwrap();
        assert_eq!(clips.len(), 2);
        clips[1]["startBeat"].as_f64().unwrap()
    };
    let menu = open(&mut ui, clip.center());
    click_control(&mut ui, &menu, "Copy clip");

    let past_the_line = clip.right_center() + vec2(28.0 * 4.0 + 10.0, 0.0);
    let menu = open(&mut ui, past_the_line);
    click_control(&mut ui, &menu, "Paste");
    assert_eq!((start(&ui) * 4.0).fract(), 0.0);
    ui.app.dispatch(Action::Undo, &ui.ctx);

    ui.app.playback.beat = 12.3;
    let paste = Action::ClipClipboard(ClipClipboardAction::Paste);
    ui.app.dispatch(paste, &ui.ctx);
    assert_eq!(start(&ui), 12.3);
}

#[test]
fn f1933_clip_menu_header_has_the_track_colour_first_and_the_kind_at_the_right() {
    use crate::theme::{DANGER, color, track_color};
    use egui::Shape;
    fn texts<'a>(menu: &'a FullOutput, label: &str) -> Vec<&'a egui::epaint::TextShape> {
        menu.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => Some(text),
                _ => None,
            })
            .collect()
    }
    let mut ui = Harness::new(28.0);
    ui.ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let initial = ui.frame(vec![]);
    let at = bounds(control(&initial, "Phrase").1).center();
    let open = |ui: &mut Harness| {
        let secondary = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.frame(vec![Event::PointerMoved(at), secondary(true)]);
        ui.frame(vec![secondary(false)]);
        ui.frame(vec![])
    };
    let menu = open(&mut ui);
    let kind = *texts(&menu, "MIDI clip").last().expect("clip kind");
    let name = *texts(&menu, "Phrase").last().unwrap();
    assert!((name.pos.y - kind.pos.y).abs() < 6.0);
    let right = |text: &egui::epaint::TextShape| text.pos.x + text.galley.size().x;
    let copy = control(&menu, "Copy clip").1;
    let key = *texts(&menu, copy.keyboard_shortcut().unwrap())
        .last()
        .unwrap();
    assert!((right(kind) - right(key)).abs() < 12.0, "shared right edge");
    let track = &ui.workspace().song.tracks[0];
    let fill = track_color(track.color);
    let row = name.pos.y + name.galley.size().y / 2.0;
    assert!(menu.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(chip) if chip.fill == fill && chip.rect.size() == vec2(8.0, 8.0)
            && chip.rect.right() < name.pos.x && chip.rect.y_range().contains(row))));
    let icon = |label: &str| {
        let text = *texts(&menu, label).last().unwrap();
        let row = text.pos.y..text.pos.y + text.galley.size().y;
        menu.shapes.iter().any(|shape| {
            let area = shape.shape.visual_bounding_rect();
            !matches!(shape.shape, Shape::Text(_))
                && (3.0..14.0).contains(&area.width())
                && area.right() <= text.pos.x
                && area.left() > text.pos.x - 24.0
                && row.contains(&area.center().y)
        })
    };
    for label in [
        "Split here",
        "Consolidate clips",
        "Deactivate",
        "Loop selection",
        // "Make unique" is only offered for a linked source (LaneControl.cs:1349).
        "Rename",
        "Copy to Session",
        "Copy to scene",
        "Copy clip",
        "Delete clip",
    ] {
        assert!(icon(label), "no icon before {label}");
    }
    let delete = *texts(&menu, "Delete clip").last().unwrap();
    assert_eq!(delete.galley.job.sections[0].format.color, color(DANGER));

    click_control(&mut ui, &menu, "Deactivate");
    let clip = |ui: &Harness| {
        ui.workspace().session.document().manifest()["tracks"][0]["midiClips"][0].clone()
    };
    assert_eq!(clip(&ui)["active"], false);
    ui.frame(vec![]);
    let menu = open(&mut ui);
    click_control(&mut ui, &menu, "Activate");
    assert_ne!(clip(&ui)["active"], false);
}

/// ArrangementView.LaneControl.cs 1367-1373.
#[test]
fn f0170_the_menu_of_a_looped_clip_offers_to_consolidate_its_loops() {
    let mut ui = Harness::new(28.0);
    let doc = ui.workspace().session.document();
    let mut data = doc.manifest().clone();
    data["tracks"][0]["midiClips"][0]["loop"] =
        json!({"begin": 0, "end": 2, "offset": 0, "duration": 4});
    let doc = doc.with_manifest(data).unwrap();
    ui.app.replace(doc, &ui.ctx);
    let mut shows = |clip: &str, label: &str| {
        let shown = ui.frame(vec![]);
        let at = bounds(control(&shown, clip).1).center();
        let secondary = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.frame(vec![Event::PointerMoved(at), secondary(true)]);
        ui.frame(vec![secondary(false)]);
        let menu = ui.frame(vec![]);
        control(&menu, label);
        let key = egui::Key::Escape;
        ui.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    };
    shows("Phrase", "Consolidate loops");
    shows("Alternate", "Consolidate clips");
}

#[path = "clip_edit_tests.rs"]
mod clip_edit_tests;
