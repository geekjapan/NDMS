// SPDX-License-Identifier: AGPL-3.0-only

use super::super::{BrowserTarget, Mode};
use super::*;
use eframe::egui::{Event, FullOutput, RawInput, Rect, accesskit, pos2, vec2};
use ndms_project::ProjectDocument;
use ndms_session::ProjectSession;
use serde_json::json;
use std::time::{Duration, Instant};

struct Browser {
    ctx: Context,
    state: BrowserState,
    session: ProjectSession,
}

impl Browser {
    fn open(path: &Path, tab: Tab) -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut state = BrowserState::default();
        state.configure(Some(path.to_owned()));
        state.tab = tab;
        Self {
            ctx,
            state,
            session: ProjectSession::new(ProjectDocument::new()),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.draw(RawInput {
            events,
            ..RawInput::default()
        })
    }

    fn draw(&mut self, input: RawInput) -> FullOutput {
        let frame = self.render(input);
        self.state
            .pump(&self.ctx, &mut self.session, None, 0.0)
            .unwrap();
        frame
    }

    fn render(&mut self, mut input: RawInput) -> FullOutput {
        input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0)));
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                self.state.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &self.session,
                        selected_track: None,
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
            });
        })
    }

    fn click(&mut self, frame: &FullOutput, label: &str, occurrence: usize) -> FullOutput {
        self.frame(vec![Self::click_event(frame, label, occurrence)])
    }

    fn click_event(frame: &FullOutput, label: &str, occurrence: usize) -> Event {
        let mut actions = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.label() == Some(label)
                    && !node.is_disabled()
                    && node.supports_action(accesskit::Action::Click)
            })
            .collect::<Vec<_>>();
        actions.sort_by(|(_, a), (_, b)| a.bounds().unwrap().y0.total_cmp(&b.bounds().unwrap().y0));
        let target = actions
            .get(occurrence)
            .unwrap_or_else(|| panic!("Missing action {label}"))
            .0;
        Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        })
    }

    fn wait_for_scans(&mut self) {
        self.frame(Vec::new());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.state.scans.is_empty() {
            assert!(Instant::now() < deadline, "sample folder scan timed out");
            std::thread::sleep(Duration::from_millis(2));
            self.frame(Vec::new());
        }
    }

    fn drop_folders(&mut self, paths: &[&Path]) {
        self.draw(RawInput {
            events: vec![Event::PointerMoved(pos2(200.0, 90.0))],
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.to_path_buf()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
    }
}

fn has_label(output: &FullOutput, label: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label().or(node.value()) == Some(label))
}

fn folder(path: &Path, name: &str) -> PathBuf {
    let path = path.join(name);
    fs::create_dir(&path).unwrap();
    path
}

#[test]
fn child_names_and_browse_files_use_secondary_ink_except_for_the_located_source() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let samples = folder(&root, "SamplesRoot");
    // The tree lists a folder only once it holds a file (BrowserViewModel.cs:863-884).
    fs::write(folder(&samples, "Subfolder").join("Inner.wav"), []).unwrap();
    let source = samples.join("Signal.wav");
    fs::write(&source, []).unwrap();
    let mut browser = Browser::open(&root.join("state"), Tab::Files);
    browser.drop_folders(&[&samples]);
    browser.wait_for_scans();

    let ink = |frame: &FullOutput, name: &str| {
        frame
            .shapes
            .iter()
            .find_map(|paint| {
                let egui::Shape::Text(text) = &paint.shape else {
                    return None;
                };
                (text.galley.text() == name).then(|| {
                    let color = text.galley.job.sections[0].format.color;
                    text.override_text_color
                        .unwrap_or(if color == egui::Color32::PLACEHOLDER {
                            text.fallback_color
                        } else {
                            color
                        })
                })
            })
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    let tree = browser.frame(vec![]);
    assert!(!has_label(&tree, "SamplesRoot"));
    let secondary = theme::role_color("TextSecondary", egui::Color32::PLACEHOLDER);
    assert_eq!(ink(&tree, "Subfolder"), secondary);
    assert_eq!(ink(&tree, "Signal.wav"), secondary);
    browser.click(&tree, "Browse", 0);
    let browse = browser.frame(vec![]);
    assert_eq!(ink(&browse, "▸ Subfolder"), theme::color(theme::INK));
    assert_eq!(ink(&browse, "Signal.wav"), secondary);
    browser.state.mark_clip_source(Some(source));
    assert_eq!(
        ink(&browser.frame(vec![]), "Signal.wav"),
        theme::color(theme::AMBER)
    );
}

