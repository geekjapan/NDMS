// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, FullOutput, RawInput, Rect, Shape};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{DeviceEditor, tests::test_context},
    playback::DeviceMeters,
    settings::Language,
};

fn audio(kind: i32) -> Child {
    Child {
        kind,
        params: ndms_effects::builtin_parameters(kind as u32)
            .unwrap()
            .iter()
            .map(|p| p.default)
            .collect(),
        ..Default::default()
    }
}

// Put a bypassed sibling ahead of the observed insert to exercise slot
// addressing even when that sibling publishes no telemetry.
fn show(kind: RackKind, nested: bool, stage: DeviceKind, child: Child, stale: bool) -> FullOutput {
    let (output, editor, _) = render_child(kind, nested, stage, child, stale, None);
    assert!(editor.effect_request.is_none());
    output
}

fn render_child(
    kind: RackKind,
    nested: bool,
    stage: DeviceKind,
    child: Child,
    stale: bool,
    click: Option<&str>,
) -> (FullOutput, DeviceEditor, ProjectSession) {
    let mut chain = Chain {
        trigger: 60,
        ..Default::default()
    };
    if matches!(kind, RackKind::Instrument | RackKind::Drum) {
        chain.instrument.kind = 0;
    }
    let list = if stage == DeviceKind::Midi {
        &mut chain.midi
    } else {
        &mut chain.effects
    };
    list.push(Child {
        kind: child.kind,
        bypassed: true,
        ..Default::default()
    });
    list.push(child);
    let mut rack = RackState::empty(kind);
    rack.chains.push(Chain::default());
    rack.chains.push(chain);
    if nested {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.push(Chain::default());
        root.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(rack)),
                ..Default::default()
            },
            ..Default::default()
        });
        rack = root;
    }
    let (mut doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":1,"midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
        "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}]});
    let parent_stage = match rack.kind {
        RackKind::Audio => {
            let clip = PreparedAudio::stage(
                std::sync::Arc::new(ndms_media::Audio {
                    sample_rate: 48_000,
                    frames: (0..24_000)
                        .map(|k| [0.5 * (std::f32::consts::TAU * (k % 128) as f32 / 128.).sin(); 2])
                        .collect(),
                }),
                2,
            )
            .unwrap();
            doc = doc.with_prepared_audio_asset(clip.clone()).unwrap();
            track = json!({"type":0,"devices":[{"builtinKind":5,"state":state}],"audioClips":[{"sample":clip.path(),"startBeat":0,"lengthFrames":24_000}]});
            DeviceKind::Audio
        }
        RackKind::Midi => {
            track["instrument"] = json!({"kind":0});
            track["midiEffects"] = json!([{"kind":6,"state":state}]);
            DeviceKind::Midi
        }
        RackKind::Instrument | RackKind::Drum => {
            track["instrument"] =
                json!({"kind":if rack.kind==RackKind::Drum {4}else{3},"state":state});
            DeviceKind::Instrument
        }
    };
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([track]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, parent_stage, 0).unwrap();
    let tracks = window::array(&session.document().manifest()["tracks"]);
    let parent = window::find_card(&session, track, &tracks[0], device).unwrap();
    let ctx = test_context();
    ctx.set_embed_viewports(true);
    let mut editor = DeviceEditor::default();
    let stamp = session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision + u64::from(stale),
    };
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    editor.device_meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
    editor.open_child(
        &ctx,
        parent,
        window::Chain {
            session: &session,
            track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        },
        ChildOpen {
            address: ChildAddress::Rack {
                outer_chain: nested.then_some(1),
                chain: 1,
                stage,
                slot: 1,
            },
            mode: PageMode::Gui,
        },
    );
    let mut draw = |events| {
        let mut commands = vec![];
        let output = ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280., 1000.),
                )),
                ..Default::default()
            },
            |ctx| {
                editor.show_window(
                    ctx,
                    &session,
                    Language::English,
                    false,
                    &mut commands,
                    |_, _| {},
                )
            },
        );
        assert!(commands.is_empty());
        output
    };
    draw(vec![]);
    draw(vec![]);
    renderer.process(&mut vec![[0.; 2]; 16_384]);
    let frame = draw(vec![]);
    if let Some(label) = click {
        let pos = crate::devices_editor::tests::text_position(&frame.shapes, label);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![
            egui::Event::PointerMoved(pos),
            button(true),
            button(false),
        ]);
    }
    (frame, editor, session)
}

