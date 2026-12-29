// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::{
    CentralPanel, Context, Event, FullOutput, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
    RawInput, Rect, Shape,
    accesskit::{Action, ActionRequest},
    pos2, vec2,
};
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession};
use serde_json::{Value, json};

use crate::arrangement::Selection;
use crate::editor::{Editor, Page};
use crate::settings::Preferences;
use crate::song::{Assets, Song};
use crate::theme::WELL;

const BRIGHTNESS: &str = "Brightness · CC 74";
const MOD: &str = "Mod wheel · CC 1";

#[derive(Default)]
struct Store(BTreeMap<String, String>);

impl eframe::Storage for Store {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn flush(&mut self) {}
}

struct Roll {
    ctx: Context,
    session: ProjectSession,
    editor: Editor,
    selection: Selection,
    size: [f32; 2],
    frame: u64,
}

impl Roll {
    fn new(page: Page, size: [f32; 2]) -> Self {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "name": "Test", "type": 1,
            "midiClips": [
                {"startBeat": 0, "lengthBeats": 4,
                 "notes":[{"pitch":60,"start":1,"length":0.5,"velocity":0.8}],
                 "controllers":[
                    {"ctl":1,"channel":0,"beats":[1.0],"values":[0.25]},
                    {"ctl":1,"channel":4,"beats":[1.5],"values":[0.75]}
                 ]},
                {"startBeat": 4, "lengthBeats": 4,
                 "controllers":[{"ctl":1,"beats":[1.0],"values":[0.75]}]}
            ],
            "automation":[{"target":7,"deviceIndex":-1,"paramIndex":64,
                "points":[{"beat":0.0,"value":1.0}]}]
        }]);
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let track = session.track_id(0).unwrap();
        Self {
            ctx,
            session,
            editor: Editor {
                page,
                ..Editor::default()
            },
            selection: Selection {
                track,
                clip: Some(0),
            },
            size,
            frame: 0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        self.frame += 1;
        let assets = Assets::load(self.session.document(), &self.ctx);
        let song = Song::read(&self.session, &assets);
        let mut edits = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size.into())),
                time: Some(self.frame as f64 / 10.0),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    edits = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &assets,
                        Some(self.selection),
                        1.0,
                    );
                });
            },
        );
        (output, edits)
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ])
        .1
    }

    fn click(&mut self, pos: Pos2) -> Vec<Command> {
        assert!(self.pointer(pos, true).is_empty());
        self.pointer(pos, false)
    }

    fn button(&mut self, caption: &str) {
        let output = self.frame(Vec::new()).0;
        assert!(self.click(text(&output, caption).center()).is_empty());
        // Allow the animated scroll-to-new-lane to settle before the next pointer event.
        for _ in 0..6 {
            assert!(self.frame(Vec::new()).1.is_empty());
        }
    }

    fn key(&mut self, key: Key) -> Vec<Command> {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
        .1
    }

    fn apply(&mut self, edits: Vec<Command>) {
        assert!(!edits.is_empty());
        self.session
            .apply_manual(self.session.stamp(), &edits)
            .unwrap();
    }

    fn clip(&self, index: usize) -> &Value {
        &self.session.document().manifest()["tracks"][0]["midiClips"][index]
    }

    fn lane(&mut self, name: &str) -> Rect {
        graph(&self.frame(Vec::new()).0, name)
    }
}

fn text(output: &FullOutput, caption: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Text(text)
                if text.galley.job.text == caption
                    && clipped.clip_rect.intersects(text.visual_bounding_rect()) =>
            {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!(
                "missing visible label {caption}: {:?}",
                output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        Shape::Text(text)
                            if ["+ lane", "Lanes", BRIGHTNESS, MOD]
                                .contains(&text.galley.job.text.as_str()) =>
                            Some((
                                &text.galley.job.text,
                                text.visual_bounding_rect(),
                                shape.clip_rect
                            )),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            )
        })
}

