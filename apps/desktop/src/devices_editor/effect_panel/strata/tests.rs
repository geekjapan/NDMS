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
    tests::{find_text_position, test_context, text_position},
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
fn strata_named_loop_controls_survive_undo_redo_and_reload() {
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
    for (name, index, expected) in [
        ("Count-in 1 bar", 4, 1.0),
        ("Set tempo from loop", 5, 1.0),
        ("Set tempo from loop", 5, 0.0),
        ("Reverse", 6, 1.0),
        ("Off", 3, 0.0),
        ("Bar", 3, 1.0),
        ("1/4", 3, 2.0),
    ] {
        let before = song.document().manifest().clone();
        let (view, commands) = frame(&song, Vec::new());
        assert!(commands.is_empty());
        let switch = text_position(&view.shapes, name);
        let (_, commands) = frame(&song, click(switch, PointerButton::Primary));
        assert_eq!(commands.len(), 1);
        song.apply(song.stamp(), &commands).unwrap();
        let after = song.document().manifest().clone();
        assert_eq!(after["tracks"][0]["devices"][0]["params"][index], expected);
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before);
        song.redo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), after);
        if index == 3 {
            let opened = super::super::tests::reopen(&song);
            let node = &opened.document().manifest()["tracks"][0]["devices"][0];
            assert_eq!(node["params"], after["tracks"][0]["devices"][0]["params"]);
            check_reverse_loop(node, [1000, 71_999, 23_999][expected as usize]);
        }
    }
}

fn check_reverse_loop(node: &serde_json::Value, frames: usize) {
    let mut effect = Effect::prepare(node, 48_000, 256).unwrap();
    let observer = effect.enable_observation().unwrap();
    assert!(effect.device_action(0, 0, 0.0));
    feed(&mut effect, 72_000, |_| [0.875, -0.875]);
    feed(&mut effect, 1000, pulse);
    assert!(effect.device_action(2, 0, 0.0));
    feed(&mut effect, frames - 1000, |i| pulse(i + 1000));
    assert!(observer.strata_status().unwrap().queued);
    let mut output = [[0.0; 2]; 6];
    effect.process(&mut output, transport_context());
    assert_eq!(
        output,
        std::array::from_fn(|i| pulse((frames - i) % frames))
    );
    let (_, samples) = observer.read_strata_layer(0).unwrap();
    assert_eq!(samples.len(), frames);
    assert!(
        samples
            .into_iter()
            .enumerate()
            .all(|(i, sample)| sample == pulse(i))
    );
}

fn pulse(i: usize) -> [f32; 2] {
    let sample = (1 + i % 101) as f32 / 256.0;
    [sample, -sample]
}

fn transport_context() -> ndms_effects::ProcessContext<'static> {
    ndms_effects::ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 3.0,
        sidechain: None,
    }
}

fn feed(effect: &mut Effect, frames: usize, signal: impl Fn(usize) -> [f32; 2]) {
    let mut block = [[0.0; 2]; 256];
    for start in (0..frames).step_by(block.len()) {
        let n = (frames - start).min(block.len());
        for (i, frame) in block[..n].iter_mut().enumerate() {
            *frame = signal(start + i);
        }
        effect.process(&mut block[..n], transport_context());
    }
}

