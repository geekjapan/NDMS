// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const WIDTH: &str = "Arrangement header width";
const RULER_CONTROL: &str = "Seek using time ruler";

fn widget(frame: &FullOutput, name: &str) -> Rect {
    bounds(control(frame, name).1)
}

fn lane(frame: &FullOutput, name: &str) -> Rect {
    widget(frame, &format!("{name} arrangement lane"))
}

fn grip(frame: &FullOutput, name: &str) -> Pos2 {
    widget(frame, &format!("Arrangement row height for {name}")).center()
}

/// Tests about something else keep rows of 72 px, whatever the defaults are.
fn rows_of_72(ui: &mut Harness) {
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.0);
}

fn bare() -> Harness {
    let mut ui = Harness::new(48.0);
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    ui
}

#[test]
fn lane_seams_resize_tracks_and_returns_without_stealing_a_clip_drag() {
    let mut ui = bare();
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][1] = json!({"type":2,"name":"Room","returnIndex":0});
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    rows_of_72(&mut ui);
    let initial = ui.frame(vec![]);
    let start = lane(&initial, "Lead").center_bottom() + vec2(0., 2.);
    let hovered = ui.frame(vec![Event::PointerMoved(start)]);
    assert_eq!(
        hovered.platform_output.cursor_icon,
        egui::CursorIcon::ResizeVertical
    );
    drag(&mut ui, start, start - vec2(0., 42.), Modifiers::ALT);
    let small = ui.frame(vec![]);
    assert_eq!(lane(&small, "Lead").height(), 30.);
    assert_eq!(lane(&small, "Other").height(), 30.);
    assert_eq!(lane(&small, "Room").height(), 72.);
    let start = lane(&small, "Room").center_bottom() - vec2(0., 1.);
    drag(&mut ui, start, start + vec2(0., 56.), Modifiers::ALT);
    let grown = ui.frame(vec![]);
    assert_eq!(lane(&grown, "Room").height(), 128.);
    assert_eq!(lane(&grown, "Other").height(), 30.);
    assert!(!ui.workspace().session.can_undo());

    let from = widget(&grown, "Phrase").center();
    let edge = pos2(from.x, lane(&grown, "Lead").bottom());
    press(&mut ui, from, Modifiers::NONE);
    ui.frame(vec![Event::PointerMoved(edge)]);
    let to = pos2(from.x, lane(&grown, "Other").center().y);
    ui.frame(vec![Event::PointerMoved(to)]);
    release(&mut ui, to, Modifiers::NONE);
    let moved = ui.frame(vec![]);
    assert_eq!(lane(&moved, "Lead").height(), 30.);
    assert!(lane(&moved, "Other").contains(widget(&moved, "Phrase").center()));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    let restored = ui.frame(vec![]);
    assert!(lane(&restored, "Lead").contains(widget(&restored, "Phrase").center()));
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn a_return_seam_resizes_the_selected_returns_only_and_resets_them_together() {
    let mut ui = bare();
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Channel"},
        {"type":2,"name":"Room","returnIndex":0},
        {"type":2,"name":"Echo","returnIndex":1},
        {"type":2,"name":"Hall","returnIndex":2}
    ]);
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    rows_of_72(&mut ui);
    let initial = ui.frame(vec![]);
    click(
        &mut ui,
        widget(&initial, "Channel").center(),
        Modifiers::NONE,
    );
    click(&mut ui, widget(&initial, "Room").center(), Modifiers::CTRL);
    click(&mut ui, widget(&initial, "Echo").center(), Modifiers::SHIFT);
    let from = lane(&initial, "Echo").center_bottom();
    drag(&mut ui, from, from + vec2(0., 112.), Modifiers::ALT);
    let tall = ui.frame(vec![]);
    for name in ["Room", "Echo"] {
        assert_eq!(lane(&tall, name).height(), 128.);
    }
    for _ in 0..40 {
        ui.frame(vec![]);
    }
    let edge = lane(&tall, "Room").center_bottom();
    click(&mut ui, edge, Modifiers::NONE);
    click(&mut ui, edge, Modifiers::NONE);
    let compact = ui.frame(vec![]);
    for name in ["Room", "Echo"] {
        assert_eq!(lane(&compact, name).height(), 30.);
    }
    for name in ["Channel", "Hall"] {
        assert_eq!(lane(&tall, name).height(), 72.);
        assert_eq!(lane(&compact, name).height(), 72.);
    }
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0170_alt_on_a_height_preset_sizes_every_track_but_no_return() {
    let mut ui = bare();
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0,"name":"Channel"},
        {"type":0,"name":"Drums"},
        {"type":2,"name":"Room","returnIndex":0},
        {"type":2,"name":"Echo","returnIndex":1}
    ]);
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    rows_of_72(&mut ui);
    let mut choose = |track: &str, preset: &str, modifiers| {
        let header = widget(&ui.frame(vec![]), track).center();
        let secondary = |pressed| Event::PointerButton {
            pos: header,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.frame(vec![Event::PointerMoved(header), secondary(true)]);
        ui.frame(vec![secondary(false)]);
        let menu = ui.frame(vec![]);
        click(&mut ui, widget(&menu, preset).center(), modifiers);
        let shown = ui.frame(vec![]);
        assert!(!ui.workspace().session.can_undo());
        ["Channel", "Drums", "Room", "Echo"].map(|name| lane(&shown, name).height())
    };
    assert_eq!(
        choose("Channel", "Compact", Modifiers::NONE),
        [30., 72., 72., 72.]
    );
    assert_eq!(
        choose("Channel", "Standard", Modifiers::ALT),
        [54., 54., 72., 72.]
    );
    // Returns keep their own heights, so Alt changes nothing about their menu.
    assert_eq!(
        choose("Room", "Compact", Modifiers::ALT),
        [54., 54., 30., 72.]
    );
}

