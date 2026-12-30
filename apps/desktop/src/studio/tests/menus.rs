// SPDX-License-Identifier: AGPL-3.0-only

use super::transfer::Grid;
use super::*;
use crate::settings::Shortcut;
use crate::theme::{DANGER, color, track_color};
use egui::{Event, FullOutput, Key, Modifiers, Shape};

const CLIP: &str = "Lead · Keys · Scene 1";

fn shapes(output: &FullOutput) -> Vec<&Shape> {
    fn flatten<'a>(shape: &'a Shape, all: &mut Vec<&'a Shape>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| flatten(shape, all)),
            shape => all.push(shape),
        }
    }
    let mut all = Vec::new();
    for shape in &output.shapes {
        flatten(&shape.shape, &mut all);
    }
    all
}

/// The last painted text wins: a menu lies over the grid that repeats some of its words.
fn text<'a>(output: &'a FullOutput, label: &str) -> &'a egui::epaint::TextShape {
    shapes(output)
        .into_iter()
        .rev()
        .find_map(|shape| match shape {
            Shape::Text(text) if text.galley.text() == label => Some(text),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing painted text {label}"))
}

fn ink(text: &egui::epaint::TextShape) -> egui::Color32 {
    text.override_text_color
        .unwrap_or(text.galley.job.sections[0].format.color)
}

impl Grid {
    fn menu_of(&mut self, cell: &str) -> FullOutput {
        self.open_menu(cell);
        self.output(vec![], Modifiers::NONE);
        self.output(vec![], Modifiers::NONE)
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.output(
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        self.output(vec![], Modifiers::NONE);
    }

    fn pick(&mut self, cell: &str) {
        self.click(cell);
        self.output(vec![], Modifiers::NONE);
    }

    fn slots(&self, track: usize) -> Vec<(u64, String)> {
        array(&self.session().document().manifest()["tracks"][track]["sessionSlots"])
            .iter()
            .map(|slot| {
                (
                    slot["scene"].as_u64().unwrap_or(0),
                    slot["name"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    fn undo(&mut self) {
        self.app.dispatch(crate::Action::Undo, &self.ctx.clone());
        self.output(vec![], Modifiers::NONE);
    }
}

fn assert_rows(output: &FullOutput, rows: &[&str]) {
    let y: Vec<_> = rows.iter().map(|row| text(output, row).pos.y).collect();
    assert!(
        y.windows(2).all(|pair| pair[0] < pair[1]),
        "{rows:?}: {y:?}"
    );
}

fn assert_keys(grid: &Grid, output: &FullOutput, keys: &[(&str, Shortcut)]) {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    for &(label, id) in keys {
        let shown = grid.app.settings.current.label(&grid.ctx, id);
        assert!(!shown.is_empty(), "{label}");
        assert_eq!(
            control(tree, label).1.keyboard_shortcut(),
            Some(shown.as_str()),
            "{label}"
        );
        let row = text(output, label).pos.y;
        assert!(
            shapes(output).into_iter().any(|shape| matches!(shape,
                Shape::Text(key) if key.galley.text() == shown && (key.pos.y - row).abs() < 6.)),
            "{label} {shown}"
        );
    }
}

fn assert_separated(output: &FullOutput, above: &str, below: &str) {
    let (top, bottom) = (text(output, above).pos, text(output, below).pos);
    assert!(
        shapes(output).into_iter().any(|shape| matches!(shape,
            Shape::LineSegment { points, .. }
                if points[0].y == points[1].y
                    && points[0].x <= top.x
                    && points[1].x > top.x + 60.
                    && (top.y..bottom.y).contains(&points[0].y))),
        "no rule between {above} and {below}"
    );
}

#[test]
fn f1933_slot_menu_names_the_clip_and_groups_its_commands() {
    let mut grid = Grid::new();
    let menu = grid.menu_of(CLIP);
    let badge = text(&menu, "Keys · Scene 1");
    let name = text(&menu, "Lead");
    assert!((badge.pos.y - name.pos.y).abs() < 6., "one header row");
    let delete = text(&menu, "Delete clip");
    assert_eq!(ink(delete), color(DANGER));
    assert!(
        shapes(&menu).into_iter().any(|shape| matches!(shape,
            Shape::Path(line) if line.stroke.color == egui::epaint::ColorMode::Solid(color(DANGER))
                && line.visual_bounding_rect().right() < delete.pos.x)),
        "the icon shares the ink"
    );
    let (left, right) = (name.pos.x, badge.pos.x + badge.galley.size().x);
    let shown = text(&menu, "Ctrl+D");
    assert!(
        (right - (shown.pos.x + shown.galley.size().x)).abs() < 12.,
        "the badge lines up with the shortcut column"
    );
    assert!(
        shapes(&menu).into_iter().any(|shape| matches!(shape,
            Shape::Rect(chip) if chip.fill == track_color(0)
                && chip.rect.size() == egui::vec2(8., 8.)
                && chip.rect.right() < left
                && chip.rect.y_range().contains(name.pos.y + name.galley.size().y / 2.))),
        "the track's colour before the name"
    );
    assert_rows(
        &menu,
        &[
            "Lead",
            "Launch",
            "Edit",
            "Rename",
            "Double length",
            "Bypass follow actions",
            "Copy to Arrangement",
            "Copy",
            "Cut",
            "Paste and replace",
            "Duplicate below",
            "Delete clip",
        ],
    );
    for (above, below) in [
        ("Lead", "Launch"),
        ("Rename", "Double length"),
        ("Halve length", "Bypass follow actions"),
        ("Bypass follow actions", "Copy to Arrangement"),
        ("Copy to Arrangement", "Copy"),
        ("Duplicate below", "Delete clip"),
    ] {
        assert_separated(&menu, above, below);
    }
    assert_keys(
        &grid,
        &menu,
        &[
            ("Rename", Shortcut::Rename),
            ("Copy to Arrangement", Shortcut::EditCopyAcross),
            ("Copy", Shortcut::EditCopy),
            ("Cut", Shortcut::EditCut),
            ("Paste and replace", Shortcut::EditPaste),
            ("Duplicate below", Shortcut::EditDuplicate),
        ],
    );
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    assert_eq!(
        control(tree, "Delete clip").1.keyboard_shortcut(),
        Some(if cfg!(target_os = "macos") {
            "⌫"
        } else {
            "Delete"
        })
    );
}

#[test]
fn f1933_empty_slot_menu_creates_records_and_pastes_without_a_header() {
    let mut grid = Grid::new();
    let menu = grid.menu_of("Edit slot on Keys in scene 3");
    assert_rows(
        &menu,
        &[
            "New MIDI clip",
            "Record here",
            "Remove stop button",
            "Paste",
        ],
    );
    assert_separated(&menu, "Remove stop button", "Paste");
    assert!(shapes(&menu).into_iter().all(
        |shape| !matches!(shape, Shape::Text(text) if text.galley.text() == "Keys · Scene 3")
    ));
}

#[test]
fn f1933_scene_menu_names_the_scene_and_groups_its_commands() {
    let mut grid = Grid::new();
    let menu = grid.menu_of("Edit scene 1");
    let badge = text(&menu, "Scene 1");
    let name = text(&menu, "Opening");
    assert!((badge.pos.y - name.pos.y).abs() < 6. && badge.pos.x > name.pos.x);
    assert_eq!(ink(text(&menu, "Delete scene")), color(DANGER));
    assert_rows(
        &menu,
        &[
            "Opening",
            "Launch scene",
            "Stop scene",
            "Rename",
            "Insert scene below",
            "Capture playing clips below",
            "Copy scene to Arrangement",
            "Duplicate scene",
            "Delete scene",
        ],
    );
    for (above, below) in [
        ("Opening", "Launch scene"),
        ("Rename", "Insert scene below"),
        ("Copy scene to Arrangement", "Duplicate scene"),
        ("Duplicate scene", "Delete scene"),
    ] {
        assert_separated(&menu, above, below);
    }
    assert_keys(
        &grid,
        &menu,
        &[
            ("Launch scene", Shortcut::LaunchScene),
            ("Rename", Shortcut::Rename),
            ("Insert scene below", Shortcut::InsertScene),
            ("Copy scene to Arrangement", Shortcut::EditCopyAcross),
            ("Duplicate scene", Shortcut::EditDuplicate),
        ],
    );
}

#[test]
fn f1933_the_shown_keys_edit_the_selected_clip_and_scene() {
    let mut grid = Grid::new();
    let before = grid.session().document().manifest().clone();
    grid.pick(CLIP);
    grid.key(Key::D, Modifiers::COMMAND);
    assert_eq!(
        grid.slots(0),
        [(0, "Lead".into()), (1, "Lead".into())],
        "duplicates below"
    );
    assert_eq!(
        grid.app.studio.selected_clip_slot(grid.session()),
        Some((grid.session().track_id(0).unwrap(), 1)),
        "and selects the copy"
    );
    grid.key(Key::Delete, Modifiers::NONE);
    assert_eq!(grid.slots(0), [(0, "Lead".into())]);
    grid.undo();
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &before);

    grid.pick(CLIP);
    grid.output(vec![Event::Cut], Modifiers::COMMAND);
    grid.pick("Pad · Bass · Scene 2");
    grid.output(vec![Event::Paste("text".into())], Modifiers::COMMAND);
    grid.output(vec![], Modifiers::NONE);
    assert_eq!(grid.slots(0), []);
    assert_eq!(grid.slots(1), [(1, "Lead".into())]);
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &before);

    grid.pick(CLIP);
    grid.key(Key::F2, Modifiers::NONE);
    let editor = grid.output(vec![], Modifiers::NONE);
    text(&editor, "Keys · Scene 1");
    assert!(
        crate::focused_text(&grid.ctx).is_some(),
        "the clip's name is ready to type"
    );
    assert!(grid.app.modal.is_none(), "the track keeps its name");
    grid.key(Key::Escape, Modifiers::NONE);

    let scene = SessionSelection::Scene(0);
    let session = &grid.app.workspace.as_ref().unwrap().session;
    grid.app.studio.set_session_selection(session, scene);
    grid.key(Key::I, Modifiers::COMMAND);
    assert_eq!(grid.session().document().manifest()["sceneCount"], 4);
    assert_eq!(grid.slots(0), [(0, "Lead".into())], "inserted below");
    assert_eq!(
        grid.app.studio.session_selection(grid.session()),
        Some(SessionSelection::Scene(1))
    );
    grid.key(Key::Backspace, Modifiers::NONE);
    assert_eq!(grid.session().document().manifest()["sceneCount"], 3);
    grid.undo();
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &before);
}

#[test]
fn f1933_edit_keys_leave_the_clip_alone_while_another_control_has_focus() {
    let mut grid = Grid::new();
    let before = grid.session().stamp();
    grid.pick(CLIP);
    let tree = grid.output(vec![], Modifiers::NONE);
    let stop = control(
        tree.platform_output.accesskit_update.as_ref().unwrap(),
        "Scenes down",
    )
    .0;
    grid.output(
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target: stop,
            data: None,
        })],
        Modifiers::NONE,
    );
    grid.key(Key::Delete, Modifiers::NONE);
    grid.key(Key::D, Modifiers::COMMAND);
    assert_eq!(grid.session().stamp(), before);
}

#[test]
fn f1933_menus_show_the_keys_the_user_chose() {
    let mut grid = Grid::new();
    grid.app.settings.current = serde_json::from_value(json!({
        "shortcuts": {"edit.duplicate": egui::KeyboardShortcut::new(Modifiers::ALT, Key::D)}
    }))
    .unwrap();
    let menu = grid.menu_of(CLIP);
    assert_keys(
        &grid,
        &menu,
        &[("Duplicate below", Shortcut::EditDuplicate)],
    );
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    assert_eq!(
        control(tree, "Duplicate below").1.keyboard_shortcut(),
        Some("Alt+D")
    );
}

#[test]
fn f1933_a_scene_pastes_only_clips_copied_in_the_arrangement() {
    use crate::arrangement::{ClipClipboardAction, ClipEdit};

    let disabled = |menu: &FullOutput| {
        let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
        control(tree, "Paste").1.is_disabled()
    };
    let mut grid = Grid::new();
    grid.pick(CLIP);
    grid.output(vec![Event::Copy], Modifiers::COMMAND);
    assert!(
        disabled(&grid.menu_of("Edit scene 1")),
        "a slot needs a slot"
    );
    grid.key(Key::Escape, Modifiers::NONE);

    let ctx = grid.ctx.clone();
    grid.pick(CLIP);
    grid.key(Key::C, Modifiers::COMMAND | Modifiers::SHIFT);
    grid.app.view = crate::View::Arrangement;
    let stamp = grid.session().stamp();
    for action in [
        crate::Action::ClipEdit(stamp, ClipEdit::SelectAll),
        crate::Action::ClipClipboard(ClipClipboardAction::Copy),
    ] {
        grid.app.dispatch(action, &ctx);
    }
    grid.app.view = crate::View::Session;
    let copied = grid.session().document().manifest().clone();

    let shown = grid.output(vec![], Modifiers::NONE);
    let tree = shown.platform_output.accesskit_update.as_ref().unwrap();
    grid.output(
        wheel(tree, "Edit scene 1", egui::vec2(0., -200.)),
        Modifiers::NONE,
    );
    grid.output(vec![], Modifiers::NONE);
    let menu = grid.menu_of("Edit scene 3");
    assert!(!disabled(&menu));
    assert_rows(
        &menu,
        &["Copy scene to Arrangement", "Paste", "Duplicate scene"],
    );
    assert_separated(&menu, "Copy scene to Arrangement", "Paste");
    assert_keys(&grid, &menu, &[("Paste", Shortcut::EditPaste)]);
    grid.click("Paste");
    grid.output(vec![], Modifiers::NONE);
    assert_eq!(grid.slots(0), [(0, "Lead".into()), (2, "Lead".into())]);
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &copied);

    let session = &grid.app.workspace.as_ref().unwrap().session;
    let scene = SessionSelection::Scene(1);
    grid.app.studio.set_session_selection(session, scene);
    grid.output(vec![Event::Paste("text".into())], Modifiers::COMMAND);
    grid.output(vec![], Modifiers::NONE);
    assert_eq!(grid.slots(0), [(0, "Lead".into()), (1, "Lead".into())]);
}