fn divider(output: &FullOutput, label: &str) -> Pos2 {
    let picker = text(output, label);
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::LineSegment { points: [a, b], .. }
                if b.x - a.x > 700.0 && a.y == b.y && a.y < picker.top() =>
            {
                Some(*a)
            }
            _ => None,
        })
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap()
        + vec2(40.0, 0.0)
}

fn graph(output: &FullOutput, name: &str) -> Rect {
    let caption = text(output, &format!("{name} controller lane"));
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(mark)
                if mark.fill == crate::theme::color(WELL)
                    && mark.rect.contains(caption.center()) =>
            {
                Some(mark.rect)
            }
            _ => None,
        })
        .unwrap()
}

fn at(rect: Rect, beat: f32, value: f32) -> Pos2 {
    let graph = rect.shrink2(vec2(0.0, 4.0));
    pos2(
        graph.left() + graph.width() * beat / 4.0,
        graph.bottom() - graph.height() * value,
    )
}

#[test]
fn controller_lanes_edit_hide_and_restore_independent_data_and_heights() {
    let mut roll = Roll::new(Page::Expression, [806.0, 780.0]);
    roll.button("+ lane");
    let brightness = roll.lane(BRIGHTNESS);
    let mod_wheel = roll.lane(MOD);
    assert!(brightness.bottom() < mod_wheel.top());

    let expected_clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    let edits = roll.click(at(brightness, 2.0, 0.5));
    assert!(
        matches!(edits.as_slice(), [Command::ReplaceClipControllerCurve { controller: 74, clip, .. }] if *clip == expected_clip)
    );
    roll.apply(edits);

    let old = at(mod_wheel, 1.0, 0.25);
    let new = at(mod_wheel, 2.5, 0.5);
    assert!(roll.pointer(old, true).is_empty());
    let (preview, edits) = roll.frame(vec![Event::PointerMoved(new)]);
    assert!(edits.is_empty());
    assert!(preview.shapes.iter().any(|clipped| matches!(
        &clipped.shape, Shape::Circle(circle) if circle.center.distance(new) < 1.0 && circle.radius == 4.0
    )));
    let edits = roll.pointer(new, false);
    assert_eq!(edits.len(), 1);
    let before_move = roll.clip(0).clone();
    roll.apply(edits);
    let curves = &roll.clip(0)["controllers"];
    assert_eq!(curves[0]["beats"], json!([2.5]));
    assert_eq!(
        curves[1], before_move["controllers"][1],
        "channel four is independent"
    );
    assert_eq!(
        curves[2], before_move["controllers"][2],
        "other visible CC is independent"
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(
        roll.clip(0),
        &before_move,
        "one undo restores the whole gesture"
    );

    let grip = divider(&roll.frame(Vec::new()).0, MOD);
    assert!(roll.pointer(grip, true).is_empty());
    let grown = grip - vec2(0.0, 25.0);
    assert!(roll.frame(vec![Event::PointerMoved(grown)]).1.is_empty());
    assert!(roll.pointer(grown, false).is_empty());
    assert!(roll.key(Key::ArrowUp).is_empty());
    let resized = roll.lane(MOD).height();
    assert!(
        (resized - mod_wheel.height() - 33.0).abs() < 1.0,
        "{resized}"
    );
    assert_eq!(roll.lane(BRIGHTNESS).height(), brightness.height());

    let mut preferences = Preferences::default();
    preferences.controller_lanes = roll.editor.controller_lanes.clone();
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &preferences);
    roll.editor = Editor {
        page: Page::Expression,
        controller_lanes: Preferences::load(Some(&storage)).controller_lanes,
        ..Editor::default()
    };
    assert_eq!(roll.lane(MOD).height(), resized);

    let output = roll.frame(Vec::new()).0;
    let tree = output.platform_output.accesskit_update.unwrap();
    let target = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Hide Mod wheel · CC 1 lane"))
        .unwrap()
        .0;
    assert!(
        roll.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target,
            action: Action::Click,
            data: None,
        })])
        .1
        .is_empty()
    );
    assert!(roll.frame(Vec::new()).0.shapes.iter().all(|shape| {
        !matches!(&shape.shape, Shape::Text(text) if text.galley.job.text == MOD)
    }));
    assert_eq!(
        roll.clip(0),
        &before_move,
        "hiding a lane keeps the clip data"
    );
    roll.button("+ lane");
    assert_eq!(
        roll.lane(MOD).height(),
        resized,
        "the added lane recovers its height"
    );

    let output = roll.frame(Vec::new()).0;
    assert!(roll.click(text(&output, MOD).center()).is_empty());
    let output = roll.frame(Vec::new()).0;
    assert!(
        roll.click(text(&output, "Sustain · CC 64").center())
            .is_empty()
    );
    assert!(roll.lane("Sustain · CC 64").height() > 48.0);
    let output = roll.frame(Vec::new()).0;
    text(&output, "Track automation overrides this lane");
    assert!(text(&output, "On").bottom() < text(&output, "Off").top());
    assert_eq!(
        roll.clip(0),
        &before_move,
        "changing a picker keeps existing curves"
    );
}

