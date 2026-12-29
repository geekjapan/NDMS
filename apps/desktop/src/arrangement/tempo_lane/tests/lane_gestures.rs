// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn panel(automation: Value) -> Harness {
    let mut ui = Harness::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120.0, "masterVolume": 1.0},
                "tracks": [{
                    "type": 1, "name": "Keys", "instrument": {"kind": 12}, "automation": automation,
                }],
            }))
            .unwrap(),
    );
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    ui
}

/// Where a beat and a share of the lane's range are, from the bottom.
fn at(lane: Rect, beat: f32, share: f32) -> Pos2 {
    let graph = lane.shrink2(vec2(0., 4.));
    pos2(
        lane.left() + beat * 48.,
        graph.bottom() - share * graph.height(),
    )
}

fn lane(ui: &mut Harness, label: &str) -> Rect {
    rect(&ui.frame(vec![], Modifiers::NONE), label)
}

fn playhead(ui: &Harness) -> f64 {
    ui.app.playback.beat
}

#[test]
fn f0988_a_plain_click_moves_the_playhead_only_where_nothing_is_edited() {
    let mut ui = panel(json!([
        {"target": 1, "points": [{"beat": 4.0, "value": -0.5}, {"beat": 8.0, "value": 0.5}]}
    ]));
    let pan = lane(&mut ui, "Keys automation · Pan");
    let stamp = ui.session().stamp();
    let click = |ui: &mut Harness, beat, share| {
        ui.time += 1.;
        ui.click(at(pan, beat, share), PointerButton::Primary);
        playhead(ui)
    };
    // Off the grid, as the arrangement keeps it here (ArrangementView.AutoEditor.cs:191-198).
    assert!((click(&mut ui, 5.13, 0.9) - 5.13).abs() < 0.02);
    // The line takes no plain click of its own.
    assert!((click(&mut ui, 6.0, 0.5) - 6.0).abs() < 0.02);
    // A point does.
    assert!((click(&mut ui, 8.0, 0.75) - 6.0).abs() < 0.02);
    ui.click(at(pan, 2., 0.9), PointerButton::Secondary);
    assert!((playhead(&ui) - 6.0).abs() < 0.02);
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );

    // A click in a selected range takes the selection away and moves the playhead.
    ui.drag(at(pan, 2., 0.9), at(pan, 10., 0.9), Modifiers::SHIFT);
    assert!((playhead(&ui) - 6.0).abs() < 0.02);
    assert!((click(&mut ui, 7.0, 0.9) - 7.0).abs() < 0.02);
    ui.drag(at(pan, 9., 0.5), at(pan, 9., 0.8), Modifiers::NONE);
    assert_eq!(ui.session().stamp(), stamp, "no range is left to move");

    // Playback keeps its own place.
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .observe_playback(true);
    let before = playhead(&ui);
    ui.app.playback.playing = true;
    ui.time += 1.;
    ui.click(at(pan, 3., 0.9), PointerButton::Primary);
    assert_eq!(playhead(&ui), before);
}

#[test]
fn f0988_the_master_lane_reaches_twice_unity_and_seeks_like_a_track() {
    let mut ui = panel(json!([]));
    let master = lane(&mut ui, "Master automation · Volume");
    ui.click(at(master, 3., 0.9), PointerButton::Primary);
    assert!((playhead(&ui) - 3.).abs() < 0.02);
    ui.double_click(at(master, 7., 0.75));
    let points = &ui.session().document().manifest()["masterVolumeAutomation"];
    let value = points[0]["value"].as_f64().unwrap();
    // ArrangementView.Automation.cs:56 gives every volume lane 0 to 2.
    assert!((value - 1.5).abs() < 0.02, "got {value}");
}