#[test]
fn f1933_an_empty_slot_sets_its_take_length_and_where_its_take_goes_next() {
    let mut grid = Grid::new();
    let slot = "Edit slot on Keys in scene 3";
    let before = grid.session().document().manifest().clone();
    let pick = |grid: &mut Grid, submenu: &str, row: &str| {
        grid.menu_of(slot);
        grid.click(submenu);
        grid.output(vec![], Modifiers::NONE);
        let open = grid.output(vec![], Modifiers::NONE);
        let tree = open.platform_output.accesskit_update.as_ref().unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == accesskit::Role::RadioButton && node.label() == Some(row)
            })
            .unwrap_or_else(|| panic!("Missing menu choice {row}"));
        grid.output(activate(*target), Modifiers::NONE);
        grid.output(vec![], Modifiers::NONE)
    };
    let saved =
        |grid: &Grid, rows: &str| grid.session().document().manifest()["tracks"][0][rows].clone();
    let menu = grid.menu_of(slot);
    assert_rows(
        &menu,
        &[
            "Remove stop button",
            "Take length",
            "When the take lands",
            "Paste",
        ],
    );
    text(&menu, "Global (Open)");
    text(&menu, "Off");
    grid.key(Key::Escape, Modifiers::NONE);

    let cell = pick(&mut grid, "Take length", "2 bars");
    assert_eq!(
        saved(&grid, "sessionTakeLengths"),
        json!([{"scene": 2, "mode": 2, "bars": 2, "beats": 0}])
    );
    text(&cell, "2 bars");
    let track = grid.session().track_id(0).unwrap();
    let picked = Some(SessionSelection::Slot { track, scene: 2 });
    assert_eq!(grid.app.studio.session_selection(grid.session()), picked);
    let cell = pick(&mut grid, "When the take lands", "Launch Opening");
    assert_eq!(
        saved(&grid, "sessionLandingRules"),
        json!([{"scene": 2, "action": 2, "targetScene": 0, "quantBeats": -1.0}])
    );
    text(&cell, "→ Opening");

    let menu = grid.menu_of(slot);
    text(&menu, "2 bars");
    grid.click("Take length");
    grid.output(vec![], Modifiers::NONE);
    let submenu = grid.output(vec![], Modifiers::NONE);
    let tree = submenu.platform_output.accesskit_update.as_ref().unwrap();
    let rows: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == accesskit::Role::RadioButton)
        .map(|(_, node)| (node.label().unwrap_or_default(), node.toggled()))
        .collect();
    assert_eq!(rows.len(), 8, "{rows:?}");
    for (label, toggled) in rows {
        let chosen = label == "2 bars";
        assert_eq!(toggled, Some(accesskit::Toggled::from(chosen)), "{label}");
    }
    grid.key(Key::Escape, Modifiers::NONE);

    grid.undo();
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &before);
    let cell = grid.output(vec![], Modifiers::NONE);
    let tree = cell.platform_output.accesskit_update.as_ref().unwrap();
    let box_rect = control(tree, slot).1.bounds().unwrap();
    let inside = |pos: egui::Pos2| {
        f64::from(pos.x) >= box_rect.x0
            && f64::from(pos.x) <= box_rect.x1
            && f64::from(pos.y) >= box_rect.y0
            && f64::from(pos.y) <= box_rect.y1
    };
    assert!(shapes(&cell).into_iter().all(|shape| !matches!(
        shape,
        Shape::Text(text) if text.galley.text() == "2 bars" && inside(text.pos)
    )));
}

