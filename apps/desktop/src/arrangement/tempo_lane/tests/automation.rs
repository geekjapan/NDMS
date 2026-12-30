// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn panel() -> Harness {
    let mut ui=Harness::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120.0},
        "tracks":[
            {"type":1,"name":"Keys","instrument":{"kind":0},
             "automation":[{"target":1,"points":[{"beat":4.0,"value":-0.5},{"beat":8.0,"value":0.5}]}],
             "midiClips":[{"startBeat":0,"lengthBeats":12,"notes":[{"start":0,"length":12,"pitch":60,"velocity":0.8}]}]},
            {"type":2,"name":"Echo","devices":[{"builtinKind":4}]}
        ]
    })).unwrap());
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    ui
}

fn points(ui: &Harness) -> &[Value] {
    crate::song::array(&ui.session().document().manifest()["tracks"][0]["automation"][0]["points"])
}

fn at(canvas: Rect, beat: f32, value: f32) -> Pos2 {
    pos2(
        canvas.left() + beat * 48.,
        canvas.center().y - value * (canvas.height() - 8.) / 2.,
    )
}

#[test]
fn f0988_automation_overlay_uses_first_active_parameter_and_bends_moves_and_deletes() {
    let mut ui = panel();
    ui.rows_of_72();
    let canvas = rect(&ui.frame(vec![], Modifiers::NONE), "Keys automation · Pan");
    let clips = ui.session().document().manifest()["tracks"][0]["midiClips"].clone();
    ui.drag(at(canvas, 6., 0.), at(canvas, 6., 0.25), Modifiers::ALT);
    assert!(points(&ui)[0]["curve"].as_f64().unwrap() > 0.);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(points(&ui)[0]["curve"].is_null());
    ui.double_click(at(canvas, 6., 0.));
    assert_eq!(points(&ui).len(), 3);
    assert_eq!(points(&ui)[1]["beat"], 6.);
    ui.drag(at(canvas, 6., 0.), at(canvas, 7., 0.25), Modifiers::NONE);
    assert_eq!(points(&ui)[1]["beat"], 7.);
    ui.double_click(at(canvas, 7., 0.25));
    assert_eq!(points(&ui).len(), 2);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui).len(), 3);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["midiClips"],
        clips
    );
}

#[test]
fn f0988_return_and_master_automation_are_independent_and_survive_save() {
    let mut ui = panel();
    let view = ui.frame(vec![], Modifiers::NONE);
    let top = rect(&view, "Keys automation · Pan");
    let echo = rect(&view, "Echo automation · Volume");
    assert!(
        echo.top() >= top.bottom(),
        "lane overlays must preserve row height"
    );
    ui.double_click(at(echo, 5., 0.25));
    ui.double_click(at(rect(&view, "Master automation · Volume"), 7., 0.5));
    let manifest = ui.session().document().manifest();
    assert_eq!(
        manifest["tracks"][1]["automation"][0]["points"][0]["beat"],
        5.
    );
    assert_eq!(manifest["masterVolumeAutomation"][0]["beat"], 7.);
    let master_gain = manifest["masterVolumeAutomation"][0]["value"]
        .as_f64()
        .unwrap();
    // The lane shows 0 to 2 (ArrangementView.Automation.cs:56).
    assert!((master_gain - 1.5).abs() < 0.01);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Audio.nota");
    ndms_storage::save_as(ui.session().document(), &root).unwrap();
    let after = ProjectDocument::open(&root).unwrap();
    assert_eq!(
        after.manifest()["masterVolumeAutomation"],
        manifest["masterVolumeAutomation"]
    );
    assert_eq!(
        after.manifest()["tracks"][1]["automation"],
        manifest["tracks"][1]["automation"]
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(
        crate::song::array(&ui.session().document().manifest()["masterVolumeAutomation"])
            .is_empty()
    );
    assert_eq!(
        ui.session().document().manifest()["tracks"][1]["automation"][0]["points"][0]["beat"],
        5.
    );
}

#[test]
fn maximizing_the_clip_editor_cancels_an_active_arrangement_range_preview() {
    let mut ui = panel();
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .selection
        .as_mut()
        .unwrap()
        .clip = Some(0);
    ui.app.dispatch(Action::OpenClipEditor, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(&ui.frame(vec![], Modifiers::NONE), "Keys automation · Pan");
    ui.drag(at(canvas, 3., 0.), at(canvas, 9., 0.), Modifiers::SHIFT);
    let stamp = ui.session().stamp();
    let from = at(canvas, 6., 0.);
    let to = at(canvas, 6., 0.22);
    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
    let preview = |ui: &Harness| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .automation_preview(stamp)
            .is_some()
    };
    assert!(preview(&ui));
    let modifiers = Modifiers::COMMAND | Modifiers::SHIFT;
    ui.frame(vec![key(egui::Key::F, modifiers)], modifiers);
    assert!(ui.app.clip_maximized);
    assert!(!preview(&ui));
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, Modifiers::NONE)],
        Modifiers::NONE,
    );
    ui.app.dispatch(Action::ToggleClipMaximized, &ui.ctx);
    assert!(!ui.app.clip_maximized);
    ui.frame(vec![], Modifiers::NONE);
    assert!(!preview(&ui));
    assert_eq!(ui.session().stamp(), stamp);
}

