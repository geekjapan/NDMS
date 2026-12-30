// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

use eframe::egui::{
    CentralPanel, Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Shape, pos2, vec2,
};
use ndms_engine::{ExternalMidiOutput, Renderer};
use ndms_midi::{LaneOutput, MidiEvent, MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use super::{WELL, array, lane_value, point};
use crate::arrangement::Selection;
use crate::editor::{Editor, Page};
use crate::playback::piano_preview::{PianoPreview, Request};
use crate::song::{Assets, Song};

struct Harness {
    ctx: Context,
    session: ProjectSession,
    editor: Editor,
}

impl Harness {
    fn new(automation: Value, instrument: u8) -> Self {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "name": "Test", "type": 1, "volume": 0.5,
            "instrument": {"kind": instrument},
            "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": [
                {"start": 0, "length": 4, "pitch": 60, "velocity": 0.85}
            ]}],
            "automation": automation,
        }]);
        let ctx = Context::default();
        crate::theme::install(&ctx);
        Self {
            ctx,
            session: ProjectSession::new(document.with_manifest(manifest).unwrap()),
            editor: Editor {
                page: Page::Automation,
                ..Editor::default()
            },
        }
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> (FullOutput, Vec<Command>) {
        let assets = Assets::load(self.session.document(), &self.ctx);
        let song = Song::read(&self.session, &assets);
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 460.0))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    commands = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &assets,
                        Some(Selection {
                            track: song.tracks[0].id,
                            clip: Some(0),
                        }),
                        0.0,
                    );
                });
            },
        );
        (output, commands)
    }

    fn pointer(
        &mut self,
        pos: Pos2,
        pressed: bool,
        modifiers: Modifiers,
    ) -> (FullOutput, Vec<Command>) {
        self.frame(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ],
            modifiers,
        )
    }

    fn drag(&mut self, pos: Pos2, modifiers: Modifiers) -> FullOutput {
        let (output, edits) = self.frame(vec![Event::PointerMoved(pos)], modifiers);
        assert!(edits.is_empty());
        output
    }

    fn click(&mut self, pos: Pos2) -> FullOutput {
        assert!(self.pointer(pos, true, Modifiers::NONE).1.is_empty());
        let (output, commands) = self.pointer(pos, false, Modifiers::NONE);
        assert!(commands.is_empty());
        output
    }

    fn select(&mut self, rect: Rect) {
        let start = pos2(rect.left() + rect.width() / 4.0, rect.center().y);
        let end = pos2(rect.right() - rect.width() / 4.0, rect.center().y);
        assert!(self.pointer(start, true, Modifiers::SHIFT).1.is_empty());
        self.drag(end, Modifiers::SHIFT);
        let (output, commands) = self.pointer(end, false, Modifiers::SHIFT);
        assert!(commands.is_empty());
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(mark) if mark.fill == band(0x30)
                && (mark.rect.left() - start.x).abs() < 0.1
                && (mark.rect.right() - end.x).abs() < 0.1)
        }));
    }

    fn escape(&mut self) {
        let (_, commands) = self.frame(
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        assert!(commands.is_empty());
    }

    fn lane(&self, index: usize) -> &Value {
        &self.session.document().manifest()["tracks"][0]["automation"][index]["points"]
    }

    fn stamp(&self) -> ndms_session::Stamp {
        self.session.stamp()
    }
}

struct PreviewPlayer {
    control: Control,
    audio: AudioEndpoint,
    preview: PianoPreview,
    frames: [[f32; 2]; 128],
}

impl PreviewPlayer {
    fn new(harness: &Harness, renderer: Renderer) -> Self {
        let stamp = harness.stamp();
        let (mut control, audio) = connect(
            renderer,
            GraphStamp {
                revision: stamp.revision,
                generation: stamp.generation,
            },
        );
        control.seek_beat(2.0);
        control.play();
        Self {
            control,
            audio,
            preview: PianoPreview::default(),
            frames: [[0.0; 2]; 128],
        }
    }

