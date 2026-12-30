// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;

use eframe::egui::{
    CentralPanel, Context, Event, RawInput,
    accesskit::{Action, ActionData, ActionRequest, NodeId, TreeUpdate},
};
use ndms_plugins::ParameterTiming;
#[cfg(target_os = "macos")]
use ndms_session::Command;
use ndms_session::{DeviceKind, ProjectSession};

use super::super::APPROVED;
#[cfg(target_os = "macos")]
use super::super::{ActiveEditor, Card, HostEvent, Phase, PluginInspector, Target};
use super::*;

fn action(tree: &TreeUpdate, label: &str, action: Action, data: Option<ActionData>) -> Event {
    let target = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label().or(node.value()) == Some(label) && node.supports_action(action)
        })
        .map(|(id, _)| *id)
        .unwrap_or_else(|| panic!("No {action:?} action for {label}"));
    event(target, action, data)
}

fn event(target: NodeId, action: Action, data: Option<ActionData>) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data,
    })
}

#[cfg(target_os = "macos")]
fn visible(tree: &TreeUpdate, text: &str) -> bool {
    tree.nodes
        .iter()
        .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
}

#[test]
#[cfg(target_os = "macos")]
fn hosted_card_pages_and_filters_the_same_editor_with_its_window_closed() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut session = ProjectSession::new(crate::project_template::new());
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id: APPROVED,
            }],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let (_, node) = session.hosted_device(track, device, APPROVED).unwrap();
    let card = Card {
        id: device,
        stage: DeviceKind::Audio,
        slot: 0,
        value: node,
    };
    let (request, commands) = mpsc::sync_channel(1);
    let (events, receiver) = mpsc::sync_channel(16);
    let mut inspector = PluginInspector::default();
    let mut width = 275.0;
    let draw = |inspector: &mut PluginInspector, width, events| {
        inspector.poll(&ctx, Some(&session));
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    inspector.show(ui, &session, track, card, None, &mut vec![])
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };

    let compact = draw(&mut inspector, width, vec![]);
    assert!(visible(&compact, "Unknown vendor · AU"));
    assert!(visible(&compact, "Open editor"));
    let full = draw(
        &mut inspector,
        width,
        vec![action(&compact, "Full card", Action::Click, None)],
    );
    assert!(visible(&full, "Load plug-in parameters"));
    assert!(inspector.pending_open.is_none());
    assert!(inspector.take_approval().is_none());

    inspector.editor = Some(ActiveEditor {
        target: Target::from_card(&session, track, card, APPROVED, None).unwrap(),
        request,
        events: receiver,
        phase: Phase::Opening,
        preparation: None,
        capture: None,
        snapshot: None,
        mcp: None,
        parameters: ParameterCard::default(),
        claims: Vec::new(),
        claim_version: 0,
        keys: Vec::new(),
        follow: Default::default(),
    });
    events
        .send(HostEvent::Info {
            info: PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    instrument: false,
                    id: APPROVED,
                    name: "Fixture".into(),
                    vendor: Some("Test vendor".into()),
                    category: None,
                    version: 1,
                },
                sample_rate: 48_000.0,
                latency_frames: 96,
                parameter_timing: ParameterTiming::BlockStart,
                supports_offline_info: false,
                instrument: false,
                parameters: (0..13)
                    .map(|id| ParameterInfo {
                        id,
                        name: if id == 12 {
                            "Shape match".into()
                        } else {
                            format!("Band {id}")
                        },
                        min: 0.0,
                        max: 1.0,
                        default: 0.5,
                    })
                    .collect(),
            },
            parameter_only: true,
        })
        .unwrap();
    let first = draw(&mut inspector, width, vec![]);
    assert!(visible(&first, "Test vendor · AU"));
    assert!(visible(&first, "13 parameters · 2.0 ms latency"));
    assert!(visible(&first, "1/3"));
    assert!(visible(&first, "Band 5"));
    assert!(!visible(&first, "Band 6"));
    assert!(
        matches!(commands.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [0, 1, 2, 3, 4, 5])
    );
    let second = draw(
        &mut inspector,
        width,
        vec![action(&first, "Next page", Action::Click, None)],
    );
    assert!(visible(&second, "2/3"));
    assert!(visible(&second, "Band 6"));
    assert!(
        matches!(commands.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [6, 7, 8, 9, 10, 11])
    );

    width = 500.0;
    let resized = draw(&mut inspector, width, vec![]);
    assert!(visible(&resized, "2/2"));
    assert!(visible(&resized, "Shape match"));
    assert!(matches!(commands.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [12]));
    let search = resized
        .nodes
        .iter()
        .find(|(_, node)| node.role() == egui::accesskit::Role::TextInput)
        .unwrap()
        .0;
    let filtered = draw(
        &mut inspector,
        width,
        vec![
            event(search, Action::Focus, None),
            Event::Text("bAnD 3 ".into()),
        ],
    );
    assert!(visible(&filtered, "1/13 parameters"));
    assert!(visible(&filtered, "1/1"));
    assert!(visible(&filtered, "Band 3"));
    assert!(!visible(&filtered, "Shape match"));
    assert!(matches!(commands.try_recv(), Ok(HostCommand::ReadParameters(ids)) if ids == [3]));

    events
        .send(HostEvent::Parameters(vec![(
            3,
            Some(ParameterReading {
                value: 0.25,
                text: Some("Quiet preset".into()),
            }),
        )]))
        .unwrap();
    let value = draw(&mut inspector, width, vec![]);
    assert!(visible(&value, "Quiet preset"));
    let edit = action(
        &value,
        "Band 3",
        Action::SetValue,
        Some(ActionData::NumericValue(0.75)),
    );
    let _ = commands.try_recv();
    draw(&mut inspector, width, vec![edit]);
    assert!(matches!(
        commands.try_recv(),
        Ok(HostCommand::SetMidiParameters(values)) if values == BTreeMap::from([(3, 0.75)])
    ));
    let focus = inspector.focus.take().unwrap();
    assert_eq!(focus.stamp, session.stamp());
    assert_eq!(focus.track, track);
    assert_eq!(focus.device, device);
    assert_eq!(focus.plugin, APPROVED);
    assert_eq!(focus.parameter, 3);
    assert_eq!(focus.name, "Band 3");
    assert_eq!(focus.normalized, 0.75);
    events
        .send(HostEvent::Parameters(vec![(
            3,
            Some(ParameterReading {
                value: 0.75,
                text: Some("Loud preset".into()),
            }),
        )]))
        .unwrap();
    let changed = draw(&mut inspector, width, vec![]);
    assert!(visible(&changed, "Loud preset"));
    assert!(!visible(&changed, "Quiet preset"));
    assert!(visible(&changed, "Open editor"));
    assert!(!visible(&changed, "Close editor"));
    let knob = changed
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some("Reset Band 3 to default"))
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap();
    let pos = egui::pos2(
        ((knob.x0 + knob.x1) * 0.5) as f32,
        ((knob.y0 + knob.y1) * 0.5) as f32,
    );
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    let _ = commands.try_recv();
    draw(
        &mut inspector,
        width,
        vec![Event::PointerMoved(pos), button(true), button(false)],
    );
    assert!(
        commands
            .try_iter()
            .all(|command| matches!(command, HostCommand::ReadParameters(_)))
    );
    draw(&mut inspector, width, vec![button(true), button(false)]);
    assert!(matches!(
        commands.try_recv(),
        Ok(HostCommand::SetMidiParameters(values)) if values == BTreeMap::from([(3, 0.5)])
    ));
    events
        .send(HostEvent::Parameters(vec![(
            3,
            Some(ParameterReading {
                value: 0.5,
                text: Some("Default preset".into()),
            }),
        )]))
        .unwrap();
    let reset = draw(&mut inspector, width, vec![]);
    assert!(visible(&reset, "Default preset"));

    events.send(HostEvent::Window { open: true }).unwrap();
    let open = draw(&mut inspector, width, vec![]);
    assert!(visible(&open, "Close editor"));
    assert!(visible(&open, "Default preset"));
    let _ = commands.try_recv();
    if cfg!(any(target_os = "macos", windows)) {
        let editor = inspector.editor.as_ref().unwrap();
        let consent = editor.parameters.picture_consent.clone();
        let request = editor.request.clone();
        let picture = "Save a card picture on close";
        let preference = || consent.load(std::sync::atomic::Ordering::Acquire);
        assert_eq!(preference(), 0);
        let enabled = draw(
            &mut inspector,
            width,
            vec![action(&open, picture, Action::Click, None)],
        );
        assert_eq!(preference(), 1);
        let _ = commands.try_recv();
        request
            .try_send(HostCommand::ReadParameters(vec![3]))
            .unwrap();
        draw(
            &mut inspector,
            width,
            vec![action(&enabled, picture, Action::Click, None)],
        );
        assert_eq!(preference(), 2, "revocation cannot wait for a busy editor");
        assert!(matches!(
            commands.try_recv(),
            Ok(HostCommand::ReadParameters(_))
        ));
    }
    draw(
        &mut inspector,
        width,
        vec![action(&open, "Close editor", Action::Click, None)],
    );
    assert!(matches!(commands.try_recv(), Ok(HostCommand::CloseWindow)));
    events.send(HostEvent::Window { open: false }).unwrap();
    let closed = draw(&mut inspector, width, vec![]);
    assert!(visible(&closed, "Open editor"));
    assert!(visible(&closed, "Default preset"));
    assert!(inspector.take_approval().is_none());
}