#[test]
fn f0993_arrangement_range_previews_before_release_and_escape_cancels() {
    let mut ui = panel();
    let canvas = rect(&ui.frame(vec![], Modifiers::NONE), "Keys automation · Pan");
    ui.drag(at(canvas, 3., 0.), at(canvas, 9., 0.), Modifiers::SHIFT);
    let initial = ui.session().stamp();
    let from = at(canvas, 6., 0.);
    let to = at(canvas, 6., 0.22);
    ui.frame(
        vec![
            Event::PointerMoved(from),
            pointer(from, PointerButton::Primary, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    ui.frame(vec![Event::PointerMoved(to)], Modifiers::NONE);
    let preview = ui
        .app
        .workspace
        .as_ref()
        .unwrap()
        .arrangement
        .automation_preview(initial)
        .unwrap();
    assert!(!preview.commands.is_empty());
    assert_eq!(ui.session().stamp(), initial);
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );
    ui.frame(
        vec![pointer(to, PointerButton::Primary, false, Modifiers::NONE)],
        Modifiers::NONE,
    );
    assert!(
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .automation_preview(initial)
            .is_none()
    );
    assert_eq!(ui.session().stamp(), initial);
    ui.drag(from, to, Modifiers::NONE);
    assert_ne!(ui.session().stamp(), initial);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui).len(), 2);
    assert_eq!(points(&ui)[0]["value"], -0.5);
}

#[test]
fn f1006_lane_keys_persist_effective_visibility_and_toolbar_clears_exceptions() {
    let mut ui = panel();
    let frame = ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(&frame, "Keys automation · Pan");
    let key = rect(&frame, "Keys automation lane");
    assert!(key.right() < canvas.left());
    ui.click(key.center(), PointerButton::Primary);
    let w = ui.app.workspace.as_mut().unwrap();
    let expected = vec![-1, 1];
    assert_eq!(w.arrangement.saved_lanes(&w.song), Some(expected.clone()));
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().canonicalize().unwrap().join("Saved.nota");
    ndms_storage::save_as(w.session.document(), &bundle).unwrap();
    w.arrangement.save_layout(&bundle, &w.song).unwrap();
    let reopened = Workspace::new(ProjectDocument::open(&bundle).unwrap(), &ui.ctx, false);
    assert_ne!(w.song.tracks[0].id, reopened.song.tracks[0].id);
    assert_eq!(
        reopened.arrangement.saved_lanes(&reopened.song),
        Some(expected)
    );
    let mut restored = reopened.arrangement;
    restored.set_automation_mode(true);
    assert_eq!(restored.saved_lanes(&w.song), Some(vec![-1, 0, 1]));
    restored.set_automation_mode(false);
    assert_eq!(restored.saved_lanes(&w.song), Some(vec![]));
    let legacy = tempfile::tempdir().unwrap();
    std::fs::write(
        legacy.path().join("track-view.json"),
        r#"{"automationShown":[0,-1,99]}"#,
    )
    .unwrap();
    restored.load_layout(&legacy.path().canonicalize().unwrap(), &w.song);
    assert_eq!(restored.saved_lanes(&w.song), Some(vec![-1, 0]));
}

