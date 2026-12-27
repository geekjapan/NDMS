// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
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
        Self { app, ctx, size }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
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
        assert!(output.platform_output.commands.is_empty());
        output
    }

    fn open_help_item(&mut self, help: &str, item: &str) -> (NodeId, FullOutput) {
        let output = self.frame(vec![]);
        let help = control(&output, help);
        self.frame(vec![access(help, AccessAction::Click)]);
        let output = self.frame(vec![]);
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
        .find(|(_, node)| node.label() == Some(label) && node.supports_action(AccessAction::Click))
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
    assert!(text(&startup, "未リリース").is_none());
    control(&startup, &format!("新着情報 · v{VERSION} · 新着"));
    let (help, notes) = view.open_help_item("ヘルプ", "新着情報");
    assert!(text(&notes, "未リリース").is_some());
    assert!(text(
        &notes,
        "• 固定版の Nota を Rust に移植。デスクトップと CLI で `.nota` の読み込み、編集、別名保存、復元、音声書き出しに対応。"
    )
    .is_some());

    let close = control(&notes, "閉じる");
    assert_eq!(tree(&notes).focus, close);
    let close_rect = text(&notes, "閉じる").unwrap().bounds().unwrap();
    assert!(close_rect.x0 >= 0.0 && close_rect.y0 >= 0.0);
    assert!(close_rect.x1 <= 480.0 && close_rect.y1 <= 300.0);
    view.frame(vec![press(Key::Enter)]);
    view.frame(vec![]);
    let closed = view.frame(vec![]);
    assert!(text(&closed, "未リリース").is_none());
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
    assert!(text(&notes, "未リリース").is_some());
    restarted.frame(vec![press(Key::Escape)]);
    restarted.frame(vec![]);
    let closed = restarted.frame(vec![]);
    assert!(text(&closed, "未リリース").is_none());
    assert_eq!(tree(&closed).focus, status);
}