#[test]
fn controller_lanes_cancel_stale_gestures_and_delete_only_the_focused_controller_point() {
    let mut roll = Roll::new(Page::Expression, [806.0, 690.0]);
    roll.button("+ lane");
    let old = at(roll.lane(MOD), 1.0, 0.25);
    let end = old + vec2(100.0, 0.0);
    let first = roll.clip(0).clone();
    let second = roll.clip(1).clone();

    assert!(roll.pointer(old, true).is_empty());
    assert!(roll.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    roll.selection.clip = Some(1);
    assert!(roll.frame(Vec::new()).1.is_empty());
    assert!(roll.pointer(end, false).is_empty());
    assert_eq!(roll.clip(0), &first);
    assert_eq!(roll.clip(1), &second);

    let point = at(roll.lane(MOD), 1.0, 0.75);
    assert!(roll.pointer(point, true).is_empty());
    assert!(roll.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    assert!(roll.key(Key::Escape).is_empty());
    assert!(roll.pointer(end, false).is_empty());

    let point = at(roll.lane(MOD), 1.0, 0.75);
    assert!(roll.pointer(point, true).is_empty());
    let first_id = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    roll.apply(vec![Command::SetControllerPoint {
        clip: first_id,
        controller: 11,
        beat: 1.0,
        value: Some(0.5),
    }]);
    assert!(roll.pointer(point + vec2(35.0, 0.0), false).is_empty());
    assert_eq!(roll.clip(1), &second);

    assert!(roll.click(point).is_empty());
    let edits = roll.key(Key::Delete);
    assert!(matches!(
        edits.as_slice(),
        [Command::ReplaceClipControllerCurve { controller: 1, points, .. }] if points.is_empty()
    ));
    roll.apply(edits);
    assert_eq!(roll.clip(1)["controllers"], json!([]));
    assert_eq!(roll.clip(0)["controllers"][0], first["controllers"][0]);
}

#[test]
fn controller_lanes_scroll_in_a_short_piano_roll() {
    let mut roll = Roll::new(Page::Clip, [440.0, 255.0]);
    roll.button("Lanes");
    assert!(
        roll.editor.controller_lanes.roll_open,
        "the Lanes toggle opens the stack"
    );
    roll.button("+ lane");
    roll.button("+ lane");
    // Scrolling back to the first lane leaves the note grid and add button in place.
    let output = roll.frame(Vec::new()).0;
    let add = text(&output, "+ lane").center();
    let pointer = add + vec2(70.0, 37.0);
    assert!(roll.frame(vec![Event::PointerMoved(pointer)]).1.is_empty());
    let (output, edits) = roll.frame(vec![Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, 600.0),
        modifiers: Modifiers::NONE,
    }]);
    assert!(edits.is_empty());
    assert_eq!(text(&output, "+ lane").center(), add);
    // Smooth wheel input can span several frames.
    for _ in 0..6 {
        assert!(roll.frame(Vec::new()).1.is_empty());
    }
    let output = roll.frame(Vec::new()).0;
    let primary = text(&output, BRIGHTNESS);
    assert!(primary.top() > add.y && primary.center().y < 255.0);
    assert!(output.shapes.iter().any(|shape| matches!(
        &shape.shape, Shape::Rect(rect) if rect.fill == crate::theme::color(WELL) && rect.rect.top() < add.y && rect.rect.height() >= 44.0
    )));
    assert!(roll.key(Key::Escape).is_empty());
    let output = roll.frame(Vec::new()).0;
    assert!(roll.click(text(&output, "Lanes").center()).is_empty());
    let output = roll.frame(Vec::new()).0;
    assert!(output.shapes.iter().all(|shape| {
        !matches!(&shape.shape, Shape::Text(text) if text.galley.job.text == "+ lane")
    }));
}

