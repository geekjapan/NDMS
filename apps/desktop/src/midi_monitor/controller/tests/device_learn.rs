// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::DeviceKind;
use serde_json::{Value, json};

use super::*;

fn project(path: &std::path::Path, gains: &[f64], uid: &str) -> ProjectSession {
    let effects = gains
        .iter()
        .map(|gain| json!({"builtinKind": 4, "params": [gain]}))
        .chain([json!({"builtinKind": 0})])
        .collect::<Vec<_>>();
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(
        path.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": uid,
            "tracks": [
                { "type": 1, "name": "Source", "devices": effects, "midiEffects": [{"kind": 2}] },
                { "type": 1, "name": "Other", "devices": [] },
            ],
            "transport": {"bpm": 120},
        })
        .to_string(),
    )
    .unwrap();
    reopen(path)
}

fn reopen(path: &std::path::Path) -> ProjectSession {
    ProjectSession::new(ndms_project::ProjectDocument::open(path).unwrap())
}

fn learn(controller: &mut Controller, session: &ProjectSession, label: &str, packet: [u8; 3]) {
    controller.test = Some(TestPort::default());
    controller.preferences.source = Some(source());
    controller.preferences.auto_mixer = true;
    controller.sync_project(Some(session));
    let track = session.track_id(0).unwrap();
    let target = device::choices(session, track)
        .into_iter()
        .find(|(_, choice)| choice == label)
        .unwrap_or_else(|| panic!("Missing MIDI Learn target {label}"))
        .0;
    controller.learn_target(LearnTarget::Device(target));
    assert!(poll(controller, session, Some(track), &[packet], true).is_empty());
    assert!(controller.pending.is_none());
}

fn poll(
    controller: &mut Controller,
    session: &ProjectSession,
    selected: Option<TrackId>,
    packets: &[[u8; 3]],
    enabled: bool,
) -> Vec<Command> {
    controller.test.as_mut().unwrap().queued.extend(packets);
    controller.poll(
        &Context::default(),
        Some(session),
        selected,
        enabled,
        &mut |_, _, _, _| {},
    )
}

fn document(session: &ProjectSession) -> &Value {
    session.document().manifest()
}

const UID: &str = "56f38767-5208-40da-b711-9864a2e70483";

#[test]
fn f1037_transport_opens_the_map_without_input_and_keeps_local_learning_private() {
    use egui::accesskit::{Action, ActionRequest};
    use ndms_mcp::ControllerAction;
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = crate::Desktop::empty(None, vec![]);
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"name":"Keys"}],
        }))
        .unwrap();
    app.workspace = Some(crate::Workspace::new(doc, &ctx, false));
    app.show_welcome = false;
    app.browser_visible = false;
    let frame = |app: &mut crate::Desktop, events| {
        let output = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(2500.0, 900.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.midi_monitor
                    .prepare_hosted_card(ctx, Some(&app.workspace.as_ref().unwrap().session));
                app.draw(ctx, &mut Vec::new());
            },
        );
        app.poll_midi_controller(&ctx);
        output.platform_output.accesskit_update.unwrap()
    };
    for connected in [false, true] {
        if connected {
            app.midi_monitor
                .select_script_controller_fixture(&app.workspace.as_ref().unwrap().session, 42);
        }
        let tree = frame(&mut app, vec![]);
        let target = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("MIDI Learn") && n.supports_action(Action::Click))
            .unwrap()
            .0;
        frame(
            &mut app,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })],
        );
        let tree = frame(&mut app, vec![]);
        assert!(app.browser_visible);
        assert!(
            tree.nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Auto-map gain and pan"))
        );
        assert_eq!(app.midi_monitor.controller.learn_armed.is_some(), connected);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(
            app.midi_monitor
                .mcp(&ControllerAction::Controllers, session, None)
                .unwrap(),
            json!([])
        );
        assert!(
            app.midi_monitor
                .mcp(&ControllerAction::ArmLearn(true), session, None)
                .is_err()
        );
        assert!(!session.can_undo());
    }
}

/// Nota lays a pane over the window: each control that can be mapped has an outline, and a press
/// picks it instead of moving it, MidiLearnOverlay.cs lines 85 to 133.
#[test]
fn f1037_learn_outlines_a_fader_and_a_click_picks_it_without_moving_it() {
    use egui::accesskit::TreeUpdate;

    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = crate::Desktop::empty(None, vec![]);
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "tracks": [{"type": 1, "name": "Keys", "volume": 0.5}],
        }))
        .unwrap();
    app.workspace = Some(crate::Workspace::new(doc, &ctx, false));
    app.show_welcome = false;
    app.show_mixer = true;
    app.browser_visible = false;
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2500.0, 900.0));
    let mut time = 0.0;
    let mut frame = |app: &mut crate::Desktop, events: Vec<egui::Event>| {
        time += 0.1;
        let mut actions = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                time: Some(time),
                events,
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                app.midi_monitor
                    .prepare_hosted_card(ctx, Some(&app.workspace.as_ref().unwrap().session));
                app.draw(ctx, &mut actions);
            },
        );
        for action in actions {
            app.dispatch(action, &ctx);
        }
        app.poll_midi_controller(&ctx);
        output
    };
    let fader = |tree: &TreeUpdate| {
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Slider
                    && node.label().is_some_and(|name| name.contains("Keys"))
                    && node.max_numeric_value() == Some(1.5)
            })
            .and_then(|(_, node)| node.bounds())
            .expect("the fader of the track");
        egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    };
    let outline = |output: &egui::FullOutput, around: egui::Rect| {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.rect == around.expand(2.0) => {
                    Some((shape.stroke.width, shape.stroke.color))
                }
                _ => None,
            })
    };
    let press = |at: egui::Pos2, to: egui::Pos2| {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        [
            vec![egui::Event::PointerMoved(at)],
            vec![button(at, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ]
    };

    let toggle = |app: &mut crate::Desktop| {
        app.midi_monitor
            .prepare_hosted_card(&ctx, Some(&app.workspace.as_ref().unwrap().session));
        crate::midi_monitor::card_learn::toggle(&ctx);
    };

    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.midi_monitor.controller.test = Some(TestPort::default());
    app.midi_monitor.controller.preferences.source = Some(source());
    frame(&mut app, vec![]);
    let idle = frame(&mut app, vec![]);
    let at = fader(idle.platform_output.accesskit_update.as_ref().unwrap());
    assert_eq!(outline(&idle, at), None);

    toggle(&mut app);
    frame(&mut app, vec![]);
    assert!(app.midi_monitor.controller.learn_armed.is_some());
    // The list of mappings comes into view, and the panes settle.
    let mut armed = frame(&mut app, vec![]);
    for _ in 0..3 {
        armed = frame(&mut app, vec![]);
    }
    assert!(app.browser_visible);
    let at = fader(armed.platform_output.accesskit_update.as_ref().unwrap());
    let accent = outline(&armed, at).expect("an outline around the fader");
    assert_eq!(accent.0, 1.5);

    let center = at.center();
    for events in press(center, center) {
        frame(&mut app, events);
    }
    let picked = frame(&mut app, vec![]);
    assert!(
        app.midi_monitor.controller.pending == Some(LearnTarget::Fixed(track, Parameter::Gain))
    );
    assert_eq!(outline(&picked, at), Some((2.5, accent.1)));
    let volume = |app: &crate::Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["volume"]
            .clone()
    };
    assert_eq!(volume(&app), 0.5);

    // A press on nothing lets go of the control. A drag moves no fader either.
    let empty = egui::pos2(at.right() + 400.0, at.top() - 4.0);
    for events in press(empty, empty) {
        frame(&mut app, events);
    }
    assert!(app.midi_monitor.controller.pending.is_none());
    for events in press(center, center - egui::vec2(0.0, 20.0)) {
        frame(&mut app, events);
    }
    assert!(app.midi_monitor.controller.pending.is_some());
    assert_eq!(volume(&app), 0.5);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    for events in press(center, center) {
        frame(&mut app, events);
    }
    let port = app.midi_monitor.controller.test.as_mut().unwrap();
    port.queued.extend([[0xb0, 20, 64]]);
    frame(&mut app, vec![]);
    assert!(app.midi_monitor.controller.pending.is_none());
    let mapped = frame(&mut app, vec![]);
    let (width, color) = outline(&mapped, at).expect("an outline around the mapped fader");
    assert_eq!(width, 1.5);
    assert_ne!(color, accent.1);

    // MixerView.cs 1190 and 1191, MainWindow.axaml.cs 219 to 221.
    use crate::midi_monitor::cue_learn::Transport;
    for (name, target) in [
        ("Mute Keys", LearnTarget::Fixed(track, Parameter::Mute)),
        ("Solo Keys", LearnTarget::Fixed(track, Parameter::Solo)),
        ("Play", LearnTarget::Transport(Transport::Play)),
        ("Stop", LearnTarget::Transport(Transport::Stop)),
        ("Record", LearnTarget::Transport(Transport::Record)),
    ] {
        let shown = frame(&mut app, vec![]);
        let tree = shown.platform_output.accesskit_update.as_ref().unwrap();
        let bounds = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some(name))
            .find_map(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("{name}"));
        let at = egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        );
        assert_eq!(
            outline(&shown, at).map(|(width, _)| width),
            Some(1.5),
            "{name}"
        );
        for events in press(at.center(), at.center()) {
            frame(&mut app, events);
        }
        assert_eq!(app.midi_monitor.controller.pending, Some(target), "{name}");
        let picked = frame(&mut app, vec![]);
        assert_eq!(outline(&picked, at), Some((2.5, accent.1)), "{name}");
    }
    let manifest = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest();
    assert_ne!(manifest["tracks"][0]["mute"], true);
    assert_ne!(manifest["tracks"][0]["solo"], true);
    assert!(!app.recording.capturing());

    toggle(&mut app);
    frame(&mut app, vec![]);
    let done = frame(&mut app, vec![]);
    assert_eq!(outline(&done, at), None);
}

