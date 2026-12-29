// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project(sections: Value) -> (Harness, Rect) {
    let mut ui = Harness::new(48.);
    let doc = ProjectDocument::new();
    let mut data = doc.manifest().clone();
    data["sections"] = sections;
    data["tracks"] = json!([{"type":1, "midiClips":[
        {"startBeat":1,"lengthBeats":1,"name":"Hit","notes":[{"pitch":55,"start":0,"length":0.5}]},
        {"startBeat":4,"lengthBeats":2,"name":"Rest"}
    ], "automation":[{"target":0,"points":[{"beat":1,"value":0.35},{"beat":5,"value":0.65}]}]}]);
    ui.app.replace(doc.with_manifest(data).unwrap(), &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    let lane = bounds(control(&ui.frame(vec![]), "Arrangement sections").1);
    (ui, lane)
}

fn spans() -> Value {
    json!([{"start":6,"length":6,"name":"C"}, {"start":0,"length":4,"name":"A","extra":true},
        {"start":4,"length":2,"name":"B"}])
}

fn beat(lane: Rect, at: f32) -> Pos2 {
    pos2(lane.left() + 48. * at, lane.center().y)
}

fn span(lane: Rect, start: f32, end: f32) -> Rect {
    Rect::from_x_y_ranges(beat(lane, start).x..=beat(lane, end).x, lane.y_range())
}

#[test]
fn section_drag_paints_the_reordered_spans_ghost_and_insertion_then_moves_content() {
    let (mut ui, lane) = project(spans());
    let before = ui.workspace().session.document().manifest().clone();
    let origin = beat(lane, 2.);
    let end = beat(lane, 11.);
    clip_press(&mut ui, origin, Modifiers::NONE);
    let preview = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(paints_text(&preview, "B", span(lane, 0., 2.)));
    assert!(paints_text(&preview, "C", span(lane, 2., 8.)));
    assert!(paints_text(&preview, "A", span(lane, 9., 13.)));
    assert!(paints(
        &preview,
        |shape, _| matches!(shape, Shape::LineSegment { points, stroke }
        if (points[0].x - beat(lane, 8.).x).abs() < 0.05 && points[0].y == lane.top()
            && points[1].y == lane.bottom() && stroke.width >= 2.)
    ));
    assert_eq!(ui.workspace().session.document().manifest(), &before);
    ui.frame(vec![pointer(end, false)]);
    let after = ui.workspace().session.document().manifest().clone();
    assert_eq!(after["sections"][2]["name"], "A");
    assert_eq!(after["sections"][2]["start"], 8.);
    assert_eq!(after["sections"][2]["extra"], true);
    let track = &after["tracks"][0];
    assert!(
        track["midiClips"]
            .as_array()
            .unwrap()
            .iter()
            .any(|clip| clip["name"] == "Hit" && clip["startBeat"] == 9.)
    );
    assert!(
        track["automation"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["beat"] == 9. && p["value"] == 0.35)
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &after);
    let temp = tempfile::tempdir().unwrap();
    let saved = temp.path().join("sections.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(reopened.manifest()["sections"], after["sections"]);
}

#[test]
fn section_drag_cancel_no_op_and_lost_pointer_restore_the_original_lane() {
    for event in [
        Event::PointerGone,
        Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
        Event::WindowFocused(false),
        Event::PointerMoved(Pos2::ZERO),
    ] {
        let (mut ui, lane) = project(spans());
        let origin = beat(lane, 2.);
        let end = beat(lane, 11.);
        let stamp = ui.workspace().session.stamp();
        clip_press(&mut ui, origin, Modifiers::NONE);
        ui.frame(vec![Event::PointerMoved(end)]);
        let release = if matches!(event, Event::PointerMoved(_)) {
            origin
        } else {
            end
        };
        ui.frame(vec![event]);
        ui.frame(vec![pointer(release, false)]);
        let restored = ui.frame(vec![]);
        assert!(paints_text(&restored, "A", span(lane, 0., 4.)));
        assert_eq!(ui.workspace().session.stamp(), stamp);
    }
}

#[test]
fn section_drag_holds_the_last_valid_boundary_and_rejects_stale_releases() {
    let (mut ui, lane) = project(json!([
        {"start":0,"length":4,"name":"A"}, {"start":4,"length":6,"name":"B"},
        {"start":8,"length":4,"name":"C"}
    ]));
    let start = beat(lane, 2.);
    let invalid = beat(lane, 8.);
    clip_press(&mut ui, start, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(beat(lane, 11.))]);
    let preview = ui.frame(vec![Event::PointerMoved(invalid)]);
    assert!(paints_text(&preview, "B", span(lane, 0., 6.)));
    ui.frame(vec![pointer(invalid, false)]);
    let data = ui.workspace().session.document().manifest();
    assert_eq!(data["sections"][2]["name"], "A");
    assert_eq!(data["sections"][2]["start"], 8.);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.frame(vec![]);
    clip_press(&mut ui, start, Modifiers::NONE);
    let end = beat(lane, 11.);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.app.dispatch(
        Action::Commands(vec![Command::SetSections {
            sections: Vec::new(),
        }]),
        &ui.ctx,
    );
    let stamp = ui.workspace().session.stamp();
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert_eq!(
        ui.workspace().session.document().manifest()["sections"],
        json!([])
    );
}

