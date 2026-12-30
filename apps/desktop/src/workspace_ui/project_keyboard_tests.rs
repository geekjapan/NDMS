// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::{Event, Modifiers, RawInput, Shape};

struct Keyboard {
    ctx: Context,
    app: Desktop,
    time: f64,
    viewport: egui::Vec2,
}

impl Keyboard {
    fn new(recent: Vec<std::path::PathBuf>) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, recent);
        app.settings.current.show_menu_bar = true;
        app.settings.current.language = Language::English;
        Self {
            ctx,
            app,
            time: 0.0,
            viewport: vec2(1280.0, 800.0),
        }
    }

    fn frame(&mut self, key: Option<(Key, Modifiers)>) -> (egui::FullOutput, Vec<Action>) {
        let events = key
            .into_iter()
            .flat_map(|(key, modifiers)| {
                [true, false].map(|pressed| Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers,
                })
            })
            .collect();
        self.time += 0.1;
        let mut input = RawInput {
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.viewport)),
            modifiers: key.map_or(Modifiers::NONE, |(_, modifiers)| modifiers),
            events,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        let mut actions = Vec::new();
        let output = self.ctx.run(input, |ctx| {
            let mut shortcuts = Vec::new();
            self.app.shortcuts(ctx, &mut shortcuts);
            self.app.draw(ctx, &mut actions);
            actions.extend(shortcuts);
        });
        (output, actions)
    }

    fn press(&mut self, key: Key) -> Vec<Action> {
        self.frame(Some((key, Modifiers::NONE))).1
    }

    fn focus(&mut self, label: &str) {
        let mut seen = Vec::new();
        for _ in 0..40 {
            let (output, actions) = self.frame(Some((Key::Tab, Modifiers::NONE)));
            assert!(actions.is_empty());
            let Some((name, bounds)) = focused_button(&output) else {
                continue;
            };
            seen.push(name.to_owned());
            if name == label || name.starts_with(&format!("{label} ")) {
                assert_outline(&output, name, bounds);
                return;
            }
        }
        panic!("Tab did not focus {label}, saw {seen:?}");
    }

    fn dispatch(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
    }
}

fn focused_button(output: &egui::FullOutput) -> Option<(&str, egui::accesskit::Rect)> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let (_, node) = tree.nodes.iter().find(|(id, _)| *id == tree.focus)?;
    if node.role() != egui::accesskit::Role::Button {
        return None;
    }
    Some((
        node.label().or(node.value())?.trim_end(),
        node.bounds().expect("focused button bounds"),
    ))
}

fn assert_outline(output: &egui::FullOutput, name: &str, bounds: egui::accesskit::Rect) {
    let center = pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    // NotaTheme.axaml:1205.
    assert!(
        output.shapes.iter().any(|item| {
            matches!(&item.shape, Shape::Rect(rect)
                if item.clip_rect.contains(center)
                && rect.rect.center().distance(center) <= 1.0
                && rect.stroke.width >= 2.0
                && rect.stroke.color == role("Accent"))
        }),
        "no visible focus outline for {name} at {center:?}"
    );
}

#[test]
fn keyboard_opens_a_recent_project_and_saves_a_copy_through_file_menu() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let source = root.join("Source.nota");
    let destination = root.join("Copy.nota");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("project.json"),
        r#"{"formatVersion":39,"tracks":[{"type":0,"name":"Lead","volume":0.5}]}"#,
    )
    .unwrap();
    let mut keyboard = Keyboard::new(vec![source.clone()]);
    keyboard.frame(None);

    keyboard.focus("File");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Open recent");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Source");
    let open = keyboard.press(Key::Enter);
    assert!(
        matches!(open.as_slice(), [Action::Transition(Transition::Open(path))] if *path == source)
    );
    keyboard.dispatch(open);
    assert_eq!(keyboard.app.path(), Some(source.as_path()));

    let track = keyboard
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    keyboard.dispatch(vec![Action::Commands(vec![Command::SetVolume {
        track,
        value: 0.25,
    }])]);
    assert!(keyboard.app.dirty());
    let (output, _) = keyboard.frame(None);
    let (name, bounds) = focused_button(&output).expect("focus returned to File after opening");
    assert_eq!(name, "File");
    assert_outline(&output, name, bounds);

    assert!(keyboard.press(Key::Space).is_empty());
    keyboard.focus("Save as…");
    let save = keyboard.press(Key::Space);
    assert!(matches!(
        save.as_slice(),
        [Action::SaveAs { version: false }]
    ));
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(destination.clone()));
    keyboard.dispatch(save);
    assert_eq!(keyboard.app.path(), Some(destination.as_path()));
    assert!(!keyboard.app.dirty());
    let (output, _) = keyboard.frame(None);
    let (name, bounds) = focused_button(&output).expect("focus returned to File after saving");
    assert_eq!(name, "File");
    assert_outline(&output, name, bounds);
    assert!(keyboard.press(Key::Escape).is_empty());
    assert!(matches!(
        keyboard.press(Key::Space).as_slice(),
        [Action::PlayStop]
    ));
    let document = ndms_project::ProjectDocument::open(&destination).unwrap();
    assert_eq!(document.manifest()["tracks"][0]["volume"], 0.25);
    let document = ndms_project::ProjectDocument::open(&source).unwrap();
    assert_eq!(document.manifest()["tracks"][0]["volume"], 0.5);
}

