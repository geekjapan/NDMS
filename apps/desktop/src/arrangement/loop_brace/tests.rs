// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Workspace};
use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use ndms_transport::Transport;
use serde_json::json;

struct Harness {
    app: Desktop,
    ctx: Context,
    time: f64,
}

impl Harness {
    fn new(doc: ProjectDocument, fixed: u8) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        let mut workspace = Workspace::new(doc, &ctx, false);
        workspace.arrangement.pixels_per_beat = 48.0;
        app.settings.current.arrangement_grid =
            serde_json::from_value(json!({"auto":false,"fixed":fixed})).unwrap();
        workspace.arrangement.grid_settings = app.settings.current.arrangement_grid;
        app.workspace = Some(workspace);
        Self {
            app,
            ctx,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> FullOutput {
        self.time += 0.02;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 940.0))),
            time: Some(self.time),
            events,
            modifiers,
            ..Default::default()
        };
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        self.ctx.run(input, |ctx| {
            let mut deferred = Vec::new();
            self.app.shortcuts(ctx, &mut deferred);
            let mut actions = Vec::new();
            self.app.draw(ctx, &mut actions);
            for action in actions.into_iter().chain(deferred) {
                self.app.dispatch(action, ctx);
            }
        })
    }

    fn control(&mut self, label: &str) -> Rect {
        bounds(&self.frame(vec![], Modifiers::NONE), label)
    }

    fn click(&mut self, pos: Pos2, button: PointerButton, modifiers: Modifiers) -> FullOutput {
        self.frame(
            vec![
                Event::PointerMoved(pos),
                pointer(pos, button, true, modifiers),
            ],
            modifiers,
        );
        self.frame(vec![pointer(pos, button, false, modifiers)], modifiers)
    }

    fn move_drag(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) -> FullOutput {
        self.frame(
            vec![
                Event::PointerMoved(from),
                pointer(from, PointerButton::Primary, true, modifiers),
            ],
            modifiers,
        );
        self.frame(vec![Event::PointerMoved(to)], modifiers)
    }

    fn release(&mut self, at: Pos2, modifiers: Modifiers) {
        self.frame(
            vec![pointer(at, PointerButton::Primary, false, modifiers)],
            modifiers,
        );
    }

    fn drag(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        self.move_drag(from, to, modifiers);
        self.release(to, modifiers);
    }

    fn keyboard_loop(&mut self, repeat: bool) {
        self.frame(
            vec![key(Key::L, true, repeat, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
    }

    fn release_loop_key(&mut self) {
        self.frame(
            vec![key(Key::L, false, false, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn region(&self) -> (bool, f64, f64) {
        let tr = &self.session().document().manifest()["transport"];
        (
            tr["loopOn"].as_bool().unwrap_or_default(),
            tr["loopStart"].as_f64().unwrap_or_default(),
            tr["loopEnd"].as_f64().unwrap_or_default(),
        )
    }
}

fn bounds(output: &FullOutput, label: &str) -> Rect {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let node = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label));
    let rect = node
        .unwrap_or_else(|| panic!("missing {label}"))
        .1
        .bounds()
        .unwrap();
    Rect::from_min_max(
        pos2(rect.x0 as f32, rect.y0 as f32),
        pos2(rect.x1 as f32, rect.y1 as f32),
    )
}

fn pointer(pos: Pos2, button: PointerButton, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    }
}

fn key(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat,
        modifiers,
    }
}

fn fixture() -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] =
        json!([{"bar":0,"numerator":4,"denominator":4},{"bar":1,"numerator":7,"denominator":8}]);
    manifest["tracks"] = json!([
        {"type":1,"name":"Synth","midiClips":[
            {"name":"First","startBeat":1.3,"lengthBeats":1.0,"notes":[]},
            {"name":"Second","startBeat":7.7,"lengthBeats":2.0,"notes":[]}
        ]}
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn f0142_brace_previews_then_commits_one_meter_snapped_edit_and_keeps_seek() {
    let mut ui = Harness::new(fixture(), 5);
    let ruler = ui.control("Seek using time ruler");
    let at = |beat: f32| pos2(ruler.left() + 48.0 * beat, ruler.center().y);
    let click = PointerButton::Primary;
    ui.click(at(2.25), click, Modifiers::NONE);
    assert_eq!(ui.app.playback.beat, 2.25);
    assert!(!ui.session().can_undo());

    let preview = ui.move_drag(at(1.8), at(8.0), Modifiers::NONE);
    assert!(preview.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(rect) if rect.rect.left() == at(0.0).x
            && rect.rect.right() == at(7.5).x
            && rect.rect.top() == ruler.top()
    )));
    assert_eq!(ui.region(), (false, 0.0, 0.0));
    assert_eq!(ui.app.playback.beat, 2.25);
    ui.release(at(8.0), Modifiers::NONE);
    assert_eq!(ui.region(), (true, 0.0, 7.5));
    // The loop is no step to undo (EngineTransport.cpp:191-202).
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.region(), (true, 0.0, 7.5));

    ui.drag(at(0.0), at(4.4), Modifiers::NONE);
    assert_eq!(ui.region(), (true, 4.0, 7.5));
    ui.drag(at(7.5), at(11.05), Modifiers::NONE);
    assert_eq!(ui.region(), (true, 4.0, 11.0));

    ui.time += 0.5;
    ui.click(at(6.0), click, Modifiers::NONE);
    ui.click(at(6.0), click, Modifiers::NONE);
    assert_eq!(ui.region(), (false, 4.0, 11.0));
    ui.drag(at(11.0), at(10.625), Modifiers::ALT);
    assert_eq!(ui.region(), (false, 4.0, 10.625));
    ui.drag(at(6.0), at(9.5), Modifiers::NONE);
    assert_eq!(ui.region(), (false, 7.5, 14.125));

    ui.move_drag(at(7.5), at(12.0), Modifiers::NONE);
    ui.frame(
        vec![key(Key::Escape, true, false, Modifiers::NONE)],
        Modifiers::NONE,
    );
    ui.release(at(12.0), Modifiers::NONE);
    assert_eq!(ui.region(), (false, 7.5, 14.125));

    ui.click(at(9.0), PointerButton::Secondary, Modifiers::NONE);
    let clear = ui.control("Clear loop region");
    ui.click(clear.center(), click, Modifiers::NONE);
    assert_eq!(ui.region(), (false, 0.0, 0.0));
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.region(), (false, 0.0, 0.0));
}

