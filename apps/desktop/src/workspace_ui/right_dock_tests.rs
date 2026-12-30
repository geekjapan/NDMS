// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::Preferences;
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId, Role};
use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, RawInput, Vec2};
use std::collections::BTreeMap;

struct Offscreen {
    ctx: Context,
    app: Desktop,
    size: Vec2,
    time: f64,
}

impl Offscreen {
    fn new(size: Vec2) -> Self {
        Self::with_preferences(size, Preferences::default())
    }

    fn with_preferences(size: Vec2, preferences: Preferences) -> Self {
        let ctx = Context::default();
        let mut app = Desktop::initialize_preferences(&ctx, None, preferences, None);
        install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        app.workspace = Some(Workspace::new(
            ndms_project::ProjectDocument::new(),
            &ctx,
            false,
        ));
        app.settings.current.language = Language::English;
        app.settings.current.show_menu_bar = true;
        Self {
            ctx,
            app,
            size,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(NodeId, Node)> {
        self.frame_output(events)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    }

    fn frame_output(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += 0.05;
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| {
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
            },
        );
        for action in actions {
            assert!(
                !matches!(action, Action::Save | Action::SaveAs { .. }),
                "offscreen input must not open the project save dialog"
            );
            self.app.dispatch(action, &self.ctx);
        }
        output
    }

    fn activate(&mut self, label: &str) {
        self.activate_role(label, None);
    }

    fn activate_role(&mut self, label: &str, role: Option<Role>) {
        let id = self
            .frame(Vec::new())
            .into_iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label)
                    && node.bounds().is_some()
                    && role.is_none_or(|role| node.role() == role))
                .then_some(id)
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: id,
            data: None,
        })]);
    }
}

fn bounds(nodes: &[(NodeId, Node)], label: &str) -> Rect {
    let bounds = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some(label))
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap_or_else(|| panic!("Missing {label}"));
    Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

const SPLIT: &str = "Reset Scripts and Assistant split";
const WIDTH: &str = "Reset Scripts and Assistant width";

#[derive(Default)]
struct Storage(BTreeMap<String, String>);

impl eframe::Storage for Storage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

fn assistant_key(pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key: Key::H,
        physical_key: Some(Key::H),
        pressed,
        repeat,
        modifiers: Modifiers::COMMAND | Modifiers::SHIFT,
    }
}

fn dock_width(view: &mut Offscreen) -> f32 {
    view.size.x - bounds(&view.frame(Vec::new()), WIDTH).center().x
}

#[test]
fn f2024_toolbar_toggles_the_assistant_and_keeps_the_scripts_key_reachable() {
    for width in [940.0, 1440.0] {
        let mut view = Offscreen::new(vec2(width, 780.0));
        let nodes = view.frame(Vec::new());
        let assistant = bounds(&nodes, "Assistant");
        let scripts = bounds(&nodes, "Scripts");
        assert!(assistant.right() <= width && scripts.right() <= assistant.left());
        for open in [true, false] {
            let pos = assistant.center();
            view.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
            view.frame(vec![pointer(pos, false)]);
            let nodes = view.frame(Vec::new());
            assert_eq!(view.app.assistant_visible(), open);
            assert_eq!(
                nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some("Close Assistant")),
                open
            );
        }
    }
}

