// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn project(tracks: Value) -> Harness {
    let mut ui = Harness::new(48.);
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui
}

fn row(output: &FullOutput, track: &str) -> Rect {
    bounds(control(output, track).1)
}

fn title(row: Rect) -> Pos2 {
    pos2(row.left() + 55., row.top() + 23.)
}

fn pointer_with(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

fn click(ui: &mut Harness, pos: Pos2, modifiers: Modifiers) {
    ui.frame_with_modifiers(
        vec![Event::PointerMoved(pos), pointer_with(pos, true, modifiers)],
        modifiers,
    );
    ui.frame_with_modifiers(vec![pointer_with(pos, false, modifiers)], modifiers);
}

fn key(key: egui::Key, modifiers: Modifiers, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat,
        modifiers,
    }
}

fn command() -> Modifiers {
    Modifiers {
        command: true,
        mac_cmd: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Default::default()
    }
}

fn group_key(ui: &mut Harness, shift: bool) {
    let modifiers = Modifiers { shift, ..command() };
    ui.frame_with_modifiers(vec![key(egui::Key::G, modifiers, false)], modifiers);
    ui.frame(vec![Event::Key {
        key: egui::Key::G,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    }]);
}

fn press(ui: &mut Harness, pos: Pos2) {
    ui.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
}

fn guide(output: &FullOutput) -> Option<f32> {
    let mut y = None;
    for entry in &output.shapes {
        if let Shape::LineSegment {
            points: [left, right],
            stroke,
        } = entry.shape
            && stroke.color == role("AccentBright") // ArrangementView.cs:209
            && (stroke.width - 2.).abs() < 0.05
            && (right.x - left.x - HEADER).abs() < 1.
            && (left.y - right.y).abs() < 0.05
        {
            y = Some(left.y);
        }
    }
    y
}

fn manifest(ui: &Harness) -> &Value {
    ui.workspace().session.document().manifest()
}

fn track<'a>(manifest: &'a Value, name: &str) -> &'a Value {
    crate::song::array(&manifest["tracks"])
        .iter()
        .find(|t| t["name"] == name)
        .unwrap()
}

fn parent<'a>(manifest: &'a Value, name: &str) -> Option<&'a str> {
    let index = track(manifest, name)["groupId"].as_u64()? as usize;
    manifest["tracks"][index]["name"].as_str()
}

fn ui_order(output: &FullOutput, names: &[&str]) {
    for pair in names.windows(2) {
        assert!(
            row(output, pair[0]).top() < row(output, pair[1]).top(),
            "{pair:?}"
        );
    }
}

#[test]
fn link_button_drag_never_moves_a_group_with_a_visible_automation_picker() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        let mut ui = project(json!([
            {"type":3, "name":"Parent", "editLink":true},
            {"type":0, "name":"Child","groupId":0},
            {"type":0, "name":"Other"},
        ]));
        ui.app.settings.current.dock_placement.track_headers = side;
        ui.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .set_automation_mode(true);
        let initial = ui.frame(vec![]);
        let link = row(&initial, "Arrangement link tracks in Parent").center();
        let after_other = pos2(link.x, row(&initial, "Other").bottom() - 10.);
        let stamp = ui.workspace().session.stamp();
        press(&mut ui, link);
        let preview = ui.frame(vec![Event::PointerMoved(after_other)]);
        assert!(guide(&preview).is_none());
        ui.frame(vec![pointer(after_other, false)]);
        assert_eq!(ui.workspace().session.stamp(), stamp);
        assert_eq!(parent(manifest(&ui), "Child"), Some("Parent"));
        assert_eq!(track(manifest(&ui), "Parent")["editLink"], true);
    }
}

#[test]
fn header_drag_moves_group_subtree_and_persists_hierarchy_and_routes() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        drag_group_subtree(side);
    }
}

fn drag_group_subtree(side: TrackHeadersSide) {
    let mut ui = project(json!([
        {"type":3, "name":"Outer", "editLink":true},
        {"type":2, "name":"Ambience", "returnIndex":0},
        {"type":1, "name":"Lead", "groupId":3, "mainOutput":4, "midiClips":[
            {"name":"Lead phrase", "startBeat":1, "lengthBeats":2, "notes":[]}
        ]},
        {"type":3, "name":"Inner", "groupId":0, "editLink":true},
        {"type":0, "name":"Bus"},
        {"type":2, "name":"Echo", "returnIndex":1}
    ]));
    ui.app.settings.current.dock_placement.track_headers = side;
    let initial = ui.frame(vec![]);
    ui_order(
        &initial,
        &["Outer", "Inner", "Lead", "Bus", "Ambience", "Echo"],
    );
    let before = manifest(&ui).clone();
    let stamp = ui.workspace().session.stamp();
    let inner = title(row(&initial, "Inner"));
    let bus = row(&initial, "Bus");
    let after_bus = pos2(inner.x, bus.bottom() - 10.);
    press(&mut ui, inner);
    let preview = ui.frame(vec![Event::PointerMoved(after_bus)]);
    assert!(
        (guide(&preview).unwrap() - row(&preview, "Bus").bottom()).abs() < 1.,
        "guide={:?}, initial Bus={bus:?}, preview Bus={:?}",
        guide(&preview),
        row(&preview, "Bus")
    );
    assert_eq!(ui.workspace().session.stamp(), stamp);
    ui.frame(vec![pointer(after_bus, false)]);
    assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);
    assert_eq!(parent(manifest(&ui), "Inner"), None);
    assert_eq!(parent(manifest(&ui), "Lead"), Some("Inner"));
    assert_eq!(track(manifest(&ui), "Inner")["editLink"], true);
    let route = track(manifest(&ui), "Lead")["mainOutput"].as_u64().unwrap() as usize;
    assert_eq!(manifest(&ui)["tracks"][route]["name"], "Bus");
    let reordered = ui.frame(vec![]);
    ui_order(
        &reordered,
        &["Outer", "Bus", "Inner", "Lead", "Ambience", "Echo"],
    );

    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Hierarchy.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(parent(reopened.manifest(), "Lead"), Some("Inner"));
    assert_eq!(reopened.manifest()["tracks"][route]["name"], "Bus");
    ui.app.workspace = Some(Workspace::new(reopened, &ui.ctx, false));
    let output = ui.frame(vec![]);
    ui_order(
        &output,
        &["Outer", "Bus", "Inner", "Lead", "Ambience", "Echo"],
    );

    ui = project(before["tracks"].clone());
    ui.app.settings.current.dock_placement.track_headers = side;
    let output = ui.frame(vec![]);
    let outer = row(&output, "Outer");
    let bus = title(row(&output, "Bus"));
    let inside = pos2(bus.x, outer.bottom() - 10.);
    let before = manifest(&ui).clone();
    press(&mut ui, bus);
    let preview = ui.frame(vec![Event::PointerMoved(inside)]);
    assert!((guide(&preview).unwrap() - row(&preview, "Outer").bottom()).abs() < 1.);
    ui.frame(vec![pointer(inside, false)]);
    assert_eq!(parent(manifest(&ui), "Bus"), Some("Outer"));
    assert_eq!(parent(manifest(&ui), "Lead"), Some("Inner"));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);
}

