// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, FullOutput, RawInput, Shape, accesskit};
use ndms_io::gamepad::Sample;

use super::*;

fn sample(token: usize, name: &'static std::ffi::CStr, pressed: bool) -> Sample<'static> {
    let mut buttons = [false; 12];
    buttons[0] = pressed;
    Sample {
        token,
        name,
        buttons,
        axes: [0.; 6],
    }
}

fn text_is_painted(frame: &FullOutput, label: &str) -> bool {
    frame
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
}

#[test]
fn gamepad_preferences_apply_the_opt_in_and_monitor_hotplug_and_button_activity() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.settings.current.language = Language::English;
    let frame = |app: &mut Desktop, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.settings_window(ctx, true, &mut Vec::new());
                app.typing_input(ctx);
            },
        )
    };
    let click = |app: &mut Desktop, prior: &FullOutput, label| {
        let target = prior
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("missing Settings action {label}"));
        frame(
            app,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            })],
        )
    };

    app.settings.open();
    let settings = frame(&mut app, vec![]);
    let gamepads = click(&mut app, &settings, "Gamepads");
    assert!(text_is_painted(
        &gamepads,
        "Apply to enable gamepad monitoring."
    ));
    assert!(!app.settings.current.gamepad_enabled);

    let draft = click(&mut app, &gamepads, "Enable gamepad input");
    assert!(app.settings.preview().gamepad_enabled);
    assert!(!app.settings.current.gamepad_enabled);
    click(&mut app, &draft, "Cancel");
    assert!(!app.settings.current.gamepad_enabled);

    app.settings.open();
    let gamepads = frame(&mut app, vec![]);
    let draft = click(&mut app, &gamepads, "Enable gamepad input");
    click(&mut app, &draft, "Apply");
    assert!(app.settings.current.gamepad_enabled);

    app.settings.open();
    let waiting = frame(&mut app, vec![]);
    assert!(text_is_painted(&waiting, "No gamepad connected."));
    app.playback.sample_gamepads(
        &[
            sample(1, c"First controller", true),
            sample(2, c"Second controller", false),
        ],
        100,
    );
    frame(&mut app, vec![]);
    let activity = frame(&mut app, vec![]);
    assert!(text_is_painted(&activity, "First controller"));
    assert!(text_is_painted(&activity, "Second controller"));
    assert!(text_is_painted(&activity, "C4"));
    assert_eq!(app.playback.keyboard_pitches(), 0);

    app.playback
        .sample_gamepads(&[sample(2, c"Second controller", false)], 200);
    frame(&mut app, vec![]);
    for _ in 0..32 {
        let remaining = frame(&mut app, vec![]);
        assert!(!text_is_painted(&remaining, "First controller"));
        assert!(text_is_painted(&remaining, "Second controller"));
    }
    let remaining = frame(&mut app, vec![]);
    assert!(!text_is_painted(&remaining, "C4"));
}
