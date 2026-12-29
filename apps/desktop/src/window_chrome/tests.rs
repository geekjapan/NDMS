// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;

use super::*;
use egui::accesskit::{ActionRequest, NodeId};
use egui::{Event, FullOutput, Modifiers, Pos2, RawInput, ViewportInfo};

const PROJECT: &str = "Synthetic session";

fn draw(
    ctx: &Context,
    chrome: Chrome,
    fullscreen: bool,
    maximized: bool,
    time: f64,
    events: Vec<Event>,
    zoom_macos: impl Fn(),
) -> FullOutput {
    run(ctx, fullscreen, maximized, time, events, |ctx| {
        chrome.show(
            ctx,
            PROJECT,
            &native_title(PROJECT, true),
            Language::English,
            &zoom_macos,
        );
    })
}

fn run(
    ctx: &Context,
    fullscreen: bool,
    maximized: bool,
    time: f64,
    events: Vec<Event>,
    draw: impl FnMut(&Context),
) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 240.0))),
            viewports: [(
                ViewportId::ROOT,
                ViewportInfo {
                    fullscreen: Some(fullscreen),
                    maximized: Some(maximized),
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
            time: Some(time),
            events,
            ..Default::default()
        },
        draw,
    )
}

fn frame(ctx: &Context, chrome: Chrome, fullscreen: bool, maximized: bool) -> FullOutput {
    draw(ctx, chrome, fullscreen, maximized, 0.0, vec![], || {});
    draw(ctx, chrome, fullscreen, maximized, 0.1, vec![], || {})
}

fn control(output: &FullOutput, label: &str) -> Option<NodeId> {
    output
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.label() == Some(label) || node.value() == Some(label)).then_some(*id)
        })
}

fn commands(output: &FullOutput) -> &[ViewportCommand] {
    &output.viewport_output[&ViewportId::ROOT].commands
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn f1941_windows_caption_buttons_expose_window_commands_to_accessibility() {
    for (maximized, label, command) in [
        (false, "Minimize window", ViewportCommand::Minimized(true)),
        (false, "Maximize window", ViewportCommand::Maximized(true)),
        (true, "Restore window", ViewportCommand::Maximized(false)),
        (false, "Close window", ViewportCommand::Close),
    ] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let output = frame(&ctx, Chrome::Windows, false, maximized);
        let target = control(&output, label).unwrap_or_else(|| panic!("Missing {label}"));
        let output = draw(
            &ctx,
            Chrome::Windows,
            false,
            maximized,
            0.2,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action: egui::accesskit::Action::Click,
                target,
                data: None,
            })],
            || {},
        );
        assert_eq!(commands(&output), &[command]);
    }
}

#[test]
fn f1941_double_click_zooms_and_pointer_drag_does_not_zoom() {
    for (chrome, maximized) in [
        (Chrome::Mac, false),
        (Chrome::Windows, false),
        (Chrome::Windows, true),
    ] {
        let ctx = Context::default();
        let zoom_requests = Cell::new(0);
        let tick = |time, events| {
            draw(&ctx, chrome, false, maximized, time, events, || {
                zoom_requests.set(zoom_requests.get() + 1);
            })
        };
        frame(&ctx, chrome, false, maximized);
        let pos = pos2(120.0, 15.0);
        assert!(
            commands(&tick(
                0.2,
                vec![Event::PointerMoved(pos), button(pos, true)]
            ))
            .is_empty()
        );
        assert!(commands(&tick(0.25, vec![button(pos, false)])).is_empty());
        assert!(commands(&tick(0.3, vec![button(pos, true)])).is_empty());
        let output = tick(0.35, vec![button(pos, false)]);
        if chrome == Chrome::Mac {
            assert!(commands(&output).is_empty());
            assert_eq!(zoom_requests.get(), 1);
        } else {
            assert_eq!(commands(&output), &[ViewportCommand::Maximized(!maximized)]);
        }

        assert!(commands(&tick(0.8, vec![button(pos, true)])).is_empty());
        let dragged = tick(0.9, vec![Event::PointerMoved(pos + vec2(30.0, 0.0))]);
        assert_eq!(commands(&dragged), &[ViewportCommand::StartDrag]);
        let held = tick(1.0, vec![Event::PointerMoved(pos + vec2(50.0, 0.0))]);
        assert!(commands(&held).is_empty());
        assert_eq!(zoom_requests.get(), usize::from(chrome == Chrome::Mac));
    }
}

#[test]
fn f1941_windows_corner_resizes_without_starting_a_title_drag() {
    let ctx = Context::default();
    frame(&ctx, Chrome::Windows, false, false);
    let pos = pos2(2.0, 2.0);
    let output = draw(
        &ctx,
        Chrome::Windows,
        false,
        false,
        0.2,
        vec![Event::PointerMoved(pos), button(pos, true)],
        || {},
    );
    assert_eq!(
        commands(&output),
        &[ViewportCommand::BeginResize(ResizeDirection::NorthWest)]
    );
}