/// A drop takes the row's own index (ArrangementView.Groups.cs:237-271), so a header carried
/// down lands below that row and one carried up above it, wherever in the row it is released.
#[test]
fn f0440_a_header_lands_past_the_row_it_is_dropped_on() {
    let mut ui = project(json!([
        {"type":1, "name":"First"},
        {"type":1, "name":"Second"},
        {"type":1, "name":"Third"}
    ]));
    let before = manifest(&ui).clone();
    for (source, target, order) in [
        ("First", "Second", ["Second", "First", "Third"]),
        ("Third", "Second", ["First", "Third", "Second"]),
    ] {
        for edge in [6., -6.] {
            let shown = ui.frame(vec![]);
            let from = title(row(&shown, source));
            let over = row(&shown, target);
            let y = if edge > 0. { over.top() } else { over.bottom() } + edge;
            press(&mut ui, from);
            let preview = ui.frame(vec![Event::PointerMoved(pos2(from.x, y))]);
            let over = row(&preview, target);
            let line = if source == "First" {
                over.bottom()
            } else {
                over.top()
            };
            assert!(
                (guide(&preview).unwrap() - line).abs() < 1.,
                "{source} {edge}"
            );
            ui.frame(vec![pointer(pos2(from.x, y), false)]);
            ui_order(&ui.frame(vec![]), &order);
            ui.app.dispatch(Action::Undo, &ui.ctx);
            assert_eq!(manifest(&ui), &before);
        }
    }
}

/// Taking the primary header out of a selection hands it to the topmost one left
/// (ArrangementView.Groups.cs:122-138).
#[test]
fn f0372_a_deselected_header_leaves_the_topmost_one_primary() {
    let mut ui = project(json!([
        {"type":1, "name":"First"},
        {"type":1, "name":"Second"},
        {"type":1, "name":"Third"}
    ]));
    let shown = ui.frame(vec![]);
    click(&mut ui, title(row(&shown, "First")), Modifiers::NONE);
    for name in ["Third", "Second", "Second"] {
        let shown = ui.frame(vec![]);
        click(&mut ui, title(row(&shown, name)), command());
    }
    let workspace = ui.workspace();
    let primary = workspace.arrangement.selection.unwrap().track;
    assert_eq!(primary, workspace.session.track_id(0).unwrap());
    assert!(
        [0, 2]
            .map(|index| workspace.session.track_id(index).unwrap())
            .iter()
            .all(|&track| workspace.arrangement.headers.selected(track))
    );
}

/// A link needs two tracks to tie together (GroupLink.cs IsLinked).
#[test]
fn f0357_only_tracks_that_share_a_link_carry_its_mark() {
    let mut ui = project(json!([
        {"type":3, "name":"Alone", "editLink":true},
        {"type":1, "name":"Single", "groupId":0},
        {"type":3, "name":"Pair", "editLink":true},
        {"type":1, "name":"Left", "groupId":2},
        {"type":1, "name":"Right", "groupId":2}
    ]));
    let shown = ui.frame(vec![]);
    let marked = |name: &str| {
        shown
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.label().or(node.value()) == Some(format!("Linked track {name}").as_str())
            })
    };
    assert_eq!(["Single", "Left", "Right"].map(marked), [false, true, true]);
}

