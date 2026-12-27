// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit};
use serde_json::json;

use super::*;

const SCREEN: egui::Vec2 = egui::vec2(1440.0, 1000.0);
const TRACKS: usize = 64;
const SCENES: usize = 8;
const MIXER_GAIN: &str = "Lead gain, linear multiplier value";
const MIXER_SEND: &str = "Lead to Room send gain";
const MODULAR_SEND: &str = "Room send gain";

struct Harness {
    ctx: Context,
    app: Desktop,
}

impl Harness {
    fn new() -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.0);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, vec![]);
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        let mut tracks: Vec<_> = (0..TRACKS - 1)
            .map(|track| {
                let slots: Vec<_> = (0..SCENES)
                    .map(|scene| json!({"scene": scene, "name": format!("Clip {track}-{scene}")}))
                    .collect();
                json!({"type": 1, "name": if track == 0 { "Lead".into() } else { format!("Track {}", track + 1) },
                       "volume": 1.0, "sessionSlots": slots})
            })
            .collect();
        tracks[0]["sends"] = json!([0.1, 0.0, 0.0, 0.0]);
        tracks.push(json!({"type": 2, "name": "Room", "returnIndex": 0}));
        manifest["tracks"] = json!(tracks);
        manifest["sceneCount"] = json!(SCENES);
        app.workspace = Some(Workspace::new(
            document.with_manifest(manifest).unwrap(),
            &ctx,
            false,
        ));
        Self { ctx, app }
    }

    fn frame(&mut self, event: Option<Event>) -> (egui::FullOutput, Duration) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            events: event.into_iter().collect(),
            ..Default::default()
        };
        let started = Instant::now();
        let mut frame = eframe::Frame::_new_kittest();
        let output = self.ctx.run(input, |ctx| {
            eframe::App::update(&mut self.app, ctx, &mut frame);
        });
        let primitives = self
            .ctx
            .tessellate(output.shapes.clone(), output.pixels_per_point);
        let elapsed = started.elapsed();
        assert!(
            !primitives.is_empty(),
            "desktop frame produced no paint primitives"
        );
        (output, elapsed)
    }
}

fn control<'a>(
    output: &'a egui::FullOutput,
    label: &str,
) -> (accesskit::NodeId, &'a accesskit::Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .expect("accessibility update")
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node)))
        .unwrap_or_else(|| panic!("control {label:?} is absent"))
}

fn widget_action(output: &egui::FullOutput, label: &str, value: Option<f64>) -> Event {
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target: control(output, label).0,
        action: if value.is_some() {
            accesskit::Action::SetValue
        } else {
            accesskit::Action::Click
        },
        data: value.map(accesskit::ActionData::NumericValue),
    })
}

fn paints_text(output: &egui::FullOutput, expected: &str, area: egui::Rect) -> bool {
    fn contains(shape: &egui::Shape, expected: &str, visible: egui::Rect) -> bool {
        match shape {
            egui::Shape::Text(text) => {
                text.galley.text() == expected
                    && !text.galley.elided
                    && visible.contains_rect(text.visual_bounding_rect())
            }
            egui::Shape::Vec(group) => group.iter().any(|shape| contains(shape, expected, visible)),
            _ => false,
        }
    }
    output
        .shapes
        .iter()
        .any(|shape| contains(&shape.shape, expected, area.intersect(shape.clip_rect)))
}

fn assert_number(output: &egui::FullOutput, label: &str, value: f64, painted: &str) {
    let (_, node) = control(output, label);
    assert_eq!(node.numeric_value(), Some(value), "{label}");
    let bounds = node.bounds().expect("number field bounds");
    let rect = egui::Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    );
    assert!(
        paints_text(output, painted, rect),
        "{label} did not paint {painted}"
    );
}

