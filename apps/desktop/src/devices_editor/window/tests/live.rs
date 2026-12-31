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
        pendulum,
        tests::{find_text_position, test_context, text_position},
    },
    playback::DeviceMeters,
    settings::Language,
};

mod themes;

/// A project whose first track is playing, with one child window open.
struct Bench {
    ctx: egui::Context,
    session: ProjectSession,
    editor: DeviceEditor,
    renderer: Renderer,
    /// The panels redraw their levels by the clock. A test compares pictures of the same moment.
    _clock: ndms_effects::HeldMeterClock,
}

/// A galley also names its place in the font atlas, which depends on what was drawn before.
fn describe(shape: &Shape) -> String {
    match shape {
        Shape::Vec(shapes) => shapes.iter().map(describe).collect(),
        Shape::Text(text) => format!(
            "{:?} {:?} {:?} {:?}\n",
            text.pos, text.galley.job, text.fallback_color, text.override_text_color
        ),
        shape => format!("{shape:?}\n"),
    }
}

impl Bench {
    fn open(session: ProjectSession, stage: DeviceKind, address: ChildAddress) -> Self {
        let clock = ndms_effects::HeldMeterClock::hold();
        let ctx = test_context();
        ctx.set_embed_viewports(true);
        ctx.enable_accesskit();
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
            _clock: clock,
        }
    }

    fn play(&mut self, frames: usize) {
        self.renderer.process(&mut vec![[0.0; 2]; frames]);
    }

    fn draw(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        let (output, commands) = self.run(events);
        (output.shapes, commands)
    }

    fn run(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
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
        (output, commands)
    }

    /// The window once its layout has settled.
    fn shapes(&mut self) -> Vec<ClippedShape> {
        for _ in 0..3 {
            self.draw(vec![]);
        }
        loop {
            let output = self.run(vec![]).0;
            // Grain and Mosaic read their waveform on a thread, even below the visible part.
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            let loading = |text: Option<&str>| text == Some("Loading waveform…");
            if !nodes
                .iter()
                .any(|(_, node)| loading(node.label()) || loading(node.value()))
            {
                return output.shapes;
            }
            std::thread::yield_now();
        }
    }

    fn picture(&mut self) -> String {
        self.shapes()
            .iter()
            .map(|shape| describe(&shape.shape))
            .collect()
    }

    /// Turn the wheel over a label until the page around it stops.
    fn scroll_to_end(&mut self, label: &str) {
        let pos = text_position(&self.shapes(), label);
        self.draw(vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Page,
                delta: egui::vec2(0.0, -20.0),
                modifiers: Modifiers::NONE,
            },
        ]);
        for _ in 0..60 {
            self.draw(vec![]);
        }
    }

    /// Where the button with this name is. Text can repeat it, such as a wheel's heading.
    fn button(&mut self, name: &str) -> Rect {
        self.shapes();
        let nodes = self.run(vec![]).0.platform_output.accesskit_update;
        let nodes = nodes.unwrap().nodes;
        let mut buttons = nodes.iter().filter(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.label() == Some(name)
        });
        let bounds = buttons.next().unwrap().1.bounds().unwrap();
        assert!(buttons.next().is_none(), "two buttons are named {name}");
        Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        )
    }

    fn click(&mut self, label: &str) -> Vec<Command> {
        let pos = text_position(&self.shapes(), label);
        self.click_at(pos)
    }

    fn click_at(&mut self, pos: egui::Pos2) -> Vec<Command> {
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
    // Meters sink and histories scroll while no audio arrives (Delay, Dynamic EQ-8), so two
    // pictures compare only at the same time.
    let _clock = ndms_effects::HeldMeterClock::hold();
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

/// Two chains split at middle C, each with a Scale. The clip holds middle C.
fn scale_rack(kind: RackKind) -> ProjectSession {
    let mut rack = RackState::empty(kind);
    rack.chains = [[0, 59], [60, 127]]
        .map(|key| Chain {
            trigger: -1,
            key,
            midi: vec![Child {
                kind: 2,
                ..Default::default()
            }],
            // An instrument rack skips a chain without an instrument. A MIDI rack takes none.
            instrument: Child {
                kind: if kind == RackKind::Instrument { 0 } else { -1 },
                ..Default::default()
            },
            ..Default::default()
        })
        .into();
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":1,"midiClips":[{"startBeat":0,"lengthBeats":4,"active":true,
        "notes":[{"pitch":60,"start":0,"length":4,"velocity":0.9}]}]});
    if kind == RackKind::Midi {
        track["instrument"] = json!({"kind":0});
        track["midiEffects"] = json!([{"kind":6,"state":state}]);
    } else {
        track["instrument"] = json!({"kind":3,"state":state});
    }
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([track]);
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