#[test]
fn header_drag_outside_rows_and_cancellation_keep_atomic_order() {
    let mut ui = project(json!([
        {"type":3, "name":"Group"},
        {"type":1, "name":"First", "groupId":0},
        {"type":1, "name":"Last", "groupId":0}
    ]));
    let initial = ui.frame(vec![]);
    let first = title(row(&initial, "First"));
    let top = pos2(first.x, row(&initial, "Group").top() - 5.);
    let end = pos2(first.x, row(&initial, "Last").bottom() + 18.);
    let stamp = ui.workspace().session.stamp();

    press(&mut ui, first);
    assert!(guide(&ui.frame(vec![Event::PointerMoved(end)])).is_some());
    assert!(guide(&ui.frame(vec![key(egui::Key::Escape, Modifiers::NONE, false)])).is_none());
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), stamp);

    press(&mut ui, first);
    assert!(guide(&ui.frame(vec![Event::PointerMoved(end)])).is_some());
    ui.app.dispatch(
        Action::Commands(vec![Command::SetMute {
            track: ui.workspace().session.track_id(2).unwrap(),
            value: true,
        }]),
        &ui.ctx,
    );
    let changed = ui.workspace().session.stamp();
    assert!(guide(&ui.frame(vec![])).is_none());
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), changed);
    assert_eq!(parent(manifest(&ui), "First"), Some("Group"));

    press(&mut ui, first);
    assert!(guide(&ui.frame(vec![Event::PointerMoved(end)])).is_some());
    assert!(guide(&ui.frame(vec![Event::PointerGone])).is_none());
    ui.frame(vec![Event::PointerMoved(end), pointer(end, false)]);
    assert_eq!(ui.workspace().session.stamp(), changed);

    let group = title(row(&initial, "Group"));
    press(&mut ui, group);
    assert!(guide(&ui.frame(vec![Event::PointerMoved(first)])).is_none());
    ui.frame(vec![pointer(first, false)]);
    assert_eq!(ui.workspace().session.stamp(), changed);

    for destination in [top, end] {
        let current = ui.frame(vec![]);
        let first = title(row(&current, "First"));
        press(&mut ui, first);
        assert!(guide(&ui.frame(vec![Event::PointerMoved(destination)])).is_some());
        ui.frame(vec![pointer(destination, false)]);
        assert_eq!(
            parent(manifest(&ui), "First"),
            None,
            "destination={destination:?}, top={top:?}, end={end:?}, now={:?}",
            manifest(&ui)["tracks"]
        );
        assert_eq!(parent(manifest(&ui), "Last"), Some("Group"));
        let order = ui.frame(vec![]);
        if destination == top {
            ui_order(&order, &["First", "Group", "Last"]);
        } else {
            ui_order(&order, &["Group", "Last", "First"]);
        }
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(parent(manifest(&ui), "First"), Some("Group"));
    }
}

#[test]
fn group_shortcuts_follow_header_selection_and_ungroup_one_level() {
    let mut ui = project(json!([
        {"type":3, "name":"Outer", "editLink":true},
        {"type":1, "name":"First", "groupId":0},
        {"type":0, "name":"Outside"},
        {"type":1, "name":"Last", "groupId":0},
        {"type":2, "name":"Reverb", "returnIndex":0}
    ]));
    let initial = ui.frame(vec![]);
    click(&mut ui, title(row(&initial, "First")), Modifiers::NONE);
    click(&mut ui, title(row(&initial, "Last")), command());
    group_key(&mut ui, false);
    let grouped = ui.frame(vec![]);
    ui_order(
        &grouped,
        &["Outer", "Group", "First", "Last", "Outside", "Reverb"],
    );
    assert_eq!(parent(manifest(&ui), "Group"), Some("Outer"));
    assert_eq!(parent(manifest(&ui), "First"), Some("Group"));
    assert_eq!(parent(manifest(&ui), "Last"), Some("Group"));
    assert_eq!(track(manifest(&ui), "Outer")["editLink"], true);

    click(&mut ui, title(row(&grouped, "First")), Modifiers::NONE);
    let before = manifest(&ui).clone();
    group_key(&mut ui, true);
    assert_eq!(parent(manifest(&ui), "First"), Some("Outer"));
    assert_eq!(parent(manifest(&ui), "Last"), Some("Group"));
    let ungrouped = ui.frame(vec![]);
    ui_order(
        &ungrouped,
        &["Outer", "Group", "Last", "First", "Outside", "Reverb"],
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);

    let restored = ui.frame(vec![]);
    click(
        &mut ui,
        bounds(control(&restored, "Group arrangement lane").1).center(),
        Modifiers::NONE,
    );
    group_key(&mut ui, true);
    assert_eq!(parent(manifest(&ui), "First"), Some("Outer"));
    assert_eq!(parent(manifest(&ui), "Last"), Some("Outer"));
    assert!(
        !crate::song::array(&manifest(&ui)["tracks"])
            .iter()
            .any(|t| t["name"] == "Group")
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);

    let output = ui.frame(vec![]);
    let reverb = title(row(&output, "Reverb"));
    press(&mut ui, reverb);
    let first = title(row(&output, "First"));
    assert!(guide(&ui.frame(vec![Event::PointerMoved(first)])).is_none());
    ui.frame(vec![pointer(first, false)]);
    let stamp = ui.workspace().session.stamp();
    let latest = ui.frame(vec![]);
    click(&mut ui, title(row(&latest, "Reverb")), Modifiers::NONE);
    assert_eq!(
        ui.workspace().arrangement.selection.unwrap().track,
        ui.workspace()
            .song
            .tracks
            .iter()
            .find(|track| track.title == "Reverb")
            .unwrap()
            .id
    );
    group_key(&mut ui, false);
    assert_eq!(ui.workspace().session.stamp(), stamp);
}