#[test]
fn f2024_visibility_and_user_width_survive_relaunch_and_explicit_close() {
    let size = vec2(1440.0, 940.0);
    let mut view = Offscreen::new(size);
    assert!(
        !view
            .frame(Vec::new())
            .iter()
            .any(|(_, node)| node.label() == Some("Close Assistant"))
    );
    view.activate("View");
    view.activate_role("Assistant", Some(Role::CheckBox));
    assert_eq!(dock_width(&mut view), 360.0);

    let left_edge = bounds(&view.frame(Vec::new()), WIDTH).center() + vec2(1.0, 0.0);
    let dragged = left_edge - vec2(140.0, 0.0);
    view.frame(vec![
        Event::PointerMoved(left_edge),
        pointer(left_edge, true),
    ]);
    view.frame(vec![Event::PointerMoved(dragged)]);
    view.frame(vec![pointer(dragged, false)]);
    let preferred = dock_width(&mut view);
    assert!((495.0..=505.0).contains(&preferred));

    view.size.x = 700.0;
    assert!((335.0..=337.0).contains(&dock_width(&mut view)));
    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Offscreen::with_preferences(size, Preferences::load(Some(&storage)));
    assert_eq!(dock_width(&mut reopened), preferred);
    let nodes = reopened.frame(Vec::new());
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.placeholder() == Some("Search manual"))
    );
    reopened.activate("Assistant model");
    let nodes = reopened.frame(Vec::new());
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Connect"))
    );
    assert!(
        !nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Disconnect"))
    );

    reopened.activate("Close Assistant");
    eframe::App::save(&mut reopened.app, &mut storage);
    let mut closed = Offscreen::with_preferences(size, Preferences::load(Some(&storage)));
    assert!(
        !closed
            .frame(Vec::new())
            .iter()
            .any(|(_, node)| node.label() == Some("Close Assistant"))
    );
    closed.frame(vec![assistant_key(true, false)]);
    assert_eq!(dock_width(&mut closed), preferred);

    let edge = bounds(&closed.frame(Vec::new()), WIDTH).center() + vec2(1.0, 0.0);
    closed.time += 1.0;
    closed.frame(vec![Event::PointerMoved(edge)]);
    for _ in 0..2 {
        closed.frame(vec![pointer(edge, true)]);
        closed.frame(vec![pointer(edge, false)]);
    }
    assert_eq!(dock_width(&mut closed), 360.0);
}

// Nota.App/MainWindow.Scripts.cs 137 opens the panel again when it was open.
#[test]
fn f2310_an_open_scripts_panel_is_open_after_a_restart() {
    let size = vec2(1440.0, 940.0);
    let mut view = Offscreen::new(size);
    assert!(!view.app.scripts_visible);
    for (press, open) in [("Scripts", true), ("Close Scripts", false)] {
        view.activate(press);
        let mut storage = Storage::default();
        eframe::App::save(&mut view.app, &mut storage);
        view = Offscreen::with_preferences(size, Preferences::load(Some(&storage)));
        assert_eq!(view.app.scripts_visible, open);
        let nodes = view.frame(Vec::new());
        let close = |node: &Node| node.label() == Some("Close Scripts");
        assert_eq!(nodes.iter().any(|(_, node)| close(node)), open);
    }
}

#[test]
fn f2024_layout_clamps_saved_widths_and_shares_the_scripts_minimum() {
    let size = vec2(1440.0, 940.0);
    for (saved, expected) in [
        (None, 360.0),
        (Some(f32::NAN), 360.0),
        (Some(-20.0), 280.0),
        (Some(900.0), 560.0),
    ] {
        let mut prefs = Preferences::default();
        prefs.dock_sizes.assistant_shown = true;
        prefs.dock_sizes.right_dock = saved;
        let mut storage = Storage::default();
        eframe::set_value(&mut storage, "preferences", &prefs);
        let mut view = Offscreen::with_preferences(size, Preferences::load(Some(&storage)));
        assert_eq!(dock_width(&mut view), expected);

        if expected == 280.0 {
            view.activate("Scripts");
            let nodes = view.frame(Vec::new());
            assert_eq!(
                bounds(&nodes, "Close Scripts").right(),
                bounds(&nodes, "Close Assistant").right()
            );
            assert_eq!(dock_width(&mut view), 320.0);
            view.activate("Close Scripts");
            assert_eq!(dock_width(&mut view), expected);
        }
    }
}

