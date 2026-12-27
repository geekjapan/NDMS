// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::App;
use egui::{Key, Modifiers, RawInput, ViewportId, ViewportInfo};

fn f11(pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key: Key::F11,
        physical_key: Some(Key::F11),
        pressed,
        repeat: false,
        modifiers,
    }
}

fn frame(ctx: &Context, app: &mut Desktop, mut input: RawInput) -> Vec<ViewportCommand> {
    app.raw_input_hook(ctx, &mut input);
    ctx.run(input, |ctx| {
        let mut actions = Vec::new();
        app.shortcuts(ctx, &mut actions);
        for action in actions {
            app.dispatch(action, ctx);
        }
    })
    .viewport_output
    .remove(&ViewportId::ROOT)
    .unwrap()
    .commands
}

#[test]
fn fullscreen_f11_restores_normal_and_maximized_windows_over_three_cycles() {
    for was_maximized in [false, true] {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        let mut fullscreen = false;
        let mut maximized = was_maximized;
        let input = |fullscreen, maximized, event| RawInput {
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
            events: vec![event],
            ..Default::default()
        };
        for _ in 0..3 {
            assert_eq!(
                frame(
                    &ctx,
                    &mut app,
                    input(fullscreen, maximized, f11(true, Modifiers::NONE)),
                ),
                [ViewportCommand::Fullscreen(true)],
            );
            fullscreen = true;
            maximized = false;
            // The held key is repeated by the integration until the user releases it.
            assert!(
                frame(
                    &ctx,
                    &mut app,
                    input(fullscreen, maximized, f11(true, Modifiers::NONE)),
                )
                .is_empty()
            );
            frame(
                &ctx,
                &mut app,
                input(fullscreen, maximized, f11(false, Modifiers::NONE)),
            );
            let commands = frame(
                &ctx,
                &mut app,
                input(fullscreen, maximized, f11(true, Modifiers::NONE)),
            );
            if cfg!(target_os = "macos") {
                assert_eq!(commands, [ViewportCommand::Fullscreen(false)]);
                maximized = was_maximized;
            } else {
                assert_eq!(
                    commands,
                    [
                        ViewportCommand::Fullscreen(false),
                        ViewportCommand::Maximized(was_maximized),
                    ],
                );
                for command in commands {
                    if let ViewportCommand::Maximized(value) = command {
                        maximized = value;
                    }
                }
            }
            fullscreen = false;
            frame(
                &ctx,
                &mut app,
                input(fullscreen, maximized, f11(false, Modifiers::NONE)),
            );
        }
    }
}

#[test]
fn fullscreen_f11_ignores_blur_modifiers_and_settings() {
    for (focused, modifiers, settings) in [
        (false, Modifiers::NONE, false),
        (true, Modifiers::SHIFT, false),
        (true, Modifiers::NONE, true),
    ] {
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        if settings {
            app.settings.open();
        }
        assert!(
            frame(
                &ctx,
                &mut app,
                RawInput {
                    focused,
                    events: vec![f11(true, modifiers)],
                    ..Default::default()
                },
            )
            .is_empty()
        );
    }
}