#[test]
fn f1781_browsing_a_volume_only_indexes_the_subfolder_added_from_its_menu() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let volume = folder(&root, "Test drive");
    let selected = folder(&volume, "Selected");
    let nested = folder(&selected, "Nested");
    fs::write(volume.join("outside.mid"), []).unwrap();
    fs::write(nested.join("inside.mid"), []).unwrap();
    let state = root.join("state");
    let mut browser = Browser::open(&state, Tab::Files);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Browse", 0);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Volumes", 0);
    browser.state.files.volumes = Some(vec![volume.clone()]);
    let menu = browser.frame(vec![]);
    browser.click(&menu, volume.to_str().unwrap(), 0);
    assert_eq!(browser.state.files.location.as_ref(), Some(&volume));
    let deadline = Instant::now() + Duration::from_secs(5);
    let listed = loop {
        let frame = browser.frame(vec![]);
        if has_label(&frame, "outside.mid") {
            break frame;
        }
        assert!(Instant::now() < deadline, "volume was not listed");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(!has_label(&listed, "inside.mid"));
    assert!(browser.state.preferences.roots.is_empty());
    assert!(browser.state.scans.is_empty() && browser.state.library.is_empty());
    let pos = listed
        .shapes
        .iter()
        .find_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if text.galley.text() == "▸ Selected" => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .unwrap();
    let right = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Secondary,
        modifiers: egui::Modifiers::NONE,
    };
    browser.frame(vec![Event::PointerMoved(pos), right(true)]);
    browser.frame(vec![right(false)]);
    let menu = browser.frame(vec![]);
    browser.click(&menu, "Add to sample folders", 0);
    browser.wait_for_scans();
    assert_eq!(
        browser.state.preferences.roots,
        std::slice::from_ref(&selected)
    );
    assert!(
        !browser
            .state
            .in_approved_folder(&volume.join("outside.mid"))
    );
    assert_eq!(browser.state.files.location.as_ref(), Some(&volume));
    let frame = browser.frame(vec![]);
    browser.click(&frame, "▸ Selected", 0);
    assert_eq!(browser.state.files.location.as_ref(), Some(&selected));
    browser
        .state
        .open_picked_folder(&browser.ctx, &nested)
        .unwrap();
    assert_eq!(browser.state.files.location.as_ref(), Some(&nested));
    assert!(has_label(&browser.frame(vec![]), "inside.mid"));
    let mut restored = Browser::open(&state, Tab::Files);
    restored.wait_for_scans();
    assert_eq!(restored.state.preferences.roots, [selected]);
    assert_eq!(restored.state.library.len(), 1);
    assert_eq!(restored.state.library[0].path, nested.join("inside.mid"));
    assert!(!restored.session.can_undo() && !restored.session.can_redo());
}

#[test]
fn f1781_volume_menu_keeps_registered_shortcuts_without_indexing_neighbors() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let a = folder(&root, "First");
    let b = folder(&root, "Second");
    let unapproved = folder(&root, "Not selected");
    fs::write(unapproved.join("hidden.mid"), []).unwrap();
    let mut browser = Browser::open(&root.join("state"), Tab::Files);
    browser.drop_folders(&[&a, &b]);
    browser.wait_for_scans();
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Browse", 0);
    assert_eq!(browser.state.files.location.as_ref(), Some(&a));
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Volumes", 0);
    let menu = browser.frame(vec![]);
    assert!(has_label(&menu, "Browse without indexing"));
    assert!(!browser.state.in_approved_folder(&unapproved));
    assert!(browser.state.scans.is_empty());
    browser.click(&menu, "Second", 0);
    assert_eq!(browser.state.files.location.as_ref(), Some(&b));
    let frame = browser.frame(vec![]);
    browser.click(&frame, "←", 0);
    assert_eq!(browser.state.files.location.as_ref(), Some(&a));
    assert!(browser.state.library.is_empty());
    assert_eq!(browser.state.preferences.roots, [a, b]);
}