    fn block(&mut self, harness: &Harness) -> &[[f32; 2]] {
        let request = harness
            .editor
            .automation_preview(harness.stamp())
            .and_then(|preview| Request::automation(&harness.session, preview));
        self.preview
            .update(&harness.ctx, Some(&mut self.control), request)
            .unwrap();
        self.audio.process(&mut self.frames);
        &self.frames
    }

    fn until(&mut self, harness: &Harness, observed: impl Fn(&[[f32; 2]]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !observed(self.block(harness)) {
            self.control.seek_beat(2.0);
            assert!(
                Instant::now() < deadline,
                "drag preview did not reach playback"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// The first track's controller lanes on the wire, for calls of `call` frames at 32,768 Hz.
fn lane_events(timeline: &MidiTimeline, frames: u32, call: usize) -> Vec<(u32, MidiEventKind)> {
    let mut lanes = LaneOutput::new(1);
    let mut events = Vec::with_capacity(16);
    let mut wire = Vec::new();
    for start in (0..frames).step_by(call) {
        events.clear();
        // 120 BPM puts a beat on every 16,384th frame.
        let beat = f64::from(start) / 16_384.0;
        assert!(lanes.send(timeline, 0, (0, beat), &mut events));
        for event in &events {
            assert_eq!((event.track, event.channel), (0, 0));
            wire.push((start, event.kind.with_wire_controller()));
        }
    }
    wire
}

// ArrangementView.AutoRangeMove.cs:30-31
fn band(alpha: u8) -> eframe::egui::Color32 {
    crate::theme::ink(0x4CC2B0).gamma_multiply_u8(alpha)
}

fn plot(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect)
                if rect.fill == crate::theme::color(WELL) && rect.rect.height() > 100.0 =>
            {
                Some(rect.rect.shrink2(vec2(6.0, 4.0)))
            }
            _ => None,
        })
        .unwrap()
}

fn text(output: &FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing visible text {label:?}"))
}

fn choose_controller(harness: &mut Harness, label: &str) -> Rect {
    let output = harness.frame(vec![], Modifiers::NONE).0;
    harness.click(text(&output, "MIDI controllers"));
    let menu = harness.frame(vec![], Modifiers::NONE).0;
    harness.click(text(&menu, label));
    let output = harness.frame(vec![], Modifiers::NONE).0;
    text(&output, label);
    plot(&output)
}

fn points(data: &Value) -> Vec<super::Point> {
    array(data)
        .iter()
        .map(|row| {
            point(
                row["beat"].as_f64().unwrap(),
                row["value"].as_f64().unwrap(),
                row["curve"].as_f64().unwrap(),
            )
            .unwrap()
        })
        .collect()
}

#[test]
fn selected_volume_moves_vertically_with_fine_preview_escape_and_one_undo() {
    let mut harness = Harness::new(
        json!([
            {"target":0,"points":[
                {"beat":0.0,"value":0.25,"curve":0.6},
                {"beat":2.0,"value":0.5,"curve":-0.5},
                {"beat":4.0,"value":0.75,"curve":0.0}
            ]},
            {"target":1,"points":[{"beat":2.0,"value":-0.5,"curve":0.0}]},
        ]),
        0,
    );
    let before = harness.lane(0).clone();
    let pan = harness.lane(1).clone();
    let stamp = harness.stamp();
    let (output, _) = harness.frame(vec![], Modifiers::NONE);
    let rect = plot(&output);
    harness.select(rect);
    let start = rect.center();
    let moved = start - vec2(32.0, rect.height() / 4.0);
    let fine = moved - vec2(19.0, rect.height() / 4.0);

    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    let preview = harness.drag(moved, Modifiers::NONE);
    text(&preview, "+25 %");
    assert_eq!(harness.lane(0), &before);
    harness.escape();
    assert!(harness.pointer(moved, false, Modifiers::NONE).1.is_empty());
    assert_eq!(harness.stamp(), stamp);
    assert!(!harness.session.can_undo());

    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    harness.drag(moved, Modifiers::NONE);
    let preview = harness.drag(fine, Modifiers::SHIFT);
    text(&preview, "+31 %");
    let y = rect.bottom() - rect.height() * 1.125 / 2.0;
    assert!(preview.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Circle(dot) if
            (dot.center.x - rect.center().x).abs() < 0.1 && (dot.center.y - y).abs() < 0.1)
    }));
    let (_, commands) = harness.pointer(fine, false, Modifiers::SHIFT);
    assert!(!commands.is_empty());
    harness.session.apply(stamp, &commands).unwrap();
    let updated = harness.lane(0).clone();
    assert!(
        array(&updated)
            .iter()
            .any(|p| p["beat"] == 2.0 && p["value"] == 1.125)
    );
    for beat in [0.0, 0.25, 0.5, 0.95, 3.05, 3.5, 4.0] {
        assert!(
            (lane_value(&points(&updated), beat) - lane_value(&points(&before), beat)).abs()
                < 1e-10
        );
    }
    assert_eq!(harness.lane(1), &pan);
    assert_eq!(harness.stamp().revision, stamp.revision + 1);
    harness.session.undo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());
    harness.session.redo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &updated);

    harness.frame(vec![], Modifiers::NONE);
    let beyond = start - vec2(0.0, rect.height());
    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    harness.drag(beyond, Modifiers::NONE);
    let (_, commands) = harness.pointer(beyond, false, Modifiers::NONE);
    harness.session.apply(harness.stamp(), &commands).unwrap();
    let repeated = points(harness.lane(0));
    assert_eq!(repeated.len(), array(&updated).len());
    let after = points(&updated);
    let high = lane_value(&after, 3.0);
    assert_eq!(lane_value(&repeated, 3.0), 2.0);
    assert!((lane_value(&repeated, 2.0) - (1.125 + 2.0 - high)).abs() < 1e-10);

    let click_pos = start + vec2(58.0, 25.0);
    let click = |pressed| Event::PointerButton {
        pos: click_pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let (output, commands) = harness.frame(
        vec![Event::PointerMoved(click_pos), click(true), click(false)],
        Modifiers::NONE,
    );
    assert!(commands.is_empty());
    assert!(!output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(mark) if [band(0x30), band(0x45)].contains(&mark.fill)
            && mark.rect.height() > 100.0)
    }));
}