#[test]
fn f1933_the_session_master_menu_names_it_and_adds_a_track() {
    let mut grid = Grid::new();
    let before = grid.session().document().manifest().clone();
    let menu = grid.menu_of("Master");
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    let header = Some("Master · Master");
    assert!(tree.nodes.iter().any(|(_, node)| node.value() == header));
    assert_rows(&menu, &["Master", "Add track"]);
    grid.click("Add track");
    grid.output(vec![], Modifiers::NONE);
    let submenu = grid.output(vec![], Modifiers::NONE);
    let tree = submenu.platform_output.accesskit_update.as_ref().unwrap();
    // The song has a track called "Audio", so the row to press must be the only one of its name.
    let row = Some("Instrument");
    let rows = tree.nodes.iter().filter(|(_, node)| node.label() == row);
    assert_eq!(rows.count(), 1);
    grid.click("Instrument");
    grid.output(vec![], Modifiers::NONE);
    let tracks = |grid: &Grid| {
        array(&grid.session().document().manifest()["tracks"])
            .iter()
            .map(|track| track["type"].as_u64())
            .collect::<Vec<_>>()
    };
    assert_eq!(tracks(&grid).len(), array(&before["tracks"]).len() + 1);
    assert_eq!(tracks(&grid).last(), Some(&Some(1)));
    grid.undo();
    assert_eq!(grid.session().document().manifest(), &before);
}