#[test]
fn f1941_root_title_panel_follows_fullscreen_and_native_fallback() {
    let ctx = Context::default();
    for chrome in [Chrome::Mac, Chrome::Windows, Chrome::Native] {
        for (fullscreen, maximized) in [(false, false), (false, true), (true, false), (false, true)]
        {
            let mut content_top = 0.0;
            let _ = ctx.run(
                RawInput {
                    viewports: [(
                        ViewportId::ROOT,
                        ViewportInfo {
                            fullscreen: Some(fullscreen),
                            maximized: Some(maximized),
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                    ..Default::default()
                },
                |ctx| {
                    chrome.show(ctx, PROJECT, PROJECT, Language::English, || {});
                    content_top = ctx.available_rect().top();
                },
            );
            let expected = if fullscreen || chrome == Chrome::Native {
                0.0
            } else {
                32.0
            };
            assert_eq!(content_top, expected);
        }
    }
}

#[test]
fn f1946_window_caption_uses_the_app_prefix_and_keeps_the_dirty_marker() {
    assert_eq!(native_title("Untitled", false), "NDMS — Untitled");
    assert_eq!(native_title(PROJECT, true), "NDMS — Synthetic session *");
    let ctx = Context::default();
    ctx.enable_accesskit();
    assert!(control(&frame(&ctx, Chrome::Mac, false, false), PROJECT).is_some());
    assert!(
        control(
            &frame(&ctx, Chrome::Windows, false, false),
            "NDMS — Synthetic session *",
        )
        .is_some()
    );
    let mac = Chrome::Mac.viewport(ViewportBuilder::default());
    assert_eq!(mac.decorations, None);
    assert_eq!(mac.fullsize_content_view, Some(true));
    assert_eq!(mac.title_shown, Some(false));
    assert_eq!(mac.titlebar_buttons_shown, None);
    let windows = Chrome::Windows.viewport(ViewportBuilder::default());
    assert_eq!(windows.decorations, Some(false));
    let native = Chrome::Native.viewport(ViewportBuilder::default());
    assert_eq!(native.decorations, None);
    assert_eq!(native.fullsize_content_view, None);
}

#[test]
fn f1941_windows_caption_accepts_pointer_input_above_a_modal() {
    let ctx = Context::default();
    let backdrop_clicked = Cell::new(false);
    let tick = |time, events| {
        run(&ctx, false, false, time, events, |ctx| {
            Chrome::Windows.show(ctx, PROJECT, PROJECT, Language::English, || {});
            let modal = egui::Modal::new(Id::new("caption-test-modal")).show(ctx, |ui| {
                ui.label("Synthetic modal");
            });
            backdrop_clicked.set(modal.backdrop_response.clicked());
        })
    };
    tick(0.0, vec![]);
    tick(0.1, vec![]);
    for (time, x, command) in [
        (0.2, 205.0, ViewportCommand::Minimized(true)),
        (0.6, 251.0, ViewportCommand::Maximized(true)),
        (1.0, 297.0, ViewportCommand::Close),
    ] {
        let pos = pos2(x, 16.0);
        tick(time, vec![Event::PointerMoved(pos), button(pos, true)]);
        let output = tick(time + 0.05, vec![button(pos, false)]);
        assert_eq!(commands(&output), &[command]);
        assert!(!backdrop_clicked.get());
    }

    let pos = pos2(100.0, 16.0);
    tick(1.4, vec![Event::PointerMoved(pos), button(pos, true)]);
    let output = tick(1.5, vec![Event::PointerMoved(pos + vec2(30.0, 0.0))]);
    assert_eq!(commands(&output), &[ViewportCommand::StartDrag]);
    tick(1.6, vec![button(pos + vec2(30.0, 0.0), false)]);

    let pos = pos2(50.0, 200.0);
    tick(2.0, vec![Event::PointerMoved(pos), button(pos, true)]);
    let output = tick(2.1, vec![button(pos, false)]);
    assert!(commands(&output).is_empty());
    assert!(backdrop_clicked.get());
}

#[test]
fn f1941_detached_title_and_controls_belong_to_the_child_and_hide_in_fullscreen() {
    let id = ViewportId::from_hash_of("detached-mixer");
    for chrome in [Chrome::Windows, Chrome::Mac, Chrome::Native] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let tick = |fullscreen, events| {
            ctx.run(
                RawInput {
                    viewport_id: id,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 460.0))),
                    viewports: [(
                        id,
                        ViewportInfo {
                            parent: Some(ViewportId::ROOT),
                            fullscreen: Some(fullscreen),
                            maximized: Some(true),
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    chrome.show(ctx, "Mixer", "Mixer", Language::English, || {});
                    assert_eq!(
                        ctx.available_rect().top(),
                        if chrome == Chrome::Native || fullscreen {
                            0.
                        } else {
                            32.
                        }
                    );
                },
            )
        };
        tick(false, vec![]);
        let shown = tick(false, vec![]);
        assert_eq!(control(&shown, "Mixer").is_some(), chrome != Chrome::Native);
        if chrome == Chrome::Windows {
            let target = control(&shown, "Close window").unwrap();
            let click = tick(
                false,
                vec![Event::AccessKitActionRequest(ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target,
                    data: None,
                })],
            );
            assert_eq!(
                click.viewport_output[&id].commands,
                [ViewportCommand::Close]
            );
            assert!(
                click
                    .viewport_output
                    .get(&ViewportId::ROOT)
                    .is_none_or(|root| root.commands.is_empty())
            );
        }
        assert!(control(&tick(true, vec![]), "Mixer").is_none());
        assert_eq!(
            control(&tick(false, vec![]), "Mixer").is_some(),
            chrome != Chrome::Native
        );
    }
}