#[test]
fn f1775_browse_and_locate_installed_packs_under_the_current_default_without_moving_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let first = folder(&root, "First");
    let second = folder(&root, "Second");
    let actual_downloads = folder(&second, "Downloaded");
    fs::write(actual_downloads.join("private.mid"), []).unwrap();
    let pack = folder(&root, "Signal pack");
    let source = pack.join("Pulse.mid");
    fs::write(&source, []).unwrap();
    let mut browser = Browser::open(&root.join("state"), Tab::Files);
    browser.drop_folders(&[&first, &second]);
    browser
        .state
        .set_pack_roots(&browser.ctx, vec![pack.clone(), pack.clone()]);
    browser.wait_for_scans();
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Browse", 0);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "▸ Downloaded", 0);
    let frame = browser.frame(vec![]);
    assert!(!has_label(&frame, "Copy"));
    browser.click(&frame, "▸ Signal pack", 0);
    let frame = browser.frame(vec![]);
    assert!(has_label(&frame, "Pulse.mid"));
    assert_eq!(browser.state.files.location.as_ref(), Some(&pack));
    browser.click(&frame, "↑", 0);
    assert!(has_label(&browser.frame(vec![]), "▸ Signal pack"));
    browser
        .state
        .folder_action(&browser.ctx, Action::SetDefault(second.clone()))
        .unwrap();
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Home", 0);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "▸ Downloaded", 0);
    let frame = browser.frame(vec![]);
    assert!(has_label(&frame, "private.mid") && has_label(&frame, "▸ Signal pack"));
    assert_eq!(
        browser.state.files.location.as_ref(),
        Some(&actual_downloads)
    );
    browser.state.locate_clip_file(source.clone()).unwrap();
    let frame = browser.frame(vec![]);
    assert!(has_label(&frame, "Pulse.mid"));
    assert!(has_label(&frame, "Downloaded"));
    browser.state.query = "pulse".into();
    assert!(has_label(&browser.frame(vec![]), "Pulse.mid"));
    browser.state.set_pack_roots(&browser.ctx, vec![]);
    assert!(!browser.state.in_approved_folder(&source));
    assert!(browser.state.selected.is_none());
    assert!(!has_label(&browser.frame(vec![]), "Pulse.mid"));
    assert!(source.exists() && !first.join("Downloaded").exists());
    assert_eq!(browser.state.preferences.roots, [first, second]);
}

#[test]
fn f1775_folder_labels_defaults_and_removal_persist_through_browser_controls() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = folder(&root, "Drums");
    let b = folder(&root, "Loops");
    let sample = b.join("Retained.mid");
    fs::write(&sample, []).unwrap();
    let state = root.join("state");
    let mut browser = Browser::open(&state, Tab::Files);
    browser.frame(Vec::new());
    browser.drop_folders(&[&a, &b]);
    browser.wait_for_scans();
    assert_eq!(browser.state.preferences.roots, [a.clone(), b.clone()]);

    let frame = browser.frame(Vec::new());
    browser.click(&frame, "Settings", 0);
    let frame = browser.frame(Vec::new());
    assert!(has_label(&frame, "Drums"));
    browser.click(&frame, "Rename", 1);
    let frame = browser.frame(Vec::new());
    assert!(has_label(&frame, "Folder display name"));
    let frame = browser.frame(vec![Event::Text("  素材 Loops  ".into())]);
    browser.click(&frame, "Save name", 0);
    let frame = browser.frame(Vec::new());
    assert!(has_label(&frame, "素材 Loops"));
    browser.click(&frame, "Set as default", 0);

    let mut reopened = Browser::open(&state, Tab::Files);
    reopened.wait_for_scans();
    let frame = reopened.frame(Vec::new());
    assert!(has_label(&frame, "素材 Loops"));
    reopened.state.query = "素材".into();
    assert!(has_label(&reopened.frame(Vec::new()), "素材 Loops"));
    reopened.state.query = "Loops".into();
    assert!(has_label(&reopened.frame(Vec::new()), "素材 Loops"));
    reopened.state.query.clear();
    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Browse", 0);
    assert!(matches!(reopened.state.files.mode, Mode::Browse));
    assert_eq!(reopened.state.files.location.as_ref(), Some(&b));
    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Computer", 0);
    assert!(reopened.state.files.location.is_none());
    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Home", 0);
    assert_eq!(reopened.state.files.location.as_ref(), Some(&b));

    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Settings", 0);
    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Remove from browser", 1);
    let reread = Browser::open(&state, Tab::Settings);
    assert_eq!(reread.state.preferences.roots, [a]);
    assert!(!reread.state.in_approved_folder(&sample));
    assert!(sample.is_file());
}