/// MacroPanel.cs 168 maps each macro knob of a rack to a control of its own.
#[test]
fn f1037_a_rack_macro_learns_reopens_reports_and_undoes() {
    use crate::midi_monitor::{card_learn::OnScreen, profiles};
    let mut project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "uid": UID,
                "tracks":[{"type":1,"name":"Synthetic","instrument":{"kind":12}}]
            }))
            .unwrap(),
    );
    let track = project.track_id(0).unwrap();
    let insert = Command::InsertDevice {
        track,
        kind: DeviceKind::Audio,
        builtin_kind: 5,
        index: 0,
    };
    project.apply_manual(project.stamp(), &[insert]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("macros.nota");
    ndms_storage::save_as(project.document(), &path).unwrap();
    let mut project = reopen(&path);
    let track = project.track_id(0).unwrap();
    let rack = project.device_id(track, DeviceKind::Audio, 0).unwrap();
    // The outlined knob and the list lead to the same mapping.
    let knob = OnScreen::Known(profiles::Target::Macro { rack, index: 1 });
    let picked = LearnTarget::from_control(knob, &project).unwrap();
    assert_eq!(picked.control(&project), Some(knob));
    let listed = device::choices(&project, track)
        .into_iter()
        .find(|(_, label)| label == "1 Rack · Macro 2")
        .unwrap();
    assert_eq!(picked, LearnTarget::Device(listed.0));

    let mut controller = Controller::default();
    learn(&mut controller, &project, "1 Rack · Macro 2", [0xB2, 75, 0]);
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&project));
    let values = |session: &ProjectSession| session.rack_state(rack).unwrap().macro_values;
    let before = values(&project);
    assert_ne!(before[1], 1.0);
    let changes = poll(&mut loaded, &project, Some(track), &[[0xB2, 75, 127]], true);
    assert_eq!(changes.len(), 1, "{changes:?}");
    project.apply_manual(project.stamp(), &changes).unwrap();
    let mut turned = before;
    turned[1] = 1.0;
    assert_eq!(values(&project), turned);
    poll(&mut loaded, &project, Some(track), &[], true);
    let reply = &loaded.test.as_ref().unwrap().reply;
    assert!(reply.ends_with(&[0xB2, 75, 127]), "{reply:?}");
    project.undo(project.stamp()).unwrap();
    assert_eq!(values(&project), before);
    // The name is the musician's and does not carry the mapping.
    let rename = Command::EditRack {
        rack,
        edit: ndms_session::RackEdit::SetMacro {
            index: 1,
            value: None,
            name: Some("Air".into()),
        },
    };
    project.apply_manual(project.stamp(), &[rename]).unwrap();
    let changes = poll(
        &mut loaded,
        &project,
        Some(track),
        &[[0xB2, 75, 0], [0xB2, 75, 64]],
        true,
    );
    assert_eq!(changes.len(), 1, "{changes:?}");
}

#[test]
fn f1037_midi_card_learn_cancels_and_reopens_a_local_binding() {
    use crate::midi_monitor::{Monitor, card_learn};
    use egui::accesskit::{Action, ActionRequest};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("card.nota");
    let session = project(&path, &[], UID);
    let mut monitor = Monitor::default();
    monitor.controller.test = Some(TestPort::default());
    monitor.controller.preferences.source = Some(source());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |monitor: &mut Monitor, events| {
        monitor.prepare_hosted_card(&ctx, Some(&session));
        let output = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    card_learn::header(
                        ui,
                        session.document(),
                        track,
                        (
                            device,
                            DeviceKind::Midi,
                            &document(&session)["tracks"][0]["midiEffects"][0],
                        ),
                        false,
                    );
                    card_learn::button(ui, "Transport Learn", true);
                });
            },
        );
        assert!(
            monitor
                .controller
                .poll(
                    &ctx,
                    Some(&session),
                    Some(track),
                    true,
                    &mut |_, _, _, _| {}
                )
                .is_empty()
        );
        output.platform_output.accesskit_update.unwrap()
    };
    let click = |monitor: &mut Monitor, label: &str| {
        let tree = frame(monitor, vec![]);
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"))
            .0;
        frame(
            monitor,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })],
        );
    };
    click(&mut monitor, "MIDI Learn");
    monitor.revoke_remote_learn();
    click(&mut monitor, "Transpose");
    let blank = egui::pos2(580.0, 420.0);
    frame(
        &mut monitor,
        vec![
            egui::Event::PointerMoved(blank),
            egui::Event::PointerButton {
                pos: blank,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: blank,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    assert!(
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xb0, 31, 0], [0xb0, 31, 127]],
            true
        )
        .is_empty()
    );
    click(&mut monitor, "Transpose");
    click(&mut monitor, "Transport Learn");
    assert!(
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xB0, 32, 1], [0xB0, 32, 100]],
            true
        )
        .is_empty()
    );
    assert!(monitor.controller.preferences.bindings.is_empty());
    click(&mut monitor, "MIDI Learn");
    click(&mut monitor, "Transpose");
    assert!(poll(&mut monitor.controller, &session, Some(track), &[], false).is_empty());
    assert!(monitor.controller.learn_armed.is_none());
    assert!(
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xB0, 31, 40]],
            true
        )
        .is_empty()
    );
    assert!(monitor.controller.preferences.bindings.is_empty());
    click(&mut monitor, "Transport Learn");
    click(&mut monitor, "Transpose");
    assert!(
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xB0, 32, 0]],
            true
        )
        .is_empty()
    );
    click(&mut monitor, "MIDI Learn");
    let mut storage = Storage::default();
    monitor.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    let mut reopened = reopen(&path);
    loaded.sync_project(Some(&reopened));
    let commands = poll(&mut loaded, &reopened, None, &[[0xB0, 32, 127]], true);
    assert_eq!(commands.len(), 1);
    reopened.apply(reopened.stamp(), &commands).unwrap();
    let transpose =
        |s: &ProjectSession| document(s)["tracks"][0]["midiEffects"][0]["params"][2].clone();
    assert_eq!(transpose(&reopened), 24.0);
    reopened.undo(reopened.stamp()).unwrap();
    assert_eq!(transpose(&reopened), transpose(&session));
    reopened.redo(reopened.stamp()).unwrap();
    assert_eq!(transpose(&reopened), 24.0);
}

