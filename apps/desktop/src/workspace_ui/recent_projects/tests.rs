// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use eframe::egui::{self, Context, Event, FullOutput, Key, Modifiers, PointerButton, accesskit};
use ndms_session::Command;

use crate::{Action, Desktop, Modal, files, settings::Preferences, startup};

#[derive(Default)]
struct Store(BTreeMap<String, String>);

impl eframe::Storage for Store {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

struct Screen {
    ctx: Context,
    app: Desktop,
    time: f64,
}

impl Screen {
    fn new(recent: &[PathBuf], project: Option<&Path>) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(
            &ctx,
            recent.to_vec(),
            project.map(Path::to_path_buf),
            None,
            Preferences::default(),
        );
        app.settings.current.show_menu_bar = true;
        Self {
            ctx,
            app,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.001;
        let mut input = egui::RawInput {
            time: Some(self.time),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 1000.0),
            )),
            events,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        self.ctx.run(input, |ctx| {
            eframe::App::update(&mut self.app, ctx, &mut eframe::Frame::_new_kittest());
        })
    }

    fn until(&mut self, what: &str, done: impl Fn(&FullOutput) -> bool) -> FullOutput {
        let limit = Instant::now() + Duration::from_secs(5);
        loop {
            let output = self.frame(vec![]);
            if done(&output) {
                return output;
            }
            assert!(Instant::now() < limit, "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn press(&mut self, key: Key) -> FullOutput {
        self.press_all(&[key])
    }

    fn press_all(&mut self, keys: &[Key]) -> FullOutput {
        let events = keys.iter().flat_map(|&key| {
            [true, false].map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
        });
        self.frame(events.collect())
    }

    /// Runs the frames that show a chosen row as opening and then open it.
    fn finish_opening(&mut self) {
        while self.app.recent.opening().is_some() {
            self.frame(vec![]);
        }
    }

    fn activate(&mut self, label: &str) -> FullOutput {
        let output = self.frame(vec![]);
        let target = node(&output, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .0;
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )])
    }

    fn open_recent_menu(&mut self) {
        self.activate("File");
        self.activate("Open recent");
    }

    fn close_menus(&mut self) {
        self.press(Key::Escape);
        let output = self.until("menus stay open", |output| {
            node(output, "Open recent").is_none()
        });
        assert!(node(&output, "File").is_some());
    }

    fn regain_focus(&mut self) {
        self.frame(vec![Event::WindowFocused(false)]);
        self.frame(vec![Event::WindowFocused(true)]);
    }

    fn saved_list(&mut self) -> Vec<PathBuf> {
        let mut store = Store::default();
        eframe::App::save(&mut self.app, &mut store);
        eframe::get_value(&store, "recent").expect("saved recent projects")
    }

    fn volume(&self) -> f64 {
        self.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap()
    }

    fn set_volume(&mut self, value: f64) {
        let session = &self.app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        self.app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value }]),
            &self.ctx,
        );
    }
}

fn node<'a>(
    output: &'a FullOutput,
    label: &str,
) -> Option<(accesskit::NodeId, &'a accesskit::Node)> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes
        .iter()
        .find(|(_, node)| {
            node.label()
                .or(node.value())
                .map(|name| name.trim_end_matches(['⏵', ' ']))
                == Some(label)
        })
        .map(|(id, node)| (*id, node))
}

/// Menu rows naming `names`, from top to bottom. The project bar shows the open project's name
/// as plain text, so only buttons count.
fn offered<'a>(output: &'a FullOutput, names: &[&str]) -> Vec<&'a str> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let mut rows: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == accesskit::Role::Button)
        .filter_map(|(_, node)| Some((node.bounds()?.y0, node.label()?)))
        .filter(|(_, label)| names.contains(label))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, label)| label).collect()
}

