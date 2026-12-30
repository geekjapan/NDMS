// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use crate::settings::{Language, loc};
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId, TreeUpdate};
use egui::{Event, FullOutput, Pos2, RawInput, Rect};
use std::collections::BTreeMap;

struct DesktopView {
    app: Desktop,
    ctx: Context,
    size: egui::Vec2,
}

impl DesktopView {
    fn new(language: Language, size: egui::Vec2) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.settings.current.language = language;
        ctx.data_mut(|data| data.insert_temp(egui::Id::new("app-menu-test-platform"), true));
        Self { app, ctx, size }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let output = self.frame_with_platform_output(events);
        assert!(output.platform_output.commands.is_empty());
        output
    }

    fn frame_with_platform_output(&mut self, events: Vec<Event>) -> FullOutput {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut actions),
        );
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
        output
    }

    fn open_help_menu(&mut self, label: &str) -> (NodeId, FullOutput) {
        let mut output = self.frame(vec![]);
        let menu = if self.app.collapsed_app_menu(&self.ctx) {
            let button = control(&output, self.app.settings.current.language.text("Menu"));
            self.frame(vec![access(button, AccessAction::Click)]);
            output = self.frame(vec![]);
            Some(button)
        } else {
            None
        };
        let help = control(&output, label);
        self.frame(vec![access(help, AccessAction::Click)]);
        (menu.unwrap_or(help), self.frame(vec![]))
    }

    fn open_help_item(&mut self, help: &str, item: &str) -> (NodeId, FullOutput) {
        let (help, output) = self.open_help_menu(help);
        self.frame(vec![access(control(&output, item), AccessAction::Click)]);
        self.frame(vec![]);
        (help, self.frame(vec![]))
    }
}

fn tree(output: &FullOutput) -> &TreeUpdate {
    output.platform_output.accesskit_update.as_ref().unwrap()
}

fn control(output: &FullOutput, label: &str) -> NodeId {
    tree(output)
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label().map(|s| s.trim_end_matches([' ', '⏵'])) == Some(label)
                && node.supports_action(AccessAction::Click)
        })
        .unwrap_or_else(|| panic!("Missing control {label}"))
        .0
}

fn text<'a>(output: &'a FullOutput, label: &str) -> Option<&'a Node> {
    tree(output).nodes.iter().find_map(|(_, node)| {
        (node.value() == Some(label) || node.label() == Some(label)).then_some(node)
    })
}

fn access(target: NodeId, action: AccessAction) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data: None,
    })
}

fn press(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn f2021_help_and_start_request_the_manual_home_and_first_track() {
    for collapsed in [false, true] {
        let mut view = DesktopView::new(Language::Japanese, vec2(480.0, 300.0));
        view.ctx
            .data_mut(|data| data.insert_temp(egui::Id::new("app-menu-test-platform"), collapsed));
        let start = view.frame(vec![]);
        let link = control(&start, "ドキュメント");
        view.frame(vec![access(link, AccessAction::Focus)]);
        let clicked = view.frame_with_platform_output(vec![press(Key::Enter)]);
        assert_eq!(
            clicked.platform_output.commands,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(
                "https://nota-daw.github.io/nota-docs/start-here/first-track/",
            ))]
        );

        let (help, output) = view.open_help_menu("ヘルプ");
        let menu_link = tree(&output)
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some("ドキュメント")
                    && node.supports_action(AccessAction::Click)
                    && node.role() == egui::accesskit::Role::Button
            })
            .expect("Help menu Documentation button")
            .0;
        let clicked = view.frame_with_platform_output(vec![access(menu_link, AccessAction::Click)]);
        assert_eq!(
            clicked.platform_output.commands,
            [egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(
                "https://nota-daw.github.io/nota-docs/",
            ))]
        );
        // Closing the hamburger menu returns focus to the control that opened it.
        assert_eq!(
            tree(&view.frame(vec![])).focus,
            if collapsed { link } else { help }
        );
    }
}

