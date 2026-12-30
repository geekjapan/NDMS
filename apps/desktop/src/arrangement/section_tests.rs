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

fn press_key(ui: &mut Harness, key: egui::Key) {
    ui.frame(
        [true, false]
            .into_iter()
            .map(|pressed| Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .collect(),
    );
}

fn rename(ui: &mut Harness, at: Pos2) -> FullOutput {
    for _ in 0..2 {
        clip_press(ui, at, Modifiers::NONE);
        ui.frame(vec![pointer(at, false)]);
    }
    ui.frame(vec![])
}

#[test]
fn section_double_click_renames_the_clicked_section_and_enter_restores_automatic_names() {
    for (name, text, stored) in [
        ("A", "  New  ", "New"),
        ("B", "   ", ""),
        ("", " Test ", "Test"),
    ] {
        let (mut ui, lane) = project(json!([{"start":0,"length":4,"name":"Prior"},
            {"start":4,"length":4,"name":name,"extra":42}]));
        let before = ui.workspace().session.document().manifest().clone();
        let popup = rename(&mut ui, beat(lane, 6.));
        control(&popup, "Reset to default");
        ui.frame(vec![Event::Text(text.into())]);
        press_key(&mut ui, egui::Key::Enter);
        let after = ui.workspace().session.document().manifest().clone();
        assert_eq!(after["sections"][1]["name"], stored);
        assert_eq!(after["sections"][1]["extra"], 42);
        assert_eq!(after["tracks"], before["tracks"]);
        assert!(paints_text(
            &ui.frame(vec![]),
            if stored.is_empty() {
                "Section 2"
            } else {
                stored
            },
            span(lane, 4., 8.)
        ));
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.workspace().session.document().manifest(), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(ui.workspace().session.document().manifest(), &after);
    }
}

#[test]
fn escape_outside_click_unchanged_enter_and_stale_rename_leave_no_edit() {
    for cancel in 0..4 {
        let (mut ui, lane) = project(spans());
        let popup = rename(&mut ui, beat(lane, 2.));
        control(&popup, "Reset to default");
        if cancel != 2 {
            ui.frame(vec![Event::Text("Uncommitted".into())]);
        }
        if cancel == 3 {
            ui.app.dispatch(
                Action::Commands(vec![Command::SetSections {
                    sections: Vec::new(),
                }]),
                &ui.ctx,
            );
        }
        let stamp = ui.workspace().session.stamp();
        match cancel {
            0 => press_key(&mut ui, egui::Key::Escape),
            1 => {
                let at = beat(lane, 8.);
                clip_press(&mut ui, at, Modifiers::NONE);
                ui.frame(vec![pointer(at, false)]);
            }
            _ => press_key(&mut ui, egui::Key::Enter),
        }
        assert_eq!(ui.workspace().session.stamp(), stamp);
        let output = ui.frame(vec![]);
        assert!(
            !output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Reset to default"))
        );
    }
}

fn menu(ui: &mut Harness, at: Pos2) -> FullOutput {
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    ui.frame(vec![])
}

fn choose(ui: &mut Harness, at: Pos2, label: &str) {
    let output = menu(ui, at);
    click_control(ui, &output, label);
    ui.frame(vec![]);
}

#[test]
fn section_menu_moves_duplicates_and_deletes_with_one_undo_per_edit() {
    for (action, at, names, hit, rest) in [
        ("Move earlier", 5., "BAC", vec![3.], vec![0.]),
        ("Move later", 2., "BAC", vec![3.], vec![0.]),
        ("Duplicate", 2., "AABC", vec![1.], vec![8.]),
        ("Duplicate with content", 2., "AABC", vec![1., 5.], vec![8.]),
        ("Delete", 2., "BC", vec![1.], vec![4.]),
        ("Delete with content", 2., "BC", vec![], vec![0.]),
    ] {
        let (mut ui, lane) = project(spans());
        let before = ui.workspace().session.document().manifest().clone();
        choose(&mut ui, beat(lane, at), action);
        let after = ui.workspace().session.document().manifest().clone();
        let actual: String = after["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(actual, names, "{action}");
        let starts = |name: &str| {
            after["tracks"][0]["midiClips"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["name"] == name)
                .map(|c| c["startBeat"].as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(starts("Hit"), hit, "{action}");
        assert_eq!(starts("Rest"), rest, "{action}");
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(
            ui.workspace().session.document().manifest(),
            &before,
            "{action}"
        );
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(
            ui.workspace().session.document().manifest(),
            &after,
            "{action}"
        );
    }
}

#[test]
fn section_menu_adds_eight_bars_renames_resets_and_clears_only_markers() {
    let (mut ui, lane) = project(json!([]));
    let at = beat(lane, 5.);
    choose(&mut ui, at, "Add section here");
    let auto = ui.workspace().session.document().manifest().clone();
    assert_eq!(
        auto["sections"],
        json!([{"name":"","start":4.,"length":32.}])
    );
    choose(&mut ui, at, "Rename");
    ui.frame(vec![Event::Text("Own".into())]);
    press_key(&mut ui, egui::Key::Enter);
    let custom = ui.workspace().session.document().manifest().clone();
    assert_eq!(custom["sections"][0]["name"], "Own");
    choose(&mut ui, at, "Reset to default name");
    assert_eq!(ui.workspace().session.document().manifest(), &auto);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &custom);
    ui.frame(vec![]);
    choose(&mut ui, beat(lane, 1.), "Delete all sections");
    assert_eq!(
        ui.workspace().session.document().manifest()["sections"],
        json!([])
    );
    assert_eq!(
        ui.workspace().session.document().manifest()["tracks"],
        auto["tracks"]
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &custom);
}

#[test]
fn overlapping_section_only_duplicates_the_marker_and_disables_content_edits() {
    let (mut ui, lane) =
        project(json!([{"start":0,"length":4,"name":"A"},{"start":3,"length":5,"name":"B"}]));
    let before = ui.workspace().session.document().manifest().clone();
    let output = menu(&mut ui, beat(lane, 1.));
    for label in [
        "Move later",
        "Duplicate with content",
        "Delete with content",
    ] {
        assert!(control(&output, label).1.is_disabled());
    }
    click_control(&mut ui, &output, "Duplicate");
    let after = ui.workspace().session.document().manifest();
    assert_eq!(
        after["sections"][2],
        json!({"start":4.,"length":4.,"name":"A"})
    );
    assert_eq!(after["sections"][1]["start"].as_f64(), Some(3.));
    assert_eq!(after["tracks"], before["tracks"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn section_loop_snaps_to_the_marker_and_selection_delete_edits_every_track() {
    let (mut ui, lane) = project(spans());
    let at = beat(lane, 5.);
    choose(&mut ui, at, "Loop section");
    let data = ui.workspace().session.document().manifest();
    assert_eq!(data["transport"]["loopStart"], 4.);
    assert_eq!(data["transport"]["loopEnd"], 6.);
    assert_eq!(data["transport"]["loopOn"], true);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let doc = ui.workspace().session.document().clone();
    let mut before = doc.manifest().clone();
    before["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":1,"midiClips":[{"startBeat":4,"lengthBeats":2,"name":"Also"}]}));
    ui.app.replace(doc.with_manifest(before).unwrap(), &ui.ctx);
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 48.;
    ui.frame(vec![]);
    let before = ui.workspace().session.document().manifest().clone();
    choose(&mut ui, at, "Select section");
    assert!(!ui.workspace().session.can_undo());
    press_key(&mut ui, egui::Key::Delete);
    let data = ui.workspace().session.document().manifest();
    assert_eq!(data["tracks"][0]["midiClips"].as_array().unwrap().len(), 1);
    assert_eq!(data["tracks"][0]["midiClips"][0]["name"], "Hit");
    assert_eq!(data["tracks"][1]["midiClips"], json!([]));
    assert_eq!(data["sections"], before["sections"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn duplicating_a_selected_section_repeats_the_range_without_moving_markers_or_automation() {
    let (mut ui, lane) = project(spans());
    let before = ui.workspace().session.document().manifest().clone();
    choose(&mut ui, beat(lane, 2.), "Select section");
    for n in 1..=2 {
        let event = |pressed| Event::Key {
            key: egui::Key::D,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        ui.frame_with_modifiers(vec![event(true), event(false)], Modifiers::COMMAND);
        let data = ui.workspace().session.document().manifest();
        assert_eq!(data["sections"], before["sections"]);
        assert_eq!(
            data["tracks"][0]["automation"],
            before["tracks"][0]["automation"]
        );
        let clips = data["tracks"][0]["midiClips"].as_array().unwrap();
        assert_eq!(clips.len(), n + 1);
        assert!(clips.iter().all(|c| c["name"] == "Hit"));
        assert_eq!(clips[n]["startBeat"], (n * 4 + 1) as f64);
    }
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn envelope_lock_survives_save_and_undo_and_keeps_volume_fixed_during_a_clip_drag() {
    let (mut ui, _) = project(spans());
    let output = ui.frame(vec![]);
    click_control(&mut ui, &output, "Lock");
    assert!(ui.workspace().session.automation_locked());
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("locked.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &path).unwrap();
    assert!(ProjectSession::new(ProjectDocument::open(&path).unwrap()).automation_locked());
    let data = ui.workspace().session.document().manifest().clone();
    let at = bounds(control(&ui.frame(vec![]), "Hit").1).center();
    let to = at + vec2(48. * 6., 0.);
    clip_press(&mut ui, at, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(to)]);
    ui.frame(vec![pointer(to, false)]);
    let after = &ui.workspace().session.document().manifest()["tracks"][0];
    assert_eq!(after["midiClips"][0]["startBeat"], 7.);
    assert_eq!(after["automation"], data["tracks"][0]["automation"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &data);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(!ui.workspace().session.automation_locked());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert!(ui.workspace().session.automation_locked());
}

#[test]
fn overlap_explains_marker_only_drag_but_intentional_alt_drag_does_not_warn() {
    for alt in [false, true] {
        let (mut ui, lane) =
            project(json!([{"start":0,"length":4,"name":"A"},{"start":3,"length":5,"name":"B"}]));
        let before = ui.workspace().session.document().manifest().clone();
        clip_press(
            &mut ui,
            beat(lane, 1.),
            if alt { Modifiers::ALT } else { Modifiers::NONE },
        );
        let to = beat(lane, 9.);
        ui.frame(vec![Event::PointerMoved(to)]);
        assert_eq!(
            ui.app
                .notice
                .as_ref()
                .is_some_and(|n| n.message.contains("A overlaps")),
            !alt
        );
        ui.frame(vec![pointer(to, false)]);
        let after = ui.workspace().session.document().manifest();
        assert_eq!(after["sections"][1]["start"], 8.);
        assert_eq!(after["tracks"], before["tracks"]);
    }
}

#[test]
fn section_visibility_is_an_app_preference_and_does_not_dirty_the_project() {
    use crate::settings::Preferences;
    let mut profile = Profile::default();
    eframe::Storage::set_string(&mut profile, "preferences", "(classic:false)".into());
    assert!(Preferences::load(Some(&profile)).arrangement_show_sections);
    let (mut ui, lane) = project(spans());
    let output = ui.frame(vec![]);
    click_control(&mut ui, &output, "Sections");
    eframe::App::save(&mut ui.app, &mut profile);
    let (mut reopened, _) = project(spans());
    reopened.app.settings.current = Preferences::load(Some(&profile));
    assert!(!reopened.app.settings.current.arrangement_show_sections);
    let hidden = reopened.frame(vec![]);
    assert!(!paints_text(&hidden, "A", span(lane, 0., 4.)));
    assert!(!ui.workspace().session.is_dirty());
    assert!(!reopened.workspace().session.can_undo());
}

fn palette_command(ui: &mut Harness, name: &str) {
    ui.app.dispatch(Action::TogglePalette, &ui.ctx);
    ui.frame(vec![]);
    ui.frame(vec![Event::Text(format!(">{name}"))]);
    press_key(ui, egui::Key::Enter);
    assert!(ui.app.palette.is_none(), "{name}");
}

#[test]
fn section_palette_edits_follow_the_playhead_and_report_unavailable_moves() {
    for (command, names) in [
        ("Move section earlier", "BAC"),
        ("Move section later", "ACB"),
        ("Duplicate section with content", "ABBC"),
        ("Delete section with content", "AC"),
        ("Reset section name", "AC"),
    ] {
        let (mut ui, _) = project(spans());
        let before = ui.workspace().session.document().manifest().clone();
        ui.app.dispatch(Action::Seek(4.), &ui.ctx);
        palette_command(&mut ui, command);
        let after = ui.workspace().session.document().manifest().clone();
        let actual: String = after["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect();
        assert_eq!(actual, names, "{command}");
        if command == "Reset section name" {
            assert_eq!(after["sections"][1]["name"], "");
            assert_eq!(after["tracks"], before["tracks"]);
        }
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.workspace().session.document().manifest(), &before);
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(ui.workspace().session.document().manifest(), &after);
    }
    let (mut ui, _) = project(spans());
    palette_command(&mut ui, "Move section earlier");
    assert!(ui.app.notice.as_ref().unwrap().message.contains("first"));
    ui.app.dispatch(Action::Seek(12.), &ui.ctx);
    palette_command(&mut ui, "Delete section with content");
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("No section")
    );
    assert!(!ui.workspace().session.can_undo());
    palette_command(&mut ui, "Toggle sections");
    assert!(!ui.app.settings.current.arrangement_show_sections);
    palette_command(&mut ui, "Lock envelopes");
    assert!(ui.workspace().session.automation_locked());
}

#[test]
fn view_and_edit_menus_share_the_section_preference_and_project_envelope_lock() {
    let (mut ui, _) = project(spans());
    ui.app.settings.current.show_menu_bar = true;
    for (menu, label) in [("View", "Sections"), ("Edit", "Lock envelopes")] {
        let output = ui.frame(vec![]);
        click_control(&mut ui, &output, menu);
        let popup = ui.frame(vec![]);
        let (_, checkbox) = popup
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label) && node.role() == egui::accesskit::Role::CheckBox
            })
            .unwrap_or_else(|| panic!("missing {label} in {menu}"));
        let point = bounds(checkbox).center();
        ui.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
        ui.frame(vec![pointer(point, false)]);
        let notice = &ui.app.notice.as_ref().unwrap().message;
        if menu == "View" {
            assert!(notice.contains("lane hidden"));
        } else {
            assert!(notice.contains("Envelopes locked"));
        }
    }
    assert!(ui.workspace().session.automation_locked());
    assert!(!ui.app.settings.current.arrangement_show_sections);
    assert!(!ui.workspace().arrangement.sections_visible());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(!ui.workspace().session.automation_locked());
    assert!(!ui.workspace().session.can_undo());
    assert!(!ui.app.settings.current.arrangement_show_sections);
}

#[test]
fn overlapping_playhead_targets_the_last_covering_marker_but_never_moves_shared_content() {
    let (mut ui, _) = project(json!([
        {"start":0,"length":8,"name":"outer"},
        {"start":2,"length":4,"name":"inner"}
    ]));
    ui.app.dispatch(Action::Seek(2.), &ui.ctx);
    palette_command(&mut ui, "Duplicate section with content");
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("inner overlaps")
    );
    assert!(!ui.workspace().session.can_undo());
    let before = ui.workspace().session.document().manifest().clone();
    palette_command(&mut ui, "Reset section name");
    let after = ui.workspace().session.document().manifest();
    assert_eq!(after["sections"][0], before["sections"][0]);
    assert_eq!(after["sections"][1]["name"], "");
    assert_eq!(after["tracks"], before["tracks"]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.workspace().session.document().manifest(), &before);
}

#[test]
fn f1933_section_menu_opens_with_the_section_and_ends_with_red_deletes() {
    let (mut ui, lane) = project(spans());
    let output = menu(&mut ui, beat(lane, 2.));
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let header = Some("A · 1 bar");
    assert!(tree.nodes.iter().any(|(_, node)| node.value() == header));
    let row = |label: &str| {
        output
            .shapes
            .iter()
            .rev()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => Some(text),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu text {label}"))
    };
    let order = [
        "Rename",
        "Reset to default name",
        "Loop section",
        "Select section",
        "Move earlier",
        "Move later",
        "Duplicate",
        "Duplicate with content",
        "Delete",
        "Delete with content",
    ];
    for pair in order.windows(2) {
        assert!(row(pair[0]).pos.y < row(pair[1]).pos.y, "{pair:?}");
    }
    let red = crate::theme::color(crate::theme::DANGER);
    for label in order {
        let text = row(label);
        let ink = text
            .override_text_color
            .unwrap_or(text.galley.job.sections[0].format.color);
        assert_eq!(ink == red, label.starts_with("Delete"), "{label}");
    }
}
