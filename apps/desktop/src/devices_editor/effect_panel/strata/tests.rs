// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};
use ndms_effects::{Effect, EffectObserver};
use ndms_engine::{EffectId, EffectTarget, NodeId};
use ndms_session::{Command, DeviceKind, ProjectSession};

use super::*;
use crate::devices_editor::{
    effect_panel::{Card, Request, tests::session},
    parameters::{parameter_groups, parameters},
    take_effect_previews,
    tests::{test_context, text_position},
};

pub(super) fn state_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    for word in [
        1_i32,
        32_000,
        2,
        1,
        2,
        0,
        0,
        0,
        (-8.0_f32).to_bits() as i32,
        1,
        0,
    ] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    for sample in [0.25_f32, 0.125, -0.3, 0.1, 1.25, -0.25, 0.125, -0.5] {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

fn frame(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    observer: Option<&EffectObserver>,
    scope: &[f32],
) -> (FullOutput, Option<Request>) {
    frame_in(
        ctx,
        session,
        events,
        observer,
        scope,
        egui::vec2(175.0, 440.0),
    )
}

fn frame_in(
    ctx: &Context,
    session: &ProjectSession,
    events: Vec<Event>,
    observer: Option<&EffectObserver>,
    scope: &[f32],
    size: egui::Vec2,
) -> (FullOutput, Option<Request>) {
    let track = session.track_id(0).unwrap();
    let stage = DeviceKind::Audio;
    let value = &session.document().manifest()["tracks"][0]["devices"][0];
    let id = session.device_id(track, stage, 0).unwrap();
    let params = parameters(stage, value, None).unwrap();
    let mut request = None;
    let frame = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            time: Some(ctx.input(|input| input.time) + 0.1),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut commands = Vec::new();
                let mut panel = Panel {
                    audition: crate::devices_editor::effect_panel::preview::Audition::insert(
                        session, id,
                    ),
                    ctx: ui.ctx().clone(),
                    card: Card {
                        id,
                        stage,
                        slot: 0,
                        value,
                    },
                    stamp: session.stamp(),
                    params: &params,
                    info: ndms_effects::builtin_parameters(15).unwrap(),
                    commands: &mut commands,
                    rate: 32_000.0,
                    scope,
                    observer,
                    session,
                    request: None,
                    lfo: None,
                };
                show(ui, &mut panel);
                request = panel.request;
                assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                assert!(commands.is_empty());
            });
        },
    );
    (frame, request)
}

fn click(pos: Pos2, button: PointerButton) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    }));
    events
}

#[test]
fn strata_card_switch_sets_and_clears_tempo_from_the_loop() {
    let ctx = test_context();
    let mut song = session(15);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let frame = |song: &ProjectSession, events| {
        let node = &song.document().manifest()["tracks"][0]["devices"][0];
        let params = parameters(DeviceKind::Audio, node, None).unwrap();
        let mut commands = Vec::new();
        let view = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(175.0, 440.0))),
                time: Some(ctx.input(|input| input.time) + 0.1),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    parameter_groups(ui, &params, None, None, |index, value| {
                        commands.push(Command::SetDeviceParameter {
                            device,
                            index,
                            value,
                        });
                    });
                    assert!(ui.min_rect().right() <= ui.max_rect().right() + 1.0);
                });
            },
        );
        (view, commands)
    };
    let (view, commands) = frame(&song, Vec::new());
    assert!(commands.is_empty());
    let switch = text_position(&view.shapes, "Set tempo from loop");
    for expected in [1.0, 0.0] {
        let (_, commands) = frame(&song, click(switch, PointerButton::Primary));
        song.apply(song.stamp(), &commands).unwrap();
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][5],
            expected
        );
    }
}

