// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;
use std::rc::Rc;

use egui::{Event, FullOutput, Modifiers, RawInput, Shape, accesskit::ActionRequest};

use super::*;

fn session() -> (Context, Desktop) {
    session_with(serde_json::json!([{"type": 1, "armed": true,
        "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": []}]}]))
}

fn session_with(tracks: serde_json::Value) -> (Context, Desktop) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39, "tracks": tracks
        }))
        .unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
    workspace.editor.controller_lanes =
        serde_json::from_value(serde_json::json!({"collapsed": true})).unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(workspace);
    render(&ctx, &mut app, input(true, vec![]));
    app.workspace.as_mut().unwrap().editor.scroll_to_key(62);
    (ctx, app)
}

fn input(focused: bool, events: Vec<Event>) -> RawInput {
    RawInput {
        focused,
        events,
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
        ..Default::default()
    }
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn render(ctx: &Context, app: &mut Desktop, input: RawInput) -> FullOutput {
    ctx.run(input, |ctx| {
        let mut actions = Vec::new();
        if !app.workspace.as_ref().unwrap().editor.is_floating() {
            app.detail_dock(ctx, &mut actions, false);
        }
        app.floating_clip_editor(ctx, &mut actions);
        app.typing_input(ctx);
        assert!(actions.is_empty());
    })
}

fn highlights(output: &FullOutput) -> Vec<&str> {
    let accent = color(AMBER);
    let black = role_color("KeyBlack", color(WELL));
    let mut keys = Vec::new();
    let mut rows = Vec::new();
    for shape in &output.shapes {
        if let Shape::Rect(rect) = &shape.shape {
            if rect.fill == accent && rect.rect.width() == 43.0 {
                keys.push(rect.rect.top());
            }
            if rect.fill == mix(black, accent, 0.19)
                || rect.fill == mix(color(CANVAS), accent, 0.19)
            {
                rows.push(rect.rect.top());
            }
        }
    }
    assert_eq!(keys, rows, "a pressed key must highlight its own row");
    keys.into_iter()
        .map(|y| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Text(text)
                        if shape.clip_rect.top() == y && shape.clip_rect.width() == 43.0 =>
                    {
                        Some(text.galley.text())
                    }
                    _ => None,
                })
                .expect("pressed key has a visible pitch label")
        })
        .collect()
}

/// EngineRecordingMidi.cpp:340-349, RemoteHub.cs:139-154 and MainWindow.Detail.cs:825-826: the
/// roll shows the keys of every player, whatever track they play and before any sound.
#[test]
fn f0839_keys_of_a_phone_or_the_keyboard_light_the_roll_of_another_track() {
    use ndms_remote::{HostAction, RemoteEvent};

    let clip = serde_json::json!([{"startBeat": 0, "lengthBeats": 4, "notes": []}]);
    let (ctx, mut app) = session_with(serde_json::json!([
        {"type": 1, "midiClips": clip},
        {"type": 1, "armed": true, "midiInputChannel": 5, "midiClips": clip},
    ]));
    let phone = |app: &mut Desktop, connection, on| {
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(1).unwrap();
        let action = if on {
            HostAction::NoteOn {
                track,
                pitch: 61,
                velocity: 0.8,
            }
        } else {
            HostAction::NoteOff { track, pitch: 61 }
        };
        let event = RemoteEvent {
            host_time: None,
            connection,
            generation: session.stamp().generation,
            action,
        };
        app.playback
            .remote_input(session, &event, &mut app.recording);
        assert!(app.playback.error.is_none(), "{:?}", app.playback.error);
    };
    let shown = |app: &mut Desktop, events| {
        render(&ctx, app, input(true, events));
        let output = render(&ctx, app, input(true, vec![]));
        highlights(&output)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    phone(&mut app, 1, true);
    phone(&mut app, 2, true);
    assert_eq!(shown(&mut app, vec![]), ["C♯4"]);
    phone(&mut app, 1, false);
    assert_eq!(shown(&mut app, vec![]), ["C♯4"], "the other phone holds it");
    phone(&mut app, 2, false);
    assert!(shown(&mut app, vec![]).is_empty());

    assert_eq!(shown(&mut app, vec![key(Key::A, true)]), ["C4"]);
    assert!(shown(&mut app, vec![key(Key::A, false)]).is_empty());
}

#[test]
fn played_computer_keys_highlight_piano_rows_until_release_or_blur() {
    let (ctx, mut app) = session();
    let mut draw = |focused, events| render(&ctx, &mut app, input(focused, events));
    assert!(highlights(&draw(true, vec![])).is_empty());
    draw(true, vec![key(Key::A, true), key(Key::W, true)]);
    let output = draw(true, vec![]);
    let notes = highlights(&output);
    assert_eq!(notes, ["C♯4", "C4"]);
    draw(
        true,
        vec![key(Key::X, true), key(Key::X, false), key(Key::W, false)],
    );
    assert_eq!(highlights(&draw(true, vec![])), notes[1..]);
    draw(true, vec![key(Key::A, false)]);
    assert!(highlights(&draw(true, vec![])).is_empty());
    draw(
        true,
        vec![key(Key::Z, true), key(Key::Z, false), key(Key::A, true)],
    );
    assert_eq!(highlights(&draw(true, vec![])), notes[1..]);
    draw(false, vec![]);
    let mut repeat = key(Key::A, true);
    if let Event::Key { repeat, .. } = &mut repeat {
        *repeat = true;
    }
    draw(true, vec![repeat]);
    assert!(highlights(&draw(true, vec![])).is_empty());
}

#[test]
fn detached_piano_roll_accepts_its_own_keys_and_clears_them_when_focus_moves() {
    let (ctx, mut app) = session();
    let child_input = Rc::new(RefCell::new(input(false, vec![])));
    let child_output = Rc::new(RefCell::new(FullOutput::default()));
    Context::set_immediate_viewport_renderer({
        let child_input = child_input.clone();
        let child_output = child_output.clone();
        move |ctx, viewport| {
            let mut input = child_input.borrow_mut().take();
            input.viewport_id = viewport.ids.this;
            input.viewports.insert(
                viewport.ids.this,
                egui::ViewportInfo {
                    parent: Some(viewport.ids.parent),
                    focused: Some(input.focused),
                    ..Default::default()
                },
            );
            *child_output.borrow_mut() = ctx.run(input, viewport.viewport_ui_cb);
        }
    });
    ctx.set_embed_viewports(false);
    let docked = render(&ctx, &mut app, input(true, vec![]));
    let float = docked
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some("Float")).then_some(*id))
        .unwrap();
    render(
        &ctx,
        &mut app,
        input(
            true,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action: egui::accesskit::Action::Click,
                target: float,
                data: None,
            })],
        ),
    );
    assert!(app.workspace.as_ref().unwrap().editor.is_floating());

    let mut draw = |focused, events| {
        *child_input.borrow_mut() = input(focused, events);
        render(&ctx, &mut app, input(!focused, vec![]));
        highlights(&child_output.borrow())
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    draw(true, vec![key(Key::W, true)]);
    assert_eq!(draw(true, vec![]), ["C♯4"]);
    draw(true, vec![key(Key::W, false)]);
    assert!(draw(true, vec![]).is_empty());
    draw(true, vec![key(Key::A, true)]);
    assert_eq!(draw(true, vec![]), ["C4"]);
    draw(false, vec![Event::WindowFocused(false)]);
    assert!(draw(true, vec![]).is_empty());
}