/// Start window rows from top to bottom, with the selected ones marked.
fn rows(output: &FullOutput) -> Vec<(&str, bool)> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let mut rows: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.description()
                .is_some_and(|text| text.ends_with(".nota"))
        })
        .map(|(_, node)| {
            (
                node.bounds().unwrap().y0,
                node.label().unwrap(),
                node.toggled() == Some(accesskit::Toggled::True),
            )
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter()
        .map(|(_, name, selected)| (name, selected))
        .collect()
}

fn bundle(root: &Path, name: &str) -> PathBuf {
    let path = root.join(format!("{name}.nota"));
    fs::create_dir(&path).unwrap();
    fs::write(
        path.join("project.json"),
        r#"{"formatVersion":39,"tracks":[{"type":0,"name":"Lead","volume":0.5}]}"#,
    )
    .unwrap();
    path
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    (temp, root)
}

#[test]
fn f0109_start_window_lists_folders_that_exist_and_saves_the_whole_list() {
    let (_temp, root) = folder();
    let recent = [
        root.join("Deleted.nota"),
        root.join("Replaced by a file.nota"),
        root.join("No manifest.nota"),
        bundle(&root, "Current"),
        bundle(&root, "Moved"),
    ];
    fs::write(&recent[1], b"not a folder").unwrap();
    fs::create_dir(&recent[2]).unwrap();
    fs::rename(&recent[4], root.join("Elsewhere.nota")).unwrap();

    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    assert_eq!(rows(&start), [("No manifest", true), ("Current", false)]);
    assert_eq!(screen.saved_list(), recent);

    screen.press(Key::ArrowDown);
    screen.press(Key::Enter);
    screen.finish_opening();
    assert_eq!(screen.app.path(), Some(recent[3].as_path()));
    let saved = [3, 0, 1, 2, 4].map(|index| recent[index].clone());
    assert_eq!(screen.saved_list(), saved);
}

#[test]
fn f0109_start_window_without_a_remaining_project_says_so() {
    let (_temp, root) = folder();
    let recent = [root.join("Deleted.nota")];
    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    assert!(node(&start, "Open a project").is_some());
    // Nota keeps the list's heading and count, WelcomeWindow.cs lines 107 to 131.
    assert!(node(&start, "Recent projects").is_some());
    assert!(node(&start, "0").is_some());
    assert!(node(&start, "No recent projects").is_some());
    screen.press(Key::ArrowDown);
    screen.press(Key::Enter);
    screen.finish_opening();
    assert!(screen.app.path().is_none());
    assert_eq!(screen.saved_list(), recent);
}

#[test]
fn f0109_start_window_counts_the_projects_that_it_lists() {
    let (_temp, root) = folder();
    let recent = [
        bundle(&root, "First"),
        root.join("Deleted.nota"),
        bundle(&root, "Second"),
    ];
    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    assert_eq!(rows(&start).len(), 2);
    assert!(node(&start, "2").is_some());
    assert!(node(&start, "No recent projects").is_none());
}

#[test]
fn f0109_a_chosen_project_says_that_it_is_opening_before_it_opens() {
    fn shows(output: &FullOutput, text: &str) -> bool {
        output.shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Text(shape) if shape.galley.text() == text)
        })
    }

    let (_temp, root) = folder();
    let recent = ["First", "Second"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    assert!(!shows(&start, "Opening…"));

    screen.press_all(&[Key::ArrowDown, Key::Enter]);
    let marked = screen.press_all(&[Key::ArrowUp, Key::Escape]);
    assert!(shows(&marked, "Opening…"));
    assert_eq!(rows(&marked), [("First", false), ("Second", true)]);
    assert!(screen.app.path().is_none() && screen.app.show_welcome);

    screen.frame(vec![]);
    assert_eq!(screen.app.path(), Some(recent[1].as_path()));
    assert!(!screen.app.show_welcome);
}