#[test]
fn stratas_live_muted_layer_paints_its_wave_and_exports_original_stereo() {
    let ctx = test_context();
    let mut song = session(15);
    let bytes = state_bytes();
    let mut effect = Effect::prepare_with_state(
        &song.document().manifest()["tracks"][0]["devices"][0],
        Some(&bytes),
        32_000,
        128,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.0; 35];
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    let run = |song: &ProjectSession, events| frame(&ctx, song, events, Some(&observer), &scope);
    let (empty, _) = frame(&ctx, &song, vec![], Some(&observer), &scope[..8]);
    text_position(&empty.shapes, "Waiting for Strata");

    let (first, request) = run(&song, vec![]);
    assert!(request.is_none());
    let muted_wave = first.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Rect(rect) if rect.fill == MUTED.gamma_multiply(0.42) => Some(rect.rect.height()),
        _ => None,
    });
    assert_eq!(muted_wave.fold(0.0, f32::max), 16.5);
    text_position(&first.shapes, "-8.0 dB");

    let right_click = click(
        text_position(&first.shapes, "Layer 2"),
        PointerButton::Secondary,
    );
    assert!(run(&song, right_click.clone()).1.is_none());
    let (menu, _) = run(&song, vec![]);
    let select = click(
        text_position(&menu.shapes, "Export layer 2 as WAV"),
        PointerButton::Primary,
    );
    let Some(Request::ExportWave(filename, audio)) = run(&song, select).1 else {
        panic!("click should queue one export");
    };
    assert_eq!(filename, "Nota Strata Layer 2.wav");
    assert_eq!(audio.sample_rate, 32_000);
    assert_eq!(audio.frames, [[1.25, -0.25], [0.125, -0.5]]);
    assert!(run(&song, vec![]).1.is_none());

    run(&song, right_click);
    let id = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device: id,
            index: 0,
            value: 77.0,
        }],
    )
    .unwrap();
    let (menu, _) = run(&song, vec![]);
    let select = click(
        text_position(&menu.shapes, "Export layer 2 as WAV"),
        PointerButton::Primary,
    );
    assert!(run(&song, select).1.is_none());
}

#[test]
fn loop_export_uses_closed_snapshot_and_settings_at_selection() {
    let ctx = test_context();
    let mut song = session(15);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let parameter = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    song.apply(
        song.stamp(),
        &[parameter(0, 50.0), parameter(2, 0.5), parameter(6, 1.0)],
    )
    .unwrap();
    let bytes = state_bytes();
    let mut effect = Effect::prepare_with_state(
        &song.document().manifest()["tracks"][0]["devices"][0],
        Some(&bytes),
        32_000,
        128,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.0; 35];
    assert_eq!(observer.read_scope(&mut scope), scope.len());

    let run =
        |song: &ProjectSession, events, scope| frame(&ctx, song, events, Some(&observer), scope);
    let mut first_pass = scope;
    first_pass[0] = 1.0;
    first_pass[31] = 0.0;
    let (recording, request) = run(&song, vec![], &first_pass);
    assert!(request.is_none());
    assert!(
        crate::devices_editor::tests::find_text_position(&recording.shapes, "Export loop as WAV")
            .is_none()
    );

    let (closed, request) = run(&song, vec![], &scope);
    assert!(request.is_none());
    let pos = text_position(&closed.shapes, "Export loop as WAV");
    let Some(Request::ExportWavePrepared(name, prepare)) =
        run(&song, click(pos, PointerButton::Primary), &scope).1
    else {
        panic!("a closed loop should queue a prepared WAV");
    };
    assert_eq!(name, "Nota Strata loop.wav");
    assert!(run(&song, vec![], &scope).1.is_none());
    song.apply(song.stamp(), &[parameter(0, 0.0), parameter(2, 2.0)])
        .unwrap();

    let prepared = prepare().unwrap();
    assert_eq!(prepared.sample_rate, 32_000);
    assert_eq!(prepared.frames.len(), 4);
    for (actual, expected) in prepared.frames.into_iter().zip([
        [0.125, 0.0625],
        [-0.0125, 0.05625],
        [-0.15, 0.05],
        [-0.0125, 0.05625],
    ]) {
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!((actual - expected).abs() < 1.0e-7);
        }
    }
}