#[test]
fn midi_card_learn_selects_one_device_cancels_and_shows_only_its_own_assignments() {
    use egui::accesskit::{Action, ActionRequest};
    let mut compact = ndms_midi_effects::parameter_values(&json!({"kind": 1})).unwrap();
    compact[24] = 1.0;
    let session = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "tracks": [{
                    "type": 1, "name": "Keys",
                    "midiEffects": [{"kind": 2}, {"kind": 1, "params": compact}]
                }]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let scale = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let chord = session.device_id(track, DeviceKind::Midi, 1).unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut editor = crate::devices_editor::DeviceEditor::default();
    let mut monitor = crate::midi_monitor::Monitor::default();
    monitor.controller.test = Some(TestPort::default());
    monitor.controller.preferences.source = Some(source());
    let mut frame = |monitor: &mut crate::midi_monitor::Monitor, events| {
        monitor.prepare_hosted_card(&ctx, Some(&session));
        editor.refresh(&session, Some(track));
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(248., 1800.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut edits = Vec::new();
                    editor.show(ui, &session, Some(track), &mut edits);
                    assert!(edits.is_empty(), "Learning should not edit the sound");
                });
            },
        );
        assert!(
            monitor
                .controller
                .poll(
                    &ctx,
                    Some(&session),
                    Some(track),
                    true,
                    &mut |_, _, _, _| {}
                )
                .is_empty()
        );
        output.platform_output.accesskit_update.unwrap()
    };
    let mut click = |monitor: &mut crate::midi_monitor::Monitor, label: &str| {
        let tree = frame(monitor, vec![]);
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(Action::Click))
            .unwrap_or_else(|| panic!("Missing button {label}"))
            .0;
        frame(
            monitor,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })],
        );
        frame(monitor, vec![])
    };
    let send = |monitor: &mut crate::midi_monitor::Monitor, cc, value| {
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xb0, cc, value]],
            true,
        )
    };
    let visible = |tree: &egui::accesskit::TreeUpdate, label: &str| {
        tree.nodes
            .iter()
            .any(|(_, n)| n.label().or(n.value()) == Some(label))
    };

    click(&mut monitor, "Scale");
    click(&mut monitor, "MIDI Learn");
    let pending = click(&mut monitor, "Transpose");
    assert!(visible(&pending, "Move a control or press a button."));
    let other = click(&mut monitor, "Chord");
    assert!(!visible(&other, "Move a control or press a button."));
    assert!(visible(&other, "Select a parameter to learn."));
    assert!(send(&mut monitor, 31, 0).is_empty());
    assert!(send(&mut monitor, 31, 127).is_empty());
    click(&mut monitor, "Strum");
    assert!(send(&mut monitor, 32, 0).is_empty());
    assert!(matches!(&send(&mut monitor, 32, 127)[..],
        [Command::SetDeviceParameter {device, index: 6, value: 100.0}] if *device == chord));
    let scale_card = click(&mut monitor, "Scale");
    assert!(!visible(&scale_card, "CC 32 · Ch 1"));
    click(&mut monitor, "Transpose");
    click(&mut monitor, "Cancel");
    assert!(send(&mut monitor, 33, 0).is_empty());
    assert!(send(&mut monitor, 33, 127).is_empty());
    let other = click(&mut monitor, "Chord");
    assert!(visible(&other, "CC 32 · Ch 1"));
    click(&mut monitor, "Scale");
    click(&mut monitor, "Transpose");
    assert!(send(&mut monitor, 34, 0).is_empty());
    click(&mut monitor, "Transpose");
    assert!(send(&mut monitor, 35, 0).is_empty());
    click(&mut monitor, "MIDI Learn");
    assert!(send(&mut monitor, 34, 127).is_empty());
    assert!(matches!(&send(&mut monitor, 35, 127)[..],
        [Command::SetDeviceParameter {device, index: 2, value: 24.0}] if *device == scale));
    assert!(matches!(&send(&mut monitor, 32, 0)[..],
        [Command::SetDeviceParameter {device, index: 6, value: 0.0}] if *device == chord));
    assert!(!session.can_undo());
}

#[test]
fn instrument_cards_learn_their_controls_and_the_small_card_has_no_button() {
    use egui::accesskit::{Action, ActionRequest};
    for (kind, title, button) in [
        (0, "Synth", true),
        (16, "Keys", true),
        (17, "Mosaic", true),
        (6, "Volt", false),
    ] {
        let parameters = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap()
            .parameters;
        let view = parameters.iter().position(|p| p.id == "view").unwrap();
        // A control at its highest value would not move when the controller sends 127.
        let index = parameters
            .iter()
            .position(|p| p.id != "view" && p.default < 1.0)
            .unwrap();
        let mut session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "tracks": [{"type": 1, "name": "Lead", "instrument": {"kind": kind}}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let size = |session: &mut ProjectSession, value| {
            let edit = Command::SetDeviceParameter {
                device,
                index: view,
                value,
            };
            session.apply(session.stamp(), &[edit]).unwrap();
        };
        // Synth opens as the small card.
        size(&mut session, 0.0);
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut editor = crate::devices_editor::DeviceEditor::default();
        let mut monitor = crate::midi_monitor::Monitor::default();
        monitor.controller.test = Some(TestPort::default());
        monitor.controller.preferences.source = Some(source());
        let mut frame = |monitor: &mut crate::midi_monitor::Monitor,
                         session: &ProjectSession,
                         events| {
            monitor.prepare_hosted_card(&ctx, Some(session));
            editor.refresh(session, Some(track));
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(720., 1800.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, session, Some(track), &mut Vec::new());
                    });
                },
            );
            monitor
                .controller
                .poll(&ctx, Some(session), Some(track), true, &mut |_, _, _, _| {});
            output.platform_output.accesskit_update.unwrap()
        };
        let mut click = |monitor: &mut crate::midi_monitor::Monitor, session: &_, label: &str| {
            let tree = frame(monitor, session, vec![]);
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(Action::Click)
                })
                .map(|(id, _)| *id);
            if let Some(target) = target {
                frame(
                    monitor,
                    session,
                    vec![egui::Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target,
                        data: None,
                    })],
                );
            }
            target.is_some()
        };
        assert!(click(&mut monitor, &session, title), "{title}");
        assert_eq!(
            click(&mut monitor, &session, "MIDI Learn"),
            button,
            "{kind}"
        );
        if !button {
            continue;
        }
        // The Synth's card shows the names of Synth.cpp:65-68 at ea4778c2.
        let name = ndms_instruments::parameter_name(kind, index).unwrap_or(parameters[index].id);
        assert!(click(&mut monitor, &session, name), "{kind}");
        for value in [0, 127] {
            let edits = poll(
                &mut monitor.controller,
                &session,
                Some(track),
                &[[0xb0, 31, value]],
                true,
            );
            if value == 127 {
                assert!(
                    matches!(edits[..], [Command::SetDeviceParameter { device: id, index: at, value: 1.0 }]
                        if id == device && at == index),
                    "{kind}: {edits:?}"
                );
            }
        }
        assert!(click(&mut monitor, &session, "MIDI Learn"));
        size(&mut session, 1.0);
        assert!(!click(&mut monitor, &session, "MIDI Learn"), "small {kind}");
    }
}

#[test]
fn midi_card_learn_keeps_a_saved_assignment_when_replacement_needs_a_save() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(&temp.path().join("conflict.nota"), &[], UID);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let mut controller = Controller::default();
    learn(
        &mut controller,
        &session,
        "1 Scale · Transpose",
        [0xb0, 30, 0],
    );
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Changed".into(),
            }],
        )
        .unwrap();
    controller.sync_project(Some(&session));
    controller.arm(Some(LearnOrigin::Local));
    let target = device::Target::for_card(&session, track, device, 2).unwrap();
    controller.learn_target(LearnTarget::Device(target));
    assert!(
        poll(
            &mut controller,
            &session,
            Some(track),
            &[[0xb0, 31, 0]],
            true
        )
        .is_empty()
    );
    assert_eq!(
        controller.learn_error,
        Some("Save the project before replacing a saved mapping.")
    );
    assert!(
        poll(
            &mut controller,
            &session,
            Some(track),
            &[[0xb0, 31, 127]],
            true
        )
        .is_empty()
    );
    assert!(
        matches!(&poll(&mut controller, &session, Some(track), &[[0xb0, 30, 127]], true)[..],
        [Command::SetDeviceParameter {device: id, index: 2, value: 24.0}] if *id == device)
    );
}

