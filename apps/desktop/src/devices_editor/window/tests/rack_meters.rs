// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{self, Event, Modifiers, RawInput, Rect, epaint::ClippedShape};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{
        DeviceEditor, EffectRequest,
        tests::{test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
};

fn song(kind: i32, set: &[(usize, f32)]) -> ProjectSession {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(kind as u32)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for (index, value) in set {
        params[*index] = *value;
    }
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind,
            params,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let frames = (0..96_000)
        .map(|n| {
            let level = if n % 12_000 < 6_000 { 0.9 } else { 0.05 };
            let sample = |hz: f32| (n as f32 * hz * std::f32::consts::TAU / 48_000.0).sin();
            [level * sample(220.0), level * sample(330.0)]
        })
        .collect();
    let clip = PreparedAudio::stage(
        Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }),
        2,
    )
    .unwrap();
    let (doc, state) = ProjectDocument::new()
        .with_prepared_audio_asset(clip.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 0,
                "devices": [{"builtinKind": 5, "state": state}],
                "audioClips": [{"sample": clip.path(), "startBeat": 0, "lengthFrames": 96_000}]
            }]
        }))
        .unwrap(),
    )
}

/// The window of the only effect in the rack, over a graph the test runs by hand.
struct RackWindow {
    session: ProjectSession,
    ctx: egui::Context,
    editor: DeviceEditor,
    renderer: Renderer,
}

impl RackWindow {
    fn open(kind: i32) -> Self {
        Self::open_with(kind, &[])
    }

    fn open_with(kind: i32, set: &[(usize, f32)]) -> Self {
        let session = song(kind, set);
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let mut editor = DeviceEditor {
            device_meters: DeviceMeters::observe(&mut renderer, graph).unwrap(),
            ..Default::default()
        };
        let ctx = test_context();
        ctx.set_embed_viewports(true);
        {
            let manifest = session.document().manifest();
            let tracks = window::array(&manifest["tracks"]);
            let node = &tracks[0];
            let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
            editor.open_child(
                &ctx,
                window::find_card(&session, track, node, device).unwrap(),
                window::Chain {
                    session: &session,
                    track,
                    tracks,
                    node,
                    len: 1,
                    language: Language::English,
                },
                ChildOpen {
                    address: ChildAddress::Rack {
                        outer_chain: None,
                        chain: 0,
                        stage: DeviceKind::Audio,
                        slot: 0,
                    },
                    mode: PageMode::Gui,
                },
            );
        }
        let mut window = Self {
            session,
            ctx,
            editor,
            renderer,
        };
        for _ in 0..3 {
            window.draw(vec![]);
        }
        window
    }

    fn settle(&mut self) {
        for _ in 0..30 {
            self.draw(vec![]);
        }
    }

    fn draw(&mut self, events: Vec<Event>) -> Vec<ClippedShape> {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 850.0));
        let input = RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut commands = vec![];
        let output = self.ctx.run(input, |ctx| {
            self.editor.show_window(
                ctx,
                &self.session,
                Language::English,
                false,
                &mut commands,
                |_, _| {},
            )
        });
        output.shapes
    }

    fn play(&mut self, frames: usize) {
        self.renderer.process(&mut vec![[0.0; 2]; frames]);
    }

    fn click(&mut self, button: &str) {
        let pos = text_position(&self.draw(vec![]), button);
        let pointer = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.draw(vec![
            Event::PointerMoved(pos),
            pointer(true),
            pointer(false),
        ]);
    }

    fn scope(&self) -> Vec<f32> {
        let rack = self
            .renderer
            .rack_readback(
                ndms_engine::NodeId::Track(0),
                ndms_engine::RackAddress::Audio(0),
            )
            .unwrap();
        let mut scope = vec![0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
        let count = rack.effect(0, 0).unwrap().read_scope(&mut scope);
        scope.truncate(count);
        scope
    }
}

#[test]
fn every_rack_effect_window_follows_the_running_effect() {
    let mut frozen = Vec::new();
    for kind in (0..=30).filter(|kind| !matches!(kind, 5 | 15 | 20 | 28)) {
        let mut window = RackWindow::open(kind);
        if kind == 12 {
            window.click("Spectrum");
        }
        window.settle();
        let still = format!("{:?}", window.draw(vec![]));
        assert_eq!(format!("{:?}", window.draw(vec![])), still, "kind {kind}");
        let moved = (0..40).any(|_| {
            window.play(2_000);
            std::thread::sleep(std::time::Duration::from_millis(5));
            format!("{:?}", window.draw(vec![])) != still
        });
        if !moved {
            frozen.push(kind);
        }
    }
    assert_eq!(frozen, [0; 0]);

    let mut chamber = RackWindow::open(20);
    chamber.click("Mix");
    chamber.play(2_000);
    assert!(format!("{:?}", chamber.draw(vec![])).contains("Latency 0 smp"));
}

#[test]
fn rack_effect_windows_command_the_running_effect() {
    for (kind, button) in [
        (0, "Reset"),
        (3, "Clear loop"),
        (7, "Restart"),
        (8, "Reset wear"),
        (9, "Restart"),
        (12, "Reset"),
        (14, "Reset peaks"),
        (16, "Reset"),
        (18, "Reset"),
        (19, "Reset meters"),
        (23, "Restart"),
        (24, "Restart"),
        (25, "Restart"),
    ] {
        let after = |click: bool| {
            let mut window = RackWindow::open(kind);
            // The tone turns quiet at 42,000 frames, so a held peak stands above the signal.
            window.play(43_000);
            if click {
                if kind == 8 {
                    window.click("Wear");
                }
                window.click(button);
            }
            window.play(500);
            window.scope()
        };
        let [left_alone, commanded] = [false, true].map(|click| {
            // Processor load and wall-clock analysis differ from run to run.
            let runs = [after(click), after(click)];
            let [first, second] = &runs;
            assert!(!first.is_empty(), "kind {kind}");
            first
                .iter()
                .zip(second)
                .map(|(first, second)| (first == second).then_some(*first))
                .collect::<Vec<_>>()
        });
        assert!(
            left_alone
                .iter()
                .zip(&commanded)
                .any(|(left_alone, commanded)| left_alone
                    .zip(*commanded)
                    .is_some_and(|(left_alone, commanded)| left_alone != commanded)),
            "kind {kind}: {button} changed nothing"
        );
    }
}

#[test]
fn a_rack_lens_exports_the_window_it_captured() {
    let [scope_mode, cursors] = [(0, 0.5), (25, 1.0)];
    let mut window = RackWindow::open_with(22, &[scope_mode, cursors]);
    window.play(20_000);
    window.click("Export WAV");
    let target = window.editor.effect_request.take().unwrap();
    let EffectRequest::ExportMono(name, rate, samples) = target.request else {
        panic!("the export must reach the application");
    };
    assert_eq!((name, rate), ("Nota Lens capture.wav", 48_000));
    assert!(samples.iter().any(|sample| sample.abs() > 0.1));
}
