// SPDX-License-Identifier: AGPL-3.0-only
//! Nota opens the whole Twin card on a rack chain (InstrumentEdit.cs:25-83 at ea4778c2).

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_instruments::twin_authoring::twin_parameter_index;
use ndms_racks::{Chain as RackChain, Child, RackKind, RackState};
use ndms_session::twin::{TwinPart, TwinPattern, TwinSource};
use serde_json::json;

use super::super::child::{ChildAddress, Context as PageContext, Editors, PageMode};
use super::audition::button;
use super::{Command, DeviceKind, Event, Language, ProjectDocument, ProjectSession, egui};
use crate::devices_editor::{Card, Chain, tests as editor_tests};
use crate::playback::DeviceMeters;

struct Page {
    ctx: egui::Context,
    session: ProjectSession,
    meters: Option<DeviceMeters>,
}

impl Page {
    fn new() -> Self {
        // Scale leaves C major as it is and plays it an octave higher.
        let scale = ndms_midi_effects::MidiEffectKind::Scale;
        let mut params: Vec<_> = (0..scale.param_count())
            .map(|index| scale.param(index).unwrap().default)
            .collect();
        params[1..3].copy_from_slice(&[0., 12.]);
        let octave_up = Child {
            kind: scale as i32,
            params,
            ..Child::default()
        };
        let twin = RackChain {
            instrument: Child {
                kind: 18,
                ..Child::default()
            },
            key: [60, 127],
            velocity: [20, 127],
            midi: vec![octave_up],
            ..RackChain::default()
        };
        let rack = RackState {
            chains: vec![RackChain::default(), twin],
            ..RackState::empty(RackKind::Instrument)
        };
        let (document, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let manifest = json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":3,"state":state},
             "midiClips":[{"startBeat":0,"lengthBeats":64,"active":true,
                "notes":[{"pitch":64,"start":0,"length":64,"velocity":0.8}]}]}]});
        let ctx = editor_tests::test_context();
        ctx.enable_accesskit();
        Self {
            ctx,
            session: ProjectSession::new(document.with_manifest(manifest).unwrap()),
            meters: None,
        }
    }

    fn observe(&mut self) -> Renderer {
        let mut renderer = Renderer::prepare(self.session.document(), 48_000).unwrap();
        let stamp = self.session.stamp();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        self.meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
        renderer
    }

    fn draw(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        let tracks = editor_tests_array(&self.session);
        let chain = Chain {
            session: &self.session,
            track: self.session.track_id(0).unwrap(),
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        };
        let parent = Card {
            id: self
                .session
                .device_id(chain.track, DeviceKind::Instrument, 0)
                .unwrap(),
            stage: DeviceKind::Instrument,
            slot: 0,
            value: &tracks[0]["instrument"],
        };
        let address = ChildAddress::Rack {
            outer_chain: None,
            chain: 1,
            stage: DeviceKind::Instrument,
            slot: 0,
        };
        let page = address.resolve(parent, chain).expect("the Twin's page");
        let mut commands = Vec::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(620., 3000.));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(self.ctx.input(|input| input.time) + 0.1),
            events,
            ..Default::default()
        };
        let output = self.ctx.run(input, |ctx| {
            commands.clear();
            egui::CentralPanel::default().show(ctx, |ui| {
                let context = PageContext {
                    address,
                    chain,
                    parent,
                    effect_request: &mut None,
                    meters: self.meters.as_ref(),
                };
                let editors = Editors {
                    aurora: &mut Default::default(),
                    grain: &mut Default::default(),
                    sampler: &mut Default::default(),
                    mosaic: &mut Default::default(),
                    playhead: 0.0,
                };
                page.show(ui, PageMode::Gui, context, &mut commands, editors);
            });
        });
        (output, commands)
    }

    fn press(&mut self, label: &str) -> Vec<Command> {
        self.draw(vec![]);
        let at = editor_tests::text_position(&self.draw(vec![]).0.shapes, label);
        let click = vec![Event::PointerMoved(at), button(at, true), button(at, false)];
        self.draw(click).1
    }

    fn edit(&mut self, label: &str) {
        let commands = self.press(label);
        assert_eq!(commands.len(), 1, "{label}: {commands:?}");
        self.session.apply(self.session.stamp(), &commands).unwrap();
    }

    fn state(&self) -> Vec<u8> {
        let track = self.session.track_id(0).unwrap();
        let rack = self.session.device_id(track, DeviceKind::Instrument, 0);
        let rack = self.session.rack_state(rack.unwrap()).unwrap();
        let state = rack.chains[1].instrument.payload.bytes();
        state.unwrap_or_default().to_vec()
    }

    fn pattern(&self) -> TwinPattern {
        let state = self.state();
        let pattern = self.session.twin_pattern(TwinSource::Chain(&state), 0);
        pattern.unwrap()
    }

    fn routes(&self) -> usize {
        let source = self.state();
        let routes = self
            .session
            .twin_routes(TwinSource::Chain(&source), TwinPart::Lower);
        routes.unwrap().len()
    }

    fn value(&self, id: &str) -> f32 {
        let state = self.state();
        let state = Some(&state[..]).filter(|state| !state.is_empty());
        let values = ndms_instruments::parameter_values(18, state).unwrap();
        values[twin_parameter_index(id).unwrap()]
    }
}