fn drag(roll: &mut Roll, from: Pos2, via: &[Pos2], to: Pos2) -> Vec<Command> {
    assert!(roll.pointer(from, true).is_empty());
    for &pos in via.iter().chain([&to]) {
        assert!(roll.frame(vec![Event::PointerMoved(pos)]).1.is_empty());
    }
    roll.pointer(to, false)
}

fn lane_data(roll: &Roll, cc: u16) -> &Value {
    roll.clip(0)["controllers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|lane| lane["ctl"] == cc && lane["channel"] != 4)
        .unwrap()
}

#[test]
fn controller_lanes_bend_straighten_move_and_clear_clip_curves() {
    let mut roll = Roll::new(Page::Expression, [806.0, 780.0]);
    let clip = roll
        .session
        .clip_id(roll.selection.track, ClipKind::Midi, 0)
        .unwrap();
    roll.apply(vec![Command::ReplaceClipControllerCurve {
        clip,
        controller: 74,
        points: vec![
            (
                1.0,
                ndms_session::AutomationPoint {
                    value: 0.2,
                    curve: 0.0,
                },
            ),
            (
                3.0,
                ndms_session::AutomationPoint {
                    value: 0.8,
                    curve: 0.0,
                },
            ),
        ],
    }]);
    let rect = roll.lane(BRIGHTNESS);
    let before = roll.clip(0).clone();
    let edits = drag(&mut roll, at(rect, 2.0, 0.5), &[], at(rect, 2.0, 0.74));
    assert_eq!(edits.len(), 1);
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 74)["beats"], json!([1.0, 3.0]));
    assert_eq!(lane_data(&roll, 74)["values"], json!([0.2, 0.8]));
    let curve = lane_data(&roll, 74)["curves"][0].as_f64().unwrap();
    assert!(curve > 0.5);
    let bent = roll.clip(0).clone();
    let edits = drag(&mut roll, at(rect, 1.0, 0.2), &[], at(rect, 0.5, 0.25));
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 74)["curves"][0], json!(curve));
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.clip(0), &bent);
    let midpoint = at(rect, 2.0, 0.74);
    assert!(roll.click(midpoint).is_empty());
    let edits = roll.click(midpoint);
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 74)["curves"], json!([0.0, 0.0]));
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.clip(0), &bent);

    roll.frame(vec![
        Event::PointerMoved(midpoint),
        Event::PointerButton {
            pos: midpoint,
            button: PointerButton::Secondary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ]);
    roll.frame(vec![Event::PointerButton {
        pos: midpoint,
        button: PointerButton::Secondary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    let output = roll.frame(Vec::new()).0;
    let edits = roll.click(text(&output, "Clear controller").center());
    roll.apply(edits);
    assert_eq!(
        roll.clip(0)["controllers"],
        json!(&before["controllers"].as_array().unwrap()[..2])
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.clip(0), &bent);
}

#[test]
fn controller_lanes_draw_move_resize_and_delete_pedal_blocks() {
    let mut roll = Roll::new(Page::Expression, [806.0, 780.0]);
    roll.button("+ lane");
    roll.button("+ lane");
    let rect = roll.lane("Sustain · CC 64");
    let edits = drag(&mut roll, at(rect, 0.5, 0.5), &[], at(rect, 1.5, 0.5));
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 64)["beats"], json!([0.0, 0.5, 1.5]));
    assert_eq!(lane_data(&roll, 64)["values"], json!([0.0, 1.0, 0.0]));

    let edits = drag(&mut roll, at(rect, 1.0, 0.5), &[], at(rect, 1.5, 0.5));
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 64)["beats"], json!([0.0, 1.0, 2.0]));
    let edits = drag(&mut roll, at(rect, 2.0, 0.5), &[], at(rect, 2.5, 0.5));
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 64)["beats"], json!([0.0, 1.0, 2.5]));
    let before_delete = roll.clip(0).clone();
    assert!(roll.click(at(rect, 1.75, 0.5)).is_empty());
    let edits = roll.key(Key::Delete);
    roll.apply(edits);
    assert!(
        !roll.clip(0)["controllers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["ctl"] == 64
                && p["values"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v.as_f64().unwrap() >= 0.5))
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.clip(0), &before_delete);
}