#[test]
fn toggling_sections_reclaims_the_lane_and_keeps_markers_in_the_project() {
    let (mut ui, lane) = project(spans());
    let before = ui.workspace().session.stamp();
    let shown = ui.frame(vec![]);
    let y = bounds(control(&shown, "Hit").1).center().y;
    let toggle = bounds(control(&shown, "Sections").1).center();
    for visible in [false, true] {
        clip_press(&mut ui, toggle, Modifiers::NONE);
        ui.frame(vec![pointer(toggle, false)]);
        let output = ui.frame(vec![]);
        assert_eq!(paints_text(&output, "A", span(lane, 0., 4.)), visible);
        let clip_y = bounds(control(&output, "Hit").1).center().y;
        assert_eq!(clip_y, if visible { y } else { y - lane.height() });
        assert_eq!(ui.workspace().session.stamp(), before);
    }
}

#[test]
fn resizing_back_to_the_same_bar_keeps_the_marker_and_undo_history_intact() {
    let (mut ui, lane) = project(json!([{"start":4,"length":4,"name":"A","extra":42}]));
    let before = ui.workspace().session.document().manifest().clone();
    let stamp = ui.workspace().session.stamp();
    let end = beat(lane, 8.3);
    clip_press(&mut ui, beat(lane, 8.), Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn section_click_seeks_and_resize_only_edits_the_marker() {
    let (mut ui, lane) = project(json!([{"start":4,"length":4,"name":"A"}]));
    let point = beat(lane, 6.);
    clip_press(&mut ui, point, Modifiers::NONE);
    ui.frame(vec![pointer(point, false)]);
    assert_eq!(ui.app.playback.beat, 4.);
    assert!(!ui.workspace().session.can_undo());
    let before = ui.workspace().session.document().manifest().clone();
    let end = beat(lane, 11.8);
    clip_press(&mut ui, beat(lane, 8.), Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    let data = ui.workspace().session.document().manifest();
    assert_eq!(data["sections"][0]["length"], 8.);
    assert_eq!(data["tracks"], before["tracks"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn section_alt_drag_moves_only_the_marker_and_draft_snaps_to_bars() {
    let (mut ui, lane) = project(spans());
    let before = ui.workspace().session.document().manifest().clone();
    let end = beat(lane, 9.7);
    clip_press(&mut ui, beat(lane, 2.), Modifiers::ALT);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![pointer(end, false)]);
    let data = ui.workspace().session.document().manifest();
    assert_eq!(data["sections"][2]["start"], 8.);
    assert_eq!(data["sections"][2]["extra"], true);
    assert_eq!(data["tracks"], before["tracks"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let (mut ui, lane) = project(json!([]));
    let end = beat(lane, 9.);
    clip_press(&mut ui, beat(lane, 3.8), Modifiers::NONE);
    let preview = ui.frame(vec![Event::PointerMoved(end)]);
    assert!(paints(&preview, |shape, _| matches!(shape, Shape::Rect(r)
        if r.rect.left() == beat(lane,4.).x && r.rect.right() == beat(lane,8.).x && lane.contains(r.rect.center()))));
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(
        ui.workspace().session.document().manifest()["sections"],
        json!([{"start":4.,"length":4.,"name":""}])
    );
    assert!(paints_text(
        &ui.frame(vec![]),
        "Section 1",
        span(lane, 4., 8.)
    ));
}