#[test]
fn f2024_assistant_toggles_from_keyboard_and_menu_without_discarding_script_draft() {
    let mut view = Offscreen::new(vec2(1440.0, 940.0));
    view.activate("Scripts");
    view.activate("New script or tool");
    let nodes = view.frame(Vec::new());
    let draft = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::TextInput)
                .then(|| node.bounds())
                .flatten()
        })
        .expect("script draft input");
    let point = pos2(draft.x0 as f32 + 12.0, (draft.y0 + draft.y1) as f32 / 2.0);
    view.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
    view.frame(vec![pointer(point, false)]);
    view.frame(vec![key(Key::End), Event::Text(" Synthetic draft".into())]);
    assert!(crate::focused_text(&view.ctx).is_some());

    view.frame(vec![assistant_key(true, false)]);
    let nodes = view.frame(Vec::new());
    let search = nodes
        .iter()
        .find_map(|(id, node)| (node.placeholder() == Some("Search manual")).then_some(*id))
        .expect("assistant search input");
    view.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: search,
        data: None,
    })]);
    let assistant_focus = crate::focused_text(&view.ctx).expect("assistant search focus");
    view.frame(vec![assistant_key(true, true)]);
    assert!(view.app.assistant_visible());
    view.frame(vec![
        assistant_key(false, false),
        assistant_key(true, false),
    ]);
    assert!(!view.app.assistant_visible());
    assert_ne!(crate::focused_text(&view.ctx), Some(assistant_focus));
    let nodes = view.frame(Vec::new());
    assert!(nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|value| value.ends_with(" Synthetic draft"))
    }));
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Close Scripts"))
    );

    for shown in [true, false] {
        view.activate("View");
        view.activate_role("Assistant", Some(Role::CheckBox));
        let nodes = view.frame(Vec::new());
        assert_eq!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Close Assistant")),
            shown
        );
        assert!(
            nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Close Scripts"))
        );
    }
}

#[test]
fn f2310_dock_split_drags_resets_and_closes_independently() {
    let mut view = Offscreen::new(vec2(1280.0, 940.0));
    view.activate("Scripts");
    view.app.dispatch(Action::OpenAssistant, &view.ctx);
    let nodes = view.frame(Vec::new());
    let default = bounds(&nodes, SPLIT);
    let scripts = bounds(&nodes, "Close Scripts");
    let assistant = bounds(&nodes, "Close Assistant");
    assert!(scripts.bottom() < default.top() && default.bottom() < assistant.top());
    assert!(default.left() > 850.0 && default.right() <= view.size.x);
    assert_eq!(scripts.right(), assistant.right());

    let start = default.center();
    let end = start - vec2(0.0, 75.0);
    view.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
    view.frame(vec![Event::PointerMoved(end)]);
    view.frame(vec![pointer(end, false)]);
    let moved = bounds(&view.frame(Vec::new()), SPLIT);
    assert!(moved.center().y < default.center().y - 70.0);

    view.time += 1.0;
    for _ in 0..2 {
        view.frame(vec![
            Event::PointerMoved(moved.center()),
            pointer(moved.center(), true),
        ]);
        view.frame(vec![pointer(moved.center(), false)]);
    }
    assert_eq!(bounds(&view.frame(Vec::new()), SPLIT), default);

    view.activate("Close Scripts");
    let nodes = view.frame(Vec::new());
    assert!(!view.app.scripts_visible && view.app.assistant_visible());
    assert!(!nodes.iter().any(|(_, node)| node.label() == Some(SPLIT)));
    assert!(bounds(&nodes, "Close Assistant").top() < default.top());

    view.activate("Scripts");
    view.activate("Close Assistant");
    let nodes = view.frame(Vec::new());
    assert!(view.app.scripts_visible && !view.app.assistant_visible());
    assert_eq!(bounds(&nodes, "Close Scripts"), scripts);

    view.activate("View");
    view.activate_role("Scripts", Some(Role::CheckBox));
    assert!(!view.app.scripts_visible);
    view.activate("View");
    view.activate_role("Scripts", Some(Role::CheckBox));
    assert!(view.app.scripts_visible);
}

fn put_script(view: &mut Offscreen, id: &str, name: &str, source: &str) {
    let session = &mut view.app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::PutScript {
                asset: ndms_session::ScriptAsset {
                    id: id.into(),
                    kind: ndms_session::ScriptAssetKind::Script,
                    name: name.into(),
                    source: source.into(),
                    version: 1,
                    enabled: true,
                    author: None,
                    description: None,
                },
            }],
        )
        .unwrap();
}

fn focus_script_source(view: &mut Offscreen, source: &str) {
    let bounds = view
        .frame(Vec::new())
        .into_iter()
        .find_map(|(_, node)| {
            (node.role() == Role::MultilineTextInput && node.value() == Some(source))
                .then(|| node.bounds())
                .flatten()
        })
        .expect("source of the selected script");
    let pos = pos2(bounds.x0 as f32 + 32.0, bounds.y0 as f32 + 10.0);
    view.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
    view.frame(vec![pointer(pos, false)]);
    assert!(crate::focused_text(&view.ctx).is_some());
}

fn script_key(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        })
        .collect()
}