#[test]
fn browser_focus_and_master_prevent_group_commands() {
    let mut ui = project(json!([
        {"type":1, "name":"Lead"},
        {"type":1, "name":"Harmony"}
    ]));
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("Synthetic Library");
    std::fs::create_dir(&folder).unwrap();
    ui.app.browser_visible = true;
    ui.app.browser.set_pack_roots(&ui.ctx, vec![folder]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let output = loop {
        ui.app.poll_panels(&ui.ctx);
        let output = ui.frame(vec![]);
        if paints_text(&output, "Synthetic Library", SCREEN) {
            break output;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "synthetic library never appeared"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    };
    click(&mut ui, title(row(&output, "Lead")), Modifiers::NONE);
    let output = ui.frame(vec![]);
    let mut folder = None;
    for entry in &output.shapes {
        if let Shape::Text(text) = &entry.shape
            && text.galley.text() == "Synthetic Library"
        {
            folder = Some(text.visual_bounding_rect().center());
        }
    }
    click(&mut ui, folder.unwrap(), Modifiers::NONE);
    assert!(ui.app.browser.files_have_focus(&ui.ctx));
    let stamp = ui.workspace().session.stamp();
    group_key(&mut ui, false);
    group_key(&mut ui, true);
    assert_eq!(ui.workspace().session.stamp(), stamp);

    let output = ui.frame(vec![]);
    click(&mut ui, row(&output, "Master").center(), Modifiers::NONE);
    assert!(ui.workspace().arrangement.master_selected);
    group_key(&mut ui, false);
    assert_eq!(ui.workspace().session.stamp(), stamp);
}

#[test]
fn vertical_clip_drag_follows_displayed_group_children() {
    let mut ui = project(json!([
        {"type":3, "name":"Group"},
        {"type":1, "name":"First", "groupId":0, "midiClips":[
            {"name":"Phrase", "startBeat":2, "lengthBeats":2, "notes":[]}
        ]},
        {"type":1, "name":"Outside"},
        {"type":1, "name":"Last", "groupId":0}
    ]));
    let output = ui.frame(vec![]);
    ui_order(&output, &["Group", "First", "Last", "Outside"]);
    let before = manifest(&ui).clone();
    let source = row(&output, "Phrase").center();
    let destination = pos2(source.x, row(&output, "Last").center().y);
    press(&mut ui, source);
    ui.frame(vec![Event::PointerMoved(destination)]);
    ui.frame(vec![pointer(destination, false)]);
    assert_eq!(
        track(manifest(&ui), "Last")["midiClips"][0]["name"],
        "Phrase"
    );
    assert_eq!(
        track(manifest(&ui), "Last")["midiClips"][0]["startBeat"],
        2.0
    );
    assert!(crate::song::array(&track(manifest(&ui), "First")["midiClips"]).is_empty());
    assert!(crate::song::array(&track(manifest(&ui), "Outside")["midiClips"]).is_empty());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);
}

fn track_key(ui: &mut Harness, pressed: egui::Key, modifiers: Modifiers) {
    ui.frame_with_modifiers(vec![key(pressed, modifiers, false)], modifiers);
    ui.frame(vec![Event::Key {
        key: pressed,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers,
    }]);
}

fn names(ui: &Harness) -> Vec<&str> {
    crate::song::array(&manifest(ui)["tracks"])
        .iter()
        .map(|track| track["name"].as_str().unwrap())
        .collect()
}

#[test]
fn header_selection_range_add_remove_and_select_all_drive_atomic_track_edits() {
    let mut ui = project(json!([
        {"type":1,"name":"Alpha"},
        {"type":0,"name":"Bravo"},
        {"type":1,"name":"Charlie"},
        {"type":1,"name":"Delta"},
        {"type":2,"name":"Room","returnIndex":0}
    ]));
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    click(&mut ui, title(row(&initial, "Alpha")), Modifiers::NONE);
    click(
        &mut ui,
        title(row(&initial, "Charlie")),
        Modifiers {
            shift: true,
            ..Modifiers::NONE
        },
    );
    click(&mut ui, title(row(&initial, "Bravo")), command());
    click(&mut ui, title(row(&initial, "Delta")), command());
    track_key(&mut ui, egui::Key::D, command());
    assert_eq!(
        names(&ui),
        [
            "Alpha", "Bravo", "Charlie", "Delta", "Alpha", "Charlie", "Delta", "Room"
        ],
    );
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
    assert!(!ui.workspace().session.can_undo());

    let output = ui.frame(vec![]);
    click(&mut ui, title(row(&output, "Bravo")), Modifiers::NONE);
    track_key(&mut ui, egui::Key::A, command());
    track_key(&mut ui, egui::Key::Delete, Modifiers::NONE);
    assert_eq!(names(&ui), ["Room"]);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
}

#[test]
fn header_copy_cut_paste_keep_focus_and_leave_clip_delete_on_its_own_path() {
    let mut ui = project(json!([
        {"type":3,"name":"Folder"},
        {"type":1,"name":"Lead","groupId":0,"midiClips":[
            {"name":"Phrase","startBeat":2,"lengthBeats":4,"notes":[]}
        ]},
        {"type":0,"name":"Anchor"}
    ]));
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    click(&mut ui, title(row(&initial, "Folder")), Modifiers::NONE);
    ui.frame(vec![Event::Copy]);
    assert!(!ui.workspace().session.can_undo());
    click(&mut ui, title(row(&initial, "Anchor")), Modifiers::NONE);
    ui.frame(vec![Event::Paste(String::new())]);
    assert_eq!(names(&ui), ["Folder", "Lead", "Anchor", "Folder", "Lead"]);
    assert_eq!(manifest(&ui)["tracks"][4]["groupId"], 3);
    assert_eq!(
        manifest(&ui)["tracks"][4]["midiClips"],
        before["tracks"][1]["midiClips"]
    );
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);

    let restored = ui.frame(vec![]);
    click(&mut ui, title(row(&restored, "Folder")), Modifiers::NONE);
    track_key(&mut ui, egui::Key::X, command());
    assert_eq!(names(&ui), ["Anchor"]);
    track_key(&mut ui, egui::Key::V, command());
    assert_eq!(names(&ui), ["Anchor", "Folder", "Lead"]);
    assert_eq!(manifest(&ui)["tracks"][2]["groupId"], 1);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(names(&ui), ["Anchor"]);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);

    let output = ui.frame(vec![]);
    let (clip, node) = control(&output, "Phrase");
    click(&mut ui, bounds(node).center(), Modifiers::NONE);
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target: clip,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    track_key(&mut ui, egui::Key::Delete, Modifiers::NONE);
    assert_eq!(names(&ui), ["Folder", "Lead", "Anchor"]);
    assert_eq!(manifest(&ui)["tracks"][1]["midiClips"], json!([]));
}