#[test]
fn rack_midi_effect_windows_show_the_notes_of_their_own_chain() {
    for (kind, stage) in [
        (RackKind::Midi, DeviceKind::Midi),
        (RackKind::Instrument, DeviceKind::Instrument),
    ] {
        for (chain, shown) in [(0, "In —  →  Out —"), (1, "In C4  →  Out C4")] {
            let address = ChildAddress::Rack {
                outer_chain: None,
                chain,
                stage: DeviceKind::Midi,
                slot: 0,
            };
            let mut bench = Bench::open(scale_rack(kind), stage, address);
            bench.play(9_600);
            assert!(
                find_text_position(&bench.shapes(), shown).is_some(),
                "{kind:?} chain {chain}: {}",
                bench.picture()
            );
        }
    }
}

#[test]
fn strata_window_sends_loop_commands_for_its_own_slot() {
    let mut bench = Bench::open(effect_rack(15, &[], [0.0, 0.0]), DeviceKind::Audio, FIRST);
    bench.play(256);
    let record = find_text_position(&bench.shapes(), "Record")
        .or_else(|| find_text_position(&bench.shapes(), "Record\nstart the loop"));
    assert!(record.is_some(), "{}", bench.picture());
    let track = bench.session.track_id(0).unwrap();
    let rack = bench
        .session
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let pos = record.unwrap();
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    bench.draw(vec![Event::PointerMoved(pos), button(true), button(false)]);
    let Some(EffectTarget {
        device,
        request:
            EffectRequest::RackStrata {
                target,
                rack: address,
                bypassed: false,
                action,
            },
        ..
    }) = bench.editor.effect_request.take()
    else {
        panic!("the rack Strata sends nothing");
    };
    assert_eq!(device, rack);
    assert_eq!(address, ndms_engine::RackAddress::Audio(0));
    assert_eq!(action.id, 0);
    assert_eq!(
        target,
        ndms_session::StrataTarget::Rack {
            rack,
            outer_chain: None,
            chain: 0,
            slot: 1,
        }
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

#[test]
fn a_bypassed_rack_or_effect_shows_no_live_values() {
    let window = |bypassed: Option<usize>, meters: bool| {
        let song = effect_rack(14, &[], [0.0, 0.0]);
        let mut document = song.document().clone();
        if let Some(chain) = bypassed {
            let track = song.track_id(0).unwrap();
            let rack = song.device_id(track, DeviceKind::Audio, 0).unwrap();
            let mut state = song.rack_state(rack).unwrap();
            state.chains[chain].effects[1].bypassed = true;
            let (next, saved) = document
                .with_plugin_state(&state.encode().unwrap())
                .unwrap();
            let mut manifest = next.manifest().clone();
            manifest["tracks"][0]["devices"][0]["state"] = json!(saved);
            document = next.with_manifest(manifest).unwrap();
        }
        let mut bench = Bench::open(ProjectSession::new(document), DeviceKind::Audio, FIRST);
        if !meters {
            bench.editor.device_meters = None;
        }
        bench.play(9_600);
        bench.picture()
    };
    assert_ne!(window(None, true), window(None, false));
    assert_eq!(window(Some(0), true), window(Some(0), false));
    assert_eq!(window(Some(1), true), window(None, true));
}

#[test]
fn pendulum_reset_reaches_only_its_own_chain() {
    let scopes = |nested: bool, reset: bool| {
        let mut bench = instrument_window(pendulum::KIND, nested, Some(48));
        if reset {
            assert!(bench.click("Reset phase").is_empty());
        }
        bench.play(64);
        let address = if nested {
            ndms_engine::RackAddress::Drum(0)
        } else {
            ndms_engine::RackAddress::Instrument
        };
        let meters = bench.editor.device_meters.as_ref().unwrap();
        let track = bench.session.track_id(0).unwrap();
        let rack = meters.rack(&bench.session, track, address).unwrap();
        [0, 1].map(|chain| {
            let mut scope = [0.0; ndms_instruments::PENDULUM_SCOPE_VALUES];
            let count = rack.instrument_scope(chain, &mut scope);
            assert!(ndms_instruments::PendulumSnapshot::read(&scope[..count]).is_some());
            scope
        })
    };
    for nested in [false, true] {
        let ([own, other], [reset, untouched]) = (scopes(nested, false), scopes(nested, true));
        assert_ne!(own, reset, "nested {nested}");
        assert_eq!(other, untouched, "nested {nested}");
    }
}

/// A low-pass that the envelope opens, for the Sampler and the Mosaic.
const SWEEP: [(&str, f32); 3] = [
    ("filtertype", 1.0 / 3.0),
    ("cutoff", 0.3),
    ("envcutoff", 1.0),
];

/// The project files and saved state behind an instrument that needs more than its defaults.
fn instrument_state(kind: i32) -> (ProjectDocument, Vec<u8>) {
    if kind == 1 {
        let controls = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == kind)
            .unwrap()
            .parameters;
        let state = SWEEP.into_iter().fold(Vec::new(), |state, (id, value)| {
            let index = controls.iter().position(|control| control.id == id);
            ndms_instruments::with_parameter_value(kind, Some(&state), index.unwrap(), value)
                .unwrap()
        });
        return (ProjectDocument::new(), state);
    }
    if kind != 17 {
        return (ProjectDocument::new(), vec![]);
    }
    let track = json!({"type":1,"instrument":{"kind":kind}});
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
            .unwrap(),
    );
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..48_000)
            .map(|at| [(at as f32 * 0.05).sin(); 2])
            .collect(),
    };
    let sample = PreparedAudio::stage(std::sync::Arc::new(audio), 1).unwrap();
    let program = "mosaic 1\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    let track = session.track_id(0);
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            track,
            "Tone",
            program,
            vec![sample],
            &[&SWEEP[..], &[("envamount", 1.0)]].concat(),
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let doc = session.document().clone();
    let state = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    let state = std::fs::read(doc.staged_plugin_state(state).unwrap().unwrap()).unwrap();
    (doc, state)
}