#[test]
fn f1775_legacy_home_is_the_pack_destination_even_when_temporarily_unavailable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let first = folder(&root, "First");
    let second = folder(&root, "Second");
    let state = root.join("state");
    let settings = state.join("browser/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(&settings, json!({"roots": [first, second]}).to_string()).unwrap();
    let mut browser = Browser::open(&state, Tab::Settings);
    browser.wait_for_scans();
    let frame = browser.frame(vec![]);
    assert_eq!(browser.state.default_folder(), Some(&first));
    assert_eq!(browser.state.preferences.default_folder, None);
    assert_eq!(browser.state.sample_pack_folder(), Some(&first));
    assert!(has_label(&frame, "Default · New packs in Downloaded"));
    assert!(!first.join("Downloaded").exists());

    let offline = root.join("offline");
    fs::rename(&first, &offline).unwrap();
    let mut reopened = Browser::open(&state, Tab::Settings);
    reopened.wait_for_scans();
    let frame = reopened.frame(vec![]);
    assert!(has_label(&frame, "First (Unavailable)"));
    assert_eq!(reopened.state.sample_pack_folder(), Some(&first));
    assert!(!first.exists() && !second.join("Downloaded").exists());
    reopened.click(&frame, "Set as default", 0);
    assert_eq!(
        Preferences::load(&settings)
            .unwrap()
            .default_folder
            .as_ref(),
        Some(&second)
    );
    let frame = reopened.frame(vec![]);
    reopened.click(&frame, "Remove from browser", 1);
    assert_eq!(
        Preferences::load(&settings).unwrap().default_folder,
        Some(first)
    );
    assert!(!reopened.session.can_undo());
}

#[test]
fn f1775_new_folders_reject_canonical_duplicates_and_overlap_in_both_directions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let drums = folder(&root, "Drums");
    let subset = folder(&drums, "Live");
    let sibling = folder(&root, "Drums2");
    let mut browser = Browser::open(&root.join("state"), Tab::Settings);
    let add = |browser: &mut Browser, path: &Path| browser.state.approve_folder(&browser.ctx, path);
    #[cfg(unix)]
    {
        let directory_alias = root.join("Alias");
        std::os::unix::fs::symlink(&drums, &directory_alias).unwrap();
        add(&mut browser, &directory_alias).unwrap();
        assert!(
            add(&mut browser, &directory_alias)
                .unwrap_err()
                .contains("already registered")
        );
    }
    #[cfg(not(unix))]
    add(&mut browser, &drums).unwrap();
    assert!(
        add(&mut browser, &drums)
            .unwrap_err()
            .contains("already registered")
    );
    assert!(add(&mut browser, &subset).unwrap_err().contains("inside"));
    assert!(add(&mut browser, &root).unwrap_err().contains("contains"));
    assert!(add(&mut browser, &drums.join("missing")).is_err());
    add(&mut browser, &sibling).unwrap();
    browser.wait_for_scans();
    assert_eq!(browser.state.preferences.roots, [drums, sibling]);
    assert!(!browser.state.in_approved_folder(&root));
}