fn editor_tests_array(session: &ProjectSession) -> &[serde_json::Value] {
    crate::devices_editor::array(&session.document().manifest()["tracks"])
}

#[test]
fn a_twin_on_a_chain_edits_its_pattern_sides_and_parts() {
    let mut page = Page::new();
    page.press("Seq");
    page.edit("Add C4");
    assert_eq!(page.pattern().steps[0].notes, [60]);
    assert!(
        page.press("To clip").is_empty(),
        "it would play every chain"
    );

    page.press("Matrix");
    let before = page.routes();
    let grid = page.draw(vec![]).0.shapes;
    let cell = egui::pos2(
        editor_tests::text_position(&grid, "Pitch").x,
        editor_tests::text_position(&grid, "Pressure").y,
    );
    let end = cell - egui::vec2(0., 20.);
    page.draw(vec![Event::PointerMoved(cell), button(cell, true)]);
    assert!(page.draw(vec![Event::PointerMoved(end)]).1.is_empty());
    let route = page.draw(vec![button(end, false)]).1;
    page.session.apply(page.session.stamp(), &route).unwrap();
    assert_eq!(page.routes(), before + 1);

    page.press("Single");
    page.edit("Layer");
    assert_eq!(page.value("mode"), 0.5);
    page.press("Voice");
    page.press("Load Upper");
    let source = ndms_session::preset::PresetPatch::factory(
        DeviceKind::Instrument,
        18,
        &[("lo.b.ldcut".into(), 0.123)].into(),
        true,
    )
    .unwrap();
    crate::devices_editor::DeviceEditor::default()
        .prepare_twin(&page.ctx, 0., || vec![("User test".into(), source)]);
    page.edit("User test");
    assert_eq!(page.value("up.b.ldcut"), 0.123);
    assert_ne!(page.value("lo.b.ldcut"), 0.123);
    page.press("B");
    // The envelope above the card and the filter graph below it turn with it.
    page.draw(vec![]);
    let shown = page.draw(vec![]).0.shapes;
    let turned = shown
        .iter()
        .filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Upper B"))
        .count();
    assert_eq!(turned, 2);
    page.edit("B → A");
    assert_eq!(page.value("up.a.ldcut"), 0.123);
    assert_eq!(page.pattern().steps[0].notes, [60]);
}

#[test]
fn a_twin_on_a_chain_shows_its_lfo_and_records_the_notes_it_gets() {
    let mut page = Page::new();
    let mut renderer = page.observe();
    page.press("LFO");
    for _ in 0..20 {
        renderer.process(&mut [[0.; 2]; 480]);
    }
    let nodes = page.draw(vec![]).0.platform_output.accesskit_update;
    let running = nodes.unwrap().nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.starts_with("LFO 1, at ") && label != "LFO 1, at 0%")
    });
    assert!(running, "the chain's LFO runs");

    page.press("Seq");
    page.press("Record");
    let mut send = |keys: &[(u8, f32)]| {
        let events: Vec<_> = keys
            .iter()
            .map(|&(pitch, velocity)| {
                let note_id = u64::from(pitch);
                LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel: 0,
                    kind: if velocity > 0. {
                        LiveMidiKind::NoteOn {
                            pitch,
                            velocity,
                            note_id,
                        }
                    } else {
                        LiveMidiKind::NoteOff {
                            pitch,
                            velocity: 0,
                            note_id,
                        }
                    },
                })
            })
            .collect();
        renderer.queue_live_midi(&events).unwrap();
        for _ in 0..2 {
            renderer.process_live_preview(&mut [[0.; 2]; 128], None);
        }
    };
    // Key 48 and the soft key 72 never reach the chain.
    send(&[(48, 0.9), (72, 0.1), (67, 0.5), (71, 0.7)]);
    assert!(page.draw(vec![]).1.is_empty());
    send(&[(48, 0.), (72, 0.), (67, 0.), (71, 0.)]);
    let recorded = page.draw(vec![]).1;
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    page.session.apply(page.session.stamp(), &recorded).unwrap();
    let steps = page.pattern().steps;
    assert_eq!(steps[0].notes, [79, 83]);
    assert!(steps[1].notes.is_empty());
}
