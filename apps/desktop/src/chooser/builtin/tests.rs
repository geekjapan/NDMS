// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Vec2, epaint::Shape};

struct Screen {
    ctx: egui::Context,
    chooser: Chooser,
    output: FullOutput,
    time: f64,
}

impl Screen {
    fn new(chooser: Chooser) -> Self {
        let mut screen = Self {
            ctx: egui::Context::default(),
            chooser,
            output: FullOutput::default(),
            time: 0.0,
        };
        screen.ctx.enable_accesskit();
        assert_eq!(screen.frame(vec![], 0.0), None);
        assert_eq!(screen.frame(vec![], 0.1), None);
        screen
    }

    fn frame(&mut self, events: Vec<Event>, elapsed: f64) -> Option<Vec<PathBuf>> {
        self.time += elapsed;
        let mut result = None;
        self.output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(540.0, 390.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| result = result.take().or_else(|| self.chooser.show(ctx)),
        );
        result
    }

    fn position(&self, label: &str) -> Option<Pos2> {
        self.output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                }
                _ => None,
            })
    }

    fn click_after(&mut self, label: &str, elapsed: f64) -> Option<Vec<PathBuf>> {
        let pos = self
            .position(label)
            .unwrap_or_else(|| panic!("missing {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            self.frame(vec![Event::PointerMoved(pos), button(true)], elapsed),
            None
        );
        let result = self.frame(vec![button(false)], 0.01);
        if result.is_none() {
            return self.frame(vec![], 0.01);
        }
        result
    }

    fn click(&mut self, label: &str) -> Option<Vec<PathBuf>> {
        self.click_after(label, 0.6)
    }

    #[cfg(unix)]
    fn has_text_input_value(&self, value: &str) -> bool {
        self.output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.role() == egui::accesskit::Role::TextInput && node.value() == Some(value)
            })
    }

    fn key(&mut self, key: Key) -> Option<Vec<PathBuf>> {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let result = self.frame(vec![event(true), event(false)], 0.6);
        result.or_else(|| self.frame(vec![], 0.01))
    }
}

fn dialog(directory: &Path, filename: &str, extensions: &[&str]) -> FileDialog {
    FileDialog {
        title: String::from("Choose a test item"),
        directory: Some(directory.to_path_buf()),
        file_name: filename.to_owned(),
        filters: vec![(
            String::from("Test type"),
            extensions.iter().map(|ext| (*ext).into()).collect(),
        )],
        create_directories: true,
        folders: false,
    }
}

#[test]
fn filter_and_multi_select_keep_paths_and_accept_case_insensitive_extensions() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("a.WAV");
    let second = root.path().join("b.wav");
    let other = root.path().join("clip.flac");
    for path in [&first, &second, &other] {
        fs::write(path, []).unwrap();
    }
    let mut dialog = dialog(root.path(), "", &["wav"]);
    dialog.filters.push(("Wildcard".into(), vec!["*".into()]));
    let mut screen = Screen::new(Chooser::new(dialog, Mode::Many));
    assert!(screen.position("clip.flac").is_none());
    assert!(
        screen
            .output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.label() == Some("a.WAV")
                    && node.supports_action(egui::accesskit::Action::Click)
            })
    );
    assert_eq!(screen.click("Test type"), None);
    assert_eq!(screen.click("Wildcard"), None);
    assert!(screen.position("clip.flac").is_some());
    assert_eq!(screen.click("Wildcard"), None);
    assert_eq!(screen.click("All files"), None);
    assert!(screen.position("clip.flac").is_some());
    assert_eq!(screen.click("a.WAV"), None);
    assert_eq!(screen.click("b.wav"), None);
    assert_eq!(screen.click("Open"), Some(vec![first, second]));
}