fn exercise(warmup: usize, samples: usize) -> [Vec<Duration>; 5] {
    let mut ui = Harness::new();
    let (arrangement, _) = ui.frame(None);
    let (session, _) = ui.frame(Some(widget_action(&arrangement, "Session", None)));
    ui.frame(Some(widget_action(&session, "Sends for Lead", None)));
    let (mut session, _) = ui.frame(None);
    assert_number(&session, MIXER_SEND, 0.1, "0.10");
    assert_number(&session, MIXER_GAIN, 1.0, "1.00 ×");
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN);
    let inspector = screen.with_min_x(SCREEN.x - 254.0);
    let mut timings = std::array::from_fn(|_| Vec::with_capacity(samples));

    for round in 0..warmup + samples {
        assert!(paints_text(&session, "Scene 8", screen));
        let send = if round % 2 == 0 { 0.25 } else { 0.50 };
        let gain = if round % 2 == 0 { 0.75 } else { 1.25 };
        let send_text = format!("{send:.2}");
        let gain_text = format!("{gain:.2} ×");

        let (session_send, session_elapsed) =
            ui.frame(Some(widget_action(&session, MIXER_SEND, Some(send))));
        assert!(paints_text(&session_send, "Scene 8", screen));
        assert_number(&session_send, MIXER_SEND, send, &send_text);

        let (modular, to_modular) = ui.frame(Some(widget_action(&session_send, "Modular", None)));
        assert!(paints_text(&modular, "Return sends", screen));
        assert!(!paints_text(&modular, "Scene 8", screen));
        assert_number(&modular, MODULAR_SEND, send, &send_text);

        let reverse_send = if round % 2 == 0 { 0.60 } else { 0.80 };
        let reverse_text = format!("{reverse_send:.2}");
        let (modular_send, modular_elapsed) = ui.frame(Some(widget_action(
            &modular,
            MODULAR_SEND,
            Some(reverse_send),
        )));
        assert_number(&modular_send, MODULAR_SEND, reverse_send, &reverse_text);
        assert_number(&modular_send, MIXER_SEND, reverse_send, &reverse_text);

        let (mixer, mixer_elapsed) =
            ui.frame(Some(widget_action(&modular_send, MIXER_GAIN, Some(gain))));
        assert_number(&mixer, MIXER_GAIN, gain, &gain_text);
        assert!(
            paints_text(&mixer, &gain_text, inspector),
            "Inspector did not paint {gain_text} on the frame that accepted the gain edit"
        );

        let to_session;
        (session, to_session) = ui.frame(Some(widget_action(&mixer, "Session", None)));
        assert!(paints_text(&session, "Scene 8", screen));
        assert!(!paints_text(&session, "Return sends", screen));
        assert_number(&session, MIXER_SEND, reverse_send, &reverse_text);
        assert_number(&session, MIXER_GAIN, gain, &gain_text);

        if round >= warmup {
            for (samples, elapsed) in timings.iter_mut().zip([
                session_elapsed,
                modular_elapsed,
                mixer_elapsed,
                to_modular,
                to_session,
            ]) {
                samples.push(elapsed);
            }
        }
    }
    timings
}

#[test]
fn parameter_edits_paint_consistent_values_in_the_desktop_views() {
    exercise(0, 2);
}

#[test]
#[ignore = "headless timing benchmark; run in release mode on an idle machine"]
fn p22_desktop_view_latency() {
    assert!(
        !std::hint::black_box(cfg!(debug_assertions)),
        "use cargo test --release"
    );
    let timings = exercise(5, 40);
    for ((label, limit_ms), mut samples) in [
        ("session_docked_mixer_send", 50),
        ("modular_send_and_mixer", 50),
        ("mixer_and_inspector_track_gain", 50),
        ("session_to_modular", 300),
        ("modular_to_session", 300),
    ]
    .into_iter()
    .zip(timings)
    {
        eprintln!(
            "{label} samples_us={:?}",
            samples.iter().map(Duration::as_micros).collect::<Vec<_>>()
        );
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        eprintln!(
            "tracks={TRACKS} scenes={SCENES} {label} headless_p95={p95:?} limit_ms={limit_ms}"
        );
        assert!(
            p95 < Duration::from_millis(limit_ms),
            "{label} p95 {p95:?} exceeds {limit_ms} ms"
        );
    }
}