#[test]
fn f2310_view_title_and_editor_shortcut_save_selected_source() {
    let mut view = Offscreen::new(vec2(1440.0, 1080.0));
    const ORIGINAL: &str = "// original source";
    const EDITED: &str = "// saved with the source shortcut";
    put_script(
        &mut view,
        "e4f57ba0-32bd-4da2-8a21-1172add2d159",
        "Synthetic",
        ORIGINAL,
    );
    view.activate("View");
    view.activate_role("Scripts", Some(Role::CheckBox));
    assert!(view.app.scripts_visible);
    view.activate("Scripts");
    assert!(!view.app.scripts_visible);
    view.activate("Scripts");
    view.activate("Review Synthetic");
    focus_script_source(&mut view, ORIGINAL);
    view.activate("Edit");
    focus_script_source(&mut view, ORIGINAL);
    let mut edit = script_key(Key::A, Modifiers::COMMAND);
    edit.push(Event::Text(EDITED.into()));
    view.frame(edit);
    let saved = |view: &Offscreen| {
        let session = &view.app.workspace.as_ref().unwrap().session;
        ndms_scripts::review_session_script(session, 0)
            .unwrap()
            .source()
            .to_owned()
    };
    assert_eq!(saved(&view), ORIGINAL);
    view.frame(script_key(Key::S, Modifiers::COMMAND));
    assert_eq!(saved(&view), EDITED);
    assert!(view.app.modal.is_none());

    let scratch = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let library = scratch.path().join("scripting/library");
    std::fs::create_dir_all(&library).unwrap();
    let id = "870ad9d9-f3a2-4d98-9431-af638691afe5";
    let metadata = serde_json::json!({"id": id, "name": "Library script", "kind": "script"});
    std::fs::write(
        library.join(format!("{id}.tool.json")),
        metadata.to_string(),
    )
    .unwrap();
    std::fs::write(library.join(format!("{id}.js")), "// library source").unwrap();
    view.app.scripts = ScriptPanel::with_state_root(Some(scratch.path()));
    view.activate("Open script library");
    view.activate("Review library tool");
    focus_script_source(&mut view, "// library source");
    assert_eq!(saved(&view), EDITED);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2310_selected_script_shortcut_runs_stops_and_shows_worker_console() {
    let mut view = Offscreen::new(vec2(1440.0, 1080.0));
    const SOURCE: &str = r#"log("selected script output");"#;
    put_script(
        &mut view,
        "6def310d-39bb-4e8d-8ad0-6cb8ccfe9c8b",
        "Other",
        r#"log("other script output");"#,
    );
    put_script(
        &mut view,
        "e4f57ba0-32bd-4da2-8a21-1172add2d159",
        "Selected",
        SOURCE,
    );
    view.activate("Scripts");
    view.activate("Review Other");
    view.activate("Review Selected");
    focus_script_source(&mut view, SOURCE);
    view.frame(script_key(Key::Enter, Modifiers::CTRL));
    assert!(
        !view
            .frame(Vec::new())
            .iter()
            .any(|(_, node)| node.label() == Some("Stop script"))
    );
    view.activate("Approve these bytes");
    wait_for_script_label(&mut view, "Run script");
    focus_script_source(&mut view, SOURCE);
    view.frame(script_key(Key::Enter, Modifiers::CTRL));
    assert!(
        view.frame(Vec::new())
            .iter()
            .any(|(_, node)| node.label() == Some("Stop script"))
    );
    view.frame(script_key(Key::Enter, Modifiers::CTRL));
    assert!(
        view.frame(Vec::new())
            .iter()
            .any(|(_, node)| node.role() == Role::Label && node.value() == Some("Stopping…"))
    );
    wait_for_script_label(&mut view, "cancelled");
    focus_script_source(&mut view, SOURCE);
    view.frame(script_key(Key::Enter, Modifiers::COMMAND));
    wait_for_script_label(&mut view, "selected script output");
    let nodes = view.frame(Vec::new());
    assert!(
        nodes
            .iter()
            .any(|(_, node)| { node.role() == Role::Label && node.value() == Some("Console") })
    );
    assert!(!nodes.iter().any(|(_, node)| {
        node.role() == Role::Label
            && node
                .value()
                .is_some_and(|value| value.contains("other script output"))
    }));
}

fn wait_for_script_label(view: &mut Offscreen, text: &str) {
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        view.app.poll_panels(&view.ctx);
        if view.frame(Vec::new()).iter().any(|(_, node)| {
            let visible_text = match node.role() {
                Role::Label => node.value(),
                Role::Button => node.label(),
                _ => None,
            };
            visible_text.is_some_and(|value| value.contains(text))
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < limit,
            "Expected script panel text: {text}"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn f2310_palette_reopens_narrow_dock_and_preserves_unsaved_text() {
    let mut view = Offscreen::new(vec2(700.0, 740.0));
    view.activate("Scripts");
    view.activate("New script or tool");
    let nodes = view.frame(Vec::new());
    let header = bounds(&nodes, "Close Scripts");
    assert!(header.right() <= view.size.x && header.left() > 620.0);
    let name = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::TextInput && node.bounds().is_some()).then_some(node)
        })
        .expect("Script name input");
    let current_name = name.value().unwrap_or_default().to_owned();
    let box_rect = name.bounds().unwrap();
    let point = pos2(
        (box_rect.x0 as f32 + 10.0).min(header.left()),
        box_rect.y0 as f32 + 8.0,
    );
    view.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
    view.frame(vec![pointer(point, false)]);
    view.frame(vec![key(Key::End), Event::Text(" Dock draft".into())]);
    let nodes = view.frame(Vec::new());
    let edited = nodes
        .iter()
        .find_map(|(_, node)| node.value().filter(|value| value.contains(" Dock draft")))
        .expect("name changed")
        .to_owned();
    assert_ne!(edited, current_name);
    let focus = crate::focused_text(&view.ctx).expect("Draft input keeps keyboard focus");

    view.activate("Close Scripts");
    assert!(!view.app.scripts_visible);
    assert_ne!(crate::focused_text(&view.ctx), Some(focus));
    view.app.toggle_palette(&view.ctx);
    view.frame(Vec::new());
    view.frame(vec![Event::Text("show scripts".into())]);
    view.frame(vec![key(Key::Enter)]);
    let nodes = view.frame(Vec::new());
    assert!(view.app.scripts_visible && view.app.palette.is_none());
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some(edited.as_str()))
    );

    view.activate("Cancel");
    view.size.x = 490.0;
    let wrapped = view.frame(Vec::new());
    let import = bounds(&wrapped, "Import .notatool…");
    assert!(
        import.right() <= view.size.x
            && import.top() >= bounds(&wrapped, "New script or tool").bottom()
    );

    let close = bounds(&wrapped, "Close Scripts");
    assert!(close.right() <= view.size.x && close.left() > import.right());
}