#[test]
fn double_click_opens_bundle_and_parent_navigation_chooses_current_folder() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("sub");
    let bundle = folder.join("Plug.VST3");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&bundle).unwrap();
    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["vst3"]), Mode::Open));
    assert_eq!(screen.click("sub/"), None);
    assert_eq!(screen.click_after("sub/", 0.08), None);
    assert_eq!(screen.click("Plug.VST3"), None);
    assert_eq!(screen.click_after("Plug.VST3", 0.08), Some(vec![bundle]));

    let mut screen = Screen::new(Chooser::new(dialog(&folder, "", &[]), Mode::Folder));
    assert_eq!(screen.click("Parent folder"), None);
    assert_eq!(
        screen.click("Choose folder"),
        Some(vec![root.path().to_path_buf()])
    );
}

/// PreferencesWindow.SampleFolders.cs 101-108 and BrowserView.Files.cs 309-319.
#[test]
fn f2085_several_folders_can_be_chosen_at_once() {
    let root = tempfile::tempdir().unwrap();
    let folders = ["drums", "keys", "loops"].map(|name| root.path().join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
    }
    let mut options = dialog(root.path(), "", &[]);
    options.folders = true;
    let mut screen = Screen::new(Chooser::new(options, Mode::Folder));
    assert_eq!(screen.click("drums/"), None);
    assert_eq!(screen.click("keys/"), None);
    assert_eq!(screen.click("loops/"), None);
    // A second click takes one out again.
    assert_eq!(screen.click("keys/"), None);
    let [drums, _, loops] = folders;
    assert_eq!(screen.click("Choose folder"), Some(vec![drums, loops]));
}

#[cfg(unix)]
#[test]
fn escaped_display_distinguishes_invalid_bytes_from_literal_names() {
    use std::os::unix::ffi::OsStrExt;

    assert_eq!(
        display_name(OsStr::from_bytes(b"clip\xfe.wav")),
        r"clip\xFE.wav"
    );
    assert_eq!(
        display_name(OsStr::from_bytes(b"clip\xff.wav")),
        r"clip\xFF.wav"
    );
    assert_eq!(display_name(OsStr::new(r"clip\xFE.wav")), r"clip\\xFE.wav");
    assert_eq!(display_name(OsStr::new("クリップ�.wav")), "クリップ�.wav");
}

#[cfg(target_os = "linux")]
#[test]
fn file_selection_preserves_distinct_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt;

    let root = tempfile::tempdir().unwrap();
    let first = root.path().join(OsStr::from_bytes(b"clip\xfe.WAV"));
    let second = root.path().join(OsStr::from_bytes(b"clip\xff.WAV"));
    let literal = root.path().join(r"clip\xFE.WAV");
    for file in [&first, &second, &literal] {
        fs::write(file, []).unwrap();
    }

    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["wav"]), Mode::Many));
    assert_eq!(screen.click(r"clip\xFE.WAV"), None);
    assert_eq!(screen.click(r"clip\xFF.WAV"), None);
    assert_eq!(screen.click(r"clip\\xFE.WAV"), None);
    assert_eq!(
        screen.click("Open"),
        Some(vec![literal, first, second.clone()])
    );

    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["wav"]), Mode::Save));
    assert_eq!(screen.click(r"clip\xFF.WAV"), None);
    assert!(screen.has_text_input_value(r"clip\xFF.WAV"));
    assert_eq!(screen.click("Save"), None);
    let prompt = format!(
        "Replace the existing file at {}/clip\\xFF.WAV?",
        root.path().display()
    );
    assert!(screen.position(&prompt).is_some());
    assert_eq!(screen.click("Replace"), Some(vec![second]));
}

#[test]
fn save_normalizes_before_confirming_an_existing_replaceable_file() {
    let root = tempfile::tempdir().unwrap();
    let destination = root.path().join("track.old.wav");
    fs::write(&destination, b"unchanged").unwrap();
    let mut screen = Screen::new(Chooser::new(
        dialog(root.path(), "track.old", &["wav"]),
        Mode::Save,
    ));
    assert_eq!(screen.click("Save"), None);
    assert!(screen.position("Replace").is_some());
    assert_eq!(screen.click("Keep existing"), None);
    assert_eq!(screen.click("Save"), None);
    assert_eq!(screen.click("Replace"), Some(vec![destination.clone()]));
    assert_eq!(fs::read(destination).unwrap(), b"unchanged");
}