#[test]
fn selected_sustain_moves_a_whole_level_and_schedules_exact_switch_events() {
    let mut harness = Harness::new(
        json!([
            {"target":7,"paramIndex":64,"points":[
                {"beat":0.0,"value":0.25,"curve":0.0},
                {"beat":4.0,"value":0.75,"curve":0.0}
            ]},
        ]),
        19,
    );
    let rect = choose_controller(&mut harness, "Sustain · CC 64");
    harness.select(rect);
    let press = rect.center();
    let near = press - vec2(0.0, rect.height() / 4.0);
    let high = press - vec2(0.0, rect.height() * 0.75);
    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    harness.drag(near, Modifiers::NONE);
    assert!(harness.pointer(near, false, Modifiers::NONE).1.is_empty());
    assert!(!harness.session.can_undo());

    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    let preview = harness.drag(high, Modifiers::NONE);
    text(&preview, "+1 level");
    let before = harness.lane(0).clone();
    let mut renderer = Renderer::prepare(harness.session.document(), 32_768.0).unwrap();
    let last_pedal = Arc::new(AtomicU8::new(0));
    struct Pedal(Arc<AtomicU8>);
    impl ExternalMidiOutput for Pedal {
        fn submit(&mut self, events: &[MidiEvent], _: f64) {
            for event in events {
                if let MidiEventKind::ControlChange {
                    controller: 64,
                    value,
                } = event.kind.with_wire_controller()
                {
                    self.0.store(value, Ordering::Relaxed);
                }
            }
        }
        fn flush(&mut self) {}
    }
    assert!(renderer.connect_external_midi(0, Box::new(Pedal(Arc::clone(&last_pedal)))));
    let mut player = PreviewPlayer::new(&harness, renderer);
    player.until(&harness, |_| last_pedal.load(Ordering::Relaxed) == 127);
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());
    harness.escape();
    player.block(&harness);
    // Beat 2 is halfway from 0.25 to 0.75. Nota interpolates a pedal lane too
    // (AutomationTypes.cpp:11-26).
    assert_eq!(last_pedal.load(Ordering::Relaxed), 64);
    assert!(harness.pointer(high, false, Modifiers::NONE).1.is_empty());

    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    harness.drag(high, Modifiers::NONE);
    let (_, commands) = harness.pointer(high, false, Modifiers::NONE);
    harness.session.apply(harness.stamp(), &commands).unwrap();
    let running = MidiTimeline::prepare(
        harness.session.document(),
        &harness.session.playback_tempo().unwrap(),
        32_768,
    )
    .unwrap();
    let events = lane_events(&running, 65_537, 16);
    let pedal = |value| MidiEventKind::ControlChange {
        controller: 64,
        value,
    };
    // Nota reads the lane where a call begins and sends only what changed
    // (RenderMidiAndSynth.cpp:714-727). It interpolates a pedal like any other lane
    // (AutomationTypes.cpp:11-26), so the last level climbs to 0.75.
    assert_eq!(
        events[..3],
        [(0, pedal(32)), (16_384, pedal(127)), (49_168, pedal(32))]
    );
    assert_eq!(events.last(), Some(&(65_536, pedal(95))));
    assert!(events[3..].windows(2).all(|pair| {
        let level = |kind| (0..=127).find(|&value| pedal(value) == kind).unwrap();
        pair[0].0 > 49_168 && level(pair[0].1) <= level(pair[1].1)
    }));
    harness.session.undo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());
}