#[test]
fn f1016_hosted_parameter_touch_and_menu_use_the_loaded_card_without_opening_a_plugin() {
    check_parameter_touch(false);
}

#[test]
fn f1016_sidechain_effect_still_reports_touch_and_parameter_actions() {
    check_parameter_touch(true);
}

fn check_parameter_touch(sidechain: bool) {
    use serde_json::json;

    let (mut session, device, mut card) = touchable(sidechain);
    let id = device.id;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let (request, commands) = mpsc::sync_channel(16);
    let mut view = ViewState::default();
    let mut draw = |session: &ProjectSession, events| {
        let mut focus = None;
        let tree = ctx
            .run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 500.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        focus = card.show(ui, &mut view, &request, None, Some((session, device)));
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap();
        (tree, focus)
    };
    let (tree, _) = draw(&session, vec![]);
    let (_, knob) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Reset Band to default"))
        .unwrap();
    assert_eq!(knob.description(), Some("Automated"));
    let bounds = knob.bounds().unwrap();
    let pos = egui::pos2(
        (bounds.x0 + bounds.x1) as f32 * 0.5,
        (bounds.y0 + bounds.y1) as f32 * 0.5,
    );
    let pointer = |button, pressed| Event::PointerButton {
        pos,
        pressed,
        button,
        modifiers: egui::Modifiers::NONE,
    };
    let (_, focus) = draw(
        &session,
        vec![
            Event::PointerMoved(pos),
            pointer(egui::PointerButton::Primary, true),
        ],
    );
    let focus = focus.expect("touching the knob focuses its lane without a value edit");
    assert_eq!((focus.device, focus.parameter), (id, 3));
    assert_eq!(focus.normalized, f64::from(0.7_f32));
    draw(&session, vec![pointer(egui::PointerButton::Primary, false)]);
    assert!(
        commands
            .try_iter()
            .all(|command| matches!(command, HostCommand::ReadParameters(_)))
    );

    let mut choose = |label: &str| {
        let session = &session;
        draw(
            session,
            vec![
                Event::PointerMoved(pos),
                pointer(egui::PointerButton::Secondary, true),
            ],
        );
        draw(
            session,
            vec![pointer(egui::PointerButton::Secondary, false)],
        );
        let shown = draw(session, vec![]).0;
        draw(session, vec![action(&shown, label, Action::Click, None)]);
    };
    choose("Show automation");
    assert!(
        matches!(control_automation::take(&ctx), Some((_, Request::ShowHosted(focus)))
        if focus.device == id && focus.parameter == 3)
    );

    choose("Reset to default");
    choose("Delete automation");
    let Some((stamp, Request::Delete(command))) = control_automation::take(&ctx) else {
        panic!("expected a hosted lane edit");
    };
    session.apply(stamp, &[command]).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"],
        json!([
            {"target": 0, "points": [{"beat": 1, "value": 0.8}]}
        ])
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["automation"][1]["points"][0]["value"],
        0.3
    );
    // Neither the touch nor the menu changed the plug-in. Only the reset did, in one movement.
    assert_eq!(
        card.take_turns(),
        [Turn {
            parameter: 3,
            value: 0.4,
            by_hand: true,
            released: true,
        }]
    );
}