#[test]
fn saved_layer_previews_and_queues_without_live_audio() {
    let ctx = test_context();
    let (doc, reference) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&state_bytes())
        .unwrap();
    let doc = doc
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": [{"builtinKind": 15, "state": reference}]}]
        }))
        .unwrap();
    let song = ProjectSession::new(doc);

    let mut latest = frame(&ctx, &song, vec![], None, &[]).0;
    let start = std::time::Instant::now();
    let position = loop {
        if let Some(pos) =
            crate::devices_editor::tests::find_text_position(&latest.shapes, "Layer 1")
        {
            break pos;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        std::thread::sleep(std::time::Duration::from_millis(1));
        latest = frame(&ctx, &song, vec![], None, &[]).0;
    };
    let right_click = click(position, PointerButton::Secondary);
    assert!(frame(&ctx, &song, right_click, None, &[]).1.is_none());
    let (menu, _) = frame(&ctx, &song, vec![], None, &[]);
    let select = click(
        text_position(&menu.shapes, "Export layer 1 as WAV"),
        PointerButton::Primary,
    );
    let Some(Request::ExportWave(name, audio)) = frame(&ctx, &song, select, None, &[]).1 else {
        panic!("saved layer should queue a WAV");
    };
    assert_eq!(name, "Nota Strata Layer 1.wav");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(name);
    audio.write_wav(&path).unwrap();
    let (decoded, channels) = Audio::read_with_channels(&path).unwrap();
    assert_eq!(channels, 2);
    assert_eq!(decoded.sample_rate, 32_000);
    assert_eq!(decoded.frames, [[0.25, 0.125], [-0.3, 0.1]]);

    let (panel, _) = frame(&ctx, &song, vec![], None, &[]);
    let pos = text_position(&panel.shapes, "Export loop as WAV");
    let Some(Request::ExportWavePrepared(name, prepare)) =
        frame(&ctx, &song, click(pos, PointerButton::Primary), None, &[]).1
    else {
        panic!("a saved loop should queue a prepared WAV");
    };
    assert_eq!(name, "Nota Strata loop.wav");
    let audio = prepare().unwrap();
    assert_eq!(audio.sample_rate, decoded.sample_rate);
    assert_eq!(audio.frames, decoded.frames);
}