#[test]
fn small_strata_counts_in_cancels_and_shows_the_queued_transport() {
    use crate::devices_editor::{
        effect_panel::tests::frame_with_request, tests::find_text_position,
    };

    let ctx = test_context();
    let mut song = session(15);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[4, 7].map(|index| Command::SetDeviceParameter {
            device,
            index,
            value: 1.0,
        }),
    )
    .unwrap();
    let mut effect = Effect::prepare(
        &song.document().manifest()["tracks"][0]["devices"][0],
        48_000,
        256,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let draw = |events| frame_with_request(&ctx, &song, events, 146.0, Some((48_000.0, &observer)));
    let press = |effect: &mut Effect, name| {
        let pos = text_position(&draw(vec![]).0.shapes, name);
        let (_, changes, request) = draw(click(pos, PointerButton::Primary));
        assert!(changes.is_empty());
        let Some(Request::DeviceAction(action)) = request else {
            panic!("missing {name}")
        };
        assert!(effect.device_action(action.id, action.index, action.value));
    };
    text_position(&draw(vec![]).0.shapes, "Overdub\nafter a count-in");
    press(&mut effect, "Record\nafter a count-in");
    feed(&mut effect, 24_000, pulse);
    let count = draw(vec![]).0;
    text_position(&count.shapes, "−2");
    text_position(&count.shapes, "Count-in");
    assert!(find_text_position(&count.shapes, "Layer 1").is_none());
    let disabled = text_position(&count.shapes, "Play");
    assert!(draw(click(disabled, PointerButton::Primary)).2.is_none());
    press(&mut effect, "Stop\ncancel count-in");
    feed(&mut effect, 1, pulse);
    assert_eq!(observer.strata_status().unwrap().layers, 0);
    press(&mut effect, "Record\nafter a count-in");
    feed(&mut effect, 72_000, |_| [0.0; 2]);
    feed(&mut effect, 1_000, pulse);
    text_position(&draw(vec![]).0.shapes, "Overdub\nclose, add layer 2");
    press(&mut effect, "Play\nclose, then play");
    feed(&mut effect, 256, pulse);
    text_position(&draw(vec![]).0.shapes, "Play\nwaiting");
    feed(&mut effect, 72_000 - 1_256 + 24_000, pulse);
    let playing = draw(vec![]).0;
    for text in ["1.2", "Record\nlayer 2 · loop top", "Play\nall layers"] {
        text_position(&playing.shapes, text);
    }
    text_position(&playing.shapes, "Stop\nat the next bar");
    press(&mut effect, "Overdub\nlayer 2 · next bar");
    feed(&mut effect, 48_000, pulse);
    let status = observer.strata_status().unwrap();
    assert!(status.recording);
    assert_eq!(status.layers, 2);
    text_position(&draw(vec![]).0.shapes, "Overdub\nrecording");
    for (quantize, stop) in [(0.0, "Stop\nnow"), (2.0, "Stop\nat the next beat")] {
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 3,
                value: quantize,
            }],
        )
        .unwrap();
        let live = Some((48_000.0, &observer));
        let (card, _, _) = frame_with_request(&ctx, &song, vec![], 146.0, live);
        text_position(&card.shapes, stop);
    }
}

