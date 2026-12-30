// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit};
use ndms_engine::{MixerPeaks, Renderer};
use ndms_realtime::{GraphStamp, SessionOutcome};
use serde_json::json;

use super::*;

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
mod live_routing;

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
        Self::from_document(document.with_manifest(manifest).unwrap())
    }

    fn from_document(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| style.animation_time = 0.0);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        Self { ctx, app }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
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
    node_action(control(output, label).0, value)
}

fn node_action(target: accesskit::NodeId, value: Option<f64>) -> Event {
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target,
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

fn assert_mixer_send(output: &egui::FullOutput, label: &str, value: f64) {
    assert_number(output, label, value, &format!("{:.0}%", value * 100.0));
}

fn exercise(warmup: usize, samples: usize) -> [Vec<Duration>; 5] {
    let mut ui = Harness::new();
    let (arrangement, _) = ui.frame(None);
    let (session, _) = ui.frame(Some(widget_action(&arrangement, "Session", None)));
    ui.frame(Some(widget_action(&session, "Sends for Lead", None)));
    let (mut session, _) = ui.frame(None);
    assert_mixer_send(&session, MIXER_SEND, 0.1);
    // NotaNum.cs 52 writes no sign at 0 dB.
    assert_number(&session, MIXER_GAIN, 1.0, "0.0 dB");
    // The rows keep 58 points above the mixer, so the last one is scrolled to
    // (SessionView.cs:40, SessionView.Axis.cs:99, 111).
    let row = control(&session, "Launch Scene 1").1.bounds().unwrap();
    ui.frame(Some(Event::PointerMoved(egui::pos2(
        row.x0.midpoint(row.x1) as f32,
        row.y0.midpoint(row.y1) as f32,
    ))));
    ui.frame(Some(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0., -2000.),
        modifiers: egui::Modifiers::NONE,
    }));
    for _ in 0..20 {
        ui.frame(None);
    }
    (session, _) = ui.frame(Some(Event::PointerGone));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN);
    let inspector = screen.with_min_x(SCREEN.x - 254.0);
    let mut timings = std::array::from_fn(|_| Vec::with_capacity(samples));

    for round in 0..warmup + samples {
        assert!(paints_text(&session, "Scene 8", screen));
        let send = if round % 2 == 0 { 0.25 } else { 0.50 };
        let (gain, db) = if round % 2 == 0 {
            (0.75, "−2.5 dB")
        } else {
            (1.25, "+1.9 dB")
        };
        let send_text = format!("{send:.2}");
        let gain_text = format!("{gain:.2} ×");

        let (session_send, session_elapsed) =
            ui.frame(Some(widget_action(&session, MIXER_SEND, Some(send))));
        assert!(paints_text(&session_send, "Scene 8", screen));
        assert_mixer_send(&session_send, MIXER_SEND, send);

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
        assert_mixer_send(&modular_send, MIXER_SEND, reverse_send);

        let (mixer, mixer_elapsed) =
            ui.frame(Some(widget_action(&modular_send, MIXER_GAIN, Some(gain))));
        assert_number(&mixer, MIXER_GAIN, gain, db);
        assert!(
            paints_text(&mixer, &gain_text, inspector),
            "Inspector did not paint {gain_text} on the frame that accepted the gain edit"
        );

        let to_session;
        (session, to_session) = ui.frame(Some(widget_action(&mixer, "Session", None)));
        assert!(paints_text(&session, "Scene 8", screen));
        assert!(!paints_text(&session, "Return sends", screen));
        assert_mixer_send(&session, MIXER_SEND, reverse_send);
        assert_number(&session, MIXER_GAIN, gain, db);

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

fn graph(session: &ProjectSession) -> (Renderer, std::sync::Arc<MixerPeaks>, GraphStamp) {
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let meters = renderer.observe_track_peaks();
    meters.take();
    let stamp = session.stamp();
    let stamp = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    (renderer, meters, stamp)
}

fn assert_mixer_peaks(ui: &Harness, levels: &[[f32; 2]], main: [f32; 2]) {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let workspace = ui.app.workspace.as_ref().unwrap();
    let mixer_levels: Vec<_> = levels
        .iter()
        .map(|&peak| {
            Some(ndms_engine::MixerLevel {
                peak,
                ..Default::default()
            })
        })
        .collect();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |panel| {
                mixer::show(
                    panel,
                    &workspace.song,
                    &workspace.session,
                    workspace.selected_track(),
                    (
                        &mixer_levels,
                        Some(ndms_engine::MixerLevel {
                            peak: main,
                            ..Default::default()
                        }),
                    ),
                    true,
                );
            });
        },
    );
    let bars: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(bar)
                if bar.rect.height() == 5.0 && shape.clip_rect.contains_rect(bar.rect) =>
            {
                Some(bar)
            }
            _ => None,
        })
        .collect();
    let well = theme::role_color("Well", theme::color(theme::WELL));
    let zones = [
        theme::role_color("MeterSafe", theme::GREEN),
        theme::role_color("MeterHot", theme::WARNING),
        theme::role_color("MeterOver", theme::DANGER),
    ];
    let mut rails: Vec<_> = bars.iter().filter(|bar| bar.fill == well).collect();
    rails.sort_by(|a, b| {
        a.rect
            .left()
            .total_cmp(&b.rect.left())
            .then_with(|| a.rect.top().total_cmp(&b.rect.top()))
    });
    assert_eq!(rails.len(), 2 * levels.len());
    for (rail, peak) in rails.into_iter().zip(levels.iter().flatten().copied()) {
        let width: f32 = bars
            .iter()
            .filter(|bar| rail.rect.contains_rect(bar.rect) && zones.contains(&bar.fill))
            .map(|bar| bar.rect.width())
            .sum();
        let db = 20.0 * peak.log10();
        let fraction = ((db + 60.0) / 66.0).clamp(0.0, 1.0);
        if fraction == 0.0 {
            assert_eq!(width, 0.0, "a silent strip painted a meter fill");
        } else {
            assert!((width - rail.rect.width() * fraction).abs() < 0.01);
        }
    }
}