#[test]
fn f1982_help_about_shows_versions_and_keyboard_opens_attributions() {
    let mut view = DesktopView::new(Language::English, vec2(480.0, 300.0));
    let (help, about) = view.open_help_item("Help", "About NDMS");
    for label in [
        format!("Desktop version  {VERSION}"),
        format!("NDMS Rust engine  {VERSION}"),
        "Original Nota © 2026 Nota DAW Team and contributors.".into(),
        "AGPL-3.0-only".into(),
    ] {
        assert!(text(&about, &label).is_some(), "{label}");
    }
    assert_eq!(tree(&about).focus, control(&about, "Close"));

    let authors = control(&about, "Contributors");
    view.frame(vec![access(authors, AccessAction::Focus)]);
    view.frame(vec![press(Key::Enter)]);
    let credits = view.frame(vec![]);
    assert!(text(&credits, "Egor Khindikaynen (@ambertape)").is_some());
    let notices = control(&credits, "Third-party notices");
    view.frame(vec![access(notices, AccessAction::Focus)]);
    view.frame(vec![press(Key::Space)]);
    let notices = view.frame(vec![]);
    for listed in ["Rust standard library", "Geist and Geist Mono", "MPL-2.0"] {
        assert!(text(&notices, listed).is_some(), "{listed}");
    }

    let before = text(&notices, "Signalsmith Stretch")
        .unwrap()
        .bounds()
        .unwrap();
    view.frame(vec![press(Key::PageDown)]);
    let scrolled = view.frame(vec![]);
    let after = text(&scrolled, "Signalsmith Stretch")
        .unwrap()
        .bounds()
        .unwrap();
    assert!(after.y0 < before.y0, "Page Down moves the long list upward");

    let library = control(&scrolled, "Signalsmith Stretch");
    view.frame(vec![access(library, AccessAction::Click)]);
    let license = view.frame(vec![]);
    let shown = tree(&license).nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|text| text.contains("Copyright (c) 2022 Geraint Luff"))
    });
    assert!(shown, "the copyright line of the opened library");
    assert!(text(&license, "Geist and Geist Mono").is_none());
    let back = control(&license, "Back to the library list");
    view.frame(vec![access(back, AccessAction::Click)]);
    let filter = view.frame(vec![]);
    let filter = control(&filter, "Filter by name or license");
    view.frame(vec![
        access(filter, AccessAction::Focus),
        Event::Text("SIGNAL".into()),
    ]);
    let filtered = view.frame(vec![]);
    assert!(text(&filtered, "Signalsmith Linear").is_some());
    assert!(text(&filtered, "Rust standard library").is_none());

    view.frame(vec![press(Key::Escape)]);
    view.frame(vec![]);
    let closed = view.frame(vec![]);
    assert!(text(&closed, "Signalsmith Linear").is_none());
    assert_eq!(tree(&closed).focus, help);
}

/// AboutWindow.cs 69-140.
#[test]
fn f1982_about_copies_both_versions_at_once() {
    let mut view = DesktopView::new(Language::English, vec2(480.0, 300.0));
    let (_, about) = view.open_help_item("Help", "About NDMS");
    let copy = control(&about, "Copy versions");
    let mut run = |time: f64, events| {
        let ctx = view.ctx.clone();
        let app = &mut view.app;
        ctx.run(
            RawInput {
                time: Some(time),
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, view.size)),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.draw(ctx, &mut actions);
                assert!(actions.is_empty());
            },
        )
    };
    let copied = run(100.0, vec![access(copy, AccessAction::Click)]);
    assert_eq!(
        copied.platform_output.commands,
        [egui::OutputCommand::CopyText(format!(
            "NDMS {VERSION} · Engine {VERSION}"
        ))]
    );
    assert_eq!(control(&run(101.7, vec![]), "Copied"), copy);
    assert_eq!(control(&run(101.9, vec![]), "Copy versions"), copy);
}

#[derive(Default)]
struct MemoryStorage(BTreeMap<String, String>);

impl eframe::Storage for MemoryStorage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn f1958_whats_new_opens_from_help_and_status_and_acknowledges_the_build() {
    let mut view = DesktopView::new(Language::Japanese, vec2(480.0, 300.0));
    let startup = view.frame(vec![]);
    assert!(text(&startup, "録音と編集").is_none());
    control(&startup, &format!("新着情報 · v{VERSION} · 新着"));
    let (help, notes) = view.open_help_item("ヘルプ", "新着情報");
    assert!(text(&notes, "録音と編集").is_some());
    control(&notes, "録音と編集の操作");
    assert!(text(&notes, "Recording and editing").is_none());

