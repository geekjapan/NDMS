// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{ActionRequest, Node, NodeId, TreeUpdate};
use egui::{ImeEvent, PointerButton};

const SCREEN: Rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(420.0, 680.0));
const ENTRY: &str = "menu-test-text";

struct Harness {
    app: Desktop,
    ctx: Context,
    text: String,
    time: f64,
    actions: Vec<Action>,
    viewport_commands: Vec<egui::ViewportCommand>,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        ctx.data_mut(|data| data.insert_temp(Id::new("app-menu-test-platform"), true));
        let mut app = Desktop::empty(None, vec![]);
        app.settings.current.language = Language::English;
        let document = ndms_project::ProjectDocument::new();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        Self {
            app,
            ctx,
            text: String::new(),
            time: 0.0,
            actions: vec![],
            viewport_commands: vec![],
        }
    }

    fn run(&mut self, mut input: RawInput) -> TreeUpdate {
        self.time += 0.1;
        input.time = Some(self.time);
        input.screen_rect = Some(SCREEN);
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        self.actions.clear();
        let mut output = self.ctx.run(input, |ctx| {
            self.app.shortcuts(ctx, &mut self.actions);
            self.app.top(ctx, &mut self.actions);
            self.app.transport(ctx, &mut self.actions);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::singleline(&mut self.text).id(Id::new(ENTRY)));
            });
            self.app.settings_window(ctx, true, &mut self.actions);
            for action in std::mem::take(&mut self.actions) {
                assert!(matches!(
                    action,
                    Action::ToggleFullscreen
                        | Action::WindowCommand(_)
                        | Action::ToggleMetronome
                        | Action::Grid(..)
                        | Action::ClipEdit(..)
                ));
                self.app.dispatch(action, ctx);
            }
        });
        self.viewport_commands = std::mem::take(
            &mut output
                .viewport_output
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .commands,
        );
        output.platform_output.accesskit_update.unwrap()
    }

    fn frame(&mut self, modifiers: Modifiers, events: Vec<Event>) -> TreeUpdate {
        self.run(RawInput {
            modifiers,
            events,
            ..Default::default()
        })
    }

    fn idle(&mut self) -> TreeUpdate {
        self.frame(Modifiers::NONE, vec![])
    }

    fn press(&mut self, key: Key) -> TreeUpdate {
        self.frame(
            Modifiers::NONE,
            vec![
                key_event(key, true, Modifiers::NONE),
                key_event(key, false, Modifiers::NONE),
            ],
        )
    }

    fn click(&mut self, tree: &TreeUpdate, label: &str) {
        self.frame(
            Modifiers::NONE,
            vec![accesskit(tree, label, egui::accesskit::Action::Click)],
        );
    }

    fn click_pointer(&mut self, tree: &TreeUpdate, label: &str) {
        let pos = node_rect(tree, label).center();
        self.frame(
            Modifiers::NONE,
            vec![Event::PointerMoved(pos), pointer(pos, true)],
        );
        self.frame(Modifiers::NONE, vec![pointer(pos, false)]);
        self.frame(Modifiers::NONE, vec![Event::PointerGone]);
    }
}

fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    }
}

fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn labeled<'a>(tree: &'a TreeUpdate, label: &str) -> Option<&'a (NodeId, Node)> {
    tree.nodes.iter().find(|(_, node)| {
        node.label()
            .or(node.value())
            .map(|text| text.trim_end_matches([' ', '⏵']))
            == Some(label)
    })
}

fn node_rect(tree: &TreeUpdate, label: &str) -> Rect {
    let rect = labeled(tree, label)
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    Rect::from_min_max(
        pos2(rect.x0 as f32, rect.y0 as f32),
        pos2(rect.x1 as f32, rect.y1 as f32),
    )
}

fn accesskit(tree: &TreeUpdate, label: &str, action: egui::accesskit::Action) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target: labeled(tree, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .0,
        data: None,
    })
}

#[test]
fn f0268_edit_grid_lists_the_five_commands_and_runs_the_current_binding() {
    let mut ui = Harness::new();
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts": {"grid.snap": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6)}
    }))
    .unwrap();
    let bar = ui.idle();
    ui.click_pointer(&bar, "Menu");
    let popup = ui.idle();
    ui.click(&popup, "Edit");
    let edit = ui.idle();
    ui.click(&edit, "Grid");
    let grid = ui.idle();
    // The toggles show a check mark and join the shortcut with two spaces.
    for (label, key) in [
        ("Narrow grid", Key::Num1),
        ("Widen grid", Key::Num2),
        ("Triplets ", Key::Num3),
        ("Adaptive grid ", Key::Num5),
    ] {
        let binding = ui
            .ctx
            .format_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, key));
        assert!(
            labeled(&grid, &format!("{label} {binding}")).is_some(),
            "{label}"
        );
    }
    ui.click(&grid, "Snap to grid  F6");
    assert!(!ui.app.settings.current.arrangement_grid.snap);
    assert!(ui.app.settings.current.clip_grid.snap);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
    ui.ctx.memory_mut(|m| m.request_focus(Id::new(ENTRY)));
    ui.idle();
    ui.press(Key::F6);
    assert!(!ui.app.settings.current.arrangement_grid.snap);
}