#[test]
fn modular_destination_move_reaches_mixer_and_held_session_audio_through_undo() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 0.0625},
            "tracks": [
                {"type": 1, "name": "Lead", "mainOutput": -1, "volume": 0.25,
                 "instrument": {"kind": 0}, "sends": [0.75, 0, 0, 0],
                 "sendPre": [true, false, false, false],
                 "sessionSlots": [{"scene": 0, "lengthBeats": 2, "launchMode": 1,
                                   "notes": [{"pitch": 60, "start": 0, "length": 1, "velocity": 0.8}]}]},
                {"type": 2, "name": "Room", "returnIndex": 0, "pan": -1},
                {"type": 2, "name": "Echo", "returnIndex": 1, "pan": 1}
            ]
        }))
        .unwrap();
    let mut ui = Harness::from_document(document);
    let mut published = ui.session().document().clone();
    let (renderer, levels, stamp) = graph(ui.session());
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
    control.play();
    control.queue_scene(stamp, 0).unwrap();
    let mut pcm = [[0.0; 2]; 512];

    let assert_route = |ui: &Harness,
                        pcm: &[[f32; 2]],
                        levels: &MixerPeaks,
                        snapshot: ndms_realtime::Snapshot,
                        channel: usize| {
        assert_eq!(snapshot.active_scene, Some(0));
        assert!(pcm.iter().any(|sample| sample[channel].abs() > 0.01));
        assert!(pcm.iter().all(|sample| sample[1 - channel].abs() < 0.0001));
        let track_peaks = levels.take();
        assert!(track_peaks[1 + channel][channel] > 0.01);
        assert_eq!(track_peaks[2 - channel], [0.0; 2]);
        assert_eq!(track_peaks[1 + channel], snapshot.peak);
        assert_mixer_peaks(ui, &track_peaks, snapshot.peak);
    };

    audio.process(&mut pcm);
    assert_route(&ui, &pcm, &levels, control.snapshot(), 0);
    let (arrangement, _) = ui.frame(None);
    let (mut modular, _) = ui.frame(Some(widget_action(&arrangement, "Modular", None)));
    if !paints_text(
        &modular,
        "A · Room",
        egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN),
    ) {
        (modular, _) = ui.frame(None);
    }
    let (picker, _) = modular
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == accesskit::Role::ComboBox && node.value() == Some("A · Room")
        })
        .expect("Modular send destination picker");
    ui.frame(Some(node_action(*picker, None)));
    let (popup, _) = ui.frame(None);
    let (echo, _) = popup
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some("Echo") && node.bounds().is_some_and(|bounds| bounds.y1 < 600.0)
        })
        .expect("Echo option in the Modular send destination picker");
    let routing = RoutingEdit::before(ui.session());
    ui.frame(Some(node_action(*echo, None)));
    assert!(Desktop::classify_edit(Some(routing), ui.session()) == GraphChange::Edit);

    let assert_sends = |ui: &mut Harness, room: f64, echo: f64| {
        let (frame, _) = ui.frame(None);
        assert_number(&frame, MODULAR_SEND, room, &format!("{room:.2}"));
        assert_number(&frame, "Echo send gain", echo, &format!("{echo:.2}"));
        ui.frame(Some(widget_action(&frame, "Sends for Lead", None)));
        let (mixer, _) = ui.frame(None);
        assert_mixer_send(&mixer, MIXER_SEND, room);
        assert_mixer_send(&mixer, "Lead to Echo send gain", echo);
        ui.frame(Some(widget_action(&mixer, "Sends for Lead", None)));
    };
    assert_sends(&mut ui, 0.0, 0.75);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["sendPre"],
        json!([false, true, false, false])
    );

    let (renderer, levels, stamp) = graph(ui.session());
    let previous = control.snapshot().position;
    let map = ndms_engine::GraphMap::in_place(&published, ui.session().document());
    published = ui.session().document().clone();
    control.publish_edit(stamp, renderer, map).unwrap();
    audio.process(&mut pcm);
    assert_eq!(control.snapshot().stamp, stamp);
    assert_eq!(control.snapshot().position, previous + pcm.len() as u64);
    assert_route(&ui, &pcm, &levels, control.snapshot(), 1);

    let routing = RoutingEdit::before(ui.session());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(Desktop::classify_edit(Some(routing), ui.session()) == GraphChange::Edit);
    assert!(!ui.session().can_undo());
    assert_sends(&mut ui, 0.75, 0.0);
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["sendPre"],
        json!([true, false, false, false])
    );
    let (renderer, levels, stamp) = graph(ui.session());
    let map = ndms_engine::GraphMap::in_place(&published, ui.session().document());
    control.publish_edit(stamp, renderer, map).unwrap();
    audio.process(&mut pcm);
    assert_route(&ui, &pcm, &levels, control.snapshot(), 0);

    let release = control.release_slot(stamp, 0, 0).unwrap();
    for _ in 0..12 {
        audio.process(&mut pcm);
        levels.take();
    }
    assert!(
        std::iter::from_fn(|| control.poll_session_receipt()).any(|receipt| {
            receipt.id == release
                && matches!(
                    receipt.outcome,
                    SessionOutcome::SlotReleased {
                        track: 0,
                        scene: 0,
                        frame: Some(_)
                    }
                )
        })
    );
    audio.process(&mut pcm);
    assert_eq!(pcm, [[0.0; 2]; 512]);
    assert_eq!(control.snapshot().peak, [0.0; 2]);
    let silent = levels.take();
    assert_eq!(silent, vec![[0.0; 2]; 3]);
    assert_mixer_peaks(&ui, &silent, [0.0; 2]);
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
