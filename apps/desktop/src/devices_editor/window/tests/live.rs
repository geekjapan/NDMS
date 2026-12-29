// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Modifiers, RawInput, Rect, Shape, epaint::ClippedShape};
use ndms_engine::Renderer;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, EmbeddedSample, Payload, RackKind, RackState};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit, RhythmEdit};
use serde_json::json;

use super::super::{self as window, ChildAddress, ChildOpen, PageMode};
use crate::{
    devices_editor::{
        DeviceEditor, EffectRequest, EffectTarget,
        effect_panel::has_panel,
        tests::{test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
};

/// A project whose first track is playing, with one child window open.
struct Bench {
    ctx: egui::Context,
    session: ProjectSession,
    editor: DeviceEditor,
    renderer: Renderer,
}

impl Bench {
    fn open(session: ProjectSession, stage: DeviceKind, address: ChildAddress) -> Self {
        let ctx = test_context();
        ctx.set_embed_viewports(true);
        let mut editor = DeviceEditor::default();
        let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
        let stamp = session.stamp();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        editor.device_meters = DeviceMeters::observe(&mut renderer, graph).unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, stage, 0).unwrap();
        let tracks = window::array(&session.document().manifest()["tracks"]);
        let parent = window::find_card(&session, track, &tracks[0], device).unwrap();
        let chain = window::Chain {
            session: &session,
            track,
            tracks,
            node: &tracks[0],
            len: 1,
            language: Language::English,
        };
        let mode = PageMode::Gui;
        editor.open_child(&ctx, parent, chain, ChildOpen { address, mode });
        Self {
            ctx,
            session,
            editor,
            renderer,
        }
    }

    fn play(&mut self, frames: usize) {
        self.renderer.process(&mut vec![[0.0; 2]; frames]);
    }

    fn draw(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        let mut commands = Vec::new();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 1900.0),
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
            );
        });
        (output.shapes, commands)
    }

    /// The window once its layout has settled.
    fn shapes(&mut self) -> Vec<ClippedShape> {
        for _ in 0..3 {
            self.draw(vec![]);
        }
        loop {
            let shapes = self.draw(vec![]).0;
            // Grain reads its waveform on a thread.
            if !shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Text(text) if text.galley.text() == "Loading waveform…")
            }) {
                return shapes;
            }
            std::thread::yield_now();
        }
    }

    fn picture(&mut self) -> String {
        self.shapes()
            .iter()
            .map(|shape| format!("{:?}\n", shape.shape))
            .collect()
    }

    fn click(&mut self, label: &str) -> Vec<Command> {
        let pos = text_position(&self.shapes(), label);
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        self.draw(vec![Event::PointerMoved(pos), button(true), button(false)])
            .1
    }
}

fn utility(gain: f32) -> Child {
    Child {
        kind: 4,
        params: vec![gain],
        ..Default::default()
    }
}