    let close = control(&notes, "閉じる");
    assert_eq!(tree(&notes).focus, close);
    let close_rect = text(&notes, "閉じる").unwrap().bounds().unwrap();
    assert!(close_rect.x0 >= 0.0 && close_rect.y0 >= 0.0);
    assert!(close_rect.x1 <= 480.0 && close_rect.y1 <= 300.0);
    view.frame(vec![press(Key::Enter)]);
    view.frame(vec![]);
    let closed = view.frame(vec![]);
    assert!(text(&closed, "録音と編集").is_none());
    assert_eq!(tree(&closed).focus, help);

    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut restarted = DesktopView::new(Language::English, vec2(480.0, 300.0));
    restarted.app.settings.current = crate::settings::Preferences::load(Some(&storage));
    let startup = restarted.frame(vec![]);
    let status = control(&startup, &format!("新着情報 · v{VERSION}"));
    restarted.frame(vec![access(status, AccessAction::Click)]);
    restarted.frame(vec![]);
    let notes = restarted.frame(vec![]);
    assert!(text(&notes, "録音と編集").is_some());
    restarted.frame(vec![press(Key::Escape)]);
    restarted.frame(vec![]);
    let closed = restarted.frame(vec![]);
    assert!(text(&closed, "録音と編集").is_none());
    assert_eq!(tree(&closed).focus, status);
}

#[test]
fn f1958_installed_language_pack_uses_english_notes_when_unavailable() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fr.json");
    std::fs::write(
        &path,
        r#"{"formatVersion":2,"code":"fr","name":"Français","plural":"one_is_0_1",
            "strings":{"common.whats_new":"Nouveautés"}}"#,
    )
    .unwrap();

    let mut view = DesktopView::new(Language::Japanese, vec2(640.0, 420.0));
    view.app.settings.current.import_test_translation(&path);
    view.app.settings.current.show_menu_bar = true;
    let (_, notes) = view.open_help_item("Help", "Nouveautés");
    assert!(text(&notes, "Nouveautés").is_some());
    assert!(text(&notes, "English").is_some());
    assert!(text(&notes, "Recording and editing").is_some());
    assert!(text(&notes, "録音と編集").is_none());
}

/// `Loc.T` runs in one language, so views that never see the settings follow the file too.
#[test]
fn f2138_a_language_file_reaches_every_view_and_leaves_the_rest_in_english() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fr.json");
    std::fs::write(
        &path,
        r#"{"formatVersion":2,"code":"fr","name":"Français","plural":"one_is_0_1",
            "strings":{"mixer.pan_law":"Loi de panoramique","common.master":"Général",
                "mixer.cue":" ","mixer.older_project":"Ancien {0}"}}"#,
    )
    .unwrap();

    let mut view = DesktopView::new(Language::Japanese, vec2(1280.0, 800.0));
    view.app.show_mixer = true;
    view.app.settings.current.dock_sizes = serde_json::from_str(r#"{"mixer":500.0}"#).unwrap();
    let document = ndms_project::ProjectDocument::new();
    view.app.workspace = Some(crate::Workspace::new(document, &view.ctx, false));
    let shown = |view: &mut DesktopView| {
        view.frame(vec![]);
        let output = view.frame(vec![]);
        move |label: &str| text(&output, label).is_some()
    };
    let english = shown(&mut view);
    // The master row takes its name from "common.master" too (ArrangementView.cs:3391).
    assert!(english("Pan law") && english("マスター"));

    view.app.settings.current.import_test_translation(&path);
    let french = shown(&mut view);
    assert!(french("Loi de panoramique") && french("Général"));
    assert!(!french("Pan law"));
    // An empty text and one with a wrong placeholder count as missing.
    assert_eq!(loc("Cue"), "Cue");
    assert_eq!(loc("Older project"), "Older project");

    drop(view);
    assert_eq!(loc("Pan law"), "Pan law");
}