/// Track headers take the edit keys as they are bound (Nota MainWindow.Input.cs 436–444).
#[test]
fn f2154_focused_track_headers_take_rebound_edit_keys() {
    let mut ui = project(json!([
        {"type":1,"name":"Lead"}, {"type":0,"name":"Anchor"}
    ]));
    let keys = [
        ("edit.copy", egui::Key::F5),
        ("edit.cut", egui::Key::F6),
        ("edit.paste", egui::Key::F7),
        ("edit.duplicate", egui::Key::F8),
        ("edit.delete", egui::Key::F9),
        ("edit.selectAll", egui::Key::F3),
    ];
    let shortcuts: serde_json::Map<_, _> = keys
        .iter()
        .map(|&(id, key)| {
            let binding = egui::KeyboardShortcut::new(Modifiers::NONE, key);
            (id.to_owned(), json!(binding))
        })
        .collect();
    ui.app.settings.current = serde_json::from_value(json!({"shortcuts":shortcuts})).unwrap();
    let output = ui.frame(vec![]);
    // The menu shows the keys as they are bound (MenuKit.cs 42-65).
    let menu = right_click(&mut ui, title(row(&output, "Lead")));
    let nodes = menu.platform_output.accesskit_update.unwrap().nodes;
    for (label, key) in [
        ("Copy tracks", "F5"),
        ("Cut tracks", "F6"),
        ("Paste tracks", "F7"),
        ("Duplicate tracks", "F8"),
        // The second key, Delete, is the one shown and stays as it was.
        ("Delete tracks", "Delete"),
    ] {
        let item = nodes.iter().find(|(_, node)| node.label() == Some(label));
        assert_eq!(item.unwrap().1.keyboard_shortcut(), Some(key), "{label}");
    }
    track_key(&mut ui, egui::Key::Escape, Modifiers::NONE);
    click(&mut ui, title(row(&output, "Lead")), Modifiers::NONE);

    for (default, modifiers) in [
        (egui::Key::D, command()),
        (egui::Key::X, command()),
        // The second key, Delete, stays as it was.
        (egui::Key::Backspace, Modifiers::NONE),
    ] {
        track_key(&mut ui, default, modifiers);
        assert_eq!(names(&ui), ["Lead", "Anchor"], "{default:?}");
    }
    track_key(&mut ui, egui::Key::F8, Modifiers::NONE);
    assert_eq!(names(&ui), ["Lead", "Lead", "Anchor"]);
    track_key(&mut ui, egui::Key::F9, Modifiers::NONE);
    assert_eq!(names(&ui), ["Lead", "Anchor"]);

    let output = ui.frame(vec![]);
    click(&mut ui, title(row(&output, "Lead")), Modifiers::NONE);
    track_key(&mut ui, egui::Key::F6, Modifiers::NONE);
    assert_eq!(names(&ui), ["Anchor"]);
    track_key(&mut ui, egui::Key::F7, Modifiers::NONE);
    assert_eq!(names(&ui), ["Anchor", "Lead"]);
    track_key(&mut ui, egui::Key::F3, Modifiers::NONE);
    track_key(&mut ui, egui::Key::F5, Modifiers::NONE);
    track_key(&mut ui, egui::Key::F9, Modifiers::NONE);
    assert_eq!(names(&ui), [""; 0]);
}

fn right_click(ui: &mut Harness, pos: Pos2) -> FullOutput {
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    ui.frame(vec![])
}

