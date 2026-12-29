// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{Action, ActionData, ActionRequest};

use super::*;

const VOLUME: &str = "Arrangement volume Lead";
const PAN: &str = "Arrangement pan Lead";

fn shown(frame: &FullOutput, label: &str) -> bool {
    let update = frame.platform_output.accesskit_update.as_ref().unwrap();
    update
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label))
}

fn song(ui: &mut Harness, lead: Value) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([lead, {"type": 3, "name": "Bus"}, {"type": 0, "name": "Take"}]);
    let project = doc.with_manifest(manifest).unwrap();
    ui.app.workspace = Some(Workspace::new(project, &ui.ctx, false));
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
}

fn lead() -> Value {
    json!({"type": 1, "name": "Lead", "volume": 1.0, "pan": 0.0})
}

fn saved(ui: &Harness, key: &str) -> f64 {
    ui.workspace().session.document().manifest()["tracks"][0][key]
        .as_f64()
        .unwrap()
}

fn set_height(ui: &mut Harness, height: f32) {
    let workspace = ui.app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    workspace.arrangement.sizing.set_heights(&[track], height);
}

fn press(ui: &mut Harness, at: Pos2, pressed: bool) {
    ui.frame(vec![Event::PointerMoved(at), pointer(at, pressed)]);
}

fn double_click(ui: &mut Harness, at: Pos2) {
    for pressed in [true, false, true, false] {
        press(ui, at, pressed);
    }
}

fn type_value(ui: &mut Harness, text: &str) {
    // The field opens, takes the focus, and selects what it shows.
    for _ in 0..3 {
        ui.frame(vec![]);
    }
    ui.frame(vec![Event::Text(text.into())]);
    let enter = |pressed| Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    ui.frame(vec![enter(true)]);
    ui.frame(vec![enter(false)]);
}

#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-3, "{actual} != {expected}");
}

#[test]
fn f0089_each_header_drag_is_heard_while_held_and_is_one_undo_step() {
    let mut ui = Harness::new(48.);
    song(&mut ui, lead());
    let original = ui.workspace().session.document().manifest().clone();
    for (label, key, travel, expected) in [
        // A quarter of the bar is a quarter of 0 to 1.5. The pan runs 140 points end to end.
        (VOLUME, "volume", vec2(-0.25, 0.0), 0.625),
        (PAN, "pan", vec2(0.0, -35.0), 0.5),
    ] {
        let area = bounds(control(&ui.frame(vec![]), label).1);
        let from = area.right_center() - vec2(8.0, 0.0);
        let to = from
            + if key == "volume" {
                travel * vec2(area.width(), 1.0)
            } else {
                travel
            };
        press(&mut ui, from, true);
        ui.frame(vec![Event::PointerMoved(from.lerp(to, 0.5))]);
        let frame = ui.frame(vec![Event::PointerMoved(to)]);
        close(control(&frame, label).1.numeric_value().unwrap(), expected);
        assert_eq!(ui.workspace().session.document().manifest(), &original);
        let stamp = ui.workspace().session.stamp();
        let held: Vec<_> = crate::mixer::map_mix_previews(&ui.ctx, stamp).collect();
        assert_eq!(held.len(), 1, "{label}");
        close(held[0].1, expected);

        press(&mut ui, to, false);
        close(saved(&ui, key), expected);
        ui.app.dispatch(crate::Action::Undo, &ui.ctx.clone());
        assert_eq!(ui.workspace().session.document().manifest(), &original);
        assert!(!ui.workspace().session.can_undo());
    }
}