fn sounding_chain(kind: i32, state: &[u8], trigger: i32, key: [i32; 2]) -> Chain {
    Chain {
        trigger,
        key,
        instrument: Child {
            kind,
            payload: Payload::Bytes(state.to_vec()),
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
    let (doc, saved) = instrument_state(kind);
    let mut rack = RackState::empty(if nested {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    rack.chains = if nested {
        vec![
            sounding_chain(kind, &saved, 48, [0, 127]),
            sounding_chain(kind, &saved, 72, [0, 127]),
        ]
    } else {
        vec![
            sounding_chain(kind, &saved, -1, [0, 59]),
            sounding_chain(kind, &saved, -1, [60, 127]),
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
    let (doc, state) = doc.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let notes: Vec<_> = pitch
        .iter()
        .map(|pitch| json!({"pitch":pitch,"start":0,"length":4,"velocity":0.9}))
        .collect();
    // A Mosaic chain finds its samples beside the rack.
    let samples = &doc.manifest()["tracks"][0]["instrument"]["mosaicSamples"];
    ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,
            "instrument":{"kind":3,"state":state,"mosaicSamples":samples},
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
fn a_rack_twin_records_the_steps_that_its_own_chain_hears() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    use ndms_session::twin::TwinSource;

    // Twin::noteOn records what reaches the instrument (TwinVoices.cpp:259). The first chain
    // takes the keys up to 59, or the pad on 48.
    for nested in [false, true] {
        let mut bench = instrument_window(18, nested, None);
        bench.click("Seq");
        bench.scroll_to_end("Morph");
        bench.click("Record");
        let send = |bench: &mut Bench, keys: &[(u8, f32)]| {
            let events: Vec<_> = keys
                .iter()
                .map(|&(pitch, velocity)| {
                    let note_id = u64::from(pitch);
                    LiveMidiEvent::new(MidiWireEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: if velocity > 0.0 {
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
            bench.renderer.queue_live_midi(&events).unwrap();
            bench.play(128);
            bench.play(128);
        };
        send(&mut bench, &[(72, 1.0), (72, 0.0)]);
        assert!(bench.draw(vec![]).1.is_empty(), "the other chain's key");
        send(&mut bench, &[(72, 1.0), (48, 0.5), (48, 0.0), (72, 0.0)]);
        let commands = bench.draw(vec![]).1;
        let track = bench.session.track_id(0).unwrap();
        let device = bench
            .session
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        bench
            .session
            .apply(bench.session.stamp(), &commands)
            .unwrap();
        let root = bench.session.rack_state(device).unwrap();
        let rack = root.chains[0].instrument.payload.rack().unwrap_or(&root);
        let steps = [0, 1].map(|chain: usize| {
            let state = rack.chains[chain].instrument.payload.bytes().unwrap();
            let pattern = bench.session.twin_pattern(TwinSource::Chain(state), 0);
            pattern.unwrap().steps[0].clone()
        });
        assert_eq!((&steps[0].notes[..], steps[0].velocity), (&[48][..], 64));
        assert!(steps[1].notes.is_empty());
    }
}

#[test]
fn every_rack_instrument_window_shows_its_own_notes_and_not_its_sibling() {
    // The chain menu of the pinned RackCard.Chains.cs:547-560 and the Sampler. The Synth card
    // reads nothing from its instrument.
    const KINDS: [i32; 14] = [1, 2, 5, 6, 8, 9, 10, 11, 13, 14, 15, 16, 17, 18];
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

/// What a window paints on the row of a label and in the area below that row.
fn around(bench: &mut Bench, label: &str) -> [String; 2] {
    let shapes = bench.shapes();
    let row = text_position(&shapes, label).y;
    [row - 12.0..row + 12.0, row + 12.0..f32::INFINITY].map(|area| {
        shapes
            .iter()
            .filter(|shape| area.contains(&shape.shape.visual_bounding_rect().center().y))
            .map(|shape| format!("{:?}\n", shape.shape))
            .collect()
    })
}

#[test]
fn twin_window_marks_the_morph_and_lfo_of_its_own_voices() {
    // TwinInstrumentCard.cs:400, 1097-1105 and TwinViews.cs:322-376.
    let page = |pitch| {
        let mut bench = instrument_window(18, true, pitch);
        bench.click("LFO");
        around(&mut bench, "Morph")
    };
    let silent = page(None);
    let live = page(Some(48));
    assert_ne!(live[0], silent[0], "sounding voices sit on the morph strip");
    assert_ne!(live[1], silent[1], "the LFO shows its phase");
    assert_eq!(page(Some(72)), silent);
}

#[test]
fn sampler_and_mosaic_windows_mark_the_note_and_cutoff_of_their_own_voice() {
    // SamplerInstrumentCard.cs:319, 425, MosaicInstrumentCard.cs:686 and
    // SamplerViews.cs:654, 776-785.
    let filter = |bench: &mut Bench| find_text_position(&bench.shapes(), "live").is_some();
    let page = |pitch| {
        let mut bench = instrument_window(1, true, pitch);
        let tab = bench.button("Pitch");
        bench.click_at(tab.center());
        let keyboard = bench.button("Root key C4");
        let mut keys = bench.shapes();
        keys.retain(|shape| keyboard.contains(shape.shape.visual_bounding_rect().center()));
        let keys: String = keys.iter().map(|shape| describe(&shape.shape)).collect();
        bench.click("Filter");
        (keys, filter(&mut bench))
    };
    let silent = page(None);
    let live = page(Some(48));
    assert_ne!(live.0, silent.0, "the sounding key is marked");
    assert_eq!((silent.1, live.1), (false, true));
    assert_eq!(page(Some(72)), silent);

    let mosaic = [None, Some(48), Some(72)].map(|pitch| {
        let mut bench = instrument_window(17, true, pitch);
        bench.scroll_to_end("Zone");
        filter(&mut bench)
    });
    assert_eq!(mosaic, [false, true, false]);
}