#[test]
fn f1933_track_header_menu_orders_actions_and_deletes_the_captioned_selection() {
    let mut ui = project(json!([
        {"type":0,"name":"Outside"},
        {"type":1,"name":"Lead","colorIndex":2},
        {"type":0,"name":"Vocals"}
    ]));
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    let outside = title(row(&initial, "Outside"));
    let lead = title(row(&initial, "Lead"));
    let vocals = title(row(&initial, "Vocals"));
    click(&mut ui, outside, Modifiers::NONE);
    let menu = right_click(&mut ui, vocals);
    let text = |label| {
        menu.shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => Some(text),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu text {label}"))
    };
    let ordered = [
        // The badge beside the name (ArrangementView.cs 3026, ArrangementView.Tracks.cs 222-228).
        "Audio · 3",
        "Track height",
        "Rename track…",
        // The item names the track's input by its short label (ArrangementView.cs:2931-2957).
        "Record input · In 1/2",
        "Automation lane",
        "Live freeze",
        "Add track",
        "Group tracks",
        "Copy tracks",
        "Cut tracks",
        "Paste tracks",
        "Duplicate tracks",
        "Delete tracks",
    ];
    for labels in ordered.windows(2) {
        assert!(text(labels[0]).pos.y < text(labels[1]).pos.y, "{labels:?}");
    }
    let group_key = ui
        .app
        .settings
        .current
        .label(&ui.ctx, crate::settings::Shortcut::GroupTracks);
    assert!(!group_key.is_empty());
    assert!((text("Group tracks").pos.y - text(&group_key).pos.y).abs() < 4.0);
    let danger = text("Delete tracks");
    assert_eq!(
        danger
            .override_text_color
            .unwrap_or(danger.galley.job.sections[0].format.color),
        crate::theme::color(crate::theme::DANGER),
    );

    track_key(&mut ui, egui::Key::Escape, Modifiers::NONE);
    let menu = right_click(&mut ui, lead);
    assert!(menu.shapes.iter().any(
        |shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "Instrument · 2")
    ));
    assert!(menu.shapes.iter().any(|shape|
        matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "MIDI from · None")));
    track_key(&mut ui, egui::Key::Escape, Modifiers::NONE);

    click(&mut ui, vocals, command());
    let selection = right_click(&mut ui, vocals);
    assert!(selection.shapes.iter().any(
        |shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "2 tracks")
    ));
    click(
        &mut ui,
        bounds(control(&selection, "Delete tracks").1).center(),
        Modifiers::NONE,
    );
    assert_eq!(names(&ui), ["Outside"]);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
}

#[test]
fn f1933_show_in_modular_opens_the_clicked_tracks_diagram_from_global() {
    let mut ui = project(json!([
        {"type":0,"name":"Outside"},
        {"type":1,"name":"Lead","devices":[{"name":"Lead Gain","builtinKind":4}]}
    ]));
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    let outside = ui.workspace().session.track_id(0).unwrap();
    let lead = ui.workspace().session.track_id(1).unwrap();
    click(
        &mut ui,
        bounds(control(&initial, "Modular").1).center(),
        Modifiers::NONE,
    );
    for (view, view_label) in [
        (crate::View::Arrangement, "Arrangement"),
        (crate::View::Session, "Session"),
    ] {
        ui.app.dispatch(Action::SelectTrack(outside), &ui.ctx);
        let frame = ui.frame(vec![]);
        click(
            &mut ui,
            bounds(control(&frame, "Routing graph").1).center(),
            Modifiers::NONE,
        );
        let global = ui.frame(vec![]);
        control(&global, "Outside · Output");

        click(
            &mut ui,
            bounds(control(&global, view_label).1).center(),
            Modifiers::NONE,
        );
        assert!(ui.app.view == view);
        let headers = ui.frame(vec![]);
        let header = row(&headers, "Lead");
        let menu = right_click(
            &mut ui,
            if view == crate::View::Arrangement {
                title(header)
            } else {
                header.center()
            },
        );
        click(
            &mut ui,
            bounds(control(&menu, "Show in Modular").1).center(),
            Modifiers::NONE,
        );
        let track = ui.frame(vec![]);
        control(&track, "Bypass Lead Gain");
        assert!(
            !track
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Outside · Output"),)
        );
        assert_eq!(ui.workspace().selected_track(), Some(lead));
    }
    assert_eq!(manifest(&ui), &before);
}

#[test]
fn f1933_ungroup_keeps_the_open_menus_target_and_consumes_focused_space() {
    let mut ui = project(json!([
        {"type":3,"name":"Folder A"},
        {"type":1,"name":"Lead A","groupId":0},
        {"type":3,"name":"Folder B"},
        {"type":1,"name":"Lead B","groupId":2}
    ]));
    let initial = ui.frame(vec![]);
    right_click(&mut ui, title(row(&initial, "Folder A")));
    let other = ui.workspace().session.track_id(2).unwrap();
    ui.app.dispatch(Action::SelectTrack(other), &ui.ctx);
    let menu = ui.frame(vec![]);
    assert_eq!(ui.workspace().selected_track(), Some(other));
    assert!(paints(&menu, |shape, _| matches!(
        // ArrangementView.cs 3026, ArrangementView.Tracks.cs 222-228.
        shape, Shape::Text(text) if text.galley.text() == "Group · 1"
    )));
    let ungroup = control(&menu, "Ungroup").0;
    let focused = ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target: ungroup,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    assert_eq!(
        focused.platform_output.accesskit_update.unwrap().focus,
        ungroup
    );
    assert!(crate::workspace_ui::project_control_focused(&ui.ctx));

    let _ = ui.ctx.run(
        egui::RawInput {
            events: vec![key(egui::Key::Space, Modifiers::NONE, false)],
            screen_rect: Some(ui.screen),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            ui.app.shortcuts(ctx, &mut actions);
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, Action::PlayStop))
            );
            ui.app.draw(ctx, &mut actions);
            for action in actions {
                ui.app.dispatch(action, ctx);
            }
        },
    );
    assert_eq!(names(&ui), ["Lead A", "Folder B", "Lead B"]);
    assert_eq!(parent(manifest(&ui), "Lead A"), None);
    assert_eq!(parent(manifest(&ui), "Lead B"), Some("Folder B"));
}