#[test]
fn f2310_wide_controls_scroll_under_a_fixed_dock_header() {
    let view = Offscreen::new(vec2(490.0, 740.0));
    let mut time = 0.0;
    let mut frame = |events| {
        time += 0.05;
        view.ctx
            .run(
                RawInput {
                    events,
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, view.size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut area = ui.max_rect();
                        area.min.x = area.right() - 232.0;
                        pane(ui, area, SCRIPTS, "Scripts", "Close Scripts", |ui| {
                            ui.horizontal(|ui| {
                                let _ = ui.button("New script or tool");
                                let _ = ui.button("Import .notatool…");
                            });
                        });
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    };
    let nodes = frame(Vec::new());
    let close = bounds(&nodes, "Close Scripts");
    let before = bounds(&nodes, "Import .notatool…");
    let point = pos2(close.left() - 5.0, before.center().y);
    for _ in 0..4 {
        frame(vec![
            Event::PointerMoved(point),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(-100.0, 0.0),
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    let nodes = frame(Vec::new());
    let after = bounds(&nodes, "Import .notatool…");
    assert!(
        before.right() > view.size.x && after.right() <= view.size.x,
        "Import control should scroll fully into the visible dock: {before:?} → {after:?}",
    );
    assert_eq!(bounds(&nodes, "Close Scripts"), close);
}

#[test]
fn f2024_manual_search_uses_the_active_translation_and_english_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fr-ca.json");
    std::fs::write(&path, r#"{"formatVersion":2,"code":"fr-ca","name":"Français","plural":"one_is_0_1","strings":{"common.file":"Fichier"}}"#).unwrap();
    let mut view = Offscreen::new(vec2(1280.0, 900.0));
    view.app
        .settings
        .apply_startup_language_override(Some(path.as_os_str()));
    view.app.dispatch(Action::OpenAssistant, &view.ctx);
    let stamp = view.app.workspace.as_ref().unwrap().session.stamp();
    let search = view
        .frame(vec![])
        .into_iter()
        .find(|(_, node)| node.placeholder() == Some("Search manual"))
        .unwrap()
        .0;
    view.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: search,
        data: None,
    })]);
    view.frame(vec![Event::Text("palette".into())]);
    view.activate("Search");
    let output = view.frame_output(vec![]);
    assert!(output.platform_output.commands.is_empty());
    let nodes = output.platform_output.accesskit_update.unwrap().nodes;
    assert!(nodes.iter().any(|(_, n)| {
        n.value()
            .is_some_and(|label| label.contains("Palette de commandes"))
    }));
    view.app
        .settings
        .apply_startup_language_override(Some(std::ffi::OsStr::new("ja")));
    // Asking leaves an empty field behind (Nota AssistantView.cs 327 at ea4778c2).
    view.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: search,
        data: None,
    })]);
    view.frame(vec![Event::Text("palette".into())]);
    view.activate("Search");
    assert!(view.frame(vec![]).iter().any(|(_, n)| {
        n.value()
            .is_some_and(|label| label.contains("Command palette"))
    }));
    let session = &view.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn f2024_manual_search_walkthrough_reveals_view_without_an_edit() {
    let mut view = Offscreen::new(vec2(1280.0, 900.0));
    view.app.view = crate::View::Session;
    view.app.dispatch(Action::OpenAssistant, &view.ctx);
    let before = view.app.workspace.as_ref().unwrap().session.stamp();
    let playhead = view.app.playback.beat;
    let nodes = view.frame(vec![]);
    let search = nodes
        .iter()
        .find_map(|(_, node)| {
            // The question may have several lines (Nota AssistantView.cs 73-77 at ea4778c2).
            (node.role() == Role::MultilineTextInput && node.placeholder() == Some("Search manual"))
                .then(|| node.bounds())
                .flatten()
        })
        .expect("manual search field");
    let at = pos2(
        ((search.x0 + search.x1) * 0.5) as f32,
        ((search.y0 + search.y1) * 0.5) as f32,
    );
    view.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    view.frame(vec![pointer(at, false)]);
    view.frame(vec![Event::Text("write a few notes".into())]);
    view.frame(vec![key(Key::Enter)]);

    let nodes = view.frame(vec![]);
    assert!(nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|label| label.contains("Write a few notes"))
    }));
    view.activate("Show me");
    assert_eq!(view.app.view, crate::View::Arrangement);
    let frame = view.frame_output(vec![]);
    let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );
    let arrangement = bounds(&nodes, "Arrangement");
    // The outline goes around the timeline, not its button (MainWindow.ShowMe.cs 35-38).
    assert!(
        crate::connections::assistant_manual::outlines(&frame.shapes)
            .iter()
            .any(|rect| rect.top() >= arrangement.bottom() && rect.height() > 300.0)
    );
    view.activate("Next");
    let nodes = view.frame(vec![]);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Step 2 of 3"))
    );
    assert!(nodes.iter().any(|(_, node)| node.value()
        == Some("First, select a MIDI clip and open it in the Clip editor.")));
    view.activate("Back");
    assert!(
        view.frame(vec![])
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );
    view.frame(vec![key(Key::Escape)]);
    assert!(
        !view
            .frame(vec![])
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );

    let session = &view.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
    assert_eq!(view.app.playback.beat, playhead);
}

