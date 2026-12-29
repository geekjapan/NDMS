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
    app.settings.current.synthetic_gamepads = true;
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
    assert!(text_is_painted(&gamepads, "Gamepad input is off."));
    assert!(text_is_painted(&gamepads, "No gamepad connected."));
    assert!(!app.settings.current.gamepad_enabled);

    app.playback
        .sample_gamepads(&[sample(1, c"First controller", true)], 100);
    frame(&mut app, vec![]);
    let plugged_in = frame(&mut app, vec![]);
    assert!(text_is_painted(&plugged_in, "First controller"));
    assert!(!text_is_painted(&plugged_in, "C4"));
    app.playback
        .sample_gamepads(&[sample(2, c"Second controller", false)], 200);
    frame(&mut app, vec![]);
    let replaced = frame(&mut app, vec![]);
    assert!(!text_is_painted(&replaced, "First controller"));
    assert!(text_is_painted(&replaced, "Second controller"));

    let draft = click(&mut app, &replaced, "Enable gamepad input");
    assert!(app.settings.preview().gamepad_enabled);
    assert!(!app.settings.current.gamepad_enabled);
    click(&mut app, &draft, "Cancel");
    assert!(!app.settings.current.gamepad_enabled);

    app.settings.open();
    let gamepads = frame(&mut app, vec![]);
    let draft = click(&mut app, &gamepads, "Enable gamepad input");
    // The edge arrives after the last disabled poll but before Apply.
    app.playback
        .sample_gamepads(&[sample(2, c"Second controller", true)], 300);
    click(&mut app, &draft, "Apply");
    assert!(app.settings.current.gamepad_enabled);

    app.settings.open();
    let held_at_apply = frame(&mut app, vec![]);
    assert!(text_is_painted(&held_at_apply, "Second controller"));
    assert!(!text_is_painted(&held_at_apply, "C4"));
    app.playback.sample_gamepads(
        &[
            sample(1, c"First controller", false),
            sample(2, c"Second controller", false),
        ],
        400,
    );
    frame(&mut app, vec![]);
    app.playback.sample_gamepads(
        &[
            sample(1, c"First controller", true),
            sample(2, c"Second controller", false),
        ],
        500,
    );
    frame(&mut app, vec![]);
    let activity = frame(&mut app, vec![]);
    assert!(text_is_painted(&activity, "First controller"));
    assert!(text_is_painted(&activity, "Second controller"));
    assert!(text_is_painted(&activity, "C4"));
    assert_eq!(app.playback.keyboard_pitches(), 0);

    app.playback
        .sample_gamepads(&[sample(2, c"Second controller", false)], 600);
    frame(&mut app, vec![]);
    for _ in 0..32 {
        let remaining = frame(&mut app, vec![]);
        assert!(!text_is_painted(&remaining, "First controller"));
        assert!(text_is_painted(&remaining, "Second controller"));
    }
    let remaining = frame(&mut app, vec![]);
    assert!(!text_is_painted(&remaining, "C4"));

    click(&mut app, &remaining, "Cancel");
    app.settings.current.gamepad_octave = 2;
    app.settings.open();
    let settings = frame(&mut app, vec![]);
    let defaults = click(&mut app, &settings, "Restore defaults");
    click(&mut app, &defaults, "Apply");
    assert!(!app.settings.current.gamepad_enabled);
    assert_eq!(app.settings.current.gamepad_octave, 0);
}