#[test]
fn lane_seams_win_over_automation_and_time_mapping_and_persist_without_edits() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        let mut ui = bare();
        ui.app.settings.current.dock_placement.track_headers = side;
        let doc = ui.workspace().session.document();
        let mut manifest = doc.manifest().clone();
        manifest["master"] = json!({"automation":[{"target":6,"points":[{"beat":0,"value":120}]}]});
        let mut ws = Workspace::new(doc.with_manifest(manifest).unwrap(), &ui.ctx, false);
        ws.arrangement.set_automation_mode(true);
        ws.arrangement.pixels_per_beat = 48.;
        ui.app.workspace = Some(ws);
        rows_of_72(&mut ui);
        let stamp = ui.workspace().session.stamp();
        let initial = ui.frame(vec![]);
        let tempo = |frame: &FullOutput| widget(frame, "Master tempo automation lane");
        let lane = |frame: &FullOutput| widget(frame, "Lead automation · Volume");
        let edge = lane(&initial).center_bottom() - vec2(0., 2.);
        drag(&mut ui, edge, edge + vec2(0., 56.), Modifiers::SHIFT);
        let resized = ui.frame(vec![]);
        assert_eq!(lane(&resized).height(), 128.);
        let edge = tempo(&resized).left_bottom() + vec2(192., -2.);
        drag(&mut ui, edge, edge + vec2(45., -42.), Modifiers::CTRL);
        let small = ui.frame(vec![]);
        assert_eq!(tempo(&small).height(), 30.);
        assert_eq!(tempo(&small).bottom(), tempo(&initial).bottom());
        drag(&mut ui, edge, edge + vec2(0., 98.), Modifiers::NONE);
        assert_eq!(tempo(&ui.frame(vec![])).height(), 128.);
        click(&mut ui, edge, Modifiers::NONE);
        click(&mut ui, edge, Modifiers::NONE);
        assert_eq!(tempo(&ui.frame(vec![])).height(), 30.);
        assert_eq!(ui.workspace().session.stamp(), stamp);
        assert!(!ui.workspace().session.can_undo());
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("Lanes.nota");
        assert!(ui.app.save_to(&ui.ctx, &bundle, false));
        ui.app.workspace = Some(Workspace::new(
            ProjectDocument::open(&bundle).unwrap(),
            &ui.ctx,
            false,
        ));
        let reopened = ui.frame(vec![]);
        assert_eq!(tempo(&reopened).height(), 30.);
        assert_eq!(lane(&reopened).height(), 128.);
    }
}

fn press(ui: &mut Harness, at: Pos2, modifiers: Modifiers) {
    ui.frame_with_modifiers(
        vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            },
        ],
        modifiers,
    );
}