#[test]
fn f1958_regional_japanese_pack_selects_the_bundled_japanese_notes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("ja-jp.json");
    std::fs::write(
        &path,
        r#"{"formatVersion":2,"code":"ja-jp","name":"日本語","plural":"one_is_1",
            "strings":{"common.whats_new":"更新情報"}}"#,
    )
    .unwrap();

    let mut view = DesktopView::new(Language::English, vec2(640.0, 420.0));
    view.app.settings.current.import_test_translation(&path);
    view.app.settings.current.show_menu_bar = true;
    let (_, notes) = view.open_help_item("Help", "更新情報");
    assert!(text(&notes, "更新情報").is_some());
    assert!(text(&notes, "録音と編集").is_some());
    assert!(text(&notes, "Recording and editing").is_none());
}

#[test]
fn f1958_native_close_with_startup_notes_still_quits_a_clean_project() {
    let mut view = DesktopView::new(Language::English, vec2(640.0, 420.0));
    view.app.startup_notes_pending = true;
    for close in [false, true] {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, view.size)),
            ..Default::default()
        };
        if close {
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let output = view.ctx.run(input, |ctx| {
            eframe::App::update(&mut view.app, ctx, &mut eframe::Frame::_new_kittest())
        });
        if !close {
            assert!(text(&output, "Recording and editing").is_some());
            assert!(!view.app.exit_approved);
        } else {
            assert!(
                output.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::Close)
            );
            assert!(view.app.exit_approved);
            assert_eq!(
                view.app.settings.current.last_seen_version.as_deref(),
                Some(VERSION)
            );
        }
    }
}

#[test]
fn f1958_first_launch_waits_for_recovery_then_persists_after_dismissal() {
    let state = tempfile::tempdir().unwrap();
    let store = ndms_history::RecoveryStore::new(&state.path().join("recovery"));
    let mut previous = store.begin_session().unwrap();
    previous
        .autosave(&crate::project_template::new(), None)
        .unwrap();
    drop(previous);

    let mut view = DesktopView::new(Language::English, vec2(640.0, 420.0));
    view.app = Desktop::initialize(
        &view.ctx,
        Vec::new(),
        None,
        Some(state.path().to_owned()),
        Default::default(),
    );
    view.app.settings.current.last_seen_version = Some("0.0.1".to_owned());
    view.app.startup_notes_pending = true;

    fn frame(view: &mut DesktopView, events: Vec<Event>) -> FullOutput {
        view.ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, view.size)),
                ..Default::default()
            },
            |ctx| eframe::App::update(&mut view.app, ctx, &mut eframe::Frame::_new_kittest()),
        )
    }

    let recovering = frame(&mut view, vec![]);
    assert!(text(&recovering, "Recover an unsaved project").is_some());
    assert!(text(&recovering, "Recording and editing").is_none());
    assert_eq!(
        view.app.settings.current.last_seen_version.as_deref(),
        Some("0.0.1")
    );

    let later = control(&recovering, "Later");
    frame(&mut view, vec![access(later, AccessAction::Click)]);
    let notes = frame(&mut view, vec![]);
    assert!(text(&notes, "Recording and editing").is_some());
    let link = control(&notes, "Device guide");
    let receipt = frame(&mut view, vec![access(link, AccessAction::Click)]);
    assert!(
        receipt
            .platform_output
            .commands
            .contains(&egui::OutputCommand::OpenUrl(egui::OpenUrl::same_tab(
                "https://github.com/geekjapan/NDMS/blob/main/docs/devices.md"
            )))
    );
    assert_eq!(
        view.app.settings.current.last_seen_version.as_deref(),
        Some("0.0.1")
    );

    frame(&mut view, vec![press(Key::Escape)]);
    let mut storage = MemoryStorage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut restarted = DesktopView::new(Language::English, vec2(640.0, 420.0));
    restarted.app.settings.current = crate::settings::Preferences::load(Some(&storage));
    restarted.app.startup_notes_pending = true;
    let ready = frame(&mut restarted, vec![]);
    assert_eq!(
        restarted.app.settings.current.last_seen_version.as_deref(),
        Some(VERSION)
    );
    assert!(text(&ready, "Recording and editing").is_none());
}