#[test]
fn f0109_start_window_stays_closed_on_the_next_launch_when_switched_off() {
    let (_temp, root) = folder();
    let recent = [bundle(&root, "Current")];
    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    let switch = node(&start, "Show on startup").unwrap().1;
    assert_eq!(switch.toggled(), Some(accesskit::Toggled::True));
    let switched = screen.activate("Show on startup");
    let switch = node(&switched, "Show on startup").unwrap().1;
    assert_eq!(switch.toggled(), Some(accesskit::Toggled::False));
    assert!(screen.app.show_welcome);

    let mut store = Store::default();
    eframe::App::save(&mut screen.app, &mut store);
    let state = root.join("State");
    let launch = |screen: &mut Screen| {
        let preferences = eframe::get_value(&store, "preferences").unwrap();
        screen.app = Desktop::initialize(
            &screen.ctx,
            recent.to_vec(),
            None,
            Some(state.clone()),
            preferences,
        );
    };
    launch(&mut screen);
    let next = screen.frame(vec![]);
    assert!(node(&next, "Open a project").is_none());
    assert!(screen.app.workspace.is_some() && screen.app.path().is_none());
    assert!(screen.app.modal.is_none());

    // Unsaved work of a session that crashed is offered either way, Recoveries.cs lines 22 to 25.
    let session = &screen.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    screen.app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &screen.ctx,
    );
    screen.app.autosave_at = Some(Instant::now());
    screen.app.tick(&screen.ctx);
    screen.app = Desktop::initialize(&screen.ctx, vec![], None, None, Preferences::default());
    launch(&mut screen);
    assert!(!screen.app.show_welcome);
    assert!(matches!(screen.app.modal, Some(Modal::Recovery)));
}

#[test]
fn f0109_start_window_follows_moves_when_the_window_regains_focus() {
    let (_temp, root) = folder();
    let recent = ["First", "Second", "Third"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, None);
    screen.frame(vec![]);
    screen.press(Key::ArrowDown);
    let start = screen.frame(vec![]);
    assert_eq!(
        rows(&start),
        [("First", false), ("Second", true), ("Third", false)]
    );

    let away = root.join("Away.nota");
    fs::rename(&recent[1], &away).unwrap();
    screen.regain_focus();
    let moved = screen.until("the moved project is still listed", |output| {
        node(output, "Second").is_none()
    });
    assert_eq!(rows(&moved), [("First", false), ("Third", false)]);
    screen.press(Key::Enter);
    screen.finish_opening();
    assert!(
        screen.app.path().is_none(),
        "Return opened a project that was not selected"
    );
    assert_eq!(screen.saved_list(), recent);

    fs::rename(&away, &recent[1]).unwrap();
    screen.regain_focus();
    let back = screen.until("the returned project is still hidden", |output| {
        node(output, "Second").is_some()
    });
    assert_eq!(
        rows(&back),
        [("First", false), ("Second", true), ("Third", false)]
    );
    screen.press(Key::Enter);
    screen.finish_opening();
    assert_eq!(screen.app.path(), Some(recent[1].as_path()));
}

#[test]
fn f0109_opening_a_project_that_just_vanished_removes_its_row() {
    let (_temp, root) = folder();
    let recent = ["First", "Second"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, None);
    let start = screen.frame(vec![]);
    assert_eq!(rows(&start), [("First", true), ("Second", false)]);
    fs::remove_dir_all(&recent[0]).unwrap();
    screen.press(Key::Enter);
    let failed = screen.until("the deleted project is still listed", |output| {
        node(output, "First").is_none()
    });
    assert!(screen.app.notice.as_ref().unwrap().error);
    assert!(screen.app.path().is_none());
    assert_eq!(rows(&failed), [("Second", false)]);
    assert_eq!(screen.saved_list(), recent);
}