fn release(ui: &mut Harness, at: Pos2, modifiers: Modifiers) {
    ui.frame_with_modifiers(
        vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        }],
        modifiers,
    );
}

fn click(ui: &mut Harness, at: Pos2, modifiers: Modifiers) {
    press(ui, at, modifiers);
    release(ui, at, modifiers);
}

fn drag(ui: &mut Harness, from: Pos2, to: Pos2, modifiers: Modifiers) {
    press(ui, from, modifiers);
    ui.frame_with_modifiers(vec![Event::PointerMoved(to)], modifiers);
    release(ui, to, modifiers);
}

fn key(ui: &mut Harness, key: egui::Key) {
    for pressed in [true, false] {
        ui.frame(vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }
}

#[test]
fn f0170_resize_divider_and_selected_rows_preserves_timeline_and_project() {
    let mut ui = bare();
    rows_of_72(&mut ui);
    let initial = ui.frame(vec![]);
    let before = ui.workspace().session.stamp();
    let ruler_origin = widget(&initial, RULER_CONTROL).left();
    let seam = widget(&initial, WIDTH);
    let from = pos2(seam.center().x, seam.top() + 10.0);
    drag(&mut ui, from, from + vec2(104.0, 0.0), Modifiers::NONE);
    let widened = ui.frame(vec![]);
    assert_eq!(widget(&widened, RULER_CONTROL).left(), ruler_origin + 104.0);
    assert_eq!(lane(&widened, "Lead").left(), ruler_origin + 104.0);
    assert_eq!(ui.workspace().arrangement.pixels_per_beat, 48.0);

    click(&mut ui, widget(&widened, "Lead").center(), Modifiers::NONE);
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    click(&mut ui, widget(&widened, "Bus").center(), shift);
    let selected = ui.frame(vec![]);
    let from = grip(&selected, "Bus");
    drag(&mut ui, from, from + vec2(0.0, 110.0), Modifiers::NONE);
    let grown = ui.frame(vec![]);
    assert_eq!(lane(&grown, "Lead").height(), 128.0);
    assert_eq!(lane(&grown, "Bus").height(), 128.0);
    assert_eq!(lane(&grown, "Other").height(), 72.0);
    assert_eq!(
        lane(&grown, "Other").top() - lane(&initial, "Other").top(),
        112.0
    );
    for name in ["Lead", "Bus"] {
        assert_eq!(
            control(&grown, name).1.toggled(),
            Some(egui::accesskit::Toggled::True)
        );
    }

    let from = grip(&grown, "Other");
    drag(&mut ui, from, from - vec2(0.0, 138.0), Modifiers::ALT);
    let compact = ui.frame(vec![]);
    for name in ["Lead", "Bus", "Other"] {
        assert_eq!(lane(&compact, name).height(), 30.0);
    }
    for _ in 0..40 {
        ui.frame(vec![]);
    }
    let seam = widget(&ui.frame(vec![]), WIDTH);
    let from = pos2(seam.center().x, seam.top() + 10.0);
    click(&mut ui, from, Modifiers::NONE);
    click(&mut ui, from, Modifiers::NONE);
    let restored = ui.frame(vec![]);
    assert_eq!(widget(&restored, RULER_CONTROL).left(), ruler_origin);
    assert_eq!(ui.workspace().session.stamp(), before);
    assert!(!ui.workspace().session.is_dirty());
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0170_compact_controls_are_visible_and_keyboard_resize_is_available() {
    let mut ui = bare();
    let ws = ui.workspace();
    let doc = ws.session.document();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["frozenState"] = json!("state/frozen.ndms");
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.settings.current.language = crate::settings::Language::Japanese;
    let initial = ui.frame(vec![]);
    let seam = widget(&initial, WIDTH).center();
    drag(&mut ui, seam, seam - vec2(200.0, 0.0), Modifiers::NONE);
    let narrowed = ui.frame(vec![]);
    assert_eq!(lane(&narrowed, "Lead").left(), 160.0);
    let handle = grip(&narrowed, "Lead");
    drag(&mut ui, handle, handle - vec2(0.0, 85.0), Modifiers::NONE);
    let compact = ui.frame(vec![]);
    let row = widget(&compact, "Lead · フリーズ済み");
    assert_eq!(row.height(), 30.0);
    assert!(paints_text(&compact, "フリーズ済み", row));
    let arm = widget(&compact, "Arrangement arm Lead");
    assert!(row.y_range().contains(arm.top()) && row.y_range().contains(arm.bottom()));
    let handle = grip(&compact, "Lead");
    click(&mut ui, handle, Modifiers::NONE);
    key(&mut ui, egui::Key::ArrowDown);
    let raised = ui.frame(vec![]);
    assert_eq!(lane(&raised, "Lead").height(), 38.0);
    key(&mut ui, egui::Key::Enter);
    let reset = ui.frame(vec![]);
    assert_eq!(lane(&reset, "Lead").height(), 54.0);
}

#[test]
fn f0170_clip_drag_uses_the_resized_lanes() {
    let mut ui = bare();
    rows_of_72(&mut ui);
    let initial = ui.frame(vec![]);
    let lead = grip(&initial, "Lead");
    drag(&mut ui, lead, lead + vec2(0.0, 100.0), Modifiers::NONE);
    let grown = ui.frame(vec![]);
    let bus = grip(&grown, "Bus");
    drag(&mut ui, bus, bus - vec2(0.0, 100.0), Modifiers::NONE);
    let mixed = ui.frame(vec![]);
    assert_eq!(lane(&mixed, "Lead").height(), 172.0);
    assert_eq!(lane(&mixed, "Bus").height(), 30.0);
    let from = widget(&mixed, "Phrase").center();
    let to = pos2(from.x, lane(&mixed, "Other").center().y);
    drag(&mut ui, from, to, Modifiers::NONE);
    let manifest = ui.workspace().session.document().manifest();
    assert!(crate::song::array(&manifest["tracks"][0]["midiClips"]).is_empty());
    assert!(
        crate::song::array(&manifest["tracks"][2]["midiClips"])
            .iter()
            .any(|clip| clip["name"] == "Phrase" && clip["startBeat"] == 1.0)
    );
}

#[test]
fn f0170_layout_reopens_and_malformed_or_older_layouts_have_safe_defaults() {
    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("layout.nota");
    let mut ui = bare();
    let initial = ui.frame(vec![]);
    let seam = widget(&initial, WIDTH).center();
    drag(&mut ui, seam, seam + vec2(110.0, 0.0), Modifiers::NONE);
    let frame = ui.frame(vec![]);
    let row = grip(&frame, "Lead");
    drag(&mut ui, row, row + vec2(0.0, 73.0), Modifiers::NONE);
    assert!(ui.app.save_to(&ui.ctx, &saved, false));

    let mut reopened = bare();
    let open = |ui: &mut Harness| {
        let doc = ProjectDocument::open(&saved).unwrap();
        ui.app.workspace = Some(Workspace::new(doc, &ui.ctx, false));
        ui.frame(vec![])
    };
    let frame = open(&mut reopened);
    assert_eq!(lane(&frame, "Lead").left(), 362.0);
    assert_eq!(lane(&frame, "Lead").height(), 128.0);
    assert_eq!(lane(&frame, "Bus").height(), 54.0);

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let frame = ui.frame(vec![]);
        let row = grip(&frame, "Bus");
        drag(&mut ui, row, row + vec2(0.0, 18.0), Modifiers::NONE);
        assert!(!ui.workspace().session.is_dirty());
        assert!(ui.app.save_working_copy(&ui.ctx));
        assert_eq!(lane(&open(&mut reopened), "Bus").height(), 72.0);
    }

    let layout = saved.join("ndms-arrangement-layout.json");
    std::fs::write(&layout, b"{broken").unwrap();
    let frame = open(&mut reopened);
    // The header starts 252 wide (ArrangementView.Sizing.cs:41) and rows 54 high (31-37).
    assert_eq!(lane(&frame, "Lead").left(), 252.0);
    assert_eq!(lane(&frame, "Lead").height(), 54.0);
    assert_eq!(std::fs::read(&layout).unwrap(), b"{broken");

    std::fs::remove_file(layout).unwrap();
    let legacy = saved.join("track-view.json");
    let original = br#"{"trackHeights":[{"index":1,"height":72}],"collapsedGroups":[7]}"#;
    std::fs::write(&legacy, original).unwrap();
    let frame = open(&mut reopened);
    // The header starts 252 wide (ArrangementView.Sizing.cs:41) and rows 54 high (31-37).
    assert_eq!(lane(&frame, "Lead").left(), 252.0);
    assert_eq!(lane(&frame, "Lead").height(), 54.0);
    assert_eq!(lane(&frame, "Bus").height(), 72.0);
    assert_eq!(std::fs::read(legacy).unwrap(), original);
}

#[test]
fn f0170_scrolls_past_mixed_heights_and_selects_the_visible_track() {
    let mut ui = bare();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = Value::Array(
        (1..=18)
            .map(|number| json!({"type":0,"name":format!("Channel {number}")}))
            .collect(),
    );
    ui.app.workspace = Some(Workspace::new(
        document.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    let initial = ui.frame(vec![]);
    let first = grip(&initial, "Channel 1");
    drag(&mut ui, first, first + vec2(0.0, 220.0), Modifiers::NONE);
    let grown = ui.frame(vec![]);
    assert_eq!(lane(&grown, "Channel 1").height(), 256.0);
    let wheel = |at: Pos2, delta: f32| {
        vec![
            Event::PointerMoved(at),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, delta),
                modifiers: Modifiers::NONE,
            },
        ]
    };
    ui.frame(wheel(lane(&grown, "Channel 1").center(), -2400.0));
    for _ in 0..10 {
        ui.frame(vec![]);
    }
    let bottom = ui.frame(vec![]);
    let last = widget(&bottom, "Channel 18");
    assert!(SCREEN.contains(last.center()));
    click(&mut ui, last.center(), Modifiers::NONE);
    assert_eq!(
        ui.workspace().selected_track(),
        ui.workspace().song.tracks.last().map(|track| track.id)
    );
    ui.frame(wheel(last.center(), 2400.0));
    for _ in 0..10 {
        ui.frame(vec![]);
    }
    let top = ui.frame(vec![]);
    assert_eq!(lane(&top, "Channel 1"), lane(&grown, "Channel 1"));
}

#[test]
fn f1006_v1_layout_keeps_sizing_and_imports_only_missing_lane_visibility() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().canonicalize().unwrap().join("Legacy.nota");
    let mut ui = bare();
    let saved = ui.workspace();
    let track = &saved.song.tracks[0];
    ndms_storage::save_as(saved.session.document(), &bundle).unwrap();
    std::fs::write(
        bundle.join("track-view.json"),
        br#"{"automationShown":[-1],"headerWidth":220,"trackHeights":[{"index":0,"height":54}]}"#,
    )
    .unwrap();
    let mut layout = json!({
        "version": 1,
        "headerWidth": 280,
        "trackHeights": [{"index": 0, "title": track.title, "kind": track.kind, "height": 110}]
    });
    let sidecar = bundle.join("ndms-arrangement-layout.json");
    for shown in [vec![-1], vec![]] {
        std::fs::write(&sidecar, serde_json::to_vec(&layout).unwrap()).unwrap();
        let doc = ProjectDocument::open(&bundle).unwrap();
        ui.app.workspace = Some(Workspace::new(doc, &ui.ctx, false));
        let frame = ui.frame(vec![]);
        assert_eq!(lane(&frame, "Lead").left(), 280.);
        assert_eq!(lane(&frame, "Lead").height(), 110.);
        let reopened = ui.workspace();
        assert_eq!(
            reopened.arrangement.saved_lanes(&reopened.song),
            Some(shown)
        );
        layout["automationShown"] = json!([]);
    }
}