#[test]
fn learned_builtin_effects_dispatch_native_ranges_and_report_feedback() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(&temp.path().join("device.nota"), &[0.0], UID);
    let mut controller = Controller::default();
    let choices = device::choices(&session, session.track_id(0).unwrap());
    assert!(
        choices
            .iter()
            .all(|(_, label)| !label.ends_with(" · Phase Mode")
                && !label.ends_with(" · View")
                && !label.ends_with(" · Learn"))
    );

    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 7, 0]);
    controller.preferences.bindings[0].range = super::super::super::mapping::MappingRange {
        min: 0.25,
        max: 0.75,
        invert: true,
    };
    learn(
        &mut controller,
        &session,
        "1 Scale · Transpose",
        [0x90, 64, 100],
    );
    let other = session.track_id(1);
    assert!(poll(&mut controller, &session, other, &[[0xB0, 7, 127]], false).is_empty());
    let commands = poll(
        &mut controller,
        &session,
        other,
        &[[0xB0, 7, 0], [0xB0, 7, 127]],
        true,
    );
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        document(&session)["tracks"][0]["devices"][0]["params"][0],
        -12.0
    );
    assert!(document(&session)["tracks"][1]["volume"].is_null());

    let commands = poll(
        &mut controller,
        &session,
        other,
        &[[0x90, 64, 127], [0x80, 64, 0]],
        true,
    );
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        document(&session)["tracks"][0]["midiEffects"][0]["params"][2],
        24.0
    );
    assert!(poll(&mut controller, &session, other, &[], true).is_empty());
    let reply = &controller.test.as_ref().unwrap().reply;
    assert!(reply.chunks_exact(3).any(|packet| packet == [0xB0, 7, 127]));
    assert!(
        reply
            .chunks_exact(3)
            .any(|packet| packet == [0x90, 64, 127])
    );
}

#[test]
fn learned_device_follows_reorder_and_refuses_a_different_track_or_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(&temp.path().join("reorder.nota"), &[0.0, 3.0], UID);
    let mut controller = Controller::default();
    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 7, 1]);

    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(session.stamp(), &[Command::MoveDevice { device, index: 1 }])
        .unwrap();
    let commands = poll(
        &mut controller,
        &session,
        Some(other),
        &[[0xB0, 7, 127]],
        true,
    );
    session.apply(session.stamp(), &commands).unwrap();
    let devices = &document(&session)["tracks"][0]["devices"];
    assert_eq!(devices[0]["params"][0], 3.0);
    assert_eq!(devices[1]["params"][0], 24.0);

    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device,
                track: other,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
    assert!(
        poll(
            &mut controller,
            &session,
            Some(other),
            &[[0xB0, 7, 0]],
            true
        )
        .is_empty()
    );
    assert!(
        controller.preferences.bindings[0]
            .label(Some(&session))
            .starts_with("Missing target")
    );
    session.undo(session.stamp()).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 4,
                    index: 1,
                },
            ],
        )
        .unwrap();
    assert!(
        poll(
            &mut controller,
            &session,
            Some(track),
            &[[0xB0, 7, 0]],
            true
        )
        .is_empty()
    );

    let mut storage = Storage::default();
    controller.save(&mut storage);
    std::fs::write(
        session.document().root().join("project.json"),
        document(&session).to_string(),
    )
    .unwrap();
    let reopened = reopen(session.document().root());
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    assert!(
        poll(
            &mut loaded,
            &reopened,
            reopened.track_id(0),
            &[[0xB0, 7, 127]],
            true
        )
        .is_empty()
    );
}

#[test]
fn persisted_device_learn_reopens_with_fresh_ids_and_rejects_changed_or_ambiguous_targets() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("stored.nota");
    let session = project(&path, &[0.0, 3.0], UID);
    let mut controller = Controller::default();
    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 33, 1]);
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    let mut same = reopen(&path);
    assert_ne!(session.track_id(0), same.track_id(0));
    loaded.sync_project(Some(&same));
    let commands = poll(&mut loaded, &same, None, &[[0xB0, 33, 0]], true);
    assert_eq!(commands.len(), 1);
    same.apply(same.stamp(), &commands).unwrap();
    assert_eq!(
        document(&same)["tracks"][0]["devices"][0]["params"][0],
        -24.0
    );
    assert_eq!(document(&same)["tracks"][0]["devices"][1]["params"][0], 3.0);

    for changed in [
        project(&path, &[3.0, 0.0], UID),
        project(&path, &[0.0, 0.0], UID),
        project(&path, &[0.0, 3.0], "4131abf7-e86c-4510-9aac-2550f3319142"),
    ] {
        let mut loaded = Controller::load(Some(&storage));
        loaded.test = Some(TestPort::default());
        loaded.sync_project(Some(&changed));
        assert!(poll(&mut loaded, &changed, None, &[[0xB0, 33, 127]], true).is_empty());
    }
}

fn select_parameter(session: &ProjectSession, label: &str) -> Controller {
    use egui::accesskit::{Action, ActionRequest};
    let track = session.track_id(0);
    let mut controller = Controller {
        test: Some(TestPort::default()),
        ..Default::default()
    };
    controller.preferences.source = Some(source());
    controller.sync_project(Some(session));
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |controller: &mut Controller, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controller.mapping_ui(ui, Some(session), track);
                });
            },
        )
    };
    let click = |output: &egui::FullOutput, label: &str| {
        let tree = output.platform_output.accesskit_update.as_ref().unwrap();
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label().or_else(|| node.value()) == Some(label)
                    && node.supports_action(Action::Click)
            })
            .unwrap_or_else(|| panic!("Missing clickable control {label}"))
            .0;
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })
    };

    let output = frame(&mut controller, vec![]);
    let output = frame(&mut controller, vec![click(&output, "Gain")]);
    let output = frame(&mut controller, vec![click(&output, label)]);
    frame(&mut controller, vec![click(&output, "Learn")]);

    controller
}

#[test]
fn midi_learn_picker_arms_a_builtin_effect_through_the_panel() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = project(&temp.path().join("picker.nota"), &[0.0], UID);
    let track = session.track_id(0);
    let mut controller = select_parameter(&session, "1 Scale · Transpose");
    assert!(poll(&mut controller, &session, track, &[[0xB0, 32, 0]], true).is_empty());
    let commands = poll(&mut controller, &session, track, &[[0xB0, 32, 127]], true);
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert_eq!(
        document(&session)["tracks"][0]["midiEffects"][0]["params"][2],
        24.0
    );
}

#[test]
fn discarded_device_reorder_does_not_rebind_to_another_saved_device() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("discard.nota");
    let mut session = project(&path, &[0.0, 3.0], UID);
    let mut controller = Controller::default();
    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 33, 1]);
    let track = session.track_id(0).unwrap();
    let original = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device: original,
                    index: 0,
                    value: 3.0,
                },
                Command::MoveDevice {
                    device: original,
                    index: 1,
                },
            ],
        )
        .unwrap();
    assert!(poll(&mut controller, &session, Some(track), &[], true).is_empty());
    let mut storage = Storage::default();
    controller.save(&mut storage);

    let mut reopened = reopen(&path);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    let commands = poll(&mut loaded, &reopened, None, &[[0xB0, 33, 127]], true);
    assert_eq!(commands.len(), 1);
    reopened.apply(reopened.stamp(), &commands).unwrap();
    assert_eq!(
        document(&reopened)["tracks"][0]["devices"][0]["params"][0],
        24.0
    );
    assert_eq!(
        document(&reopened)["tracks"][0]["devices"][1]["params"][0],
        3.0
    );
}

#[test]
fn dirty_device_learn_is_session_local_until_save_as() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("dirty.nota");
    let mut session = project(&path, &[0.0, 3.0], UID);
    let mut monitor = crate::midi_monitor::Monitor::default();
    let track = session.track_id(0).unwrap();
    let original = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device: original,
                    index: 0,
                    value: 3.0,
                },
                Command::MoveDevice {
                    device: original,
                    index: 1,
                },
            ],
        )
        .unwrap();
    learn(
        &mut monitor.controller,
        &session,
        "2 Utility · Gain",
        [0xB0, 33, 1],
    );
    let mut storage = Storage::default();
    monitor.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    let reopened = reopen(&path);
    loaded.sync_project(Some(&reopened));
    assert!(poll(&mut loaded, &reopened, None, &[[0xB0, 33, 127]], true).is_empty());

    // Separate the two devices again so the saved destination has a unique locator.
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device: original,
                index: 0,
                value: 6.0,
            }],
        )
        .unwrap();
    let destination = temp.path().join("saved.nota");
    let saved_document = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved_document).unwrap();
    monitor.project_saved(&session);
    monitor.save(&mut storage);

    let mut saved = reopen(&destination);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&saved));
    let commands = poll(&mut loaded, &saved, None, &[[0xB0, 33, 127]], true);
    assert_eq!(commands.len(), 1);
    saved.apply(saved.stamp(), &commands).unwrap();
    assert_eq!(
        document(&saved)["tracks"][0]["devices"][0]["params"][0],
        3.0
    );
    assert_eq!(
        document(&saved)["tracks"][0]["devices"][1]["params"][0],
        24.0
    );
}