#[test]
fn f0112_menu_checks_folders_each_time_it_opens_without_touching_the_open_project() {
    let (_temp, root) = folder();
    let recent = ["Current", "Other", "Third"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, Some(&recent[0]));
    screen.frame(vec![]);
    screen.set_volume(0.25);
    let stamp = screen.app.workspace.as_ref().unwrap().session.stamp();

    screen.open_recent_menu();
    let menu = screen.until("recent projects are missing", |output| {
        node(output, "Third").is_some()
    });
    assert!(node(&menu, "Other").is_some());
    screen.close_menus();

    let away = root.join("Away.nota");
    fs::rename(&recent[1], &away).unwrap();
    screen.open_recent_menu();
    let menu = screen.until("the moved project is still offered", |output| {
        node(output, "Other").is_none()
    });
    assert!(node(&menu, "Third").is_some());
    screen.close_menus();
    assert_eq!(screen.saved_list(), recent);

    fs::rename(&away, &recent[1]).unwrap();
    screen.open_recent_menu();
    screen.until("the returned project is still hidden", |output| {
        node(output, "Other").is_some()
    });
    screen.close_menus();

    let session = &screen.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(screen.app.dirty());
    screen.app.dispatch(Action::Undo, &screen.ctx);
    assert_eq!(screen.volume(), 0.5);
    screen.app.dispatch(Action::Redo, &screen.ctx);
    assert_eq!(screen.volume(), 0.25);
}

#[test]
fn f0112_menu_reports_no_recent_projects_when_every_folder_is_gone() {
    let (_temp, root) = folder();
    let recent = [bundle(&root, "Only")];
    let mut screen = Screen::new(&recent, None);
    screen.frame(vec![]);
    fs::remove_dir_all(&recent[0]).unwrap();
    screen.open_recent_menu();
    // The start window behind the menu says the same as plain text.
    let menu = screen.until("the deleted project is still offered", |output| {
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        tree.nodes.iter().any(|(_, node)| {
            node.label() == Some("No recent projects")
                && node.role() == accesskit::Role::Button
                && node.is_disabled()
        })
    });
    assert!(node(&menu, "Only").is_none());
    assert_eq!(screen.saved_list(), recent);
}

#[test]
fn f0112_a_vanished_choice_keeps_the_current_project_its_edits_and_history() {
    let (_temp, root) = folder();
    let recent = ["Current", "Other"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, Some(&recent[0]));
    screen.frame(vec![]);
    screen.set_volume(0.25);
    screen.open_recent_menu();
    screen.activate("Other");
    assert!(matches!(screen.app.modal, Some(Modal::Changes(_))));
    fs::remove_dir_all(&recent[1]).unwrap();
    screen.activate("Discard changes");

    assert!(screen.app.notice.as_ref().unwrap().error);
    assert_eq!(screen.app.path(), Some(recent[0].as_path()));
    assert!(screen.app.dirty());
    assert_eq!(screen.volume(), 0.25);
    screen.app.dispatch(Action::Undo, &screen.ctx);
    assert_eq!(screen.volume(), 0.5);
    screen.app.dispatch(Action::Redo, &screen.ctx);
    assert_eq!(screen.volume(), 0.25);
    assert_eq!(screen.saved_list(), recent);
}

#[test]
fn f0112_saving_a_copy_lists_it_first_and_keeps_hidden_projects_up_to_ten() {
    let (_temp, root) = folder();
    let mut recent = vec![bundle(&root, "Current")];
    recent.extend((1..=9).map(|index| root.join(format!("Unplugged {index}.nota"))));
    let mut screen = Screen::new(&recent, Some(&recent[0]));
    screen.frame(vec![]);
    assert_eq!(screen.saved_list(), recent);

    let copy = root.join("Copy.nota");
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(copy.clone()));
    screen
        .app
        .dispatch(Action::SaveAs { version: false }, &screen.ctx);
    assert_eq!(screen.app.path(), Some(copy.as_path()));
    let mut saved = vec![copy];
    saved.extend_from_slice(&recent[..9]);
    assert_eq!(screen.saved_list(), saved);

    screen.open_recent_menu();
    let menu = screen.until("the saved copy is missing", |output| {
        !offered(output, &["Copy"]).is_empty()
    });
    assert_eq!(
        offered(&menu, &["Current", "Unplugged 1", "Copy"]),
        ["Copy", "Current"]
    );
}