#[test]
fn f2112_right_arrangement_gestures_use_the_rendered_columns() {
    let mut ui = bare();
    ui.app.settings.current.dock_placement.track_headers = TrackHeadersSide::Right;
    ui.app.settings.current.arrangement_show_meter_track = true;
    rows_of_72(&mut ui);
    let initial = ui.frame(vec![]);
    let ruler = widget(&initial, RULER_CONTROL);
    let lead = lane(&initial, "Lead");
    let seam = widget(&initial, WIDTH);
    assert_eq!(ruler.x_range(), lead.x_range());
    assert_eq!(
        widget(&initial, "Time signature lane").x_range(),
        ruler.x_range()
    );
    assert_eq!(widget(&initial, "Lead").left(), ruler.right());
    assert!(widget(&initial, "Master").left() >= ruler.right());
    let from = pos2(seam.center().x, seam.top() + 10.0);
    drag(&mut ui, from, from - vec2(90.0, 0.0), Modifiers::NONE);
    let wider = ui.frame(vec![]);
    let ruler_after = widget(&wider, RULER_CONTROL);
    assert_eq!(ruler_after.left(), ruler.left());
    assert_eq!(ruler_after.right(), ruler.right() - 90.0);
    assert_eq!(lane(&wider, "Lead").right(), ruler_after.right());

    let from = grip(&wider, "Lead");
    assert!(from.x > ruler_after.right());
    drag(&mut ui, from, from + vec2(0.0, 54.0), Modifiers::NONE);
    let taller = ui.frame(vec![]);
    assert_eq!(lane(&taller, "Lead").height(), 128.0);
    let ruler_press = pos2(ruler_after.left() + 48.0 * 5.0, ruler_after.center().y);
    click(&mut ui, ruler_press, Modifiers::NONE);
    assert_eq!(ui.app.playback.beat, 5.0);

    let phrase = widget(&taller, "Phrase").center();
    let stamp = ui.workspace().session.stamp();
    drag(
        &mut ui,
        phrase,
        widget(&taller, "Other").center(),
        Modifiers::NONE,
    );
    assert_eq!(ui.workspace().session.stamp(), stamp);

    let target_lane = lane(&taller, "Other");
    let drop = pos2(phrase.x + 96.0, target_lane.center().y);
    drag(&mut ui, phrase, drop, Modifiers::NONE);
    let manifest = ui.workspace().session.document().manifest();
    assert!(crate::song::array(&manifest["tracks"][0]["midiClips"]).is_empty());
    assert!(
        crate::song::array(&manifest["tracks"][2]["midiClips"])
            .iter()
            .any(|clip| clip["name"] == "Phrase" && clip["startBeat"] == 3.0)
    );
}