#[test]
fn f1933_rename_shortcut_uses_the_open_menus_single_track() {
    let mut ui = project(json!([
        {"type":0,"name":"Vocals"},
        {"type":1,"name":"Lead"}
    ]));
    let before = manifest(&ui).clone();
    let initial = ui.frame(vec![]);
    let vocals = title(row(&initial, "Vocals"));
    let lead = title(row(&initial, "Lead"));
    let vocals_id = ui.workspace().session.track_id(0).unwrap();
    let lead_id = ui.workspace().session.track_id(1).unwrap();

    click(&mut ui, vocals, Modifiers::NONE);
    click(&mut ui, lead, command());
    let menu = right_click(&mut ui, vocals);
    assert!(paints_text(&menu, "2 tracks", ui.screen));
    track_key(&mut ui, egui::Key::F2, Modifiers::NONE);
    assert!(ui.app.modal.is_none());
    assert!(egui::Popup::is_any_open(&ui.ctx));
    track_key(&mut ui, egui::Key::Escape, Modifiers::NONE);

    click(&mut ui, vocals, Modifiers::NONE);
    let menu = right_click(&mut ui, vocals);
    assert_eq!(
        control(&menu, "Rename track…").1.keyboard_shortcut(),
        Some("F2")
    );
    ui.app.dispatch(Action::SelectTrack(lead_id), &ui.ctx);
    assert_eq!(ui.workspace().selected_track(), Some(lead_id));
    track_key(&mut ui, egui::Key::F2, Modifiers::NONE);
    assert!(
        matches!(&ui.app.modal, Some(crate::Modal::Rename {track, value, ..})
        if *track == vocals_id && value == "Vocals")
    );
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    assert_eq!(manifest(&ui), &before);
}

#[test]
fn f1933_undo_and_rename_together_cannot_rename_a_different_track() {
    let mut ui = project(json!([{"type":0,"name":"Existing"}]));
    let existing = ui.workspace().session.track_id(0).unwrap();
    let stamp = ui.workspace().session.stamp();
    ui.app.dispatch(
        Action::AddTrack(
            stamp,
            AddTrack {
                kind: add_track::NewTrack::Audio,
                after: Some(existing),
            },
        ),
        &ui.ctx,
    );
    let added = ui.workspace().session.track_id(1).unwrap();
    let title_text = ui.workspace().song.track(added).unwrap().title.clone();
    let output = ui.frame(vec![]);
    right_click(&mut ui, title(row(&output, &title_text)));
    assert!(egui::Popup::is_any_open(&ui.ctx));
    ui.app.dispatch(Action::SelectTrack(existing), &ui.ctx);

    ui.frame_with_modifiers(
        vec![
            key(egui::Key::Z, command(), false),
            key(egui::Key::F2, Modifiers::NONE, false),
        ],
        command(),
    );
    assert_eq!(names(&ui), ["Existing"]);
    assert!(ui.app.modal.is_none());
    assert!(!egui::Popup::is_any_open(&ui.ctx));

    ui.frame_with_modifiers(
        vec![
            Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: command(),
            },
            Event::Key {
                key: egui::Key::F2,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
        Modifiers::NONE,
    );
    track_key(&mut ui, egui::Key::F2, Modifiers::NONE);
    assert!(
        matches!(&ui.app.modal, Some(crate::Modal::Rename {track, value, ..})
        if *track == existing && value == "Existing")
    );
}

#[test]
fn f1933_short_viewport_scrollbar_trough_leaves_delete_reachable() {
    let mut ui = project(json!([{"type":0,"name":"Vocals"}]));
    ui.screen = Rect::from_min_size(Pos2::ZERO, vec2(760.0, 310.0));
    ui.ctx
        .style_mut(|style| style.spacing.scroll.floating = false);
    let frame = |ui: &mut Harness, events| {
        ui.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(ui.screen),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                ui.app.timeline(ctx, &mut actions);
                for action in actions {
                    ui.app.dispatch(action, ctx);
                }
            },
        )
    };
    let initial = frame(&mut ui, vec![]);
    let anchor = title(row(&initial, "Vocals"));
    for pressed in [true, false] {
        frame(
            &mut ui,
            vec![
                Event::PointerMoved(anchor),
                Event::PointerButton {
                    pos: anchor,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    let menu = frame(&mut ui, vec![]);
    assert!(egui::Popup::is_any_open(&ui.ctx));
    assert!(!paints_text(&menu, "Delete tracks", ui.screen));
    let trough = menu
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Rect(shape)
                if (shape.rect.height() - 286.0).abs() < 2.0
                    && shape.rect.width() > 1.0
                    && shape.rect.width() < 24.0 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("the painted scrollbar trough");
    let scroll = pos2(trough.center().x, trough.bottom() - 3.0);
    frame(&mut ui, vec![Event::PointerMoved(scroll)]);
    for pressed in [true, false] {
        frame(&mut ui, vec![pointer(scroll, pressed)]);
    }

    let end = frame(&mut ui, vec![]);
    assert!(egui::Popup::is_any_open(&ui.ctx));
    assert!(paints_text(&end, "Delete tracks", ui.screen));
    let delete = bounds(control(&end, "Delete tracks").1).center();
    frame(
        &mut ui,
        vec![Event::PointerMoved(delete), pointer(delete, true)],
    );
    frame(&mut ui, vec![pointer(delete, false)]);
    assert!(!egui::Popup::is_any_open(&ui.ctx));
    assert!(names(&ui).is_empty());
}

#[test]
fn f1933_session_header_delete_targets_the_group_and_is_undoable() {
    let mut ui = project(json!([
        {"type":0,"name":"Outside"},
        {"type":3,"name":"Folder","colorIndex":2},
        {"type":1,"name":"Lead","groupId":1}
    ]));
    ui.app.view = crate::View::Session;
    let before = manifest(&ui).clone();
    let initial = ui.frame(vec![]);
    let group = row(&initial, "Folder").center();
    let menu = right_click(&mut ui, group);
    // SessionView.Grid.cs 1146.
    for label in ["Group · 2", "Rename track…", "Add track"] {
        assert!(
            paints(&menu, |shape, _| matches!(
                shape, Shape::Text(text) if text.galley.text() == label
            )),
            "{label}"
        );
    }
    let delete = bounds(control(&menu, "Delete group and its tracks").1).center();
    click(&mut ui, delete, Modifiers::NONE);
    assert_eq!(names(&ui), ["Outside"]);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
}

#[test]
fn f1933_header_colors_store_shades_for_a_selection_and_undo_together() {
    let mut ui = project(json!([
        {"type":1,"name":"First","colorIndex":2},
        {"type":1,"name":"Second","colorIndex":0},
        {"type":0,"name":"Outside"}
    ]));
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    click(&mut ui, title(row(&initial, "First")), Modifiers::NONE);
    let second = title(row(&initial, "Second"));
    click(&mut ui, second, command());
    let choices = right_click(&mut ui, second);
    use egui::accesskit::{Action, ActionRequest, Role, Toggled};
    let tree = choices.platform_output.accesskit_update.as_ref().unwrap();
    let palette: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.role() == Role::Button
                && node
                    .label()
                    .is_some_and(|name| name.starts_with("Color ") || name == "Automatic")
        })
        .collect();
    assert_eq!(palette.len(), 28);
    assert!(
        palette
            .iter()
            .all(|(_, node)| node.toggled() == Some(Toggled::False))
    );
    let first_color = bounds(control(&choices, "Color 1").1);
    let auto = bounds(control(&choices, "Automatic").1);
    assert!(auto.right() - first_color.left() < 240.0);

    let (light, _) = control(&choices, "Color 9 (Light)");
    ui.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: light,
        action: Action::Focus,
        data: None,
    })]);
    track_key(&mut ui, egui::Key::ArrowDown, Modifiers::NONE);
    track_key(&mut ui, egui::Key::Enter, Modifiers::NONE);
    assert_eq!(manifest(&ui)["tracks"][0]["colorIndex"], 26);
    assert_eq!(manifest(&ui)["tracks"][1]["colorIndex"], 26);
    assert_eq!(manifest(&ui)["tracks"][2], before["tracks"][2]);

    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("colors.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["colorIndex"], 26);
    assert_eq!(reopened.manifest()["tracks"][1]["colorIndex"], 26);

    let choices = right_click(&mut ui, second);
    let (_, selected) = control(&choices, "Color 9 (Dark)");
    assert_eq!(selected.toggled(), Some(Toggled::True));
    let auto = bounds(control(&choices, "Automatic").1).center();
    click(&mut ui, auto, Modifiers::NONE);
    for track in &manifest(&ui)["tracks"].as_array().unwrap()[..2] {
        assert_eq!(track["colorIndex"].as_i64().unwrap_or(-1), -1);
    }
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui)["tracks"][0]["colorIndex"], 26);
    assert_eq!(manifest(&ui)["tracks"][1]["colorIndex"], 26);
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
}