#[test]
fn gain_drag_emits_once_for_the_original_take_and_mute_targets_one_layer() {
    let ctx = test_context();
    ctx.enable_accesskit();
    let song = session(15);
    let mut effect = Effect::prepare_with_state(
        &song.document().manifest()["tracks"][0]["devices"][0],
        Some(&state_bytes()),
        32_000,
        128,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let run = |events| {
        let mut scope = [0.0; 35];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        frame(&ctx, &song, events, Some(&observer), &scope)
    };
    let pointer = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for stale in [false, true] {
        let (output, _) = run(vec![]);
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        let rect = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Layer 1 gain"))
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let start = Pos2::new(rect.x1 as f32 - 12., ((rect.y0 + rect.y1) / 2.) as f32);
        let end = Pos2::new(rect.x0 as f32 + 17., start.y);
        assert!(
            run(vec![Event::PointerMoved(start), pointer(start, true)])
                .1
                .is_none()
        );
        take_effect_previews(&ctx, &song);
        assert!(run(vec![Event::PointerMoved(end)]).1.is_none());
        // StrataDeviceBody.cs:237-239 sends every step of the drag to the playing loop.
        let held = take_effect_previews(&ctx, &song);
        let [(target, layer, gain)] = held[..] else {
            panic!("{held:?}")
        };
        assert_eq!(layer, ndms_effects::STRATA_LAYER_GAIN);
        assert_eq!(
            target,
            EffectTarget::Insert(EffectId {
                node: NodeId::Track(0),
                slot: Some(0),
            })
        );
        assert!((-24.0..-8.0).contains(&gain));
        if stale {
            let before = observer.strata_status().unwrap().take;
            assert!(effect.device_action(7, 1, -3.));
            assert_ne!(observer.strata_status().unwrap().take, before);
        }
        let (_, action) = run(vec![pointer(end, false)]);
        if stale {
            assert!(action.is_none());
        } else {
            let Some(Request::DeviceAction(change)) = action else {
                panic!("missing gain")
            };
            assert_eq!((change.id, change.index), (7, 0));
            assert_eq!(change.value, gain);
        }
        take_effect_previews(&ctx, &song);
        assert!(run(vec![]).1.is_none());
        assert!(take_effect_previews(&ctx, &song).is_empty());
    }
    let mute = text_position(&run(vec![]).0.shapes, "Mute");
    let Some(Request::DeviceAction(change)) = run(click(mute, PointerButton::Primary)).1 else {
        panic!("missing mute");
    };
    assert_eq!((change.id, change.index, change.value), (6, 0, 1.));
}

#[test]
fn every_recorded_layer_holds_the_gain_its_release_saves() {
    const COUNT: usize = 8;
    let mut bytes = Vec::new();
    for word in [1_i32, 32_000, 2, 1, COUNT as i32] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    for layer in 0..COUNT {
        bytes.extend_from_slice(&(-(layer as f32)).to_le_bytes());
        // A muted layer keeps its gain control.
        for word in [i32::from(layer == 3), 0] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    for layer in 0..COUNT {
        for sample in [0.25_f32, 0.125, -0.3, 0.1] {
            bytes.extend_from_slice(&(sample / (layer + 1) as f32).to_le_bytes());
        }
    }
    let ctx = test_context();
    ctx.enable_accesskit();
    let song = session(15);
    let mut effect = Effect::prepare_with_state(
        &song.document().manifest()["tracks"][0]["devices"][0],
        Some(&bytes),
        32_000,
        128,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let run = |events| {
        let mut scope = [0.0; 35];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        frame_in(
            &ctx,
            &song,
            events,
            Some(&observer),
            &scope,
            egui::vec2(175., 1400.),
        )
    };
    let nodes = run(vec![])
        .0
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    for layer in 0..COUNT {
        let label = format!("Layer {} gain", layer + 1);
        let bounds = nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label.as_str()))
            .unwrap_or_else(|| panic!("missing {label}"))
            .1
            .bounds()
            .unwrap();
        let y = ((bounds.y0 + bounds.y1) / 2.) as f32;
        let start = Pos2::new(bounds.x1 as f32 - 12., y);
        let mut held = 0.;
        let pointer = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(
            run(vec![Event::PointerMoved(start), pointer(start, true)])
                .1
                .is_none()
        );
        for x in [bounds.x0 as f32 + 40., bounds.x0 as f32 + 20.] {
            take_effect_previews(&ctx, &song);
            assert!(
                run(vec![Event::PointerMoved(Pos2::new(x, y))]).1.is_none(),
                "{label} saved while held"
            );
            let touches = take_effect_previews(&ctx, &song);
            let [(_, index, gain)] = touches[..] else {
                panic!("{label}: {touches:?}")
            };
            assert_eq!(
                index,
                ndms_effects::STRATA_LAYER_GAIN + layer as u32,
                "{label}"
            );
            assert_ne!(gain, held);
            held = gain;
        }
        let end = Pos2::new(bounds.x0 as f32 + 20., y);
        let Some(Request::DeviceAction(change)) = run(vec![pointer(end, false)]).1 else {
            panic!("{label} did not save")
        };
        assert_eq!((change.id, change.index), (7, layer as i32));
        assert_eq!(change.value, held, "{label}");
        take_effect_previews(&ctx, &song);
    }
}