#[test]
fn controller_lanes_piano_tools_commit_curve_and_erasure_in_single_edits() {
    let mut roll = Roll::new(Page::Clip, [980.0, 900.0]);
    roll.button("Lanes");
    let rect = roll.lane(BRIGHTNESS);
    let point = at(rect, 1.0, 0.35);
    assert!(roll.click(point).is_empty());
    let edits = roll.click(point);
    roll.apply(edits);
    assert_eq!(lane_data(&roll, 74)["beats"], json!([1.0]));

    assert!(roll.key(Key::Num4).is_empty());
    roll.button("Curve");
    let rect = roll.lane(BRIGHTNESS);
    let edits = drag(&mut roll, at(rect, 2.0, 0.2), &[], at(rect, 3.5, 0.8));
    roll.apply(edits);
    assert_eq!(
        &lane_data(&roll, 74)["curves"].as_array().unwrap()[2..],
        &[json!(0.6), json!(0.0)]
    );
    let before_erase = roll.clip(0).clone();
    assert!(roll.key(Key::Num5).is_empty());
    let rect = roll.lane(BRIGHTNESS);
    let edits = drag(&mut roll, at(rect, 1.5, 0.2), &[], at(rect, 2.4, 0.2));
    roll.apply(edits);
    assert_eq!(
        lane_data(&roll, 74)["beats"].as_array().unwrap().len() + 1,
        before_erase["controllers"][2]["beats"]
            .as_array()
            .unwrap()
            .len()
    );
    roll.session.undo(roll.session.stamp()).unwrap();
    assert_eq!(roll.clip(0), &before_erase);
}

#[test]
fn controller_lanes_fold_with_the_divider_and_reopen_at_the_saved_height() {
    let mut roll = Roll::new(Page::Clip, [980.0, 900.0]);
    roll.button("Lanes");
    let original = roll.lane(BRIGHTNESS).height();
    let grip = divider(&roll.frame(Vec::new()).0, BRIGHTNESS);
    assert!(drag(&mut roll, grip, &[], grip + vec2(0.0, original)).is_empty());
    assert!(!roll.editor.controller_lanes.roll_open);

    let mut preferences = Preferences::default();
    preferences.controller_lanes = roll.editor.controller_lanes.clone();
    let mut storage = Store::default();
    eframe::set_value(&mut storage, "preferences", &preferences);
    roll.editor = Editor {
        page: Page::Clip,
        controller_lanes: Preferences::load(Some(&storage)).controller_lanes,
        ..Editor::default()
    };
    assert!(!roll.editor.controller_lanes.roll_open);
    roll.button("▴");
    assert_eq!(roll.lane(BRIGHTNESS).height(), original);
}