#[test]
fn saving_an_identical_replacement_invalidates_the_deleted_device_locator() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("replacement.nota");
    let mut session = project(&path, &[0.0], UID);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let working = ndms_history::WorkingCopy::from_saved(session.document()).unwrap();
    let mut monitor = crate::midi_monitor::Monitor::default();
    learn(
        &mut monitor.controller,
        &session,
        "1 Utility · Gain",
        [0xB0, 7, 1],
    );
    let track = session.track_id(0).unwrap();
    let original = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    replace_first_utility(&mut session);
    assert_eq!(document(&session), document(&reopen(&path)));
    assert!(!session.is_dirty());
    assert_ne!(
        session.device_id(track, DeviceKind::Audio, 0),
        Some(original)
    );
    assert!(
        poll(
            &mut monitor.controller,
            &session,
            Some(track),
            &[[0xB0, 7, 127]],
            true
        )
        .is_empty()
    );
    session.undo(session.stamp()).unwrap();
    let commands = poll(
        &mut monitor.controller,
        &session,
        Some(track),
        &[[0xB0, 7, 127]],
        true,
    );
    assert_eq!(
        commands,
        [Command::SetDeviceParameter {
            device: original,
            index: 0,
            value: 24.0
        }]
    );

    session.redo(session.stamp()).unwrap();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let (replacement, previous) = working
            .save_with_recording(session.document(), false)
            .unwrap();
        session
            .mark_saved_after_exchange(replacement, &previous)
            .unwrap();
    }
    #[cfg(target_os = "windows")]
    let path = {
        let destination = temp.path().join("saved-replacement.nota");
        let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
        session.mark_saved_as(saved).unwrap();
        destination
    };
    monitor.project_saved(&session);
    let mut storage = Storage::default();
    monitor.save(&mut storage);

    let reopened = reopen(&path);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    assert!(
        poll(
            &mut loaded,
            &reopened,
            reopened.track_id(0),
            &[[0xB0, 7, 127]],
            true
        )
        .is_empty()
    );
}

#[test]
fn save_as_keeps_deleted_device_cc_reserved_in_the_new_project() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.nota");
    let destination = dir.path().join("saved.nota");
    let mut session = project(&source, &[0.0], UID);
    let mut controller = Controller::default();
    learn(&mut controller, &session, "1 Utility · Gain", [0xb0, 7, 1]);
    replace_first_utility(&mut session);
    session
        .mark_saved_as(ndms_storage::save_as(session.document(), &destination).unwrap())
        .unwrap();
    controller.project_saved(&session);
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    let saved = reopen(&destination);
    loaded.sync_project(Some(&saved));
    let messages = [[0xb0, 7, 127]];
    let edits = poll(&mut loaded, &saved, saved.track_id(0), &messages, true);
    assert!(
        edits.is_empty(),
        "deleted assignment fell through to {edits:?}"
    );
    assert!(
        loaded.preferences.bindings[0]
            .label(Some(&saved))
            .starts_with("Missing")
    );

    // An unrelated project still receives the default mixer mapping.
    let other = project(&dir.path().join("other.nota"), &[0.0], UID);
    loaded.sync_project(Some(&other));
    assert!(matches!(
        &poll(&mut loaded, &other, other.track_id(0), &messages, true)[..],
        [Command::SetVolume { value: 1.5, .. }]
    ));
}

fn replace_first_utility(session: &mut ProjectSession) {
    let track = session.track_id(0).unwrap();
    let other = session.track_id(1).unwrap();
    let original = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::MoveDeviceToTrack {
                device: original,
                track: other,
                index: 0,
                copy: true,
            }],
        )
        .unwrap();
    let copy = session.device_id(other, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device: original },
                Command::MoveDeviceToTrack {
                    device: copy,
                    track,
                    index: 0,
                    copy: false,
                },
            ],
        )
        .unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn desktop_no_content_save_commits_midi_identity_without_writing_a_backup() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("plain-save.nota");
    let project = project(&path, &[0.0], UID);
    let mut app = crate::Desktop::empty(None, vec![]);
    let ctx = Context::default();
    app.replace(project.document().clone(), &ctx);
    app.update_save_location(false);
    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    learn(
        &mut app.midi_monitor.controller,
        &workspace.session,
        "1 Utility · Gain",
        [0xB0, 33, 1],
    );
    // Undo restores the known saved identity even though the revision counter advances.
    replace_first_utility(&mut workspace.session);
    workspace.session.undo(workspace.session.stamp()).unwrap();
    workspace.session.undo(workspace.session.stamp()).unwrap();
    learn(
        &mut app.midi_monitor.controller,
        &workspace.session,
        "1 Utility · Gain",
        [0xB0, 34, 1],
    );

    let before = std::fs::read_dir(temp.path()).unwrap().count();
    assert!(app.save_working_copy(&ctx));
    let mut storage = Storage::default();
    app.midi_monitor.save(&mut storage);
    let reopened = reopen(&path);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    assert_eq!(
        poll(&mut loaded, &reopened, None, &[[0xB0, 34, 127]], true).len(),
        1
    );

    let session = &mut app.workspace.as_mut().unwrap().session;
    replace_first_utility(session);
    assert!(!session.is_dirty());
    assert_eq!(document(session), document(&reopened));
    assert!(
        poll(
            &mut app.midi_monitor.controller,
            session,
            Some(track),
            &[],
            true
        )
        .is_empty()
    );
    assert!(app.save_working_copy(&ctx));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), before);
    app.midi_monitor.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    assert!(poll(&mut loaded, &reopened, None, &[[0xB0, 34, 127]], true).is_empty());
}

#[test]
fn dirty_learning_cannot_displace_saved_device_or_global_mixer_binding() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("learn-replacement.nota");
    let mut session = project(&path, &[0.0, 3.0], UID);
    let mut controller = Controller::default();
    let track = session.track_id(0).unwrap();
    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 33, 1]);
    controller.learn_target(LearnTarget::Selected(Parameter::Pan));
    assert!(
        poll(
            &mut controller,
            &session,
            Some(track),
            &[[0xB0, 35, 1]],
            true
        )
        .is_empty()
    );

    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 130.0 }])
        .unwrap();
    learn(&mut controller, &session, "1 Utility · Gain", [0xB0, 34, 1]);
    assert!(controller.learn_error.unwrap().contains("saved mapping"));
    for number in [33, 35] {
        learn(
            &mut controller,
            &session,
            "2 Utility · Gain",
            [0xB0, number, 1],
        );
        assert!(controller.learn_error.is_none());
        let commands = poll(
            &mut controller,
            &session,
            Some(track),
            &[[0xB0, number, 127]],
            true,
        );
        assert_eq!(commands.len(), 2);
        assert!(commands.contains(&Command::SetDeviceParameter {
            device: session.device_id(track, DeviceKind::Audio, 1).unwrap(),
            index: 0,
            value: 24.0,
        }));
    }

    let reopened = reopen(&path);
    let track = reopened.track_id(0).unwrap();
    controller.sync_project(Some(&reopened));
    let commands = poll(
        &mut controller,
        &reopened,
        Some(track),
        &[[0xB0, 33, 127], [0xB0, 35, 127]],
        true,
    );
    assert!(commands.contains(&Command::SetPan { track, value: 1.0 }));
    assert!(commands.contains(&Command::SetDeviceParameter {
        device: reopened.device_id(track, DeviceKind::Audio, 0).unwrap(),
        index: 0,
        value: 24.0,
    }));
    assert_eq!(commands.len(), 2);
    learn(
        &mut controller,
        &reopened,
        "2 Utility · Gain",
        [0xB0, 33, 1],
    );
    assert!(controller.learn_error.is_none());
    assert_eq!(
        poll(
            &mut controller,
            &reopened,
            Some(track),
            &[[0xB0, 33, 127]],
            true
        ),
        [
            Command::SetDeviceParameter {
                device: reopened.device_id(track, DeviceKind::Audio, 0).unwrap(),
                index: 0,
                value: 24.0,
            },
            Command::SetDeviceParameter {
                device: reopened.device_id(track, DeviceKind::Audio, 1).unwrap(),
                index: 0,
                value: 24.0,
            }
        ],
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn desktop_history_switch_cannot_rebind_to_an_older_device_with_the_same_values() {
    let temp = tempfile::tempdir().unwrap();
    let seed = project(&temp.path().join("seed.nota"), &[0.0], UID);
    let path = temp.path().join("history.nota");
    let project = ndms_history::save_version(seed.document(), &path, None).unwrap();
    let initial = ndms_history::read_history(&path).unwrap().head.unwrap();
    let mut app = crate::Desktop::empty(None, vec![]);
    let ctx = Context::default();
    app.settings.current.record_version_history = true;
    app.replace(project, &ctx);
    app.update_save_location(false);
    let session = &mut app.workspace.as_mut().unwrap().session;
    replace_first_utility(session);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 130.0 }])
        .unwrap();
    assert!(app.save_working_copy(&ctx));
    let workspace = app.workspace.as_ref().unwrap();
    learn(
        &mut app.midi_monitor.controller,
        &workspace.session,
        "1 Utility · Gain",
        [0xB0, 33, 1],
    );
    assert_eq!(
        poll(
            &mut app.midi_monitor.controller,
            &workspace.session,
            None,
            &[[0xB0, 33, 127]],
            true
        )
        .len(),
        1,
    );
    let index = ndms_history::read_history(&path).unwrap();
    let (older, backup) = workspace
        .working_copy
        .as_ref()
        .unwrap()
        .switch_version(&index, &initial)
        .unwrap();
    app.adopt_switched_version(older, &backup, &ctx);
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(document(&workspace.session)["transport"]["bpm"], 120.0);
    assert!(
        poll(
            &mut app.midi_monitor.controller,
            &workspace.session,
            None,
            &[[0xB0, 33, 127]],
            true
        )
        .is_empty()
    );
    let mut storage = Storage::default();
    app.midi_monitor.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    let reopened = reopen(&path);
    loaded.sync_project(Some(&reopened));
    assert!(poll(&mut loaded, &reopened, None, &[[0xB0, 33, 127]], true).is_empty());
}