/// The same effect in two parallel chains, each behind its own input gain.
fn effect_rack(kind: i32, params: &[f32], gains: [f32; 2]) -> ProjectSession {
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = gains
        .map(|gain| Chain {
            effects: vec![
                utility(gain),
                Child {
                    kind,
                    params: params.to_vec(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .into();
    let clip = PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..96_000)
                .map(|at| {
                    let phase = at as f32 * std::f32::consts::TAU / 48_000.0;
                    [(phase * 220.0).sin() * 0.7, (phase * 331.0).sin() * 0.5]
                })
                .collect(),
        }),
        2,
    )
    .unwrap();
    let (doc, state) = ProjectDocument::new()
        .with_prepared_audio_asset(clip.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":0, "devices":[{"builtinKind":5,"state":state}],
        "audioClips":[{"sample":clip.path(),"startBeat":0,"lengthFrames":96_000}]}]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

const FIRST: ChildAddress = ChildAddress::Rack {
    outer_chain: None,
    chain: 0,
    stage: DeviceKind::Audio,
    slot: 1,
};

#[test]
fn every_rack_effect_window_shows_its_own_processor_and_not_its_sibling() {
    // These open on a pitch, an LFO phase, a transfer curve, an impulse or a stored loop.
    // None of them moves with the input level.
    const LEVEL_FREE: [i32; 8] = [10, 12, 15, 20, 23, 24, 25, 30];
    let mut wrong = Vec::new();
    for kind in (0..31).filter(|&kind| has_panel(kind)) {
        let picture = |gains, meters: bool| {
            let mut bench = Bench::open(effect_rack(kind, &[], gains), DeviceKind::Audio, FIRST);
            if kind == 4 {
                bench.click("Levels");
            }
            if !meters {
                bench.editor.device_meters = None;
            }
            // The first echo needs more time than any meter.
            bench.play(if kind == 3 { 24_000 } else { 9_600 });
            bench.picture()
        };
        let live = picture([0.0, 0.0], true);
        if live == picture([0.0, 0.0], false) {
            wrong.push((kind, "stays empty"));
        } else if live == picture([-18.0, 0.0], true) && !LEVEL_FREE.contains(&kind) {
            wrong.push((kind, "ignores its own input"));
        }
        if live != picture([0.0, -18.0], true) {
            wrong.push((kind, "follows the other chain"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn rack_effect_actions_and_exports_come_from_the_open_slot() {
    let held = |bench: &Bench| {
        let track = bench.session.track_id(0).unwrap();
        let meters = bench.editor.device_meters.as_ref().unwrap();
        [0, 1].map(|chain| {
            let address = ndms_engine::RackAddress::Audio(0);
            let effect = meters.rack_effect(&bench.session, track, address, chain, 1);
            let mut scope = [0.0; 11];
            effect.unwrap().observer.read_scope(&mut scope);
            scope[10]
        })
    };
    let song = effect_rack(14, &[], [0.0, 0.0]);
    let mut bench = Bench::open(song, DeviceKind::Audio, FIRST);
    bench.play(9_600);
    let before = held(&bench);
    assert!(before[0] > -6.0 && before[0] == before[1]);
    assert!(bench.click("Reset peaks").is_empty());
    // The held peak starts over with the next samples, which are quieter than the maximum.
    bench.play(8);
    let after = held(&bench);
    assert!(after[0] < before[0] && after[1] == before[1], "{after:?}");

    // Scope view with cursors, free running so that every pass is a new capture.
    let mut params: Vec<f32> = ndms_effects::builtin_parameters(22)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    (params[0], params[25]) = (0.5, 1.0);
    let song = effect_rack(22, &params, [0.0, -12.0]);
    let mut bench = Bench::open(song, DeviceKind::Audio, FIRST);
    bench.play(9_600);
    assert!(bench.click("Export WAV").is_empty());
    let track = bench.session.track_id(0).unwrap();
    let rack = bench.session.device_id(track, DeviceKind::Audio, 0);
    let Some(EffectTarget {
        stamp,
        device,
        slot: 0,
        request: EffectRequest::ExportChild(export),
        ..
    }) = bench.editor.effect_request.take()
    else {
        panic!("the rack Lens exports nothing");
    };
    assert_eq!((stamp, Some(device)), (bench.session.stamp(), rack));
    let EffectRequest::ExportMono("Nota Lens capture.wav", 48_000, samples) = *export else {
        panic!("the export is not the Lens capture");
    };
    let peak = samples.iter().fold(0.0_f32, |peak, v| peak.max(v.abs()));
    assert!(
        (0.5..0.72).contains(&peak),
        "peak {peak} is not the first chain's"
    );
}

#[test]
fn rhythm_voice_windows_show_and_reset_their_own_insert() {
    // The default pattern opens with the kick. The snare follows after the last frame below.
    let open = |kick_level: f64, voice, index| {
        let mut song = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(
                    json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":12},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,"notes":[]}]}]}),
                )
                .unwrap(),
        );
        let track = song.track_id(0).unwrap();
        let device = song.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let add = |voice, kind| Command::EditRhythm {
            track,
            edit: RhythmEdit::AddVoiceFx { voice, kind },
        };
        let level = Command::SetDeviceParameter {
            device,
            index: 5,
            value: kick_level,
        };
        song.apply(song.stamp(), &[add(0, 0), add(0, 14), add(1, 14), level])
            .unwrap();
        let address = ChildAddress::Rhythm { voice, index };
        let mut bench = Bench::open(song, DeviceKind::Instrument, address);
        bench.play(9_600);
        bench
    };
    let follows_kick =
        |voice, index| open(0.8, voice, index).picture() != open(0.0, voice, index).picture();
    assert!(follows_kick(0, 1), "the kick's insert stays empty");
    assert!(!follows_kick(1, 0), "the snare's insert shows the kick");

    let mut bench = open(0.8, 0, 1);
    let held = |bench: &Bench| {
        let meters = bench.editor.device_meters.as_ref().unwrap();
        let track = bench.session.track_id(0).unwrap();
        let effect = meters.rhythm_effect(&bench.session, track, 0, 1).unwrap();
        let mut scope = [0.0; 11];
        effect.observer.read_scope(&mut scope);
        scope[10]
    };
    let before = held(&bench);
    assert!(bench.click("Reset peaks").is_empty());
    bench.play(8);
    assert!(held(&bench) < before - 3.0, "{before} {}", held(&bench));
}

fn sounding_chain(kind: i32, trigger: i32, key: [i32; 2]) -> Chain {
    Chain {
        trigger,
        key,
        instrument: Child {
            kind,
            ..Default::default()
        },
        sampler: (kind == 1).then(|| EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 1,
            frames: 48_000,
            sample_rate: 48_000.0,
            samples: (0..48_000).map(|at| (at as f32 * 0.05).sin()).collect(),
        }),
        ..Default::default()
    }
}

/// Two chains with the same instrument. Pitch 48 plays the first, 72 the second.
fn instrument_rack(kind: i32, nested: bool, pitch: Option<i32>) -> ProjectSession {
    let mut rack = RackState::empty(if nested {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    rack.chains = if nested {
        vec![
            sounding_chain(kind, 48, [0, 127]),
            sounding_chain(kind, 72, [0, 127]),
        ]
    } else {
        vec![
            sounding_chain(kind, -1, [0, 59]),
            sounding_chain(kind, -1, [60, 127]),
        ]
    };
    if nested {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains = vec![Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(rack)),
                ..Default::default()
            },
            ..Default::default()
        }];
        rack = root;
    }
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let notes: Vec<_> = pitch
        .iter()
        .map(|pitch| json!({"pitch":pitch,"start":0,"length":4,"velocity":0.9}))
        .collect();
    ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,
            "instrument":{"kind":3,"state":state},
            "midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,"notes":notes}]}]}))
            .unwrap(),
    )
}

fn instrument_window(kind: i32, nested: bool, pitch: Option<i32>) -> Bench {
    let address = ChildAddress::Rack {
        outer_chain: nested.then_some(0),
        chain: 0,
        stage: DeviceKind::Instrument,
        slot: 0,
    };
    let song = instrument_rack(kind, nested, pitch);
    let mut bench = Bench::open(song, DeviceKind::Instrument, address);
    if kind == 18 {
        bench.click("Env");
    }
    bench.play(9_600);
    bench
}

#[test]
fn every_rack_instrument_window_shows_its_own_notes_and_not_its_sibling() {
    // The chain menu of the pinned RackCard.Chains.cs:547-560 and the Sampler. The Mosaic needs
    // a sample, and the Synth card reads nothing from its instrument.
    const KINDS: [i32; 13] = [1, 2, 5, 6, 8, 9, 10, 11, 13, 14, 15, 16, 18];
    let mut wrong = Vec::new();
    for (kind, nested) in KINDS
        .into_iter()
        .flat_map(|kind| [(kind, false), (kind, true)])
    {
        let mut idle = instrument_window(kind, nested, None);
        let silent = idle.picture();
        idle.editor.device_meters = None;
        // Flux reports where its vector stands, which a note does not move.
        let live = if kind == 11 {
            idle.picture()
        } else {
            instrument_window(kind, nested, Some(48)).picture()
        };
        if live == silent {
            wrong.push((kind, nested, "stays empty"));
        }
        if instrument_window(kind, nested, Some(72)).picture() != silent {
            wrong.push((kind, nested, "follows the other chain"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn twin_and_grain_windows_edit_and_name_only_their_own_chain() {
    let mut bench = instrument_window(18, true, None);
    let edits = bench.click("A → B");
    let track = bench.session.track_id(0).unwrap();
    let rack = bench.session.device_id(track, DeviceKind::Instrument, 0);
    let [
        Command::EditNestedDrumRack {
            rack: target,
            outer_chain: 0,
            edit: RackEdit::EditTwin { chain: 0, .. },
        },
    ] = &edits[..]
    else {
        panic!("{edits:?}");
    };
    assert_eq!(Some(*target), rack);
    bench.session.apply(bench.session.stamp(), &edits).unwrap();

    let mut song = instrument_rack(10, true, None);
    // Several factory presets share a sample.
    let mut sources: Vec<_> = ndms_session::preset::factory_catalog()
        .iter()
        .filter(|preset| preset.kind == DeviceKind::Instrument && preset.builtin_kind == 10)
        .filter_map(|preset| preset.patch(true)?.grain_source)
        .collect();
    sources.dedup_by_key(|source| source.name());
    sources.truncate(2);
    let track = song.track_id(0).unwrap();
    let rack = song.device_id(track, DeviceKind::Instrument, 0).unwrap();
    for (chain, &source) in sources.iter().enumerate() {
        let edit = Command::EditNestedDrumRack {
            rack,
            outer_chain: 0,
            edit: RackEdit::LoadGrainSource { chain, source },
        };
        song.apply(song.stamp(), &[edit]).unwrap();
    }
    for chain in 0..2 {
        let address = ChildAddress::Rack {
            outer_chain: Some(0),
            chain,
            stage: DeviceKind::Instrument,
            slot: 0,
        };
        let copy = ProjectSession::new(song.document().clone());
        let mut bench = Bench::open(copy, DeviceKind::Instrument, address);
        text_position(&bench.shapes(), sources[chain].name());
        let sibling = sources[1 - chain].name();
        assert!(!bench.picture().contains(sibling), "{sibling}");
    }
}