#[test]
fn f1775_legacy_roots_are_kept_and_overlap_and_unavailability_are_visible() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = folder(&root, "Drums");
    let b = folder(&a, "Nested");
    let missing = root.join("Disconnected");
    let sample = b.join("Retained.mid");
    fs::write(&sample, []).unwrap();
    let state = root.join("state");
    let settings = state.join("browser/settings.json");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let original = serde_json::to_vec_pretty(&json!({
        "roots": [&a, &a, &b, &missing],
        "favorites": [&sample],
    }))
    .unwrap();
    fs::write(&settings, &original).unwrap();

    let mut browser = Browser::open(&state, Tab::Settings);
    browser.wait_for_scans();
    let frame = browser.frame(Vec::new());
    assert!(has_label(
        &frame,
        "Existing sample folders overlap. To resolve the overlap, remove a redundant registration. Files stay on disk."
    ));
    assert!(has_label(&frame, "Disconnected (Unavailable)"));
    assert_eq!(browser.state.default_folder(), Some(&a));
    assert_eq!(fs::read(&settings).unwrap(), original);
    assert_eq!(
        browser.state.preferences.roots,
        [a.clone(), a.clone(), b.clone(), missing.clone()]
    );

    browser.click(&frame, "Remove from browser", 0);
    let frame = browser.frame(Vec::new());
    browser.click(&frame, "Remove from browser", 1);
    let frame = browser.frame(Vec::new());
    assert!(!has_label(
        &frame,
        "Existing sample folders overlap. To resolve the overlap, remove a redundant registration. Files stay on disk."
    ));
    let restored = Preferences::load(&settings).unwrap();
    assert_eq!(restored.roots, [a, missing.clone()]);
    assert_eq!(restored.favorites, std::slice::from_ref(&sample));
    assert!(sample.is_file());

    fs::create_dir(&missing).unwrap();
    browser.click(&frame, "Rescan", 0);
    browser.wait_for_scans();
    assert!(has_label(&browser.frame(Vec::new()), "Disconnected"));
}

#[test]
fn f1775_reveal_requires_an_existing_canonical_directory_and_passes_literal_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = folder(&root, "Drums & loops");
    let command = reveal_command(&path).unwrap();
    #[cfg(target_os = "macos")]
    {
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [std::ffi::OsStr::new("-R"), path.as_os_str()]
        );
    }
    #[cfg(target_os = "linux")]
    {
        assert_eq!(command.get_program(), "xdg-open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), [path.as_os_str()]);
    }
    #[cfg(windows)]
    {
        assert!(Path::new(command.get_program()).ends_with("explorer.exe"));
        assert_eq!(command.get_args().count(), 1);
    }
    let file = path.join("file");
    fs::write(&file, []).unwrap();
    assert!(reveal_command(&file).is_err());
    assert!(reveal_command(&path.join("missing")).is_err());
    #[cfg(unix)]
    {
        let alias = root.join("Alias");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        assert!(reveal_command(&alias).is_err());
    }
}

#[test]
fn f2085_defaults_suggest_picker_locations_without_registering_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let documents = folder(&root, "書類");
    let music = folder(&root, "Musik");
    let projects = documents.join("NDMS Projects");
    let samples = music.join("NDMS Samples");
    let state = root.join("state");
    let open = |tab| {
        let mut browser = Browser::open(&state, tab);
        assert!(
            browser
                .state
                .library_locations
                .set(super::super::user_dirs::Locations {
                    projects: Some(projects.clone()),
                    samples: Some(samples.clone()),
                })
                .is_ok()
        );
        browser.state.set_known_projects(std::iter::empty(), true);
        browser
    };

    let mut browser = open(Tab::Settings);
    let samples_label = format!("Default · {}", samples.display());
    let projects_label = format!("Default · {}", projects.display());
    assert!(has_label(&browser.frame(Vec::new()), &samples_label));
    assert_eq!(
        browser.state.audio_import_directory(),
        Some(music.as_path())
    );
    let frame = browser.frame(Vec::new());
    browser.click(&frame, "Projects", 0);
    assert!(has_label(&browser.frame(Vec::new()), &projects_label));
    assert_eq!(
        browser.state.project_picker_directory(),
        Some(documents.as_path())
    );
    assert!(!projects.exists());
    assert!(!samples.exists());
    assert!(!state.join("browser/settings.json").exists());

    fs::create_dir(&projects).unwrap();
    fs::create_dir(&samples).unwrap();
    let unrelated_sample = samples.join("Unselected.mid");
    fs::write(&unrelated_sample, []).unwrap();
    let unrelated_project = projects.join("Unselected.nota");
    ndms_storage::save_as(&ProjectDocument::new(), &unrelated_project).unwrap();
    assert_eq!(
        browser.state.project_picker_directory(),
        Some(projects.as_path())
    );
    assert_eq!(
        browser.state.audio_import_directory(),
        Some(samples.as_path())
    );
    assert!(!browser.state.in_approved_folder(&unrelated_sample));
    assert!(!browser.state.can_open_project(&unrelated_project, false));
    assert!(!has_label(&browser.frame(Vec::new()), "Unselected"));

    let custom_projects = folder(&root, "Selected projects");
    let custom_samples = folder(&root, "Selected samples");
    browser.state.set_projects_folder(&custom_projects).unwrap();
    browser
        .state
        .approve_folder(&browser.ctx, &custom_samples)
        .unwrap();
    browser.frame(Vec::new());

    let mut reopened = open(Tab::Projects);
    let frame = reopened.frame(Vec::new());
    assert_eq!(
        reopened.state.project_picker_directory(),
        Some(custom_projects.as_path())
    );
    assert_eq!(
        reopened.state.audio_import_directory(),
        Some(custom_samples.as_path())
    );
    reopened.click(&frame, "Clear", 0);
    let frame = reopened.frame(Vec::new());
    assert!(has_label(&frame, &projects_label));
    assert_eq!(
        reopened.state.project_picker_directory(),
        Some(projects.as_path())
    );
    assert!(!reopened.state.can_open_project(&unrelated_project, false));

    reopened.click(&frame, "Settings", 0);
    let frame = reopened.frame(Vec::new());
    reopened.click(&frame, "Remove from browser", 0);
    let mut reopened = open(Tab::Settings);
    assert!(has_label(&reopened.frame(Vec::new()), &samples_label));
    assert_eq!(
        reopened.state.project_picker_directory(),
        Some(projects.as_path())
    );
    assert_eq!(
        reopened.state.audio_import_directory(),
        Some(samples.as_path())
    );
    assert!(!reopened.state.in_approved_folder(&unrelated_sample));
}