#[test]
fn f1037_nested_pad_gain_learns_in_panel_reports_feedback_and_tracks_history() {
    use ndms_session::{RackEdit, TrackKind};
    let mut project = ProjectSession::new(ndms_project::ProjectDocument::new());
    project
        .apply_manual(
            project.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    let track = project.track_id(0).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Instrument,
                builtin_kind: 3,
                index: 0,
            }],
        )
        .unwrap();
    let rack = project.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let drum = |edit| Command::EditNestedDrumRack {
        rack,
        outer_chain: 0,
        edit,
    };
    let effect = RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind: 4,
    };
    project
        .apply_manual(
            project.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: None,
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainInstrument {
                        chain: 0,
                        instrument_kind: 4,
                    },
                },
                drum(RackEdit::AddChain {
                    instrument_kind: None,
                }),
                drum(RackEdit::SetChainTrigger { chain: 0, note: 36 }),
                drum(effect),
            ],
        )
        .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("kit.nota");
    ndms_storage::save_as(project.document(), &path).unwrap();
    let mut project = reopen(&path);
    let track = project.track_id(0);
    let mut controller = select_parameter(&project, "1 Rack · Chain 1 · Pad 36 · 1 Utility · Gain");
    assert!(poll(&mut controller, &project, track, &[[0xb1, 70, 0]], true).is_empty());
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&project));
    let gain = |session: &ProjectSession| {
        let id = session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let state = session.rack_state(id).unwrap();
        state.chains[0].instrument.payload.rack().unwrap().chains[0].effects[0]
            .params
            .first()
            .copied()
            .unwrap_or(0.)
    };
    let changes = poll(
        &mut loaded,
        &project,
        track,
        &[[0xb1, 70, 65], [0xb1, 70, 127]],
        true,
    );
    assert!(
        matches!(
            changes.as_slice(),
            [Command::EditNestedDrumRack {
                outer_chain: 0,
                edit: RackEdit::SetDeviceParameter {
                    chain: 0,
                    slot: 0,
                    index: 0,
                    ..
                },
                ..
            }]
        ),
        "{changes:?}"
    );
    project.apply_manual(project.stamp(), &changes).unwrap();
    assert_eq!(gain(&project), 24.);
    assert!(poll(&mut loaded, &project, track, &[], true).is_empty());
    assert!(
        loaded
            .test
            .as_ref()
            .unwrap()
            .reply
            .chunks_exact(3)
            .any(|msg| msg == [0xb1, 70, 127])
    );
    project.undo(project.stamp()).unwrap();
    assert_eq!(gain(&project), 0.);
    assert!(poll(&mut loaded, &project, track, &[], true).is_empty());
    assert!(
        loaded
            .test
            .as_ref()
            .unwrap()
            .reply
            .chunks_exact(3)
            .any(|msg| msg == [0xb1, 70, 64])
    );
    project.redo(project.stamp()).unwrap();
    assert_eq!(gain(&project), 24.);
    let rack = project
        .device_id(track.unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::EditNestedDrumRack {
                rack,
                outer_chain: 0,
                edit: RackEdit::SetChainTrigger { chain: 0, note: 37 },
            }],
        )
        .unwrap();
    assert!(poll(&mut loaded, &project, track, &[[0xb1, 70, 0]], true).is_empty());
    project.undo(project.stamp()).unwrap();
    assert_eq!(
        poll(&mut loaded, &project, track, &[[0xb1, 70, 0]], true).len(),
        1
    );
}

#[test]
fn f1037_rack_levels_and_rhythm_voice_effects_restore_separate_undoable_bindings() {
    use ndms_session::{RackEdit, RhythmEdit};
    let mut project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "uid": UID,
                "tracks":[{"type":1,"name":"Synthetic","instrument":{"kind":12}}]
            }))
            .unwrap(),
    );
    let track = project.track_id(0).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[
                Command::EditRhythm {
                    track,
                    edit: RhythmEdit::AddVoiceFx { voice: 1, kind: 4 },
                },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 5,
                    index: 0,
                },
            ],
        )
        .unwrap();
    let rack = project.device_id(track, DeviceKind::Audio, 0).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: None,
                },
            }],
        )
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("voice.nota");
    ndms_storage::save_as(project.document(), &path).unwrap();
    let mut project = reopen(&path);
    let track = project.track_id(0).unwrap();
    let rack = project.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut controller = Controller::default();
    for (label, cc) in [
        ("1 Rack · Gain", 75),
        ("1 Rack · Chain 1 · Gain", 76),
        ("Rhythm · Voice 2 · 1 Utility · Gain", 77),
    ] {
        learn(&mut controller, &project, label, [0xB2, cc, 0]);
    }
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&project));
    let readback = |session: &ProjectSession| {
        let state = session.rack_state(rack).unwrap();
        (
            state.volume,
            state.chains[0].gain,
            session.rhythm_voice_fx(track, 1).unwrap()[0].parameters[0],
        )
    };
    let before = readback(&project);
    let changes = poll(
        &mut loaded,
        &project,
        Some(track),
        &[[0xB2, 75, 127], [0xB2, 76, 0], [0xB2, 77, 127]],
        true,
    );
    assert_eq!(changes.len(), 3, "{changes:?}");
    project.apply_manual(project.stamp(), &changes).unwrap();
    assert_eq!(readback(&project), (2.0, 0.0, 24.0));
    poll(&mut loaded, &project, Some(track), &[], true);
    let reply = &loaded.test.as_ref().unwrap().reply;
    assert!(
        reply.ends_with(&[0xB2, 75, 127, 0xB2, 76, 0, 0xB2, 77, 127]),
        "{reply:?}"
    );
    project.undo(project.stamp()).unwrap();
    assert_eq!(readback(&project), before);
    project.redo(project.stamp()).unwrap();
    assert_eq!(readback(&project), (2.0, 0.0, 24.0));
    project
        .apply_manual(
            project.stamp(),
            &[Command::EditRhythm {
                track,
                edit: RhythmEdit::RemoveVoiceFx { voice: 1, index: 0 },
            }],
        )
        .unwrap();
    assert!(poll(&mut loaded, &project, Some(track), &[[0xB2, 77, 0]], true).is_empty());
}