#[test]
fn save_refuses_existing_nota_files_and_bundles() {
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("project.old.nota");
    fs::create_dir(&bundle).unwrap();
    let project_file = root.path().join("project-file.NOTA");
    fs::write(&project_file, b"unchanged").unwrap();

    for name in ["project.old", "project-file.NOTA"] {
        let mut screen = Screen::new(Chooser::new(
            dialog(root.path(), name, &["nota"]),
            Mode::Save,
        ));
        assert_eq!(screen.click("Save"), None);
        assert!(screen.position("Replace").is_none());
        assert!(
            screen
                .position("A Nota project destination must be unused. Choose a different name.")
                .is_some()
        );
    }
    let mut screen = Screen::new(Chooser::new(
        dialog(root.path(), "new-project", &["nota"]),
        Mode::Save,
    ));
    assert_eq!(
        screen.click("Save"),
        Some(vec![root.path().join("new-project.nota")])
    );
    assert!(bundle.is_dir());
    assert_eq!(fs::read(project_file).unwrap(), b"unchanged");
}

#[cfg(unix)]
#[test]
fn select_and_confirm_literal_backslash_filename_without_rewriting_path() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join(r"clip\xFE.wav");
    fs::write(&file, []).unwrap();
    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["wav"]), Mode::Save));
    assert_eq!(screen.click(r"clip\\xFE.wav"), None);
    assert!(screen.has_text_input_value(r"clip\\xFE.wav"));
    assert_eq!(screen.click("Save"), None);
    let prompt = format!(
        r"Replace the existing file at {}/clip\\xFE.wav?",
        root.path().display()
    );
    assert!(screen.position(&prompt).is_some());
    assert_eq!(screen.click("Replace"), Some(vec![file]));
}

#[test]
fn save_and_folder_creation_reject_paths_as_names() {
    let root = tempfile::tempdir().unwrap();
    let inside = root.path().join("inside");
    fs::create_dir(&inside).unwrap();
    let mut screen = Screen::new(Chooser::new(
        dialog(&inside, "../escape", &["wav"]),
        Mode::Save,
    ));
    assert_eq!(screen.click("Save"), None);
    assert_eq!(screen.click("New folder"), None);
    assert_eq!(
        screen.frame(vec![Event::Text("../escape".into())], 0.6),
        None
    );
    assert_eq!(screen.click("Create"), None);
    assert!(!root.path().join("escape").exists());
    assert!(
        screen
            .position("Enter a folder name without a folder path.")
            .is_some()
    );
    assert_eq!(screen.click("Back"), None);
    assert_eq!(screen.click("New folder"), None);
    assert_eq!(screen.frame(vec![Event::Text("new".into())], 0.6), None);
    assert_eq!(screen.click("Create"), None);
    assert!(inside.join("new").is_dir());
    assert_eq!(screen.click("Cancel"), Some(vec![]));
}

#[test]
fn keyboard_and_accesskit_can_open_files_and_enter_an_exact_path() {
    use egui::accesskit::{Action, ActionRequest, Role};

    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("a.wav");
    let second = root.path().join("z.wav");
    let bundle = root.path().join("set.NOTA");
    fs::write(&first, []).unwrap();
    fs::write(&second, []).unwrap();
    fs::create_dir(&bundle).unwrap();

    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["wav"]), Mode::Open));
    assert_eq!(screen.click("a.wav"), None);
    assert_eq!(screen.key(Key::ArrowDown), None);
    assert_eq!(screen.key(Key::Enter), Some(vec![second]));

    let mut screen = Screen::new(Chooser::new(dialog(root.path(), "", &["nota"]), Mode::Open));
    let tree = screen
        .output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap();
    let (location, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::TextInput)
        .unwrap();
    assert!(!node.labelled_by().is_empty());
    let focus = Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus,
        target: *location,
        data: None,
    });
    assert_eq!(screen.frame(vec![focus], 0.6), None);
    assert_eq!(
        screen.frame(
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND
                },
                Event::Paste(bundle.to_str().unwrap().into()),
            ],
            0.6
        ),
        None
    );
    assert_eq!(screen.key(Key::Enter), Some(vec![bundle]));
}