#[test]
fn f2085_using_default_folders_requires_a_click_and_survives_restart() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let projects = folder(&folder(&root, "書類"), "NDMS Projects");
    let project = projects.join("Demo.nota");
    ndms_storage::save_as(&ProjectDocument::new(), &project).unwrap();
    let music = folder(&root, "Relocated audio");
    let samples = music.join("Musik/NDMS Samples");
    #[cfg(unix)]
    let suggested_samples = {
        let alias = root.join("Known Music folder");
        std::os::unix::fs::symlink(&music, &alias).unwrap();
        alias.join("Musik/NDMS Samples")
    };
    #[cfg(not(unix))]
    let suggested_samples = samples.clone();
    let state = root.join("state");
    let open = |tab| {
        let mut browser = Browser::open(&state, tab);
        assert!(
            browser
                .state
                .library_locations
                .set(super::super::user_dirs::Locations {
                    projects: Some(projects.clone()),
                    samples: Some(suggested_samples.clone()),
                })
                .is_ok()
        );
        browser.state.set_known_projects(std::iter::empty(), true);
        browser
    };

    let mut browser = open(Tab::Settings);
    let frame = browser.frame(Vec::new());
    assert!(!samples.exists());
    assert!(!browser.state.can_open_project(&project, false));
    assert!(!state.join("browser/settings.json").exists());

    browser.click(&frame, "Use default folder", 0);
    browser.wait_for_scans();
    assert!(samples.is_dir());
    assert!(browser.state.in_approved_folder(&samples.join("Drum.wav")));
    assert!(!browser.state.can_open_project(&project, false));
    let frame = browser.frame(Vec::new());
    assert!(!has_label(&frame, "Use default folder"));
    browser.click(&frame, "Projects", 0);

    let frame = browser.frame(Vec::new());
    assert!(has_label(&frame, "Projects folder…"));
    assert!(!has_label(&frame, "Demo"));
    browser.click(&frame, "Use default folder", 0);
    assert!(browser.state.can_open_project(&project, false));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let frame = browser.frame(Vec::new());
        assert!(!has_label(&frame, "Use default folder"));
        if has_label(&frame, "Demo") {
            break;
        }
        assert!(Instant::now() < deadline, "default project did not appear");
        std::thread::sleep(Duration::from_millis(2));
    }

    let mut reopened = open(Tab::Projects);
    assert!(reopened.state.can_open_project(&project, false));
    assert_eq!(
        reopened.state.preferences.default_folder.as_ref(),
        Some(&samples)
    );
    assert!(reopened.state.in_approved_folder(&samples.join("Drum.wav")));
    assert!(!has_label(
        &reopened.frame(Vec::new()),
        "Use default folder"
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn f2085_rejects_existing_non_unicode_symlink_targets() {
    reject_invalid_library_target(true);
}

#[cfg(target_os = "macos")]
#[test]
fn f2085_rejects_dangling_symlink_to_non_unicode_path() {
    reject_invalid_library_target(false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reject_invalid_library_target(target_exists: bool) {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let invalid = root.join(std::ffi::OsStr::from_bytes(b"Relocated-\xff"));
    if target_exists {
        fs::create_dir(&invalid).unwrap();
    }
    let alias = root.join("Known Folder");
    symlink(&invalid, &alias).unwrap();
    let state = root.join("state");
    let mut browser = Browser::open(&state, Tab::Settings);
    assert!(
        browser
            .state
            .library_locations
            .set(super::super::user_dirs::Locations {
                projects: Some(alias.join("NDMS Projects")),
                samples: Some(alias.join("NDMS Samples")),
            })
            .is_ok()
    );
    for request in [
        Request::UseDefaultProjectsFolder,
        Request::UseDefaultSamplesFolder,
    ] {
        browser.state.requests.push(request);
        let error = browser
            .state
            .pump(&browser.ctx, &mut browser.session, None, 0.0)
            .unwrap_err();
        if target_exists {
            assert!(error.contains("must have a Unicode path"), "{error}");
            assert!(fs::read_dir(&invalid).unwrap().next().is_none());
        } else {
            assert!(
                error.contains("Could not use the default folder"),
                "{error}"
            );
            assert!(fs::symlink_metadata(&alias).unwrap().is_symlink());
            assert!(!invalid.exists());
        }
    }
    assert!(browser.state.preferences.projects_folder.is_none());
    assert!(browser.state.preferences.roots.is_empty());
    assert!(!state.join("browser/settings.json").exists());

    let valid = folder(&root, "Valid projects");
    browser.state.set_projects_folder(&valid).unwrap();
    assert!(browser.state.set_projects_folder(&alias).is_err());
    browser.frame(Vec::new());
    let reopened = Browser::open(&state, Tab::Projects);
    assert_eq!(
        reopened.state.project_picker_directory(),
        Some(valid.as_path())
    );
}

#[test]
fn f1775_normal_add_sets_pack_home_and_removing_the_default_promotes_its_neighbor() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let first = folder(&root, "First");
    let middle = folder(&root, "Middle");
    let last = folder(&root, "Last");
    let state = root.join("state");
    let mut browser = Browser::open(&state, Tab::Files);
    browser.drop_folders(&[&first]);
    browser.wait_for_scans();
    assert_eq!(browser.state.sample_pack_folder(), Some(&first));
    assert_eq!(
        Preferences::load(&state.join("browser/settings.json"))
            .unwrap()
            .default_folder
            .as_ref(),
        Some(&first)
    );
    browser.drop_folders(&[&middle, &last]);
    browser.wait_for_scans();
    assert_eq!(browser.state.sample_pack_folder(), Some(&first));
    let mut reopened = Browser::open(&state, Tab::Settings);
    reopened.wait_for_scans();
    let frame = reopened.frame(vec![]);
    reopened.click(&frame, "Set as default", 0);
    assert_eq!(reopened.state.sample_pack_folder(), Some(&middle));
    let frame = reopened.frame(vec![]);
    reopened.click(&frame, "Remove from browser", 1);
    let restored = Browser::open(&state, Tab::Files);
    assert_eq!(restored.state.sample_pack_folder(), Some(&last));
    assert_eq!(restored.state.default_folder(), Some(&last));
    for path in [first, middle, last] {
        assert!(path.is_dir() && !path.join("Downloaded").exists());
    }
    assert!(!reopened.session.can_undo() && !reopened.session.can_redo());
}

#[test]
fn f1781_pasted_file_previews_and_imports_without_granting_its_folder() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = folder(&root, "Library");
    let external = folder(&root, "External");
    let wave = external.join("Impulse.wav");
    let midi = external.join("Event.mid");
    let nested = folder(&external, "Nested").join("Private.wav");
    fs::write(&nested, []).unwrap();
    fs::write(external.join("Notes.txt"), b"fixture").unwrap();
    fs::write(external.join(".ignored.wav"), []).unwrap();
    fs::write(
        &midi,
        b"MThd\0\0\0\x06\0\0\0\x01\0\x78MTrk\0\0\0\x0c\0\x90\x43\x64\x78\x80\x43\0\0\xff\x2f\0",
    )
    .unwrap();
    let mut frames = vec![[0.; 2]; 8000];
    frames[0] = [0.2, -0.2];
    ndms_media::Audio {
        sample_rate: 8000,
        frames,
    }
    .write_wav(&wave)
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&wave, external.join("Alias.wav")).unwrap();
    let state = root.join("state");
    let mut browser = Browser::open(&state, Tab::Files);
    browser.state.preferences.sample_player.auto = false;
    browser.drop_folders(&[&home]);
    browser.wait_for_scans();
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Browse", 0);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Path…", 0);
    browser.frame(vec![]);
    browser.frame(vec![Event::Paste(wave.display().to_string())]);
    browser.frame(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let mut playback = crate::playback::Playback::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    let listed = loop {
        let frame = browser.frame(vec![]);
        browser.state.pump_previews(&browser.ctx, &mut playback);
        if has_label(&frame, "1.00 s · 8k · 32-bit float · S") {
            break frame;
        }
        assert!(
            Instant::now() < deadline,
            "preview timed out at {:?}, {:?}",
            browser.state.files.location,
            browser.state.notice
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(has_label(&listed, "Notes.txt") && has_label(&listed, "Event.mid"));
    for hidden in ["Private.wav", "Alias.wav", ".ignored.wav"] {
        assert!(!has_label(&listed, hidden));
    }
    assert!(!browser.state.can_read_browser_file(&nested));
    assert!(!browser.state.in_approved_folder(&wave));
    assert!(browser.state.library.is_empty() && browser.state.scans.is_empty());
    assert!(!browser.session.can_undo());
    let before = browser.session.document().manifest().clone();
    browser.click(&listed, "Add audio track", 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !browser.session.can_undo() {
        browser.frame(vec![]);
        assert!(Instant::now() < deadline, "audio import timed out");
    }
    let inserted = browser.session.document().manifest().clone();
    browser.session.undo(browser.session.stamp()).unwrap();
    assert_eq!(browser.session.document().manifest(), &before);
    browser.session.redo(browser.session.stamp()).unwrap();
    assert_eq!(browser.session.document().manifest(), &inserted);
    browser.state.query = "event".into();
    let filtered = browser.frame(vec![]);
    assert!(!has_label(&filtered, "Notes.txt"));
    browser.click(&filtered, "Event.mid", 0);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Add MIDI track", 0);
    let path = browser.state.take_midi_open().unwrap();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.workspace = Some(crate::Workspace::new(
        ProjectDocument::new(),
        &browser.ctx,
        false,
    ));
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    app.browser = std::mem::take(&mut browser.state);
    app.begin_midi_drop(
        &browser.ctx,
        stamp,
        ndms_session::MidiImportTarget::Arrangement {
            track: None,
            beat: 0.,
        },
        crate::midi_drop::MidiDrop::Library(path),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.midi_drop.is_some() {
        app.tick_midi_drop(&browser.ctx);
        assert!(Instant::now() < deadline);
    }
    let session = &mut app.workspace.as_mut().unwrap().session;
    let inserted = session.document().manifest().clone();
    assert_eq!(
        inserted["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
        67
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &inserted);
    browser.state = std::mem::take(&mut app.browser);
    let frame = browser.frame(vec![]);
    browser.click(&frame, "Home", 0);
    assert!(!browser.state.can_read_browser_file(&midi));
    assert_eq!(browser.state.sample_pack_folder(), Some(&home));
    let reopened = Browser::open(&state, Tab::Files);
    assert!(reopened.state.files.mode == Mode::Browse);
    assert_eq!(reopened.state.files.location.as_ref(), Some(&home));
    assert!(!reopened.state.in_approved_folder(&wave));
}