#[test]
fn f1037_rack_macros_learn_on_every_rack_and_reopen_except_on_master() {
    use ndms_session::RackEdit;
    let mut project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "uid": UID,
                "tracks": [
                    {"type": 1, "name": "Keys"},
                    {"type": 1, "name": "Notes"},
                    {"type": 0, "name": "Audio"},
                ],
            }))
            .unwrap(),
    );
    let places = |session: &ProjectSession| {
        let track = |index| session.track_id(index).unwrap();
        [
            (track(0), DeviceKind::Instrument, 3, "1 Rack · Macro 3"),
            (track(1), DeviceKind::Midi, 6, "1 Rack · Macro 3"),
            (track(2), DeviceKind::Audio, 5, "1 Rack · Macro 3"),
            (
                TrackId::MASTER,
                DeviceKind::Audio,
                5,
                "Master · 1 Rack · Macro 3",
            ),
        ]
    };
    let inserts = places(&project).map(|(track, kind, builtin_kind, _)| {
        if track == TrackId::MASTER {
            Command::AppendMasterBuiltinEffect {
                kind: builtin_kind,
                preset: None,
            }
        } else {
            Command::InsertDevice {
                track,
                kind,
                builtin_kind,
                index: 0,
            }
        }
    });
    project.apply(project.stamp(), &inserts).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("racks.nota");
    ndms_storage::save_as(project.document(), &path).unwrap();
    let mut project = reopen(&path);

    let mut controller = select_parameter(&project, "Master · 1 Rack · Macro 3");
    assert!(poll(&mut controller, &project, None, &[[0xB2, 78, 0]], true).is_empty());
    let targets = places(&project);
    for (cc, (track, _, _, label)) in (75..).zip(&targets[..3]) {
        let (target, _) = device::choices(&project, *track)
            .into_iter()
            .find(|(_, choice)| choice == label)
            .unwrap();
        controller.learn_target(LearnTarget::Device(target));
        assert!(poll(&mut controller, &project, None, &[[0xB2, cc, 0]], true).is_empty());
    }
    assert_eq!(controller.preferences.bindings.len(), 4);
    let mut storage = Storage::default();
    controller.save(&mut storage);

    let racks = targets.map(|(track, kind, ..)| project.device_id(track, kind, 0).unwrap());
    let readback = |session: &ProjectSession| {
        racks.map(|rack| session.rack_state(rack).unwrap().macro_values[2])
    };
    let moves = [
        [0xB2, 75, 127],
        [0xB2, 76, 64],
        [0xB2, 77, 32],
        [0xB2, 78, 96],
    ];
    let moved = moves.map(|[_, _, value]| f32::from(value) / 127.0);
    let commands = poll(&mut controller, &project, None, &moves, true);
    assert!(
        commands.iter().all(|command| matches!(
            command,
            Command::EditRack {
                edit: RackEdit::SetMacro {
                    index: 2,
                    name: None,
                    ..
                },
                ..
            }
        )),
        "{commands:?}"
    );
    project.apply_manual(project.stamp(), &commands).unwrap();
    assert_eq!(readback(&project), moved);
    poll(&mut controller, &project, None, &[], true);
    let reply = &controller.test.as_ref().unwrap().reply;
    for packet in moves {
        assert!(reply.chunks_exact(3).any(|sent| sent == packet));
    }
    project.undo(project.stamp()).unwrap();
    assert_eq!(readback(&project), [0.0; 4]);
    project.redo(project.stamp()).unwrap();
    assert_eq!(readback(&project), moved);

    let reopened = reopen(&path);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened));
    let commands = poll(&mut loaded, &reopened, None, &moves, true);
    let restored =
        places(&reopened).map(|(track, kind, ..)| reopened.device_id(track, kind, 0).unwrap());
    let reached: Vec<_> = commands
        .iter()
        .map(|command| match command {
            Command::EditRack { rack, .. } => *rack,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(reached, restored[..3]);
}

#[test]
fn f2356_f2392_custom_learn_reopens_only_for_the_same_program_and_never_approves_it() {
    use crate::custom_devices::{Action as CustomAction, Device, Review};
    use crate::{Action, Desktop};
    use ndms_project::ProjectDocument;

    fn device(app: &Desktop, stage: DeviceKind) -> Device {
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        Device {
            track,
            stage,
            id: session.device_id(track, stage, 0).unwrap(),
        }
    }
    fn grant(app: &mut Desktop, stage: DeviceKind, ctx: &Context) {
        let session = &app.workspace.as_ref().unwrap().session;
        let review = Review::read(session, device(app, stage)).unwrap();
        app.apply_custom_device_action(
            CustomAction::Approve {
                stamp: session.stamp(),
                review,
            },
            ctx,
        )
        .unwrap();
    }
    fn send(app: &mut Desktop, ctx: &Context, packets: &[[u8; 3]]) {
        let session = &app.workspace.as_ref().unwrap().session;
        let commands = poll(
            &mut app.midi_monitor.controller,
            session,
            session.track_id(0),
            packets,
            true,
        );
        app.dispatch(Action::ControllerCommands(commands), ctx);
    }
    fn level(app: &Desktop) -> f32 {
        let session = &app.workspace.as_ref().unwrap().session;
        let plan = app.playback.hosted_plan(session).unwrap();
        let mut renderer = plan
            .prepare_custom_offline(session.document(), 48_000)
            .unwrap();
        let mut out = [[0.0; 2]; 64];
        renderer
            .process_with_cue(&mut out, &mut [[0.0; 2]; 64])
            .unwrap();
        out[63][0]
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Custom.nota");
    let ctx = Context::default();
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"uid":UID,"tracks":[{"type":1,"name":"Fixture","volume":1.0,"pan":0.0,
        "midiClips":[{"startBeat":0.0,"lengthBeats":1.0,"notes":[{"pitch":60,"start":0.0,"length":0.5,"velocity":1.0}]}]}]
    })).unwrap();
    let mut author = ProjectSession::new(doc);
    let track = author.track_id(0).unwrap();
    let effect = "export default device({params:{gain:number(0.5,0,1)},process(l,r){return [l*gain,r*gain];}});";
    let instrument = "export default device({kind:'instrument',params:{level:number(0.25,0,1)},voice:{process(){return [level,level];}}});";
    let insert = |kind, source: &str| Command::InsertCustomDevice {
        track: Some(track),
        kind,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    author
        .apply(
            author.stamp(),
            &[
                insert(DeviceKind::Instrument, instrument),
                insert(DeviceKind::Audio, effect),
            ],
        )
        .unwrap();
    crate::files::save_copy(author.document(), &path, false).unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let mut controller = select_parameter(session, "1 Custom Audio Effect · gain");
    assert!(poll(&mut controller, session, None, &[[0xB1, 33, 0]], true).is_empty());
    learn(
        &mut controller,
        session,
        "1 Custom Instrument · level",
        [0xB2, 33, 0],
    );
    let mut storage = Storage::default();
    controller.save(&mut storage);
    app.midi_monitor.controller = controller;
    let before = session.stamp();
    send(&mut app, &ctx, &[[0xB1, 33, 127], [0xB2, 33, 127]]);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    assert_eq!(level(&app), 0.0);
    grant(&mut app, DeviceKind::Instrument, &ctx);
    grant(&mut app, DeviceKind::Audio, &ctx);
    let start = level(&app);
    assert!(start > 0.0);
    send(&mut app, &ctx, &[[0xB3, 33, 127]]);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    send(&mut app, &ctx, &[[0xB1, 33, 127]]);
    assert!((level(&app) - start * 2.0).abs() < 1e-5);
    send(&mut app, &ctx, &[[0xB2, 33, 127]]);
    assert!((level(&app) - start * 8.0).abs() < 1e-5);
    app.dispatch(Action::Undo, &ctx);
    assert!((level(&app) - start * 2.0).abs() < 1e-5);
    app.dispatch(Action::Redo, &ctx);
    assert!((level(&app) - start * 8.0).abs() < 1e-5);
    let stage = DeviceKind::Audio;
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.apply_custom_device_action(
        CustomAction::Revoke {
            stamp,
            device: device(&app, stage).into(),
        },
        &ctx,
    )
    .unwrap();
    send(&mut app, &ctx, &[[0xB1, 33, 0]]);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);

    let mut reopened = Desktop::empty(None, vec![]);
    reopened.replace(ProjectDocument::open(&path).unwrap(), &ctx);
    let mut loaded = Controller::load(Some(&storage));
    loaded.test = Some(TestPort::default());
    loaded.sync_project(Some(&reopened.workspace.as_ref().unwrap().session));
    reopened.midi_monitor.controller = loaded;
    let before = reopened.workspace.as_ref().unwrap().session.stamp();
    send(&mut reopened, &ctx, &[[0xB1, 33, 127]]);
    assert_eq!(reopened.workspace.as_ref().unwrap().session.stamp(), before);
    grant(&mut reopened, DeviceKind::Instrument, &ctx);
    grant(&mut reopened, stage, &ctx);
    send(&mut reopened, &ctx, &[[0xB1, 33, 127]]);
    assert!((level(&reopened) - start * 2.0).abs() < 1e-5);
    let id = device(&reopened, stage).id;
    reopened.dispatch(
        Action::Commands(vec![Command::SetCustomDeviceSource {
            device: id,
            source: effect.replace("[l*gain,r*gain]", "[r*gain,l*gain]"),
        }]),
        &ctx,
    );
    grant(&mut reopened, stage, &ctx);
    let stamp = reopened.workspace.as_ref().unwrap().session.stamp();
    send(&mut reopened, &ctx, &[[0xB1, 33, 0]]);
    // Nota CustomDeviceBody.cs:46 binds MIDI Learn to the parameter slot, so an approved
    // script edit keeps the learned CC driving slot 0.
    assert_ne!(reopened.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!((level(&reopened) - 0.0).abs() < 1e-5);
    let stamp = reopened.workspace.as_ref().unwrap().session.stamp();
    reopened
        .midi_monitor
        .controller
        .preferences
        .bindings
        .clear();
    send(&mut reopened, &ctx, &[[0xB2, 33, 0]]);
    assert_eq!(reopened.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f2356_unapproved_custom_mapping_does_not_swallow_a_builtin_cc_on_another_channel() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut project = project(&dir.path().join("Controls.nota"), &[0.0], UID);
    let track = project.track_id(0).unwrap();
    project.apply(project.stamp(), &[Command::InsertCustomDevice {
        track:Some(track),kind:DeviceKind::Audio,index:1,
        source:"export default device({params:{mix:number(0.5,0,1)},process(l,r){return [l*mix,r*mix];}});".into(),
        samples:vec![],
    }]).unwrap();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.replace(project.document().clone(), &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let controller = &mut app.midi_monitor.controller;
    learn(controller, session, "1 Utility · Gain", [0xB0, 33, 0]);
    learn(
        controller,
        session,
        "2 Custom Audio Effect · mix",
        [0xB1, 33, 0],
    );
    let state = document(session)["tracks"][0]["devices"][1]["state"].clone();
    let commands = poll(
        controller,
        session,
        session.track_id(0),
        &[[0xB0, 33, 0], [0xB1, 33, 127]],
        true,
    );
    assert_eq!(commands.len(), 2);
    app.dispatch(crate::Action::ControllerCommands(commands), &ctx);
    let devices = &document(&app.workspace.as_ref().unwrap().session)["tracks"][0]["devices"];
    assert_eq!(devices[0]["params"][0], -24.0);
    assert_eq!(devices[1]["state"], state);
}

#[test]
fn one_cc_drives_two_devices_after_restart_and_rebinding_moves_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fanout.nota");
    let original = project(&path, &[0.0, 3.0], UID);
    let mut c = Controller::default();
    learn(&mut c, &original, "1 Utility · Gain", [0xb0, 7, 0]);
    c.preferences.bindings[0].range.invert = true;
    learn(&mut c, &original, "2 Utility · Gain", [0xb0, 7, 0]);
    let mut store = Storage::default();
    c.save(&mut store);
    let mut c = Controller::load(Some(&store));
    let mut session = reopen(&path);
    c.sync_project(Some(&session));
    c.test = Some(TestPort::default());
    let track = session.track_id(0).unwrap();
    let first = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let second = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let commands = poll(
        &mut c,
        &session,
        Some(track),
        &[[0xb0, 7, 50], [0xb0, 7, 127]],
        true,
    );
    let a = Command::SetDeviceParameter {
        device: first,
        index: 0,
        value: -24.0,
    };
    let b = Command::SetDeviceParameter {
        device: second,
        index: 0,
        value: 24.0,
    };
    assert_eq!(commands, [a.clone(), b.clone()]);
    session.apply_manual(session.stamp(), &commands).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        document(&session)["tracks"][0]["devices"][0]["params"][0],
        0.0
    );
    assert_eq!(
        document(&session)["tracks"][0]["devices"][1]["params"][0],
        3.0
    );
    session.redo(session.stamp()).unwrap();
    assert!(poll(&mut c, &session, Some(track), &[], true).is_empty());
    assert_eq!(c.test.as_ref().unwrap().reply, [0xb0, 7, 127, 0xb0, 10, 64]);
    session.undo(session.stamp()).unwrap();
    learn(&mut c, &session, "2 Utility · Gain", [0xb0, 9, 0]);
    assert_eq!(
        poll(&mut c, &session, Some(track), &[[0xb0, 7, 127]], true),
        [a]
    );
    assert_eq!(
        poll(&mut c, &session, Some(track), &[[0xb0, 9, 127]], true),
        [b]
    );
}