#[test]
fn f1964_help_shows_the_check_then_opens_only_the_fixed_release_page() {
    let mut view = DesktopView::new(Language::Japanese, vec2(1024.0, 780.0));
    view.app.settings.updates.mock_release_for_test();
    let (_, pending) = view.open_help_item("ヘルプ", "アップデートを確認…");
    assert!(view.app.settings.is_open());
    assert!(text(&pending, "確認中…").is_some());
    let settings = &mut view.app.settings;
    settings
        .updates
        .finish_check(&view.ctx, &mut settings.current);
    let result = view.frame(vec![]);
    assert_eq!(
        tree(&result)
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| {
                node.role() == egui::accesskit::Role::Label
                    && node.value() == Some("新しいバージョン")
            })
            .expect("update status label")
            .live(),
        Some(egui::accesskit::Live::Polite)
    );
    let link = control(&result, "新しいバージョン v2.1.0");
    control(&result, "今すぐ確認");
    let opened = view.frame_with_platform_output(vec![access(link, AccessAction::Click)]);
    let [egui::OutputCommand::OpenUrl(url)] = &opened.platform_output.commands[..] else {
        panic!("expected exactly one release link");
    };
    assert_eq!(
        url.url,
        "https://github.com/geekjapan/NDMS/releases/tag/v2.1.0"
    );
    view.frame(vec![press(Key::Escape)]);
    assert!(!view.app.settings.is_open());
    assert!(view.app.settings.current.last_update_check.is_some());
    view.app
        .dispatch(Action::OpenUpdates { check: false }, &view.ctx);
    view.frame(vec![]);
    control(&view.frame(vec![]), "今すぐ確認");
}

#[test]
fn f1958_welcome_opens_current_notes_with_changes_credits_and_commit_links() {
    let mut view = DesktopView::new(Language::English, vec2(1024.0, 780.0));
    view.app.show_welcome = true;
    view.app.settings.current.last_seen_version = Some(VERSION.into());
    let welcome = view.frame(vec![]);
    let open = control(&welcome, &format!("What's New (v{VERSION})"));
    view.frame(vec![access(open, AccessAction::Click)]);
    view.frame(vec![]);
    let notes = view.frame(vec![]);
    for label in ["All changes", "Added", "Fixed", "Contributors"] {
        assert!(text(&notes, label).is_some(), "{label}");
    }
    control(&notes, "NDMS contributors");
    let commit = control(&notes, "36c82b7e");
    let clicked = view.frame_with_platform_output(vec![access(commit, AccessAction::Click)]);
    let [egui::OutputCommand::OpenUrl(url)] = &clicked.platform_output.commands[..] else {
        panic!("the change should open one commit");
    };
    assert_eq!(
        url.url,
        "https://github.com/geekjapan/NDMS/commit/36c82b7e6f56d7c198af6c3c6a6dada7be9863c1"
    );
    view.frame(vec![press(Key::Escape)]);
    view.frame(vec![]);
    assert_eq!(tree(&view.frame(vec![])).focus, open);
}

#[test]
fn f1964_later_hides_the_notice_until_a_manual_check() {
    let mut view = DesktopView::new(Language::English, vec2(1024.0, 780.0));
    view.app.show_welcome = true;
    let settings = &mut view.app.settings;
    settings.updates.mock_release_for_test();
    settings.open_updates(&view.ctx, true);
    settings
        .updates
        .finish_check(&view.ctx, &mut settings.current);
    view.frame(vec![]);
    view.frame(vec![press(Key::Escape)]);
    view.frame(vec![]);
    let visible = view.frame(vec![]);
    let later = control(&visible, "Later");
    view.frame(vec![access(later, AccessAction::Click)]);
    assert!(text(&view.frame(vec![]), "Update available v2.1.0").is_none());
    let settings = &mut view.app.settings;
    settings.open_updates(&view.ctx, true);
    settings
        .updates
        .finish_check(&view.ctx, &mut settings.current);
    view.frame(vec![]);
    view.frame(vec![press(Key::Escape)]);
    view.frame(vec![]);
    control(&view.frame(vec![]), "Update available v2.1.0");
    assert!(!view.app.settings.current.automatic_update_checks);
}

#[cfg(target_os = "linux")]
mod update_flow {
    use super::*;
    use std::{
        fs,
        path::Path,
        time::{Duration, Instant},
    };

    fn click(view: &mut DesktopView, label: &str) {
        let out = view.frame(vec![]);
        view.frame(vec![access(control(&out, label), AccessAction::Click)]);
    }