#[test]
#[cfg(target_os = "macos")]
fn hosted_card_can_extend_skip_and_retry_only_the_loading_device() {
    use super::super::{LOAD_WAIT, Preparation};
    use std::{sync::Arc, time::Instant};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut session = ProjectSession::new(crate::project_template::new());
    let track = session.track_id(1).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::InsertHostedPlugin {
                    track,
                    index: 0,
                    plugin_id: APPROVED,
                },
                Command::InsertHostedPlugin {
                    track,
                    index: 1,
                    plugin_id: APPROVED,
                },
            ],
        )
        .unwrap();
    let card = |slot| {
        let id = session.device_id(track, DeviceKind::Audio, slot).unwrap();
        let (_, value) = session.hosted_device(track, id, APPROVED).unwrap();
        Card {
            id,
            stage: DeviceKind::Audio,
            slot,
            value,
        }
    };
    let active = card(1);
    let mut inspector = PluginInspector::default();
    let (request, commands) = mpsc::sync_channel(1);
    let (events, receiver) = mpsc::sync_channel(16);
    inspector.editor = Some(ActiveEditor {
        target: Target::from_card(&session, track, active, APPROVED, None).unwrap(),
        request,
        events: receiver,
        phase: Phase::Opening,
        preparation: Some(Preparation {
            native: false,
            deadline: Instant::now() - LOAD_WAIT,
            cancellation: Some(Arc::default()),
        }),
        capture: None,
        snapshot: None,
        mcp: None,
        parameters: ParameterCard::default(),
        claims: Vec::new(),
        claim_version: 0,
        keys: Vec::new(),
        follow: Default::default(),
    });
    let frame = |inspector: &mut PluginInspector, slot, events| {
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    inspector.show(ui, &session, track, card(slot), None, &mut vec![])
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };
    let timeout = frame(&mut inspector, 1, vec![]);
    frame(
        &mut inspector,
        1,
        vec![action(&timeout, "Keep waiting", Action::Click, None)],
    );
    let waiting = frame(&mut inspector, 1, vec![]);
    assert!(visible(&waiting, "Loading plug-in…"));
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));

    inspector
        .editor
        .as_mut()
        .unwrap()
        .preparation
        .as_mut()
        .unwrap()
        .deadline = Instant::now() - LOAD_WAIT;
    let timeout = frame(&mut inspector, 1, vec![]);
    frame(
        &mut inspector,
        1,
        vec![action(&timeout, "Give up", Action::Click, None)],
    );
    assert!(events.send(HostEvent::Closed).is_err());
    assert!(matches!(
        commands.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    let unrelated = frame(&mut inspector, 0, vec![]);
    assert!(!visible(&unrelated, "Try again"));
    let skipped = frame(&mut inspector, 1, vec![]);
    assert!(visible(&skipped, "Plug-in couldn't load."));
    frame(
        &mut inspector,
        1,
        vec![action(&skipped, "Try again", Action::Click, None)],
    );
    let (retry, native) = inspector.pending_open.take().unwrap();
    assert_eq!(retry.device, active.id);
    assert!(!native);
    let super::super::SavedState::Insert(reference) = retry.saved else {
        panic!("retry should restore this track insert");
    };
    assert_eq!(reference.as_deref(), active.value["state"].as_str());
}

fn touchable(sidechain: bool) -> (ProjectSession, hosted::Device, ParameterCard) {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 0, "devices": [{"builtinKind": -1, "pluginId": APPROVED, "bypassed": true}],
        "automation": [
            {"target": 0, "points": [{"beat": 1, "value": 0.8}]},
            {"target": 3, "deviceIndex": 0, "pluginParamId": APPROVED.automation_parameter_id(3),
                "points": [{"beat": 1, "value": 0.3}]},
        ],
    }]);
    if sidechain {
        manifest["tracks"][0]["devices"][0]["sidechainSource"] = json!(1);
        manifest["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":0}));
    }
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let device = hosted::Device {
        generation: session.stamp().generation,
        track,
        id,
        plugin: APPROVED,
    };
    let mut card = ParameterCard {
        watched: Watch {
            ids: vec![3],
            last_read: Some(Instant::now()),
        },
        info: Some(PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument: false,
                id: APPROVED,
                name: "Fixture".into(),
                vendor: None,
                category: None,
                version: 1,
            },
            sample_rate: 48_000.0,
            latency_frames: 0,
            parameter_timing: ParameterTiming::BlockStart,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![ParameterInfo {
                id: 3,
                name: "Band".into(),
                min: 0.0,
                max: 1.0,
                default: 0.4,
            }],
        }),
        ..Default::default()
    };
    card.values.insert(
        3,
        Some(ParameterReading {
            value: 0.7,
            text: None,
        }),
    );
    (session, device, card)
}