#[test]
fn f0089_a_double_click_resets_the_bar_and_types_on_the_written_value() {
    let mut ui = Harness::new(48.);
    let mut track = lead();
    track["volume"] = json!(0.5);
    track["pan"] = json!(-0.4);
    song(&mut ui, track);
    let frame = ui.frame(vec![]);
    let (volume, pan) = (control(&frame, VOLUME).1, control(&frame, PAN).1);
    assert_eq!(volume.value(), Some("−6.0"));
    assert_eq!(pan.value(), Some("20L"));
    let (volume, pan) = (bounds(volume), bounds(pan));

    // The value stands just past the line here, so the filled part is free to reset.
    double_click(&mut ui, volume.left_center() + vec2(3.0, 0.0));
    close(saved(&ui, "volume"), 1.0);
    double_click(&mut ui, pan.left_center() + vec2(6.0, 0.0));
    close(saved(&ui, "pan"), 0.0);

    double_click(&mut ui, volume.left_center() + vec2(14.0, 0.0));
    close(saved(&ui, "volume"), 1.0);
    type_value(&mut ui, "-12");
    close(saved(&ui, "volume"), 10f64.powf(-12.0 / 20.0));
    double_click(&mut ui, pan.right_center() - vec2(12.0, 0.0));
    type_value(&mut ui, "30L");
    close(saved(&ui, "pan"), -0.6);
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, VOLUME).1.value(), Some("−12.0"));
    assert_eq!(control(&frame, PAN).1.value(), Some("30L"));
}

#[test]
fn f0089_keys_and_assistive_values_change_the_header_mix() {
    let mut ui = Harness::new(48.);
    song(&mut ui, lead());
    let request = |ui: &mut Harness, label: &str, action, data| {
        let target = control(&ui.frame(vec![]), label).0;
        ui.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data,
        })]);
    };
    let value = Some(ActionData::NumericValue(0.25));
    request(&mut ui, VOLUME, Action::SetValue, value);
    close(saved(&ui, "volume"), 0.25);
    request(&mut ui, VOLUME, Action::Increment, None);
    close(saved(&ui, "volume"), 0.26);
    request(&mut ui, PAN, Action::Focus, None);
    ui.frame(vec![]);
    ui.frame(vec![Event::Key {
        key: egui::Key::ArrowLeft,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    close(saved(&ui, "pan"), -0.01);
}

#[test]
fn f0089_the_header_mix_shows_from_fifty_points_and_never_covers_the_keys() {
    let mut ui = Harness::new(48.);
    song(&mut ui, lead());
    for height in [30.0, 48.0, 54.0, 72.0, 128.0] {
        set_height(&mut ui, height);
        let frame = ui.frame(vec![]);
        assert_eq!(shown(&frame, VOLUME), height >= 50.0, "{height}");
        assert_eq!(shown(&frame, PAN), height >= 50.0, "{height}");
        if height < 50.0 {
            continue;
        }
        let (volume, pan) = (
            bounds(control(&frame, VOLUME).1),
            bounds(control(&frame, PAN).1),
        );
        let lane = bounds(control(&frame, "Lead arrangement lane").1);
        let arm = bounds(control(&frame, "Arrangement arm Lead").1);
        assert!(volume.width() >= 40.0 && volume.right() < pan.left());
        // Mute and solo stand to the left of the record key.
        assert!(pan.right() < arm.left() - 50.0, "{height}");
        assert!(volume.top() >= lane.top() + 24.0 && pan.bottom() <= lane.bottom());
    }
}

#[test]
fn f0089_the_header_mix_follows_automation_until_a_hand_takes_over() {
    let mut ui = Harness::new(48.);
    let mut track = lead();
    track["automation"] = json!([{"target": 0, "points": [
        {"beat": 0, "value": 0.25}, {"beat": 4, "value": 1.25}
    ]}]);
    song(&mut ui, track);
    // The lane's own key takes room on this row, which leaves the pan without its number.
    let frame = ui.frame(vec![]);
    close(control(&frame, VOLUME).1.numeric_value().unwrap(), 0.25);
    ui.app.playback.beat = 2.0;
    let frame = ui.frame(vec![]);
    let volume = control(&frame, VOLUME).1;
    close(volume.numeric_value().unwrap(), 0.75);

    let area = bounds(volume);
    let from = area.left_center() + vec2(4.0, 0.0);
    let to = from + vec2(area.width() / 3.0, 0.0);
    press(&mut ui, from, true);
    ui.frame(vec![Event::PointerMoved(to)]);
    press(&mut ui, to, false);
    close(saved(&ui, "volume"), 1.25);
    assert!(ui.workspace().session.has_automation_overrides());
    ui.app.playback.beat = 0.0;
    let frame = ui.frame(vec![]);
    close(control(&frame, VOLUME).1.numeric_value().unwrap(), 1.25);
}