#[test]
fn f0170_master_resize_keeps_the_footer_pinned_and_reopens_on_either_side() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        let mut ui = bare();
        ui.app.settings.current.dock_placement.track_headers = side;
        let doc = ui.workspace().session.document();
        let mut manifest = doc.manifest().clone();
        manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
        let doc = doc.clone().with_manifest(manifest).unwrap();
        ui.app.workspace = Some(Workspace::new(doc, &ui.ctx, false));
        let initial = ui.frame(vec![]);
        let canvas = |frame: &FullOutput| widget(frame, "Master tempo automation lane");
        let initial_canvas = canvas(&initial);
        let master_top = grip(&initial, "Master");
        let stamp = ui.workspace().session.stamp();
        if side == TrackHeadersSide::Right {
            assert!(master_top.x > initial_canvas.right());
        } else {
            assert!(master_top.x < initial_canvas.left());
        }
        drag(
            &mut ui,
            master_top,
            master_top - vec2(0.0, 98.0),
            Modifiers::ALT,
        );
        let taller = ui.frame(vec![]);
        let taller_canvas = canvas(&taller);
        assert_eq!(
            taller_canvas.x_range(),
            widget(&taller, RULER_CONTROL).x_range()
        );
        assert_eq!(taller_canvas.bottom(), initial_canvas.bottom());
        assert_eq!(taller_canvas.height(), 128.0);
        assert_eq!(lane(&taller, "Lead"), lane(&initial, "Lead"));
        assert_eq!(ui.workspace().session.stamp(), stamp);

        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("master.nota");
        assert!(ui.app.save_to(&ui.ctx, &bundle, false));
        let reopen = |ui: &mut Harness| {
            let doc = ProjectDocument::open(&bundle).unwrap();
            ui.app.workspace = Some(Workspace::new(doc, &ui.ctx, false));
            ui.frame(vec![])
        };
        let reopened = reopen(&mut ui);
        assert_eq!(canvas(&reopened), taller_canvas);

        let edge = grip(&reopened, "Master");
        click(&mut ui, edge, Modifiers::NONE);
        key(&mut ui, egui::Key::ArrowDown);
        assert_eq!(canvas(&ui.frame(vec![])).height(), 120.0);
        key(&mut ui, egui::Key::Enter);
        let reset = ui.frame(vec![]);
        assert_eq!(canvas(&reset), initial_canvas);
        let name = widget(&reset, "Master").center();
        let secondary = |pressed| Event::PointerButton {
            pos: name,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        ui.frame(vec![Event::PointerMoved(name), secondary(true)]);
        ui.frame(vec![secondary(false)]);
        let menu = ui.frame(vec![]);
        click(&mut ui, widget(&menu, "Compact").center(), Modifiers::NONE);
        assert_eq!(canvas(&ui.frame(vec![])).height(), 30.0);

        std::fs::remove_file(bundle.join("ndms-arrangement-layout.json")).unwrap();
        let legacy = br#"{"masterHeight":96,"automationShown":[-1]}"#;
        let path = bundle.join("track-view.json");
        std::fs::write(&path, legacy).unwrap();
        assert_eq!(canvas(&reopen(&mut ui)).height(), 96.0);
        assert_eq!(std::fs::read(path).unwrap(), legacy);
    }
}