/// SessionView.Grid.cs 330-342 at ea4778c2.
#[test]
fn f2154_session_header_double_click_renames_the_track() {
    let mut grid = Grid::new();
    let at = grid.point("Bass");
    let press = |grid: &mut Grid| {
        for pressed in [true, false] {
            grid.output(
                vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                Modifiers::NONE,
            );
        }
        grid.output(vec![], Modifiers::NONE)
            .platform_output
            .accesskit_update
            .unwrap()
    };
    let named = |tree: &accesskit::TreeUpdate, name: &str| {
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
    };
    let once = press(&mut grid);
    assert!(!named(&once, "Rename track"));
    let track = grid.session().track_id(1);
    assert_eq!(grid.app.workspace.as_ref().unwrap().selected_track(), track);
    let twice = press(&mut grid);
    assert!(named(&twice, "Rename track"));
    assert!(
        twice
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Bass"))
    );
}

/// SessionView.Grid.cs 519-524 and 809-815 at ea4778c2.
#[test]
fn f2154_alt_click_cancels_a_queued_slot() {
    let session = session();
    let track = session.track_id(0).unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut panel = StudioState::default();
    let mut slots = StudioLaunch {
        slots: Some(Default::default()),
        ..Default::default()
    };
    slots.slots.as_mut().unwrap().pending.push((track, 0));
    let runtime = StudioRuntime {
        launch: Ok(slots),
        session_recording: false,
        connectable: false,
    };
    let (_, tree) = frame(&ctx, vec![], |ui| {
        panel.show_session(ui, &session, &runtime, TRACK_MENU)
    });
    let bounds = control(
        &tree,
        "Launch Held note on Bass in scene 1 (Queued · Alt-click to cancel)",
    )
    .1
    .bounds()
    .unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    let mut playback = None;
    for pressed in [true, false] {
        let _ = ctx.run(
            egui::RawInput {
                modifiers: Modifiers::ALT,
                events: vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::ALT,
                    },
                ],
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(940.0, 620.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let input = panel.show_session(ui, &session, &runtime, TRACK_MENU);
                    playback = input.playback.or(playback.take());
                });
            },
        );
    }
    assert_eq!(
        playback,
        Some(StudioPlayback::CancelSlot { track, scene: 0 })
    );
}