fn open_picker(ui: &mut Harness, lane: &str) {
    use egui::accesskit::Role;

    let frame = ui.frame(vec![], Modifiers::NONE);
    let canvas = rect(&frame, lane);
    let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
    let picker = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            let b = node.bounds()?;
            let middle = (b.y0 + b.y1) as f32 * 0.5;
            (node.role() == Role::ComboBox
                && node.value() == lane.rsplit(" · ").next()
                && canvas.y_range().contains(middle))
            .then_some(b)
        })
        .expect("visible lane parameter picker");
    // It is on the lane itself, at the top left (ArrangementView.AutoEditor.cs:96).
    let corner = pos2(picker.x0 as f32, picker.y0 as f32);
    assert_eq!(corner, canvas.min + vec2(4., 3.));
    ui.click(
        pos2(
            (picker.x0 + picker.x1) as f32 * 0.5,
            (picker.y0 + picker.y1) as f32 * 0.5,
        ),
        PointerButton::Primary,
    );
}

fn select_parameter(ui: &mut Harness, lane: &str, path: &[&str]) {
    use egui::accesskit::Role;

    open_picker(ui, lane);
    for label in path {
        let out = ui.frame(vec![], Modifiers::NONE);
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let item = tree
            .nodes
            .iter()
            .find_map(|(_, n)| {
                (n.role() == Role::Button
                    && n.label()
                        .is_some_and(|name| name.trim_end_matches(" ⏵") == *label))
                .then(|| n.bounds())
                .flatten()
            })
            .unwrap_or_else(|| panic!("missing menu item {label}"));
        ui.click(
            pos2(
                (item.x0 + item.x1) as f32 * 0.5,
                (item.y0 + item.y1) as f32 * 0.5,
            ),
            PointerButton::Primary,
        );
    }
}

#[test]
fn f0988_track_picker_keeps_early_beats_editable_and_quantizes_sustain() {
    let mut ui = panel();
    select_parameter(
        &mut ui,
        "Keys automation · Pan",
        &["MIDI controllers", "Sustain · CC 64"],
    );
    let lane = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Keys automation · Sustain · CC 64",
    );
    // Below the lane's target label, which takes a press itself (ArrangementView.AutoEditor.cs:96).
    ui.double_click(at(lane, 0.25, 0.3));
    ui.double_click(at(lane, 0.5, -0.2));
    let track = &ui.session().document().manifest()["tracks"][0];
    let cc = &track["automation"][1];
    assert_eq!(cc["target"], 7);
    assert_eq!(cc["paramIndex"], 64);
    assert_eq!(cc["points"][0]["beat"], 0.25);
    assert_eq!(cc["points"][0]["value"], 1.);
    assert_eq!(cc["points"][1]["value"], 0.);
    assert_eq!(points(&ui).len(), 2);
}