#[test]
fn f0988_rhythm_banks_land_on_and_name_their_levels() {
    let bank = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 12)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == "bank")
        .unwrap();
    let mut ui = panel(json!([
        {"target": 3, "deviceIndex": -1, "paramIndex": bank, "pluginParamId": "bank", "points": [{"beat": 1.0, "value": 0.0}]},
        {"target": 3, "deviceIndex": -1, "paramIndex": bank + 1, "pluginParamId": "bank_switch", "points": [{"beat": 1.0, "value": 0.0}]}
    ]));
    let row = lane(&mut ui, "Keys automation · bank");
    let names = |output: &FullOutput| {
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text)
                    if row.contains(text.visual_bounding_rect().center())
                        && text.pos.x > row.right() - 80. =>
                {
                    Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let output = ui.frame(vec![], Modifiers::NONE);
    let shown = names(&output);
    assert_eq!(
        shown
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", "C", "D"]
    );
    for (level, (_, area)) in shown.iter().enumerate() {
        let y = at(row, 0., level as f32 / 3.).y;
        assert!((area.center().y - y).abs() < 2., "level {level}");
    }
    ui.double_click(at(row, 5., 0.6));
    let points = &ui.session().document().manifest()["tracks"][0]["automation"][0]["points"];
    assert_eq!(points[1]["beat"], 5.);
    let value = points[1]["value"].as_f64().unwrap();
    assert!((value - 2. / 3.).abs() < 1e-6, "got {value}");
}

fn tempo() -> (Harness, Rect) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation": [{"target": 6, "points": [
        {"beat": 0.0, "value": 100.0}, {"beat": 4.0, "value": 140.0}, {"beat": 8.0, "value": 100.0}
    ]}]});
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.rows_of_72();
    let canvas = ui.canvas();
    (ui, canvas)
}

fn bpm(ui: &Harness, beat: f64) -> f64 {
    ui.session().playback_tempo().unwrap().bpm_at(beat)
}

#[test]
fn f0993_a_tempo_range_moves_as_one_step_and_stops_at_the_limits() {
    let (mut ui, canvas) = tempo();
    let select = |ui: &mut Harness| {
        let from = position(ui, canvas, 2., 90.);
        let to = position(ui, canvas, 6., 90.);
        ui.drag(from, to, Modifiers::SHIFT);
    };
    select(&mut ui);
    let before = ui.tempo_points().to_vec();
    let stamp = ui.session().stamp();
    // The point at beat 4 goes with the range, though the press is on it.
    let from = position(&ui, canvas, 4., 140.);
    let to = position(&ui, canvas, 4., 150.);
    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
    let shown = ui.frame(vec![], Modifiers::NONE);
    // 10 of the 280 BPM a tempo takes, not of the 80 the row shows.
    assert!(
        shown.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Text(text) if text.galley.text() == "+4 %")),
        "the shift is written beside the range"
    );
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert_eq!(ui.session().stamp(), stamp, "Escape puts the lane back");

    select(&mut ui);
    ui.drag(from, to, Modifiers::NONE);
    for (beat, expected) in [
        (0., 100.),
        (1.9, 119.),
        (2.01, 130.1),
        (4., 150.),
        (5.99, 130.1),
        (6.1, 119.),
        (8., 100.),
    ] {
        assert!(
            (bpm(&ui, beat) - expected).abs() < 0.5,
            "beat {beat}: {}",
            bpm(&ui, beat)
        );
    }
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.tempo_points(), before);
    assert!(!ui.session().can_undo());

    // The row shows 80 to 160, but the range stops as a whole at 20 and 300 BPM.
    select(&mut ui);
    let far = to + vec2(0., canvas.height() * 4.);
    ui.drag(from, far, Modifiers::NONE);
    assert!((bpm(&ui, 2.01) - 20.).abs() < 0.5, "{}", bpm(&ui, 2.01));
    assert!((bpm(&ui, 4.) - 40.).abs() < 0.5, "{}", bpm(&ui, 4.));
    assert!((bpm(&ui, 1.9) - 119.).abs() < 0.5);
}

#[test]
fn f0993_a_click_in_a_tempo_range_ends_the_selection_and_moves_the_playhead() {
    let (mut ui, canvas) = tempo();
    let [from, to] = [2., 6.].map(|beat| position(&ui, canvas, beat, 90.));
    ui.drag(from, to, Modifiers::SHIFT);
    let stamp = ui.session().stamp();
    let press = position(&ui, canvas, 4., 140.);
    ui.time += 1.;
    ui.click(press, PointerButton::Primary);
    assert!((playhead(&ui) - 4.).abs() < 0.02, "{}", playhead(&ui));
    assert_eq!(ui.session().stamp(), stamp);
    let arrangement = &ui.app.workspace.as_ref().unwrap().arrangement;
    assert_eq!(arrangement.tempo_lane.selection, None);
}