#[test]
fn gamepad_learn_and_map_work_without_midi_and_settings_names_the_mapped_control() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.settings.current.language = Language::English;
    app.settings.current.synthetic_gamepads = true;
    app.settings.current.gamepad_enabled = true;
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1, "armed": true, "name": "Pad instrument", "instrument": {"kind": 0}
            }]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.playback
        .prepare_test_output(&ctx, &app.workspace.as_ref().unwrap().session, None)
        .unwrap();
    let frame = |app: &mut Desktop, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 900.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                let workspace = app.workspace.as_mut().unwrap();
                app.playback.tick(
                    ctx,
                    &mut workspace.session,
                    &workspace.song.tempo,
                    0.0,
                    Default::default(),
                    |_| {},
                );
                if app.settings.is_open() {
                    app.settings_window(ctx, true, &mut Vec::new());
                } else {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let workspace = app.workspace.as_ref().unwrap();
                        app.midi_monitor.show(
                            ui,
                            &ndms_io::MidiInventory {
                                backend: None,
                                inputs: vec![],
                                outputs: vec![],
                                error: None,
                            },
                            Some(&workspace.session),
                            workspace.selected_track(),
                            app.recording.capturing(),
                        );
                    });
                }
                app.typing_input(ctx);
            },
        )
    };
    let click = |app: &mut Desktop, output: &FullOutput, label| {
        let action = accesskit::Action::Click;
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("missing clickable control {label}"));
        frame(
            app,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action,
                target,
                data: None,
            })],
        )
    };
    let drive = |app: &mut Desktop, pressed: &[usize]| {
        let mut pad = sample(1, c"Learning pad", false);
        for &button in pressed {
            pad.buttons[button] = true;
        }
        app.playback
            .sample_gamepads(&[pad], ndms_io::midi_host_time());
        frame(app, vec![]);
        frame(app, vec![])
    };
    let gain = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"]
            .as_f64()
            .unwrap_or(1.0)
    };

    let expect_rendered_pitches = |app: &mut Desktop, expected| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            frame(app, vec![]);
            let session = &app.workspace.as_ref().unwrap().session;
            let pressed = app
                .playback
                .pressed_pitches(session, session.track_id(0).unwrap());
            assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
            if pressed == Some(expected) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "software output reported {pressed:?} instead of {expected:#x}"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };

    expect_rendered_pitches(&mut app, 0);
    let panel = drive(&mut app, &[]);
    click(&mut app, &panel, "Learn");
    let prompt = frame(&mut app, vec![]);
    assert!(text_is_painted(
        &prompt,
        "Move a control or press a button."
    ));
    let mapped = drive(&mut app, &[0]);
    assert!(text_is_painted(
        &mapped,
        "Gamepad · Button 1 → Pad instrument · Gain"
    ));
    assert_eq!(app.playback.keyboard_pitches(), 0);
    drive(&mut app, &[]);
    assert_eq!(gain(&app), 1.0);

    drive(&mut app, &[0, 1]);
    assert_eq!(gain(&app), 1.5);
    assert_eq!(app.playback.keyboard_pitches(), 1 << 62);
    expect_rendered_pitches(&mut app, 1 << 62);
    drive(&mut app, &[1]);
    assert_eq!(gain(&app), 0.0);
    assert_eq!(app.playback.keyboard_pitches(), 1 << 62);
    expect_rendered_pitches(&mut app, 1 << 62);
    drive(&mut app, &[]);
    assert_eq!(app.playback.keyboard_pitches(), 0);
    expect_rendered_pitches(&mut app, 0);

    app.settings.open();
    let settings = frame(&mut app, vec![]);
    click(&mut app, &settings, "Gamepads");
    let monitor = drive(&mut app, &[0]);
    assert!(text_is_painted(&monitor, "Learning pad"));
    assert!(text_is_painted(&monitor, "→ Pad instrument · Gain"));
    assert_eq!(gain(&app), 1.5);
    assert_eq!(app.playback.keyboard_pitches(), 0);
    drive(&mut app, &[0, 1]);
    expect_rendered_pitches(&mut app, 1 << 62);
    frame(
        &mut app,
        vec![Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    assert_eq!(app.playback.keyboard_pitches(), 1 << 62);
    drive(&mut app, &[1]);
    assert_eq!(gain(&app), 0.0);
    drive(&mut app, &[]);
    expect_rendered_pitches(&mut app, 0);
    drive(&mut app, &[8]);
    let monitor = drive(&mut app, &[]);
    assert_eq!(app.settings.current.gamepad_octave, 1);
    click(&mut app, &monitor, "Apply");
    assert_eq!(app.settings.current.gamepad_octave, 1);
    drive(&mut app, &[9]);
    drive(&mut app, &[]);
    assert_eq!(app.settings.current.gamepad_octave, 0);

    let map = frame(&mut app, vec![]);
    click(&mut app, &map, "Remove");
    drive(&mut app, &[0]);
    assert_eq!(app.playback.keyboard_pitches(), 1 << 60);
    expect_rendered_pitches(&mut app, 1 << 60);
    assert_eq!(gain(&app), 0.0);

    let map = drive(&mut app, &[]);
    click(&mut app, &map, "Learn");
    let mapped = drive(&mut app, &[8]);
    assert!(text_is_painted(
        &mapped,
        "Gamepad · D-pad ↑ → Pad instrument · Gain"
    ));
    drive(&mut app, &[]);
    drive(&mut app, &[8, 1]);
    assert_eq!(gain(&app), 1.5);
    assert_eq!(app.settings.current.gamepad_octave, 0);
    expect_rendered_pitches(&mut app, 1 << 62);

    let track = app.workspace.as_ref().unwrap().selected_track().unwrap();
    app.dispatch(
        crate::Action::Commands(vec![ndms_session::Command::SetArmed {
            track,
            value: false,
        }]),
        &ctx,
    );
    expect_rendered_pitches(&mut app, 0);
    assert_eq!(app.playback.keyboard_pitches(), 0);
}