    fn fixture(root: &Path) -> DesktopView {
        let mut view = DesktopView::new(Language::English, vec2(1250.0, 860.0));
        view.app.replace(crate::project_template::new(), &view.ctx);
        let digest = view.app.settings.updates.managed_fixture(root);
        view.app.settings.open_updates(&view.ctx, false);
        view.frame(vec![]);
        approve(&mut view, digest);
        view
    }

    fn approve(view: &mut DesktopView, digest: String) {
        let prompt = view.frame(vec![]);
        let label = "Download and update on quit";
        assert!(text(&prompt, label).unwrap().is_disabled());
        let input = tree(&prompt)
            .nodes
            .iter()
            .find(|(_, n)| {
                n.role() == egui::accesskit::Role::TextInput && n.label() == Some("SHA-256")
            })
            .unwrap()
            .0;
        view.frame(vec![access(input, AccessAction::Focus)]);
        view.frame(vec![Event::Paste(digest)]);
        let out = view.frame(vec![]);
        assert!(!text(&out, label).unwrap().is_disabled());
        assert!(!view.app.settings.current.automatic_update_checks);
    }

    fn finish(view: &mut DesktopView) {
        let settings = &mut view.app.settings;
        settings
            .updates
            .finish_transfer(&view.ctx, &mut settings.current);
    }