#[test]
fn f1946_hamburger_at_transport_start_runs_action_and_view_toggle_roundtrips() {
    let mut ui = Harness::new();
    let bar = ui.idle();
    assert!(labeled(&bar, "File").is_none());
    let button = node_rect(&bar, "Menu");
    let rewind = node_rect(&bar, "Return to start");
    assert!(SCREEN.contains_rect(button));
    assert!(button.max.x < rewind.min.x && button.y_range().intersects(rewind.y_range()));

    ui.click_pointer(&bar, "Menu");
    let popup = ui.idle();
    for label in ["File", "Edit", "View", "Transport", "Help"] {
        assert!(labeled(&popup, label).is_some(), "missing {label}");
    }
    ui.click(&popup, "View");
    let view = ui.idle();
    ui.click(&view, "Toggle full screen F11");
    assert!(
        ui.viewport_commands
            .contains(&egui::ViewportCommand::Fullscreen(true))
    );
    assert!(labeled(&ui.idle(), "File").is_none());

    ui.press(Key::F10);
    let popup = ui.idle();
    ui.click(&popup, "View");
    let view = ui.idle();
    ui.click(&view, "Show menu bar");
    let shown = ui.idle();
    assert!(labeled(&shown, "File").is_some());
    assert!(labeled(&shown, "Menu").is_none());

    #[derive(Default)]
    struct Store(std::collections::HashMap<String, String>);
    impl eframe::Storage for Store {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn flush(&mut self) {}
    }

    let mut storage = Store::default();
    eframe::Storage::set_string(&mut storage, "preferences", "(classic:true)".into());
    assert!(!Preferences::load(Some(&storage)).show_menu_bar);
    eframe::App::save(&mut ui.app, &mut storage);
    assert!(Preferences::load(Some(&storage)).show_menu_bar);

    ui.app.settings.open();
    let settings = ui.idle();
    ui.click(&settings, "Appearance");
    let appearance = ui.idle();
    ui.click(&appearance, "Hidden");
    let appearance = ui.idle();
    ui.click(&appearance, "Apply");
    let hidden = ui.idle();
    assert!(labeled(&hidden, "Menu").is_some());
    assert!(labeled(&hidden, "File").is_none());
    eframe::App::save(&mut ui.app, &mut storage);
    assert!(!Preferences::load(Some(&storage)).show_menu_bar);
}

#[test]
fn f1946_keyboard_focus_alt_chords_and_ime_keep_text_editing() {
    let mut ui = Harness::new();
    ui.idle();
    ui.ctx
        .memory_mut(|memory| memory.request_focus(Id::new(ENTRY)));
    ui.frame(Modifiers::NONE, vec![Event::Text("a".into())]);
    assert_eq!(ui.text, "a");

    ui.frame(Modifiers::ALT, vec![]);
    assert!(
        labeled(
            &ui.frame(
                Modifiers::ALT,
                vec![
                    key_event(Key::B, true, Modifiers::ALT),
                    Event::Text("b".into()),
                ]
            ),
            "File"
        )
        .is_none()
    );
    assert!(labeled(&ui.idle(), "File").is_none());
    assert_eq!(ui.text, "ab");

    ui.frame(Modifiers::ALT, vec![]);
    ui.frame(
        Modifiers::ALT,
        vec![Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(1.0, 0.0),
            modifiers: Modifiers::ALT,
        }],
    );
    assert!(labeled(&ui.idle(), "File").is_none());

    ui.frame(Modifiers::ALT, vec![]);
    ui.run(RawInput {
        focused: false,
        events: vec![Event::WindowFocused(false)],
        ..Default::default()
    });
    assert!(labeled(&ui.idle(), "File").is_none());

    ui.ctx
        .memory_mut(|memory| memory.request_focus(Id::new(ENTRY)));
    ui.frame(
        Modifiers::NONE,
        vec![
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("候補".into())),
        ],
    );
    ui.press(Key::F10);
    assert!(labeled(&ui.idle(), "File").is_none());
    ui.frame(Modifiers::NONE, vec![Event::Ime(ImeEvent::Disabled)]);

    // X11 can report the end of text input together with the key.
    let before = ui.frame(Modifiers::ALT, vec![Event::Ime(ImeEvent::Disabled)]);
    assert!(labeled(&before, "File").is_none());
    ui.idle();
    let opened = ui.idle();
    assert_eq!(opened.focus, labeled(&opened, "File").unwrap().0);
    ui.press(Key::Escape);
    ui.frame(Modifiers::NONE, vec![Event::Text("c".into())]);
    assert_eq!(ui.text, "abc");

    ui.press(Key::F10);
    let opened = ui.idle();
    assert_eq!(opened.focus, labeled(&opened, "File").unwrap().0);
    ui.press(Key::ArrowDown);
    let moved = ui.idle();
    assert_eq!(moved.focus, labeled(&moved, "View").unwrap().0);
    ui.press(Key::ArrowUp);
    ui.idle();
    ui.press(Key::Enter);
    let file = ui.idle();
    let shortcut = ui.app.settings.current.label(&ui.ctx, Shortcut::New);
    assert!(labeled(&file, &format!("New project {shortcut}")).is_some());
    ui.press(Key::Escape);
    ui.frame(Modifiers::NONE, vec![Event::Text("d".into())]);
    assert_eq!(ui.text, "abcd");

    ui.app.settings.open();
    ui.press(Key::F10);
    assert!(labeled(&ui.idle(), "File").is_none());
}