#[test]
fn f0142_transport_and_command_l_use_selection_and_saved_meter_bounds() {
    let mut ui = Harness::new(fixture(), 2);
    let click = PointerButton::Primary;
    let transport = ui.control("Loop 1.1–5.1");
    ui.click(transport.center(), click, Modifiers::NONE);
    assert_eq!(ui.region(), (true, 0.0, 14.5));
    ui.click(transport.center(), click, Modifiers::NONE);
    assert_eq!(ui.region(), (false, 0.0, 14.5));

    let first = ui.control("First");
    let second = ui.control("Second");
    let ruler = ui.control("Seek using time ruler");
    ui.click(first.center(), click, Modifiers::NONE);
    ui.click(second.center(), click, Modifiers::SHIFT);
    ui.keyboard_loop(false);
    assert_eq!(ui.region(), (true, 1.5, 9.5));
    ui.keyboard_loop(true);
    assert_eq!(ui.region(), (true, 1.5, 9.5));
    ui.release_loop_key();
    ui.keyboard_loop(false);
    ui.release_loop_key();
    assert_eq!(ui.region(), (false, 1.5, 9.5));

    let lane = ui.control("Synth arrangement lane");
    let at = |beat: f32| pos2(ruler.left() + 48.0 * beat, lane.center().y);
    ui.drag(at(4.125), at(6.75), Modifiers::SHIFT);
    ui.keyboard_loop(false);
    assert_eq!(ui.region(), (true, 4.0, 7.0));
    let transport = ui.control("Loop 2.1–2.7");
    ui.click(transport.center(), click, Modifiers::NONE);
    assert_eq!(ui.region(), (false, 4.0, 7.0));

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Loop.nota");
    assert!(ui.app.save_to(&ui.ctx, &path, false));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.region(), (false, 4.0, 7.0));
    let mut reopened = Harness::new(ProjectDocument::open(&path).unwrap(), 2);
    assert_eq!(reopened.region(), (false, 4.0, 7.0));
    assert!(reopened.control("Loop 2.1–2.7").is_positive());

    reopened.keyboard_loop(false);
    assert_eq!(reopened.region(), (true, 4.0, 7.0));
    let enabled_path = temp.path().join("Enabled.nota");
    assert!(reopened.app.save_to(&reopened.ctx, &enabled_path, false));
    let enabled = ProjectDocument::open(&enabled_path).unwrap();
    let manifest = enabled.manifest();
    let mut inside = Transport::from_manifest(manifest, 48_000).unwrap();
    inside.seek(6.9).unwrap();
    inside.play(false);
    inside.process_block(4_800, |_| {});
    assert!((inside.position_beats() - 4.1).abs() < 1e-9);

    let mut past_end = Transport::from_manifest(manifest, 48_000).unwrap();
    past_end.seek(7.0).unwrap();
    past_end.play(true);
    past_end.process_block(4_800, |_| {});
    assert!((past_end.position_beats() - 7.2).abs() < 1e-9);
}