#[test]
fn f1006_compact_lane_keys_toggle_independently_and_survive_reopen() {
    let mut ui = bare();
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    let pan = json!([{"target":1, "points":[{"beat":0,"value":-0.4}]}]);
    manifest["tracks"][0]["automation"] = pan.clone();
    manifest["tracks"][1] = json!({"type":3, "name":"Bus", "automation":pan});
    manifest["tracks"][2]["automation"] = json!([{"target":0,"points":[]}]);
    manifest["tracks"].as_array_mut().unwrap().push(json!({
        "type":2,"name":"Room","returnIndex":0,"automation":pan
    }));
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    rows_of_72(&mut ui);
    let before = ui.workspace().session.stamp();
    for (name, height) in [("Lead", 54.), ("Bus", 30.), ("Room", 30.)] {
        if name == "Bus" {
            // Only the selected group has a height of its own (ArrangementView.cs:126).
            let header = widget(&ui.frame(vec![]), "Bus");
            click(&mut ui, header.left_top() + vec2(60., 12.), Modifiers::NONE);
            ui.frame(vec![]);
        }
        let edge = grip(&ui.frame(vec![]), name);
        drag(
            &mut ui,
            edge,
            edge + vec2(0., height - 72.),
            Modifiers::NONE,
        );
        let frame = ui.frame(vec![]);
        let toggle = widget(&frame, &format!("{name} automation lane"));
        let row = lane(&frame, name);
        assert_eq!(row.height(), height);
        assert!(toggle.top() >= row.top() && toggle.bottom() <= row.bottom() - 6.);
        if name == "Bus" {
            assert!(!widget(&frame, "Collapse Bus in Arrangement").intersects(toggle));
        }
        click(&mut ui, toggle.center(), Modifiers::NONE);
        let shown = ui.frame(vec![]);
        assert_eq!(widget(&shown, &format!("{name} automation · Pan")), row);
        lane(&shown, "Other");
        let picker = widget(&shown, &format!("{name} automation destination"));
        assert!(picker.top() >= row.top() && picker.bottom() <= row.bottom() - 6.);
        // Mute and solo take the last 62 px of the header.
        assert!(picker.right() <= row.left() - 62.);
        assert!(!picker.intersects(widget(&shown, &format!("{name} automation lane"))));
    }
    let frame = ui.frame(vec![]);
    assert!(
        !frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Other automation lane"))
    );
    let toggle = control(&frame, "Bus automation lane").0;
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target: toggle,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    key(&mut ui, egui::Key::Enter);
    assert_eq!(
        ui.workspace().arrangement.saved_lanes(&ui.workspace().song),
        Some(vec![0, 3])
    );
    lane(&ui.frame(vec![]), "Bus");
    assert_eq!(ui.workspace().session.stamp(), before);
    assert!(!ui.workspace().session.can_undo());
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("Compact.nota");
    assert!(ui.app.save_to(&ui.ctx, &bundle, false));
    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&bundle).unwrap(),
        &ui.ctx,
        false,
    ));
    let reopened = ui.frame(vec![]);
    assert_eq!(widget(&reopened, "Lead automation · Pan").height(), 54.);
    assert_eq!(widget(&reopened, "Room automation · Pan").height(), 30.);
    lane(&reopened, "Bus");
    lane(&reopened, "Other");
}