#[test]
fn keyboard_open_button_and_file_shortcuts_reach_their_actions() {
    let mut keyboard = Keyboard::new(Vec::new());
    keyboard.frame(None);
    keyboard.focus("Open project…");
    assert!(matches!(
        keyboard.press(Key::Enter).as_slice(),
        [Action::OpenPicker]
    ));
    keyboard.focus("File");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Open project…");
    assert!(keyboard.press(Key::Escape).is_empty());
    let (output, _) = keyboard.frame(None);
    let (name, bounds) = focused_button(&output).expect("focus returned to File after Escape");
    assert_eq!(name, "File");
    assert_outline(&output, name, bounds);
    let command = if cfg!(target_os = "macos") {
        Modifiers::COMMAND | Modifiers::MAC_CMD
    } else {
        Modifiers::COMMAND | Modifiers::CTRL
    };
    for (key, modifiers) in [
        (Key::O, command),
        (Key::S, command),
        (Key::S, command | Modifiers::SHIFT),
    ] {
        let (_, actions) = keyboard.frame(Some((key, modifiers)));
        assert!(matches!(
            (key, modifiers.shift, actions.as_slice()),
            (Key::O, false, [Action::OpenPicker])
                | (Key::S, false, [Action::Save])
                | (Key::S, true, [Action::SaveAs { version: false }])
        ));
    }
}

#[test]
fn keyboard_can_save_before_opening_another_project() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let source = root.join("Other.nota");
    let destination = root.join("Unsaved.nota");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(
        source.join("project.json"),
        r#"{"formatVersion":39,"tracks":[]}"#,
    )
    .unwrap();
    let mut keyboard = Keyboard::new(vec![source.clone()]);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[{"type":0,"volume":0.5}]}))
        .unwrap();
    keyboard.app.workspace = Some(Workspace::new(document, &keyboard.ctx, false));
    let track = keyboard
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    keyboard.dispatch(vec![Action::Commands(vec![Command::SetVolume {
        track,
        value: 0.25,
    }])]);

    keyboard.frame(None);
    keyboard.focus("File");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Open recent");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Other");
    let open = keyboard.press(Key::Enter);
    keyboard.dispatch(open);
    assert!(keyboard.app.dirty());
    assert!(keyboard.app.path().is_none());

    keyboard.frame(None);
    let (output, _) = keyboard.frame(None);
    let (name, bounds) = focused_button(&output).expect("initial confirmation focus");
    assert_eq!(name, "Cancel");
    assert_outline(&output, name, bounds);
    keyboard.focus("Discard changes");
    keyboard.focus("Save as…");
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(destination.clone()));
    assert!(keyboard.press(Key::Enter).is_empty());
    assert_eq!(keyboard.app.path(), Some(source.as_path()));
    let document = ndms_project::ProjectDocument::open(&destination).unwrap();
    assert_eq!(document.manifest()["tracks"][0]["volume"], 0.25);
}

#[test]
fn keyboard_focus_scrolls_the_welcome_recent_list_to_the_last_project() {
    let fixture = tempfile::tempdir().unwrap();
    let recent: Vec<_> = (1..=8)
        .map(|index| fixture.path().join(format!("Project {index}.nota")))
        .collect();
    for path in &recent {
        std::fs::create_dir(path).unwrap();
    }
    let last = recent.last().unwrap().clone();
    let mut keyboard = Keyboard::new(recent);
    keyboard.viewport = vec2(940.0, 620.0);
    keyboard.frame(None);
    for _ in 0..40 {
        let (output, actions) = keyboard.frame(Some((Key::Tab, Modifiers::NONE)));
        assert!(actions.is_empty());
        if focused_button(&output).is_some_and(|(name, _)| name == "Project 8") {
            let (output, _) = keyboard.frame(None);
            let (name, bounds) = focused_button(&output).expect("last project still focused");
            assert_eq!(name, "Project 8");
            assert_outline(&output, name, bounds);
            // The row says that it is opening for one frame. The project opens on the next.
            let mut opened = keyboard.press(Key::Enter);
            for _ in 0..2 {
                if opened.is_empty() {
                    opened = keyboard.frame(None).1;
                }
            }
            assert!(matches!(
                opened.as_slice(),
                [Action::Transition(Transition::Open(path))] if *path == last
            ));
            return;
        }
    }
    panic!("Tab did not focus the last recent project");
}

#[test]
fn f0100_file_menu_opens_the_note_prompt_without_opening_a_file_picker() {
    let mut keyboard = Keyboard::new(Vec::new());
    keyboard
        .app
        .replace(ndms_project::ProjectDocument::new(), &keyboard.ctx);
    keyboard.frame(None);
    keyboard.focus("File");
    assert!(keyboard.press(Key::Enter).is_empty());
    keyboard.focus("Save version with note…");
    let actions = keyboard.press(Key::Enter);
    assert!(matches!(actions.as_slice(), [Action::SaveVersionWithNote]));
    keyboard.dispatch(actions);
    keyboard.frame(None);
    assert!(matches!(
        keyboard.app.modal,
        Some(Modal::VersionNote { .. })
    ));
    keyboard.press(Key::Escape);
    assert!(keyboard.app.modal.is_none());
    assert!(keyboard.app.path().is_none());
}