#[test]
fn f0112_a_press_opens_the_pressed_project_even_after_the_list_shifts() {
    for (deleted, opened) in [("First", Some("Second")), ("Second", None)] {
        let (_temp, root) = folder();
        let recent = ["First", "Second", "Third"].map(|name| bundle(&root, name));
        let mut screen = Screen::new(&recent, None);
        screen.frame(vec![]);
        screen.activate("Close");
        screen.open_recent_menu();
        let menu = screen.until("recent projects are missing", |output| {
            node(output, "Third").is_some()
        });
        let center = |output: &FullOutput, label| {
            let bounds = node(output, label).unwrap().1.bounds().unwrap();
            egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            )
        };
        let pos = center(&menu, "Second");
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        screen.frame(vec![Event::PointerMoved(pos)]);
        screen.frame(vec![button(true)]);
        fs::remove_dir_all(root.join(format!("{deleted}.nota"))).unwrap();
        screen.frame(vec![Event::WindowFocused(true)]);
        let shifted = screen.until("the deleted project is still offered", |output| {
            node(output, deleted).is_none()
        });
        assert!(center(&shifted, "Third").distance(pos) < 4.0);
        screen.frame(vec![button(false)]);
        assert_eq!(
            screen.app.path().map(files::title).as_deref(),
            opened,
            "after deleting {deleted}"
        );
    }
}

#[test]
fn f0109_background_startup_offers_the_remaining_projects_and_saves_the_whole_list() {
    let (_temp, root) = folder();
    let recent = [root.join("Deleted.nota"), bundle(&root, "Current")];
    let mut screen = Screen::new(&[], None);
    screen.app = Desktop::initialize_preferences(&screen.ctx, None, Preferences::default(), None);
    screen.app.startup = Some(
        startup::Launch::start(&screen.ctx, recent.to_vec(), None, Some(root.join("State")))
            .unwrap(),
    );
    let start = screen.until("startup did not finish", |output| {
        node(output, "Open a project").is_some()
    });
    assert_eq!(rows(&start), [("Current", true)]);
    assert_eq!(screen.saved_list(), recent);
}

#[test]
fn f0109_an_arrow_and_return_in_one_frame_open_the_row_the_arrow_reached() {
    let (_temp, root) = folder();
    let recent = ["First", "Second"].map(|name| bundle(&root, name));
    let mut screen = Screen::new(&recent, None);
    screen.frame(vec![]);
    screen.press_all(&[Key::ArrowDown, Key::Enter]);
    screen.finish_opening();
    assert_eq!(screen.app.path(), Some(recent[1].as_path()));
}

#[test]
fn f0112_a_check_that_began_before_a_save_never_hides_the_saved_project() {
    let (_temp, root) = folder();
    let recent = [bundle(&root, "Current"), root.join("Copy.nota")];
    let mut screen = Screen::new(&recent, Some(&recent[0]));
    screen.frame(vec![]);
    let settle = Duration::from_millis(100);
    screen.open_recent_menu();
    screen.frame(vec![]);
    std::thread::sleep(settle);
    assert!(offered(&screen.frame(vec![]), &["Copy"]).is_empty());
    screen.frame(vec![Event::WindowFocused(true)]);
    std::thread::sleep(settle);
    files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(recent[1].clone()));
    screen
        .app
        .dispatch(Action::SaveAs { version: false }, &screen.ctx);
    assert_eq!(screen.app.path(), Some(recent[1].as_path()));
    let menu = screen.frame(vec![]);
    assert_eq!(offered(&menu, &["Current", "Copy"]), ["Copy", "Current"]);
}