#[test]
fn rolling_playback_auditions_volume_and_pan_then_escape_restores_the_lane() {
    let peak = |frames: &[[f32; 2]], channel| -> f32 {
        frames
            .iter()
            .map(|frame| f32::abs(frame[channel]))
            .fold(0.0, f32::max)
    };

    for (lane, volume, channel) in [("Volume", 0.0, 0), ("Pan", 0.5, 1)] {
        let mut harness = Harness::new(
            json!([
                {"target":0,"points":[{"beat":0.0,"value":volume},{"beat":4.0,"value":volume}]},
                {"target":1,"points":[{"beat":0.0,"value":-1.0},{"beat":4.0,"value":-1.0}]}
            ]),
            0,
        );
        let renderer = Renderer::prepare(harness.session.document(), 48_000.0).unwrap();
        let mut player = PreviewPlayer::new(&harness, renderer);

        let (output, _) = harness.frame(vec![], Modifiers::NONE);
        let output = harness.click(text(&output, lane));
        let rect = plot(&output);
        let stamp = harness.stamp();
        assert_eq!(peak(player.block(&harness), channel), 0.0);
        harness.select(rect);
        let press = rect.center();
        let moved = press - vec2(0.0, rect.height() * 0.75);
        assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
        harness.drag(moved, Modifiers::NONE);
        player.until(&harness, |frames| peak(frames, channel) > 0.01);

        harness.drag(press, Modifiers::NONE);
        assert_eq!(peak(player.block(&harness), channel), 0.0);
        harness.drag(moved, Modifiers::NONE);
        player.until(&harness, |frames| peak(frames, channel) > 0.01);

        harness.escape();
        assert_eq!(peak(player.block(&harness), channel), 0.0);
        assert!(harness.pointer(moved, false, Modifiers::NONE).1.is_empty());
        assert_eq!(harness.stamp(), stamp);
        assert!(!harness.session.can_undo());

        let track = harness.session.track_id(0).unwrap();
        let manual = if lane == "Volume" {
            Command::SetVolume { track, value: 0.0 }
        } else {
            Command::SetPan { track, value: -1.0 }
        };
        harness.session.apply_manual(stamp, &[manual]).unwrap();
        let renderer =
            Renderer::prepare(&harness.session.playback_document().unwrap(), 48_000.0).unwrap();
        let mut player = PreviewPlayer::new(&harness, renderer);
        assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
        harness.drag(moved, Modifiers::NONE);
        for _ in 0..8 {
            assert_eq!(peak(player.block(&harness), channel), 0.0);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

mod midi_targets;