#[test]
fn f1037_a_learned_rack_macro_records_into_its_lane() {
    use crate::{Action, Desktop, Workspace};
    use ndms_racks::{RackKind, RackState};

    for on_master in [false, true] {
        let rack = RackState::empty(RackKind::Audio).encode().unwrap();
        let (blank, state) = ndms_project::ProjectDocument::new()
            .with_plugin_state(&rack)
            .unwrap();
        let rack = json!([{"builtinKind": 5, "params": [], "state": state}]);
        let (on_track, on_bus) = if on_master {
            (json!([]), rack)
        } else {
            (rack, json!([]))
        };
        let song = blank
            .with_manifest(json!({
                "formatVersion": 39, "uid": UID, "transport": {"bpm": 120},
                "tracks": [{"type": 0, "name": "Audio", "devices": on_track}],
                "master": {"devices": on_bus},
            }))
            .unwrap();
        let ctx = Context::default();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(song, &ctx, false));
        app.show_welcome = false;
        let session = &app.workspace.as_ref().unwrap().session;
        let place = if on_master {
            TrackId::MASTER
        } else {
            session.track_id(0).unwrap()
        };
        let (target, _) = device::choices(session, place)
            .into_iter()
            .find(|(_, label)| label.ends_with("1 Rack · Macro 3"))
            .unwrap();
        let controller = &mut app.midi_monitor.controller;
        controller.test = Some(TestPort::default());
        controller.preferences.source = Some(source());
        controller.preferences.auto_mixer = true;
        controller.sync_project(Some(session));
        controller.learn_target(LearnTarget::Device(target));
        assert!(poll(controller, session, None, &[[0xB2, 77, 0]], true).is_empty());
        assert!(controller.pending.is_none());

        app.dispatch(Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        app.poll_midi_controller(&ctx);
        let port = app.midi_monitor.controller.test.as_mut().unwrap();
        port.queued.push_back([0xB2, 77, 127]);
        let _ = ctx.run(Default::default(), |ctx| {
            app.finish_frame_input(ctx, false);
            assert!(app.parameter_recording_pending());
            app.dispatch(Action::Stop, ctx);
        });

        // IRackAccess.cs:142 names the lane. RackCard.Macros.cs:87 writes it.
        let owner = |app: &Desktop| {
            let manifest = document(&app.workspace.as_ref().unwrap().session);
            if on_master {
                manifest["master"].clone()
            } else {
                manifest["tracks"][0].clone()
            }
        };
        let recorded = owner(&app);
        let lane = &recorded["automation"][0];
        assert_eq!(
            [
                &lane["target"],
                &lane["deviceIndex"],
                &lane["pluginParamId"]
            ],
            [&json!(3), &json!(0), &json!("macro3")],
            "{recorded}"
        );
        let points = lane["points"].as_array().unwrap();
        assert!(
            points.contains(&json!({"beat": 2.0, "value": 1.0})),
            "{lane}"
        );
        app.dispatch(Action::Undo, &ctx);
        let undone = owner(&app);
        assert!(
            undone["automation"].as_array().is_none_or(Vec::is_empty),
            "{undone}"
        );
        assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    }
}