#[test]
fn f0988_master_pan_and_return_gain_use_distinct_targets_without_a_clip() {
    let mut ui = panel();
    select_parameter(&mut ui, "Master automation · Volume", &["Pan"]);
    let lane = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Master automation · Pan",
    );
    ui.double_click(at(lane, 0.5, 0.5));
    select_parameter(&mut ui, "Echo automation · Volume", &["Audio FX 1", "Gain"]);
    let gain = rect(&ui.frame(vec![], Modifiers::NONE), "Echo automation · Gain");
    ui.double_click(at(gain, 0.25, -0.5));
    let manifest = ui.session().document().manifest();
    let pan = &manifest["master"]["automation"][0];
    assert_eq!(pan["target"], 1);
    assert_eq!(pan["points"][0]["value"], 0.5);
    let curve = &manifest["tracks"][1]["automation"][0];
    assert_eq!(curve["target"], 2);
    assert_eq!(curve["deviceIndex"], 0);
    assert_eq!(curve["paramIndex"], 0);
    assert_eq!(curve["points"][0]["value"], -12.);
    assert!(crate::song::array(&manifest["masterVolumeAutomation"]).is_empty());
}

#[test]
fn f1006_track_lane_toggle_preserves_implicit_master_tempo_on_reopen() {
    for use_menu in [false, true] {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["master"] = json!({"automation":[{"target":6,"points":[{"beat":0,"value":120}]}]});
        manifest["tracks"] = json!([{
            "type":1,"name":"Keys","instrument":{"kind":0},
            "automation":[{"target":1,"points":[{"beat":0,"value":0}]}]
        }]);
        let mut ui = Harness::new(document.with_manifest(manifest).unwrap());
        let initial = ui.frame(vec![], Modifiers::NONE);
        rect(&initial, "Master tempo automation lane");
        if use_menu {
            let header = rect(&initial, "Keys");
            ui.click(
                header.center_top() + vec2(0., 14.),
                PointerButton::Secondary,
            );
            let menu = ui.frame(vec![], Modifiers::NONE);
            ui.click(
                rect(&menu, "Automation lane").center(),
                PointerButton::Primary,
            );
        } else {
            ui.click(
                rect(&initial, "Keys automation lane").center(),
                PointerButton::Primary,
            );
        }
        let toggled = ui.frame(vec![], Modifiers::NONE);
        rect(&toggled, "Keys automation · Pan");
        rect(&toggled, "Master tempo automation lane");

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().canonicalize().unwrap().join("Tempo.nota");
        let workspace = ui.app.workspace.as_mut().unwrap();
        ndms_storage::save_as(workspace.session.document(), &bundle).unwrap();
        workspace
            .arrangement
            .save_layout(&bundle, &workspace.song)
            .unwrap();
        let mut reopened = Harness::new(ProjectDocument::open(&bundle).unwrap());
        let reopened_frame = reopened.frame(vec![], Modifiers::NONE);
        rect(&reopened_frame, "Keys automation · Pan");
        rect(&reopened_frame, "Master tempo automation lane");
    }
}