#[test]
fn f1028_pressing_a_plugin_knob_or_number_takes_over_its_lane() {
    for (label, number) in [("Reset Band to default", false), ("Band", true)] {
        let (session, device, mut card) = touchable(false);
        let track = Some(device.track);
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = crate::Desktop::empty(None, vec![]);
        app.workspace = Some(crate::Workspace::new(
            session.document().clone(),
            &ctx,
            false,
        ));
        let device = {
            let session = &app.workspace.as_ref().unwrap().session;
            let track = session.track_id(0).unwrap();
            hosted::Device {
                generation: session.stamp().generation,
                track,
                id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
                ..device
            }
        };
        let track = track.map(|_| device.track);
        let (request, commands) = mpsc::sync_channel(64);
        let mut view = ViewState::default();
        let mut time = 0.;
        let mut frame = |app: &mut crate::Desktop, events| {
            time += 0.4;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 500.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let session = &app.workspace.as_ref().unwrap().session;
                    CentralPanel::default().show(ctx, |ui| {
                        card.show(ui, &mut view, &request, None, Some((session, device)));
                    });
                },
            );
            app.record_parameter_drags(&ctx);
            app.finish_parameter_pointer(&ctx);
            output.platform_output.accesskit_update.unwrap()
        };
        let overridden = |app: &crate::Desktop| {
            let session = &app.workspace.as_ref().unwrap().session;
            session.overridden_automation(track).collect::<Vec<_>>()
        };
        let tree = frame(&mut app, vec![]);
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(label)
                    && (node.role() == egui::accesskit::Role::SpinButton) == number
            })
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let at = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let primary = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let before = session.document().manifest().clone();
        frame(&mut app, vec![Event::PointerMoved(at), primary(at, true)]);
        assert!(overridden(&app).is_empty(), "{label}");
        frame(&mut app, vec![primary(at, false)]);
        // A click opens the number for typing, and leaving it ends the press.
        assert_eq!(overridden(&app).is_empty(), number, "{label}");
        let away = egui::pos2(390., 490.);
        frame(
            &mut app,
            vec![Event::PointerMoved(away), primary(away, true)],
        );
        frame(&mut app, vec![primary(away, false)]);
        assert_eq!(overridden(&app), [1], "{label}");
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before, "{label}");
        assert!(
            commands
                .try_iter()
                .all(|command| matches!(command, HostCommand::ReadParameters(_))),
            "{label}"
        );
    }
}

