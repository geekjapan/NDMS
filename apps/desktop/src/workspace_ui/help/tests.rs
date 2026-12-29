// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use crate::settings::Language;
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
    assert!(text(&notices, "packaging/cargo-notices/").is_some());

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
    assert!(
        after.y0 < before.y0,
        "Page Down moves the long notice upward"
    );

    view.frame(vec![press(Key::Escape)]);
    view.frame(vec![]);
    let closed = view.frame(vec![]);
    assert!(text(&closed, "packaging/cargo-notices/").is_none());
    assert_eq!(tree(&closed).focus, help);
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
        text(&result, "新しいバージョン").unwrap().live(),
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