#[test]
fn f1018_picker_pins_only_the_automated_device_parameter_for_each_channel() {
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm":120.0},
        "tracks": [
            {"type":2,"name":"Echo","devices":[{"builtinKind":4},{"builtinKind":4}],
             "automation":[{"target":2,"deviceIndex":1,"paramIndex":0,
                            "points":[{"beat":2.0,"value":6.0}]}]},
            {"type":2,"name":"Room","devices":[{"builtinKind":4},{"builtinKind":4}],
             "automation":[{"target":2,"deviceIndex":1,"paramIndex":0,"points":[]}]}
        ],
        "master": {"devices":[{"builtinKind":4},{"builtinKind":4}],
                   "automation":[{"target":2,"deviceIndex":0,"paramIndex":0,
                                  "points":[{"beat":2.0,"value":-6.0}]}]},
        "masterVolumeAutomation":[{"beat":0.0,"value":1.0}]
    });
    let mut ui = Harness::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    // Both Returns fit above Master, which stays at the bottom (ArrangementView.cs:223).
    ui.app.show_mixer = false;
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);

    open_picker(&mut ui, "Echo automation · Gain");
    let frame = ui.frame(vec![], Modifiers::NONE);
    let pin = rect(&frame, "Audio FX 2 · Gain, automated");
    // The choice in the open list, not a closed picker that shows the same name.
    let volume = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.label() == Some("Volume")
        })
        .and_then(|(_, node)| node.bounds())
        .expect("Volume in the open list");
    assert!(f64::from(pin.bottom()) <= volume.y0);
    ui.click(pin.center(), PointerButton::Primary);

    open_picker(&mut ui, "Room automation · Volume");
    let frame = ui.frame(vec![], Modifiers::NONE);
    assert!(
        !frame
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Audio FX 2 · Gain, automated"))
    );
    ui.frame(
        vec![key(egui::Key::Escape, Modifiers::NONE)],
        Modifiers::NONE,
    );

    open_picker(&mut ui, "Master automation · Volume");
    let frame = ui.frame(vec![], Modifiers::NONE);
    let pin = rect(&frame, "Audio FX 1 · Gain, automated");
    let mut volume: Vec<_> = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Volume, automated"))
        .filter_map(|(_, node)| node.bounds())
        .collect();
    assert_eq!(volume.len(), 2);
    // AccessKit updates are unordered. Compare the displayed rows.
    volume.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    assert!(volume[0].y1 <= f64::from(pin.top()));
    assert!(f64::from(pin.bottom()) <= volume[1].y0);
    assert!(pin.bottom() <= rect(&frame, "Pan").top());
    ui.click(pin.center(), PointerButton::Primary);
    let lane = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Master automation · Gain",
    );
    ui.double_click(at(lane, 3., 0.5));
    let master = &ui.session().document().manifest()["master"]["automation"];
    assert_eq!(master[0]["deviceIndex"], 0);
    assert_eq!(master[0]["paramIndex"], 0);
    assert_eq!(master[0]["points"][1]["beat"], 3.0);
    assert_eq!(master.as_array().unwrap().len(), 1);
}

#[test]
fn f1020_arrangement_duplicate_chains_and_paste_preserves_the_seam_and_undo() {
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120.0},
        "tracks":[{"type":2,"name":"Echo","automation":[{"target":1,"points":[
            {"beat":1.0,"value":-0.5,"curve":0.4},
            {"beat":2.0,"value":0.1,"curve":-0.25},
            {"beat":3.0,"value":0.4,"curve":0.2},
            {"beat":4.5,"value":0.2,"curve":0.0},
            {"beat":5.0,"value":0.6,"curve":0.0},
            {"beat":12.0,"value":0.9,"curve":0.0}
        ]}]}]
    });
    let mut ui = Harness::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![], Modifiers::NONE);
    let lane = rect(&ui.frame(vec![], Modifiers::NONE), "Echo automation · Pan");
    let original = points(&ui).to_vec();
    ui.drag(at(lane, 1., -0.75), at(lane, 3., -0.75), Modifiers::SHIFT);
    ui.frame(vec![Event::Copy], Modifiers::NONE);

    let mac = Modifiers {
        mac_cmd: true,
        ..Modifiers::COMMAND
    };
    ui.frame(vec![key(egui::Key::D, mac)], mac);
    let duplicated = points(&ui).to_vec();
    assert_eq!(
        duplicated,
        vec![
            original[0].clone(),
            original[1].clone(),
            original[2].clone(),
            json!({"beat":4.0,"value":0.1,"curve":-0.25}),
            json!({"beat":5.0,"value":0.4,"curve":0.2}),
            original[5].clone()
        ]
    );

    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::COMMAND
    };
    ui.frame(vec![key(egui::Key::D, ctrl)], ctrl);
    assert_eq!(
        points(&ui)[5],
        json!({"beat":6.0,"value":0.1,"curve":-0.25})
    );
    assert_eq!(points(&ui)[6], json!({"beat":7.0,"value":0.4,"curve":0.2}));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui), duplicated);

    let ruler = rect(&ui.frame(vec![], Modifiers::NONE), "Seek using time ruler");
    ui.click(
        pos2(ruler.left() + 5.0 * 48.0, ruler.center().y),
        PointerButton::Primary,
    );
    ui.frame(vec![Event::Paste(String::new())], Modifiers::NONE);
    assert_eq!(points(&ui)[4], duplicated[4]);
    assert_eq!(
        points(&ui)[5],
        json!({"beat":6.0,"value":0.1,"curve":-0.25})
    );
    assert_eq!(points(&ui)[6], json!({"beat":7.0,"value":0.4,"curve":0.2}));
    assert_eq!(points(&ui)[7], original[5]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui), duplicated);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui), original);
}