#[test]
fn f0996_switch_labels_follow_only_pedal_lanes_even_on_short_rows() {
    for (cc, name) in [
        (64, "Sustain · CC 64"),
        (69, "Hold 2 · CC 69"),
        (128, "Pitch wheel"),
    ] {
        let mut ui = bare();
        let doc = ui.workspace().session.document();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["automation"] = json!([{
            "target":7,"paramIndex":cc, "points":[{"beat":0,"value":0.},{"beat":1,"value":1.}]
        }]);
        ui.app.workspace = Some(Workspace::new(
            doc.with_manifest(manifest).unwrap(),
            &ui.ctx,
            false,
        ));
        ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
        let initial = ui.frame(vec![]);
        let edge = grip(&initial, "Lead");
        drag(&mut ui, edge, edge - vec2(0., 42.), Modifiers::NONE);
        for frame in [initial, ui.frame(vec![])] {
            let row = widget(&frame, &format!("Lead automation · {name}"));
            let right = Rect::from_min_max(pos2(row.right() - 40., row.top()), row.max);
            let mut top = right;
            top.max.y = row.center().y;
            let mut bottom = right;
            bottom.min.y = row.center().y;
            assert_eq!(paints_text(&frame, "On", top), cc != 128);
            assert_eq!(paints_text(&frame, "Off", bottom), cc != 128);
        }
    }
}