#[test]
fn f0142_saved_loop_keeps_held_midi_and_arp_phase_across_render_blocks() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};

    let render = |arp: bool, looping: bool, release_at: usize, block: usize| {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm":120,"loopOn":looping,"loopStart":0.0,"loopEnd":0.375},
                "tracks": [{"type":1,"instrument":{"kind":0},
                    "midiEffects": if arp { json!([{"kind":0}]) } else { json!([]) }
                }]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        let events = |release| {
            [(1, 60), (2, 67)].map(|(note_id, pitch)| {
                LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: if release {
                        LiveMidiKind::NoteOff {
                            note_id,
                            pitch,
                            velocity: 0,
                        }
                    } else {
                        LiveMidiKind::NoteOn {
                            note_id,
                            pitch,
                            velocity: 0.8,
                        }
                    },
                })
            })
        };
        renderer.queue_live_midi(&events(false)).unwrap();
        let mut pcm = vec![[0.0; 2]; 22_000];
        for frames in pcm[..release_at].chunks_mut(block) {
            renderer.process(frames);
        }
        renderer.queue_live_midi(&events(true)).unwrap();
        for frames in pcm[release_at..].chunks_mut(block) {
            renderer.process(frames);
        }
        assert_eq!(renderer.position(), if looping { 4_000 } else { 22_000 });
        pcm
    };

    for (arp, release_at) in [(false, 12_000), (false, 8_800), (true, 12_000)] {
        let linear = render(arp, false, release_at, 512);
        let peak =
            |frames: &[[f32; 2]]| frames.iter().flatten().map(|s| s.abs()).fold(0.0, f32::max);
        assert!(
            peak(&linear[9_010..9_120]) > 0.001,
            "expected signal beyond seam time, arp={arp}, release={release_at}"
        );
        // Nota fades Main over 72 frames on each side of a seam
        // (RenderBlockLoop.cpp 81-86, 645-661).
        let gain = |distance: usize| {
            (0.5 - 0.5 * (std::f64::consts::PI * distance as f64 / 73.0).cos()) as f32
        };
        let mut expected = linear;
        for seam in [9_000, 18_000] {
            for index in 0..72 {
                let level = gain(index + 1);
                expected[seam - 1 - index] = expected[seam - 1 - index].map(|s| s * level);
                expected[seam + index] = expected[seam + index].map(|s| s * level);
            }
        }
        for block in [127, 512] {
            let looped = render(arp, true, release_at, block);
            let difference = looped
                .iter()
                .flatten()
                .zip(expected.iter().flatten())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(
                difference < 1e-6,
                "arp={arp}, release={release_at}, block={block}: {difference}"
            );
        }
    }
}

// Nota paints a live loop in AccentBright and a switched-off brace in TextTertiary
// (ArrangementView.cs:3681-3688, themes/studio-dark.json and studio-light.json).
#[test]
fn f0142_the_loop_wears_the_bright_accent_and_a_switched_off_brace_the_tertiary_text() {
    use crate::theme::{Accent, Appearance, ColorMode, apply_appearance};
    let dark = [
        Color32::from_rgb(0xFF, 0xB5, 0x47),
        Color32::from_rgb(0x92, 0x96, 0x9D),
    ];
    let light = [
        Color32::from_rgb(0xC4, 0x6A, 0x00),
        Color32::from_rgb(0x65, 0x69, 0x6F),
    ];
    // Accent.cs:104-166 brightens the chosen accent as this theme brightens its own.
    let sky = [Color32::from_rgb(0x7A, 0xD2, 0xFD), dark[1]];
    for (color_mode, accent, [live, off]) in [
        (ColorMode::Dark, Accent::Orange, dark),
        (ColorMode::Light, Accent::Orange, light),
        (ColorMode::Dark, Accent::Sky, sky),
    ] {
        let mut ui = Harness::new(fixture(), 4);
        ui.app.settings.current.appearance = Appearance {
            color_mode,
            accent,
            ..Default::default()
        };
        apply_appearance(&ui.ctx, false, ui.app.settings.current.appearance);
        for enabled in [true, false] {
            let command = Command::SetLoop {
                enabled,
                start_beat: 1.,
                end_beat: 3.,
            };
            let session = &mut ui.app.workspace.as_mut().unwrap().session;
            session.apply(session.stamp(), &[command]).unwrap();
            let output = ui.frame(vec![], Modifiers::NONE);
            let fills = |ink: Color32| {
                output
                    .shapes
                    .iter()
                    .filter(|s| matches!(&s.shape, Shape::Rect(r) if r.fill == ink && r.rect.width() == 96.))
                    .count()
            };
            let edges = |ink: Color32| {
                output
                    .shapes
                    .iter()
                    .filter(|s| matches!(&s.shape, Shape::LineSegment { stroke, .. } if stroke.color == ink))
                    .count()
            };
            let wash = |ink: Color32, alpha: u8| {
                Color32::from_rgba_unmultiplied(ink.r(), ink.g(), ink.b(), alpha)
            };
            if enabled {
                assert_eq!(fills(wash(live, 0x66)), 1);
                assert_eq!(fills(wash(live, 0x14)), 1);
                assert_eq!(edges(wash(live, 0xA0)), 4);
            } else {
                assert_eq!(fills(wash(off, 0x38)), 1);
                assert_eq!(edges(wash(off, 0x80)), 2);
            }
        }
    }
}