impl Offscreen {
    fn guide(&mut self, reference: &str) {
        self.app.dispatch(Action::OpenAssistant, &self.ctx);
        self.frame(vec![]);
        let action = self.app.assistant.start_manual_topic(reference);
        self.app.dispatch(Action::Assistant(action), &self.ctx);
        self.frame(vec![]);
    }
    fn highlighted(&mut self, label: &str) {
        let frame = self.frame_output(vec![]);
        let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
        let label = if label == "Loop" {
            nodes
                .iter()
                .filter_map(|(_, n)| n.label())
                .find(|l| l.starts_with("Loop "))
                .unwrap()
        } else {
            label
        };
        let targets = nodes
            .iter()
            .filter(|(_, n)| n.label() == Some(label))
            .filter_map(|(_, n)| n.bounds())
            .map(|b| pos2((b.x0 + b.x1) as f32 / 2., (b.y0 + b.y1) as f32 / 2.))
            .collect::<Vec<_>>();
        let outlines = crate::connections::assistant_manual::outlines(&frame.shapes);
        assert!(
            targets
                .iter()
                .any(|p| outlines.iter().any(|rect| rect.contains(*p))),
            "missing outline for {label} at {targets:?}, got {outlines:?}, anchor {:?}",
            self.app.assistant.manual_highlight()
        );
    }
}