    fn active(root: &Path) -> String {
        let output = std::process::Command::new("/usr/bin/python3")
            .args([
                "-B",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/package/update.py"),
                "status",
            ])
            .arg(root.join("sandbox"))
            .output()
            .unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["active"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    #[ignore = "requires Linux cc, Python 3.11+, readelf and squashfs-tools"]
    fn f1964_restart_waits_for_save_after_cancel_undo_redo_and_reopens_the_saved_project() {
        let root = tempfile::tempdir().unwrap();
        let mut view = fixture(root.path());
        click(&mut view, "Download and update on quit");
        finish(&mut view);
        click(&mut view, "Apply");
        view.frame(vec![]);
        let track = view
            .app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .track_id(1)
            .unwrap();
        view.app.dispatch(
            Action::Commands(vec![ndms_session::Command::SetVolume {
                track,
                value: 0.24,
            }]),
            &view.ctx,
        );
        click(&mut view, "Restart to update v2.1.0");
        view.frame(vec![]);
        let occupied = root.path().join("Occupied.nota");
        fs::write(&occupied, b"keep").unwrap();
        crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(occupied.clone()));
        click(&mut view, "Save");
        assert!(view.app.dirty() && !view.app.exit_approved);
        view.frame(vec![press(Key::Escape)]);
        view.frame(vec![]);
        assert!(view.app.restart.borrow().is_none());
        assert_eq!(active(root.path()), VERSION);
        view.app.dispatch(Action::Undo, &view.ctx);
        assert!(!view.app.dirty());
        view.app.dispatch(Action::Redo, &view.ctx);
        assert!(view.app.dirty());
        click(&mut view, "Restart to update v2.1.0");
        view.frame(vec![]);
        let project = root.path().join("--Saved copy.nota");
        crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(project.clone()));
        click(&mut view, "Save");
        assert!(view.app.exit_approved && !view.app.dirty());
        assert_eq!(fs::read(occupied).unwrap(), b"keep");
        view.app.finish_shutdown();
        assert_eq!(active(root.path()), VERSION);
        let exit = view.app.restart.take().unwrap();
        assert!(exit.update.is_some());
        exit.finish(true).unwrap();
        let marker = root.path().join("restarted");
        let expected = format!("2.1.0\n--safe-graphics\n--\n{}\n", project.display());
        let until = Instant::now() + Duration::from_secs(3);
        while fs::read_to_string(&marker).unwrap_or_default() != expected {
            assert!(
                Instant::now() < until,
                "unexpected restart: {:?}",
                fs::read_to_string(&marker)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(active(root.path()), "2.1.0");
        let saved = ndms_project::ProjectDocument::open(&project).unwrap();
        assert!((saved.manifest()["tracks"][1]["volume"].as_f64().unwrap() - 0.24).abs() < 1e-6);
    }

    #[test]
    #[ignore = "requires Linux cc, Python 3.11+, readelf and squashfs-tools"]
    fn f2079_retry_cancel_and_quit_without_relaunch() {
        let root = tempfile::tempdir().unwrap();
        let mut view = fixture(root.path());
        let image = root.path().join("fixture.AppImage");
        let original = fs::read(&image).unwrap();
        fs::write(&image, vec![0u8; original.len()]).unwrap();
        click(&mut view, "Download and update on quit");
        finish(&mut view);
        assert_eq!(active(root.path()), VERSION);
        let digest = ndms_catalog::sha256(&original);
        fs::write(&image, original).unwrap();
        click(&mut view, "Try again");
        click(&mut view, "Cancel download");
        finish(&mut view);
        click(&mut view, "Download and update on quit");
        finish(&mut view);
        click(&mut view, "Discard update");
        approve(&mut view, digest);
        click(&mut view, "Download and update on quit");
        finish(&mut view);
        click(&mut view, "Apply");
        view.app
            .request_transition(crate::Transition::Quit, &view.ctx);
        view.app.finish_shutdown();
        view.app.restart.take().unwrap().finish(false).unwrap();
        assert_eq!(active(root.path()), "2.1.0");
        assert!(!root.path().join("restarted").exists());
    }

    #[test]
    #[ignore = "requires Linux cc, Python 3.11+, readelf and squashfs-tools"]
    fn f1964_rejected_relaunch_restores_the_original_installation() {
        let root = tempfile::tempdir().unwrap();
        let mut view = fixture(root.path());
        click(&mut view, "Download and update on quit");
        finish(&mut view);
        click(&mut view, "Apply and restart");
        view.app.finish_shutdown();
        let exit = view.app.restart.take().unwrap();
        let result = exit.finish_with(false, |command| {
            assert_eq!(active(root.path()), "2.1.0");
            assert!(Path::new(command.get_program()).starts_with(root.path().join("sandbox")));
            Err(std::io::ErrorKind::PermissionDenied.into())
        });
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(active(root.path()), VERSION);
        assert!(!root.path().join("restarted").exists());
    }

    #[test]
    #[ignore = "requires Linux cc, Python 3.11+, readelf and squashfs-tools"]
    fn f1964_shutdown_failure_or_unexpected_exit_never_installs_or_relaunches() {
        for approved in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut view = fixture(root.path());
            click(&mut view, "Download and update on quit");
            finish(&mut view);
            if approved {
                view.app.shutdown.failed("autosave");
                click(&mut view, "Apply and restart");
                assert!(view.app.exit_approved);
            }
            view.app.finish_shutdown();
            assert!(view.app.restart.take().is_none());
            assert_eq!(active(root.path()), VERSION);
            assert!(!root.path().join("restarted").exists());
        }
    }
}

#[test]
fn f1972_audio_settings_opens_the_audio_page_of_the_settings() {
    let mut view = DesktopView::new(Language::English, vec2(1200.0, 800.0));
    let ctx = view.ctx.clone();
    view.app.dispatch(crate::Action::AudioSettings, &ctx);
    assert!(view.app.settings.is_open());
    view.frame(vec![]);
    let page = view.frame(vec![]);
    assert!(text(&page, "Stream arrangement WAVs from disk").is_some());
    assert!(!view.app.devices.visible);
}

/// MainWindowViewModel.cs 213-223: no timer clears the text.
#[test]
fn f1977_a_dropout_text_stays_until_the_next_status_text() {
    const DROPOUT: &str = "Audio dropout #1 detected.";
    let mut view = DesktopView::new(Language::English, vec2(1200.0, 800.0));
    let shown = |view: &mut DesktopView, time: f64, message: &str| {
        let ctx = view.ctx.clone();
        let output = ctx.run(
            RawInput {
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, view.size)),
                ..Default::default()
            },
            |ctx| view.app.draw(ctx, &mut Vec::new()),
        );
        text(&output, message).is_some()
    };
    view.app.report_dropout(DROPOUT.into());
    for time in [1.0, 3.9, 60.0] {
        assert!(shown(&mut view, time, DROPOUT), "{time}");
    }
    view.app.status("Saved");
    assert!(shown(&mut view, 61.0, "Saved"));
    assert!(!shown(&mut view, 62.0, DROPOUT));
    view.app.error("Saving failed", "disk full");
    view.app.report_dropout(DROPOUT.into());
    assert!(!shown(&mut view, 63.0, DROPOUT), "an error stays");
}