#[test]
fn f1028_unmoved_press_on_a_plugin_control_records_a_lane() {
    for with_existing_lane in [true, false] {
        let (session, device, mut card) = touchable(false);
        let mut manifest = session.document().manifest().clone();
        manifest["tracks"][0]["devices"][0]["bypassed"] = serde_json::json!(false);
        if !with_existing_lane {
            manifest["tracks"][0]["automation"] = serde_json::json!([]);
        }
        let document = session.document().with_manifest(manifest).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = crate::Desktop::empty(None, vec![]);
        app.workspace = Some(crate::Workspace::new(document, &ctx, false));
        let device = {
            let session = &app.workspace.as_ref().unwrap().session;
            let track = session.track_id(0).unwrap();
            hosted::Device {
                generation: session.stamp().generation,
                track,
                id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
                ..device
            }
        };
        let (request, _) = mpsc::sync_channel(64);
        let mut view = ViewState::default();
        let mut time = 0.;
        let mut frame = |app: &mut crate::Desktop, events| {
            time += 0.4;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 500.0),
                    )),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let session = &app.workspace.as_ref().unwrap().session;
                    CentralPanel::default().show(ctx, |ui| {
                        card.show(ui, &mut view, &request, None, Some((session, device)));
                    });
                },
            );
            app.record_parameter_drags(&ctx);
            app.finish_parameter_pointer(&ctx);
            output.platform_output.accesskit_update.unwrap()
        };
        let tree = frame(&mut app, vec![]);
        let bounds = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some("Reset Band to default")
                    && node.role() != egui::accesskit::Role::SpinButton
            })
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let at = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let primary = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        app.dispatch(crate::Action::ToggleTempoRecording, &ctx);
        app.playback.playing = true;
        app.playback.beat = 2.0;
        frame(&mut app, vec![Event::PointerMoved(at), primary(at, true)]);
        app.playback.beat = 3.0;
        frame(&mut app, vec![]);
        app.playback.beat = 4.0;
        frame(&mut app, vec![primary(at, false)]);

        let session = &app.workspace.as_ref().unwrap().session;
        assert!(!session.has_automation_overrides());
        let lanes = session.document().manifest()["tracks"][0]["automation"]
            .as_array()
            .unwrap();
        let lane = lanes
            .iter()
            .find(|lane| lane["target"] == 3 && lane["deviceIndex"] == 0)
            .expect("hosted parameter lane must be recorded");
        let expected = if with_existing_lane { 0.3 } else { 0.7 };
        for beat in [2.0, 3.0, 4.0] {
            let value = f64::from(ndms_engine::automation_value_at(lane, beat).unwrap());
            assert!(
                (value - expected).abs() < 1e-5,
                "existing={with_existing_lane} beat={beat}: got {value}, expected {expected}"
            );
        }
    }
}