#[test]
fn f1020_tempo_duplicate_keeps_a_step_and_its_boundary_curve() {
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120.0},
        "tracks":[],
        "master":{"automation":[{"target":6,"points":[
            {"beat":1.0,"value":120.0,"curve":0.0},
            {"beat":2.0,"value":120.0,"curve":0.0},
            {"beat":2.0,"value":150.0,"curve":-0.3},
            {"beat":3.0,"value":170.0,"curve":0.4}
        ]}]}
    });
    let mut ui = Harness::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    ui.frame(vec![], Modifiers::NONE);
    let canvas = ui.canvas();
    let original = ui.tempo_points().to_vec();
    ui.drag(
        position(&ui, canvas, 1., 100.),
        position(&ui, canvas, 3., 100.),
        Modifiers::SHIFT,
    );
    ui.frame(
        vec![key(egui::Key::D, Modifiers::COMMAND)],
        Modifiers::COMMAND,
    );
    assert_eq!(&ui.tempo_points()[..4], original);
    assert_eq!(
        ui.tempo_points()[4..],
        [
            json!({"beat":4.0,"value":120.0,"curve":0.0}),
            json!({"beat":4.0,"value":150.0,"curve":-0.3}),
            json!({"beat":5.0,"value":170.0,"curve":0.4})
        ]
    );
    let map = ui.session().playback_tempo().unwrap();
    assert!((map.bpm_before(4.0) - 120.0).abs() < 0.1);
    assert!((map.bpm_at(4.0) - 150.0).abs() < 0.1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.tempo_points(), original);
}

#[test]
fn breakpoint_wins_over_segment_and_drag_stays_between_neighbours() {
    let mut ui = panel();
    let canvas = rect(&ui.frame(vec![], Modifiers::NONE), "Keys automation · Pan");
    let left = at(canvas, 4., -0.5);
    let free = at(canvas, 5.125, 0.5);
    ui.drag(left, free, Modifiers::ALT);
    assert_eq!(points(&ui)[0]["beat"], 5.125);
    assert!(points(&ui)[0]["curve"].as_f64().unwrap_or_default().abs() < 1e-9);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.frame(
        vec![
            Event::PointerMoved(left),
            pointer(left, PointerButton::Primary, true, Modifiers::NONE),
        ],
        Modifiers::NONE,
    );
    ui.frame(vec![Event::PointerMoved(free)], Modifiers::SHIFT);
    ui.frame(
        vec![pointer(
            free,
            PointerButton::Primary,
            false,
            Modifiers::SHIFT,
        )],
        Modifiers::SHIFT,
    );
    assert_eq!(points(&ui)[0]["beat"], 5.);
    assert!((points(&ui)[0]["value"].as_f64().unwrap() + 0.25).abs() < 1e-6);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let original = points(&ui).to_vec();
    ui.drag(left, at(canvas, 9., -0.25), Modifiers::NONE);
    // Nota clamps to the neighbour inclusively. Both endpoints keep their order.
    let boundary = points(&ui).to_vec();
    assert_eq!(boundary.len(), 2);
    assert_eq!(boundary[0]["beat"], 8.);
    assert!((boundary[0]["value"].as_f64().unwrap() + 0.25).abs() < 1e-6);
    assert_eq!(boundary[1], original[1]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui), original);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(points(&ui), boundary);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.click(left, PointerButton::Secondary);
    assert_eq!(points(&ui).len(), 1);
    assert_eq!(points(&ui)[0]["beat"], 8.);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(points(&ui).len(), 2);
}

mod rack;