fn labels(frame: &FullOutput) -> Vec<&str> {
    frame
        .shapes
        .iter()
        .filter_map(|s| {
            if let Shape::Text(t) = &s.shape {
                Some(t.galley.text())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn rack_lens_draws_the_live_wave_and_discards_a_stale_graph() {
    let lens = |stale| show(RackKind::Audio, false, DeviceKind::Audio, audio(22), stale);
    let frame = lens(false);
    let text = labels(&frame);
    // The default smoothed spectrum of this 375 Hz tone peaks at 360.902649 Hz in Nota.
    assert!(
        text.iter()
            .any(|t| t.starts_with("Peak 360.9 Hz · -9.0 dB")),
        "{text:?}"
    );
    assert!(
        frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Path(p) if p.points.len() == 512))
    );
    let stale = lens(true);
    assert!(labels(&stale).contains(&"Waiting for signal"));
    assert!(!labels(&stale).iter().any(|t| t.contains("dB crest")));
}

#[test]
fn rack_fusion_and_vocoder_read_the_input_without_an_action_queue() {
    for kind in [29, 26] {
        let frame = show(
            RackKind::Audio,
            false,
            DeviceKind::Audio,
            audio(kind),
            false,
        );
        let text = labels(&frame);
        assert!(text.contains(&"-6.0 dB"), "{kind}: {text:?}");
    }
}

#[test]
fn rack_compressor_shows_gain_reduction_on_audio_instrument_and_drum_chains() {
    for (kind, nested) in [
        (RackKind::Audio, false),
        (RackKind::Instrument, false),
        (RackKind::Drum, false),
        (RackKind::Drum, true),
    ] {
        let mut compressor = audio(1);
        compressor.params[0] = -48.;
        compressor.params[1] = 8.;
        let frame = show(kind, nested, DeviceKind::Audio, compressor, false);
        let text = labels(&frame);
        assert!(
            text.iter().any(|t| t.starts_with("Reduction −")),
            "{kind:?} {nested} {text:?}"
        );
    }
}

#[test]
fn rack_scale_displays_the_note_processed_by_its_own_slot() {
    // Drum Rack pads only host audio inserts.
    for kind in [RackKind::Midi, RackKind::Instrument] {
        let frame = show(
            kind,
            false,
            DeviceKind::Midi,
            Child {
                kind: 2,
                ..Default::default()
            },
            false,
        );
        let text = labels(&frame);
        assert!(text.contains(&"In C4  →  Out C4"), "{kind:?} {text:?}");
    }
}

#[test]
fn rack_lens_exports_only_the_clicked_window_and_rejects_moved_slots() {
    let ctx = test_context();
    let mut lens = audio(22);
    lens.params[0] = 0.5;
    lens.params[15] = 0.;
    lens.params[25] = 1.;
    let capture = || {
        render_child(
            RackKind::Audio,
            false,
            DeviceKind::Audio,
            lens.clone(),
            false,
            Some("Export WAV"),
        )
    };
    let (_, mut editor, session) = capture();
    let target = editor.effect_request.take().expect("rack capture request");
    let mut app = crate::Desktop::empty(None, vec![]);
    app.workspace = Some(crate::Workspace::new(
        ndms_project::ProjectDocument::new(),
        &ctx,
        false,
    ));
    app.workspace.as_mut().unwrap().session = session;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lens.wav");
    crate::files::TEST_DESTINATION.with_borrow_mut(|value| *value = Some(path.clone()));
    app.card_request(&ctx, target).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.card_job.is_some() {
        assert!(std::time::Instant::now() < deadline);
        app.tick_card_job(&ctx);
        std::thread::yield_now();
    }
    let (wav, channels) = ndms_import::decode(&path).unwrap();
    assert_eq!(
        (wav.sample_rate, channels, wav.frames.len()),
        (48_000, 1, 16)
    );
    assert!(wav.frames.iter().any(|v| v[0] != 0.));
    assert!(!app.dirty());
    let (_, mut editor, session) = capture();
    let mut target = editor.effect_request.take().unwrap();
    app.workspace.as_mut().unwrap().session = session;
    target.slot += 1;
    assert!(app.card_request(&ctx, target).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
