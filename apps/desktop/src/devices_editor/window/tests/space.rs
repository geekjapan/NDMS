// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, FullOutput, Modifiers, RawInput, Rect, Shape};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::{Value, json};

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{
        DeviceEditor,
        tests::{find_text_position, test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
    theme::role,
};

pub(super) struct ChildEditor {
    ctx: egui::Context,
    editor: DeviceEditor,
    pub(super) session: ProjectSession,
    renderer: Renderer,
}

impl ChildEditor {
    /// Open the only effect of an audio rack whose track plays one short pulse.
    fn open(child: Child) -> Self {
        Self::open_beside(child, json!([]))
    }

    /// The same rack on the first of several tracks.
    pub(super) fn open_beside(child: Child, others: Value) -> Self {
        let mut rack = RackState::empty(RackKind::Audio);
        rack.chains.push(Chain {
            name: "Space".into(),
            effects: vec![child],
            ..Default::default()
        });
        let mut frames = vec![[0.0; 2]; 96_000];
        frames[..480].fill([0.8; 2]);
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        };
        let clip = PreparedAudio::stage(std::sync::Arc::new(audio), 2).unwrap();
        let (doc, state) = ProjectDocument::new()
            .with_prepared_audio_asset(clip.clone())
            .unwrap()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":5,"state":state}],
            "audioClips":[{"sample":clip.path(),"startBeat":0,"lengthFrames":96_000}]}]);
        let tracks = manifest["tracks"].as_array_mut().unwrap();
        tracks.extend(others.as_array().unwrap().iter().cloned());
        let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let ctx = test_context();
        ctx.set_embed_viewports(true);
        let mut editor = DeviceEditor::default();
        let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let tracks = window::array(&session.document().manifest()["tracks"]);
        editor.open_child(
            &ctx,
            window::find_card(&session, track, &tracks[0], device).unwrap(),
            window::Chain {
                session: &session,
                track,
                tracks,
                node: &tracks[0],
                len: tracks.len(),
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
        let mut test = Self {
            ctx,
            editor,
            session,
            renderer,
        };
        test.observe();
        for _ in 0..3 {
            test.draw(vec![]);
        }
        test
    }

    fn observe(&mut self) {
        let stamp = self.session.stamp();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        self.editor.device_meters = DeviceMeters::observe(&mut self.renderer, graph).unwrap();
    }

    pub(super) fn draw(&mut self, events: Vec<Event>) -> FullOutput {
        let (output, commands) = self.frame(events);
        assert!(commands.is_empty(), "{commands:?}");
        output
    }

    fn frame(&mut self, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        let mut commands = vec![];
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 850.0),
            )),
            events,
            ..Default::default()
        };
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
        (output, commands)
    }

    pub(super) fn click(&mut self, label: &str) -> Vec<Command> {
        let pos = text_position(&self.draw(vec![]).shapes, label);
        let pointer = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![
            Event::PointerMoved(pos),
            pointer(true),
            pointer(false),
        ])
        .1
    }

    fn play(&mut self, frames: usize) -> f32 {
        let mut output = vec![[0.0; 2]; frames];
        for block in output.chunks_mut(256) {
            self.renderer.process(block);
        }
        output.iter().flatten().fold(0.0, |a, b| a.max(b.abs()))
    }

    /// Bypass the child in its own window. The next graph is not prepared yet.
    fn bypass(&mut self) {
        let edit = self.click("Bypass");
        assert_eq!(edit.len(), 1);
        self.apply(&edit);
    }

    pub(super) fn apply(&mut self, edit: &[Command]) {
        let stamp = self.session.stamp();
        self.session.apply(stamp, edit).unwrap();
        self.editor
            .finish_child_window_edit(&self.session, stamp, edit);
        self.renderer = Renderer::prepare(self.session.document(), 48_000).unwrap();
    }
}

#[test]
fn rack_child_reverb_measures_its_tail_and_kills_it() {
    const TAIL: &str = "8 kHz · Your tail";
    let mut test = ChildEditor::open(Child {
        kind: 2,
        ..Child::default()
    });
    assert!(find_text_position(&test.draw(vec![]).shapes, TAIL).is_none());
    assert!(test.play(9_600) > 0.01);
    text_position(&test.draw(vec![]).shapes, TAIL);
    assert!(test.play(256) > 1e-4, "the tail is still ringing");
    assert!(test.click("Kill tail").is_empty());
    // Reverb::deviceAction(A_KillTail) clears the network before the next block.
    assert_eq!(test.play(4_096), 0.0);
    text_position(&test.draw(vec![]).shapes, TAIL);

    test.bypass();
    text_position(&test.draw(vec![]).shapes, TAIL);
    test.observe();
    text_position(&test.draw(vec![]).shapes, TAIL);
}

#[test]
fn rack_child_chamber_draws_a_factory_ir_with_and_without_its_graph() {
    let mut test = ChildEditor::open(Child {
        kind: 20,
        ..Child::default()
    });
    let columns = |output: &FullOutput| {
        assert!(find_text_position(&output.shapes, "IR waveform unavailable").is_none());
        output
            .shapes
            .iter()
            .filter(|clipped| {
                matches!(clipped.shape, Shape::LineSegment { stroke, .. }
                    if stroke.color == role("VizInk").gamma_multiply_u8(0x22))
            })
            .count()
    };
    let output = test.draw(vec![]);
    let shown = columns(&output);
    assert!(shown > 200, "{shown}");
    text_position(&output.shapes, "IR 2.600 s");
    text_position(&output.shapes, "48 kHz · 4-ch");

    test.bypass();
    assert_eq!(columns(&test.draw(vec![])), shown);
    test.observe();
    let output = test.draw(vec![]);
    assert_eq!(columns(&output), shown);
    text_position(&output.shapes, "IR 2.600 s");
}