#[test]
fn f2024_record_click_loop_and_shed_remote_are_highlighted_without_starting_transport() {
    for (width, topic, control) in [
        (
            1600.,
            "nota-manual:en/editing/automation#recording-automation",
            "Record",
        ),
        (
            1600.,
            "nota-manual:en/basics/transport#metronome-and-count-in",
            "Click",
        ),
        (1900., "nota-manual:en/basics/transport#loop", "Loop"),
        (
            620.,
            "nota-manual:en/control/nota-remote#connecting",
            "More transport controls",
        ),
    ] {
        let mut v = Offscreen::new(vec2(width, 860.));
        let before = v.app.workspace.as_ref().unwrap().session.stamp();
        v.guide(topic);
        v.highlighted(control);
        assert!(!v.app.recording.busy() && !v.app.playback.playing);
        assert_eq!(v.app.workspace.as_ref().unwrap().session.stamp(), before);
    }
}

#[test]
fn f2024_open_the_named_preferences_page_but_only_hint_at_file_commands() {
    for topic in [
        "nota-manual:en/preferences/shortcuts#change-a-key",
        "nota-manual:en/preferences/connections",
        "nota-manual:en/start-here/first-launch#the-start-window",
    ] {
        let mut v = Offscreen::new(vec2(1400., 900.));
        let before = v.app.workspace.as_ref().unwrap().session.stamp();
        v.guide(topic);
        if topic.ends_with("change-a-key") {
            assert!(v.app.settings.showing_shortcuts());
        } else if topic.ends_with("connections") {
            assert!(v.app.settings.is_open());
            assert!(
                v.frame(vec![])
                    .iter()
                    .any(|(_, n)| n.label() == Some("Connect to GitHub") && n.is_disabled())
            );
        } else {
            assert!(v.app.modal.is_none() && !v.app.show_welcome);
            v.activate("Next");
            assert!(v.app.modal.is_none());
        }
        assert_eq!(v.app.workspace.as_ref().unwrap().session.stamp(), before);
    }
}

#[test]
fn f2024_device_clip_and_freeze_guides_share_the_selection_and_never_edit() {
    let mut v = Offscreen::new(vec2(1850., 1000.));
    let doc=ndms_project::ProjectDocument::new().with_manifest(serde_json::json!({
        "formatVersion":39,"tracks":[{"type":1,"name":"Test","instrument":{"kind":5},
        "devices":[{"builtinKind":1}],"midiClips":[{"name":"Clip A","lengthBeats":2,"startBeat":0,
        "notes":[{"pitch":60,"start":0,"length":1}]}]}]
    })).unwrap();
    v.app.workspace = Some(Workspace::new(doc, &v.ctx, false));
    let ws = v.app.workspace.as_mut().unwrap();
    let track = ws.session.track_id(0).unwrap();
    ws.arrangement.selection = Some(crate::arrangement::Selection {
        track,
        clip: Some(0),
    });
    let before = ws.session.stamp();
    v.guide("nota-manual:en/editing/piano-roll#notes");
    assert!(v.app.editor_visible);
    v.highlighted("Open clips");
    v.activate("Done");
    v.guide("nota-manual:en/devices/audio-effects/compressor#curve");
    assert!(v.app.devices_detail_visible);
    // Allow the chain to finish its animated scroll to the card.
    for _ in 0..8 {
        v.frame(vec![]);
    }
    v.highlighted("Compressor");
    v.activate("Done");
    v.guide("nota-manual:en/basics/tracks#freezing-a-track");
    v.highlighted("Freeze track");
    v.activate("Next");
    v.highlighted("Live freeze");
    assert!(v.app.freeze.is_none());
    v.activate("Done");
    v.app.browser_visible = false;
    v.guide("nota-manual:en/devices/audio-effects/eq-8");
    assert!(v.app.browser_visible);
    assert_eq!(
        v.app.assistant.manual_highlight(),
        Some("ui:browser.tab.audio-effects")
    );
    let ws = v.app.workspace.as_ref().unwrap();
    assert_eq!(ws.arrangement.selection.unwrap().clip, Some(0));
    assert_eq!(ws.session.stamp(), before);
    assert!(
        v.app
            .device_editor
            .palette_anchor(&ws.session, track)
            .is_none()
    );
    assert!(!ws.session.can_undo());
}