#[test]
fn rows_open_at_54_px_and_returns_and_the_master_at_30_px() {
    // ArrangementView.Sizing.cs 31-37 and 86-94; unselected groups are 26 px (ArrangementView.cs 99, 126).
    let mut ui = bare();
    let doc = ui.workspace().session.document();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[]}]});
    manifest["tracks"] = json!([
        {"type":0,"name":"Voice"},
        {"type":1,"name":"Keys"},
        {"type":3,"name":"Bus"},
        {"type":2,"name":"Room","returnIndex":0}
    ]);
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    let frame = ui.frame(vec![]);
    for (name, height) in [("Voice", 54.), ("Keys", 54.), ("Bus", 26.), ("Room", 30.)] {
        assert_eq!(lane(&frame, name).height(), height, "{name}");
    }
    let master = widget(&frame, "Master tempo automation lane");
    assert_eq!(master.height(), 30.);
    let picker = widget(&frame, "Master automation destination");
    assert!(picker.top() >= master.top() && picker.bottom() <= master.bottom());
}

/// OnTrackZoomWheel and ZoomTrackHeights, Nota ArrangementView.Sizing.cs 231-267 at ea4778c2.
#[test]
fn f2154_control_alt_wheel_sizes_the_row_under_its_header_or_every_track() {
    let mut ui = bare();
    let zoom = ui.workspace().arrangement.pixels_per_beat;
    let turn = |ui: &mut Harness, at: Pos2, notches: f32| {
        let modifiers = Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND;
        ui.frame_with_modifiers(vec![Event::PointerMoved(at)], modifiers);
        ui.frame_with_modifiers(
            vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, notches),
                modifiers,
            }],
            modifiers,
        );
        ui.frame(vec![])
    };
    let names = ["Lead", "Bus", "Other"];
    let heights = |frame: &FullOutput| names.map(|name| lane(frame, name).height());
    let first = ui.frame(vec![]);
    let start = heights(&first);

    let header = widget(&first, "Bus").center();
    let one = turn(&mut ui, header, 1.0);
    let after = heights(&one);
    assert_eq!([after[0], after[2]], [start[0], start[2]]);
    assert!((after[1] - start[1] * 1.25).abs() < 0.6, "{after:?}");

    let at = lane(&one, "Other").center();
    let all = turn(&mut ui, at, 1.0);
    for (now, was) in heights(&all).into_iter().zip(after) {
        assert!((now - was * 1.25).abs() < 0.6, "{now} {was}");
    }
    // The row under the pointer stays there, as far as the list can scroll.
    assert_eq!(ui.workspace().arrangement.pixels_per_beat, zoom);
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f2154_track_header_double_click_opens_the_devices() {
    let mut ui = bare();
    ui.app.settings.current.open_detail_on_select = false;
    ui.app.devices_detail_visible = false;
    ui.app.editor_visible = false;
    let frame = ui.frame(vec![]);
    let at = widget(&frame, "Other").center();
    click(&mut ui, at, Modifiers::NONE);
    assert!(!ui.app.devices_detail_visible);
    click(&mut ui, at, Modifiers::NONE);
    assert!(ui.app.devices_detail_visible);
    let track = ui.workspace().session.track_id(2);
    assert_eq!(ui.workspace().selected_track(), track);
}