#[test]
fn maximum_length_strata_take_and_overdub_reopen_with_the_same_reversed_mix() {
    use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, EffectId, NodeId, Renderer};

    const FRAMES: usize = 48_000 * 16 - 1;
    let mut song = session(15);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    song.apply(
        song.stamp(),
        &[(0, 50.), (2, 2.), (3, 0.), (4, 1.), (6, 1.), (7, 1.)].map(|(index, value)| {
            Command::SetDeviceParameter {
                device,
                index,
                value,
            }
        }),
    )
    .unwrap();
    let mut effect = Effect::prepare(
        &song.document().manifest()["tracks"][0]["devices"][0],
        48_000,
        256,
    )
    .unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut capture = |song: &mut ProjectSession, action| {
        assert!(effect.device_action(action, 0, 0.0));
        if action == 0 {
            feed(&mut effect, 72_000, |_| [0.875, -0.875]);
            feed(&mut effect, FRAMES, pulse);
        } else {
            feed(&mut effect, FRAMES, |_| [-0.25, 0.125]);
        }
        assert!(!observer.strata_status().unwrap().recording);
        let bytes = observer
            .read_strata_loop(ndms_project::MAX_STRATA_STATE_BYTES)
            .unwrap();
        let edit = song
            .command_snapshot()
            .preview_strata_capture(device, Some(&bytes), None)
            .unwrap();
        song.commit_preview(edit).unwrap();
        bytes
    };
    let first = capture(&mut song, 0);
    let both = capture(&mut song, 1);
    assert_eq!(both.len(), 12_288_028);
    song.undo(song.stamp()).unwrap();
    assert!(song.strata_state(device).unwrap().unwrap() == first);
    song.redo(song.stamp()).unwrap();
    assert!(song.strata_state(device).unwrap().unwrap() == both);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    drop(song);
    drop(effect);
    let opened = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
    let id = opened
        .device_id(opened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let bytes = opened.strata_state(id).unwrap().unwrap();
    assert!(bytes == both);
    let info =
        ndms_session::StrataStateInfo::read(&mut bytes.as_slice(), bytes.len() as u64).unwrap();
    assert_eq!((info.frames, info.bars, info.layers.len()), (FRAMES, 11, 2));
    let ctx = test_context();
    let (saved, _) = super::super::tests::frame(&ctx, &opened, vec![]);
    text_position(&saved.shapes, "of 11 bars");
    let mut renderer = Renderer::prepare(opened.document(), 48_000).unwrap();
    renderer.enable_effect_observation();
    let effect = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let observer = renderer.effect_observer(effect).unwrap();
    let draw = |events| {
        super::super::tests::frame_with_request(
            &ctx,
            &opened,
            events,
            260.0,
            Some((48_000.0, observer)),
        )
    };
    let stopped = draw(vec![]).0;
    for text in ["Overdub\nlayer 3 · now", "Stop\nstopped"] {
        text_position(&stopped.shapes, text);
    }
    let play = text_position(&stopped.shapes, "Play\nfrom the top");
    let Some(Request::DeviceAction(action)) = draw(click(play, PointerButton::Primary)).2 else {
        panic!("Play should resume the saved take")
    };
    assert_eq!(
        renderer.run_builtin_device_action(BuiltinDeviceAction::Audio {
            effect,
            kind: 15,
            action
        }),
        BuiltinDeviceOutcome::Applied
    );
    let mut output = vec![[0.0; 2]; FRAMES];
    let mut tap = vec![[0.0; 2]; FRAMES];
    renderer
        .process_track_tap(&mut output, 0, &mut tap)
        .unwrap();
    for (i, frame) in tap.into_iter().enumerate() {
        let [l, r] = pulse((FRAMES * 2 - 2 * i) % FRAMES);
        assert_eq!(frame, [0.5 * l - 0.25, 0.5 * r + 0.125], "frame {i}");
    }
    assert!(output.iter().any(|s| s[0].abs() > 0.05));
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
    // StrataWave.cs:34
    let muted_wave = first.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Rect(rect) if rect.fill == role("BorderStrong") => Some(rect.rect.height()),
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

    song.apply(
        song.stamp(),
        &[Command::SetDeviceBypass {
            device: id,
            bypassed: true,
        }],
    )
    .unwrap();
    let (bypassed, _) = run(&song, vec![]);
    for (name, action) in [("Play", None), ("Undo layer", None), ("Clear", Some(5))] {
        let press = click(
            text_position(&bypassed.shapes, name),
            PointerButton::Primary,
        );
        let id = run(&song, press).1.map(|request| match request {
            Request::DeviceAction(action) => action.id,
            _ => panic!("unexpected request for {name}"),
        });
        assert_eq!(id, action, "{name}");
    }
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
    let empty = session(15);
    let (card, _) = frame(&ctx, &empty, vec![], None, &[]);
    text_position(&card.shapes, "Start playback with Strata enabled");
    let record = click(
        text_position(&card.shapes, "Record"),
        PointerButton::Primary,
    );
    assert!(frame(&ctx, &empty, record, None, &[]).1.is_none());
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
    text_position(&latest.shapes, "1.1");
    text_position(&latest.shapes, "of 1 bar");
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
fn rack_strata_shows_its_own_stored_loop_and_a_rhythm_voice_offers_no_recording() {
    let ctx = test_context();
    let song = session(15);
    let stage = DeviceKind::Audio;
    let saved: std::sync::Arc<[u8]> = state_bytes().into();
    let draw = |view: f64, rack: Option<Option<&std::sync::Arc<[u8]>>>, events| {
        let value = serde_json::json!({"builtinKind": 15, "params": [100, 0, 1, 1, 0, 0, 0, view]});
        let params = parameters(stage, &value, None).unwrap();
        let card = Card {
            id: serde_json::from_value(serde_json::json!(0)).unwrap(),
            stage,
            slot: 0,
            value: &value,
        };
        let mut request = None;
        let input = RawInput {
            events,
            ..RawInput::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let view = rack.map(|saved| {
                    let audition = super::super::preview::Audition::silent(&song);
                    super::super::View::RackStrata(saved, audition)
                });
                request = super::super::show(ui, card, &song, &params, &mut vec![], None, view);
            });
        });
        (output, request)
    };
    for view in [0.0, 1.0] {
        let voice = draw(view, None, vec![]).0;
        text_position(
            &voice.shapes,
            "Loop recording needs Strata on a track or in a rack",
        );
        // StrataDeviceBody.cs reads and drives a chain effect like a track insert.
        let empty = draw(view, Some(None), vec![]).0;
        text_position(&empty.shapes, "Start playback with Strata enabled");
    }

    let start = std::time::Instant::now();
    let shapes = loop {
        let shapes = draw(0.0, Some(Some(&saved)), vec![]).0.shapes;
        if find_text_position(&shapes, "Layer 1").is_some() {
            break shapes;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(15));
        std::thread::yield_now();
    };
    let clear = click(text_position(&shapes, "Clear"), PointerButton::Primary);
    assert!(matches!(
        draw(0.0, Some(Some(&saved)), clear).1,
        Some(Request::DeviceAction(action)) if action.id == 5
    ));
    let export = click(
        text_position(&shapes, "Export loop as WAV"),
        PointerButton::Primary,
    );
    let Some(Request::ExportWavePrepared("Nota Strata loop.wav", prepare)) =
        draw(0.0, Some(Some(&saved)), export).1
    else {
        panic!("a rack loop should queue a prepared WAV");
    };
    assert_eq!(prepare().unwrap().sample_rate, 32_000);
    // The small view counts the bars of the stored loop.
    let small = draw(1.0, Some(Some(&saved)), vec![]).0;
    text_position(&small.shapes, "of 1 bar");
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