#[test]
fn f1946_collapsed_and_full_menus_run_mixer_and_transport_and_reflect_the_state() {
    for bar in [false, true] {
        let mut ui = Harness::new();
        ui.app.settings.current.show_menu_bar = bar;
        ui.app.show_welcome = false;
        ui.app.show_mixer = false;
        let submenu = |ui: &mut Harness, name: &str| {
            ui.idle();
            if !bar {
                ui.press(Key::F10);
            }
            let top = ui.idle();
            ui.click(&top, name);
            ui.idle()
        };
        let view = submenu(&mut ui, "View");
        let mixer = format!(
            "Show mixer  {}",
            ui.app.settings.current.label(&ui.ctx, Shortcut::ShowMixer)
        );
        assert!(labeled(&view, "MIDI routes").is_some());
        ui.click(&view, &mixer);
        assert!(ui.app.show_mixer);
        let transport = submenu(&mut ui, "Transport");
        for (title, id) in [
            ("Record", Shortcut::Record),
            ("Loop", Shortcut::Loop),
            ("Metronome", Shortcut::Metronome),
        ] {
            let label = format!("{title}  {}", ui.app.settings.current.label(&ui.ctx, id));
            assert!(labeled(&transport, &label).is_some(), "{label}");
        }
        let click = format!(
            "Metronome  {}",
            ui.app.settings.current.label(&ui.ctx, Shortcut::Metronome)
        );
        ui.click(&transport, &click);
        let manifest = |app: &Desktop| {
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["transport"]["metronomeOn"]
                .as_bool()
                .unwrap_or(false)
        };
        assert!(manifest(&ui.app));
        let transport = submenu(&mut ui, "Transport");
        assert_eq!(
            labeled(&transport, &click).unwrap().1.toggled(),
            Some(egui::accesskit::Toggled::True)
        );
        ui.press(Key::Escape);
        // The click is no step to undo (EngineTransport.cpp:203-208).
        assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert!(manifest(&ui.app));
        let transport = submenu(&mut ui, "Transport");
        ui.click(&transport, &click);
        assert!(!manifest(&ui.app));
    }
}

#[test]
fn f1946_both_edit_menus_show_the_changed_key_and_duplicate_the_selected_clip() {
    for bar in [false, true] {
        let mut ui = Harness::new();
        let project = ndms_project::ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,
            "tracks":[{"type":1,"midiClips":[{"startBeat":1,"lengthBeats":4,"notes":[{"pitch":60,"start":0.5,"length":1.}]}]}]
        })).unwrap();
        let mut ws = Workspace::new(project, &ui.ctx, false);
        let before = ws.session.document().manifest().clone();
        ws.arrangement.selection = Some(crate::arrangement::Selection {
            track: ws.session.track_id(0).unwrap(),
            clip: Some(0),
        });
        ui.app.workspace = Some(ws);
        let chord = egui::KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::K);
        ui.app.settings.current =
            serde_json::from_value(serde_json::json!({"shortcuts":{"edit.duplicate":chord}}))
                .unwrap();
        ui.app.settings.current.language = Language::English;
        ui.app.settings.current.show_menu_bar = bar;
        ui.app.show_welcome = false;
        ui.idle();
        if !bar {
            ui.press(Key::F10);
        }
        let top = ui.idle();
        ui.click(&top, "Edit");
        let tree = ui.idle();
        let label = |title, id| format!("{title} {}", ui.app.settings.current.label(&ui.ctx, id));
        assert!(
            labeled(&tree, &label("Insert silence", Shortcut::EditInsertSilence))
                .unwrap()
                .1
                .is_disabled()
        );
        assert!(
            !labeled(&tree, &label("Split at playhead", Shortcut::EditSplit))
                .unwrap()
                .1
                .is_disabled()
        );
        ui.click(
            &tree,
            &format!("Duplicate clips {}", ui.ctx.format_shortcut(&chord)),
        );
        assert_eq!(
            ui.app.workspace.as_ref().unwrap().song.tracks[0]
                .clips
                .len(),
            2
        );
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(
            ui.app
                .workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(
            ui.app.workspace.as_ref().unwrap().song.tracks[0]
                .clips
                .len(),
            2
        );
    }
}