impl Offscreen {
    fn outlines(&mut self) -> Vec<Rect> {
        crate::connections::assistant_manual::outlines(&self.frame_output(vec![]).shapes)
    }
}

#[test]
fn f2024_command_steps_show_the_current_key_while_it_is_being_changed() {
    let mut v = Offscreen::new(vec2(1280., 900.));
    let bind = |v: &mut Offscreen, key: Option<Key>| {
        let mut prefs = serde_json::to_value(&v.app.settings.current).unwrap();
        prefs["shortcuts"]["Save"] =
            serde_json::json!(key.map(|k| egui::KeyboardShortcut::new(Modifiers::COMMAND, k)));
        v.app.settings.current = serde_json::from_value(prefs).unwrap();
        v.ctx
            .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::F8))
    };
    let label = bind(&mut v, Some(Key::F8));
    v.guide("nota-manual:en/start-here/first-track#6-save");
    let shown = |v: &mut Offscreen, text: &str| {
        v.frame(vec![])
            .iter()
            .any(|(_, n)| n.value().is_some_and(|s| s.contains(text)))
    };
    assert!(shown(&mut v, &label));
    assert!(shown(&mut v, "Choose File › Save."));
    bind(&mut v, Some(Key::F9));
    assert!(!shown(&mut v, &label));
    assert!(shown(&mut v, &label.replace("F8", "F9")));
    assert!(!v.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2024_view_and_mixer_steps_outline_the_whole_panel() {
    let mut v = Offscreen::new(vec2(1500., 1000.));
    v.app.show_mixer = false;
    v.guide("nota-manual:en/views/mixer#compact-strips");
    let nodes = v.frame(vec![]);
    let hide = bounds(&nodes, "Hide mixer");
    let outlines = v.outlines();
    assert!(
        outlines
            .iter()
            .any(|r| r.contains_rect(hide) && r.width() > 600. && r.height() > 80.),
        "{outlines:?}"
    );
    v.activate("Done");
    v.app.show_mixer = false;
    v.guide("nota-manual:en/editing/recording#recording-into-session");
    assert_eq!(v.app.view, View::Session);
    let tab = bounds(&v.frame(vec![]), "Session");
    let outlines = v.outlines();
    assert!(
        outlines
            .iter()
            .any(|r| r.top() >= tab.bottom() && r.width() > 400. && r.height() > 300.),
        "{outlines:?}"
    );
}

#[test]
fn f2024_step_buttons_take_the_keyboard_so_enter_walks_to_the_end() {
    let mut v = Offscreen::new(vec2(1280., 900.));
    let playhead = v.app.playback.beat;
    v.guide("nota-manual:en/start-here/first-track#3-write-a-few-notes");
    let step = |v: &mut Offscreen, n: usize, button: &str| {
        let update = v
            .frame_output(vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        let value = format!("Step {n} of 3");
        assert!(
            update
                .nodes
                .iter()
                .any(|(_, node)| node.value() == Some(value.as_str())),
            "missing {value}"
        );
        let focus = update
            .nodes
            .iter()
            .find(|(id, _)| *id == update.focus)
            .unwrap();
        assert_eq!(focus.1.label(), Some(button));
    };
    step(&mut v, 1, "Next");
    v.frame(vec![key(Key::Enter)]);
    step(&mut v, 2, "Next");
    v.frame(vec![key(Key::Enter)]);
    step(&mut v, 3, "Done");
    v.frame(vec![key(Key::Enter)]);
    v.frame(vec![]);
    assert!(v.app.assistant.manual_anchor().is_none());
    assert!(!v.app.playback.playing && v.app.playback.beat == playhead);
    assert!(!v.app.workspace.as_ref().unwrap().session.can_undo());
}