#[test]
fn entering_text_clears_a_held_note_and_prevents_new_notes() {
    let (ctx, mut app) = session();
    render(&ctx, &mut app, input(true, vec![key(Key::A, true)]));
    assert_eq!(
        highlights(&render(&ctx, &mut app, input(true, vec![]))),
        ["C4"]
    );
    let mut text = String::new();
    let mut text_frame = |events| {
        ctx.run(input(true, events), |ctx| {
            app.detail_dock(ctx, &mut Vec::new(), false);
            egui::Window::new("Search").show(ctx, |ui| {
                ui.text_edit_singleline(&mut text).request_focus();
            });
            app.typing_input(ctx);
        })
    };
    text_frame(vec![]);
    assert!(
        highlights(&text_frame(vec![
            key(Key::W, true),
            Event::Text("w".into())
        ]))
        .is_empty()
    );
    assert!(highlights(&text_frame(vec![])).is_empty());
    assert_eq!(text, "w");
}

#[test]
fn gamepads_highlight_their_exact_notes_and_release_on_disconnect_focus_loss_and_disable() {
    use ndms_io::gamepad::Sample;
    let (ctx, mut app) = session();
    let sample = |token, pressed: &[usize]| {
        let mut buttons = [false; 12];
        for &button in pressed {
            buttons[button] = true;
        }
        Sample {
            token,
            name: c"Synthetic pad",
            buttons,
            axes: [0.0; 6],
        }
    };
    let draw = |app: &mut Desktop, devices: &[Sample<'_>], focused, events, time| {
        app.playback.sample_gamepads(devices, time);
        render(&ctx, app, input(focused, events));
        let output = render(&ctx, app, input(focused, vec![]));
        let labels = highlights(&output)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        (app.playback.keyboard_pitches(), labels)
    };
    assert_eq!(draw(&mut app, &[sample(1, &[0])], true, vec![], 1).0, 0);
    app.settings.current.synthetic_gamepads = true;
    app.settings.current.gamepad_enabled = true;
    draw(&mut app, &[sample(1, &[])], true, vec![], 2);
    let (pitches, highlighted) = draw(
        &mut app,
        &[sample(1, &[0]), sample(2, &[4])],
        true,
        vec![],
        3,
    );
    assert_eq!(pitches, (1 << 67) | (1 << 60));
    assert!(highlighted.iter().any(|label| label == "C4"));

    assert_eq!(
        draw(
            &mut app,
            &[sample(1, &[0, 8]), sample(2, &[4])],
            true,
            vec![key(Key::A, true)],
            4,
        )
        .0,
        pitches,
    );
    assert_eq!(app.settings.current.gamepad_octave, 1);
    assert_eq!(
        draw(
            &mut app,
            &[sample(2, &[4]), sample(3, &[1])],
            true,
            vec![],
            5,
        )
        .0,
        pitches | (1 << 74),
    );
    assert_eq!(
        draw(
            &mut app,
            &[sample(2, &[4]), sample(3, &[1])],
            true,
            vec![key(Key::A, false)],
            6,
        )
        .0,
        (1 << 74) | (1 << 67),
    );

    assert_eq!(
        draw(
            &mut app,
            &[sample(2, &[4]), sample(3, &[1])],
            false,
            vec![Event::WindowFocused(false)],
            7,
        )
        .0,
        0,
    );
    assert_eq!(
        draw(
            &mut app,
            &[sample(2, &[4]), sample(3, &[1])],
            true,
            vec![],
            8
        )
        .0,
        0,
    );
    assert_eq!(
        draw(&mut app, &[sample(3, &[2])], true, vec![], 9).0,
        1 << 76
    );

    app.settings.current.gamepad_enabled = false;
    assert_eq!(draw(&mut app, &[sample(3, &[2])], true, vec![], 10).0, 0);
    assert!(app.playback.error.is_none());
}