#[test]
fn f1946_grid_menu_shows_the_saved_binding_and_checks_the_actual_setting() {
    let mut ui = Harness::new();
    let key = egui::KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::K);
    ui.app.settings.current =
        serde_json::from_value(serde_json::json!({"shortcuts":{"grid.snap":key}})).unwrap();
    ui.app.settings.current.language = Language::English;
    ui.app.settings.current.show_menu_bar = true;
    ui.app.show_welcome = false;
    let grid_menu = |ui: &mut Harness| {
        let bar = ui.idle();
        ui.click(&bar, "Edit");
        let edit = ui.idle();
        ui.click(&edit, "Grid");
        ui.idle()
    };
    let grid = grid_menu(&mut ui);
    let snap = format!("Snap to grid  {}", ui.ctx.format_shortcut(&key));
    assert_eq!(
        labeled(&grid, &snap).unwrap().1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    ui.click(&grid, &snap);
    assert!(!ui.app.settings.current.arrangement_grid.snap);
    let grid = grid_menu(&mut ui);
    assert_eq!(
        labeled(&grid, &snap).unwrap().1.toggled(),
        Some(egui::accesskit::Toggled::False)
    );
}

/// MainWindow.axaml.cs:149-156 and MainWindow.MenuButton.cs:118-119.
#[test]
fn f1941_full_screen_starts_with_the_transport_or_the_menu_bar_that_is_shown() {
    let mut ui = Harness::new();
    let show = |ui: &mut Harness, fullscreen| {
        let mut input = RawInput::default();
        let root = input.viewports.entry(ViewportId::ROOT).or_default();
        root.fullscreen = Some(fullscreen);
        ui.run(input)
    };
    let windowed = show(&mut ui, false);
    assert!(labeled(&windowed, "Recording…").is_some());
    assert!(node_rect(&windowed, "Menu").top() > 55.0);

    show(&mut ui, true);
    let full = show(&mut ui, true);
    for gone in [
        "Recording…",
        "Assistant",
        "Scripts",
        "Audio output and MIDI ports",
    ] {
        assert!(labeled(&full, gone).is_none(), "{gone}");
    }
    assert!(node_rect(&full, "Menu").bottom() < 50.0);

    // The recording window opens from the transport, so it has to be drawn without the bar.
    ui.app.recording.reveal();
    show(&mut ui, true);
    let full = show(&mut ui, true);
    assert!(labeled(&full, "Recording").is_some());

    ui.app.settings.current.show_menu_bar = true;
    show(&mut ui, true);
    let full = show(&mut ui, true);
    let file = node_rect(&full, "File");
    assert!(file.bottom() < 40.0, "{file:?}");
    assert!(labeled(&full, "Recording…").is_none());

    ui.app.settings.current.show_menu_bar = false;
    show(&mut ui, false);
    let windowed = show(&mut ui, false);
    assert!(labeled(&windowed, "Recording…").is_some());
    assert!(node_rect(&windowed, "Menu").top() > 55.0);

    // The start screen has no transport, so its bar stays.
    ui.app.show_welcome = true;
    show(&mut ui, true);
    let welcome = show(&mut ui, true);
    assert!(labeled(&welcome, "Open…").is_some());
}

#[test]
fn f1946_the_edit_menu_lists_every_command_in_every_view() {
    for (view, maximized) in [
        (View::Arrangement, false),
        (View::Session, false),
        (View::Modular, false),
        (View::Arrangement, true),
    ] {
        let mut ui = Harness::new();
        ui.app.settings.current.show_menu_bar = true;
        ui.app.view = view;
        ui.app.clip_maximized = maximized;
        let tree = ui.idle();
        ui.click(&tree, "Edit");
        ui.idle();
        let tree = ui.idle();
        for label in [
            "Duplicate",
            "Insert scene",
            "Split",
            "Consolidate",
            "Duplicate time",
            "Insert silence",
            "Lock envelopes",
            "Cut",
            "Copy",
            "Paste",
            "Paste bounced audio",
            "Delete",
        ] {
            let found = tree
                .nodes
                .iter()
                .filter_map(|(_, node)| node.label())
                .any(|name| name == label || name.starts_with(label));
            assert!(found, "{label} is missing, maximized: {maximized}");
        }
    }
}