#[path = "freeze_tests.rs"]
mod freeze_tests;

#[path = "track_input_menu_tests.rs"]
mod track_input_menu;

#[test]
fn f1933_the_arrangement_master_menu_opens_with_its_name() {
    let mut ui = project(json!([{"type":0,"name":"Vocals"}]));
    let initial = ui.frame(vec![]);
    let master = row(&initial, "Master").center();
    right_click(&mut ui, master);
    let menu = ui.frame(vec![]);
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    let header = tree
        .nodes
        .iter()
        .find(|(_, node)| node.value() == Some("Master · Master"))
        .map(|(_, node)| bounds(node))
        .expect("the menu's header");
    assert!(paints(&menu, |shape, _| matches!(
        shape, Shape::Text(text)
            if text.galley.text() == "Track height" && text.pos.y > header.bottom()
    )));
}

#[test]
fn f1933_the_master_can_be_renamed_from_its_menu() {
    let mut ui = project(json!([{"type":0,"name":"Vocals"}]));
    let before = manifest(&ui).clone();
    let initial = ui.frame(vec![]);
    right_click(&mut ui, row(&initial, "Master").center());
    let menu = ui.frame(vec![]);
    let rename = bounds(control(&menu, "Rename track…").1).center();
    click(&mut ui, rename, Modifiers::NONE);
    ui.frame(vec![]);
    ui.frame_with_modifiers(vec![key(egui::Key::A, command(), false)], command());
    ui.frame(vec![Event::Text("Mixdown".into())]);
    track_key(&mut ui, egui::Key::Enter, Modifiers::NONE);
    assert_eq!(manifest(&ui)["master"]["name"], "Mixdown");
    assert_eq!(manifest(&ui)["tracks"], before["tracks"]);

    let named = ui.frame(vec![]);
    right_click(&mut ui, row(&named, "Mixdown").center());
    let menu = ui.frame(vec![]);
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    let header = Some("Mixdown · Master");
    assert!(tree.nodes.iter().any(|(_, node)| node.value() == header));
    let swatch = bounds(control(&menu, "Color 9 (Light)").1).center();
    click(&mut ui, swatch, Modifiers::NONE);
    assert_eq!(manifest(&ui)["master"]["colorIndex"], 25);
    track_key(&mut ui, egui::Key::Z, command());
    assert!(manifest(&ui)["master"]["colorIndex"].is_null());

    let session = &ui.workspace().session;
    let (_, title) = crate::devices_editor::device_owner(session, TrackId::MASTER).unwrap();
    assert_eq!(title, "Mixdown");
    track_key(&mut ui, egui::Key::Z, command());
    assert_eq!(manifest(&ui), &before);
}
