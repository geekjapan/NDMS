// SPDX-License-Identifier: AGPL-3.0-only
//! A held rack control must sound like a rack that was saved with the same value.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_effects::{Frame, PrepareSpec, ProcessContext, Processor};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_racks::{
    AudioRack, Chain, Child, EmbeddedSample, HostedInstrument, HostedInstrumentAddress,
    InstrumentRack, MacroMapping, MidiRack, Payload, RackControl, RackHosts, RackKind, RackState,
};
use ndms_transport::TempoMap;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const SPEC: PrepareSpec = PrepareSpec {
    sample_rate: RATE,
    max_block: BLOCK,
};

struct Tracked;

thread_local! {
    static HEAP_CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record() {
    let _ = HEAP_CALLS.try_with(|calls| calls.set(calls.get().map(|count| count + 1)));
}

// SAFETY: Allocation is delegated to System and the thread-local counter does not allocate.
unsafe impl GlobalAlloc for Tracked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracked = Tracked;

fn heapless<T>(callback: impl FnOnce() -> T) -> T {
    HEAP_CALLS.set(Some(0));
    let result = callback();
    assert_eq!(HEAP_CALLS.replace(None), Some(0));
    result
}

fn context(block: usize) -> ProcessContext<'static> {
    let start = block * BLOCK;
    ProcessContext {
        start_frame: start as u64,
        beat: start as f64 / 24_000.,
        bpm: 120.,
        playing: true,
        beats_per_bar: 4.,
        sidechain: None,
    }
}

fn tempo() -> TempoMap {
    TempoMap::from_manifest(ProjectDocument::new().manifest()).unwrap()
}

fn note(pitch: u8, velocity: f32) -> MidiEvent {
    let note_id = u64::from(pitch);
    MidiEvent {
        frame_offset: 7,
        kind: if velocity > 0. {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            }
        },
        track: 0,
        role: 0,
        channel: 0,
    }
}

/// Two short, partly overlapping notes, so mono glide, choke and releases are heard.
fn played(block: usize) -> Vec<MidiEvent> {
    match block % 24 {
        0 => vec![note(48, 0.8)],
        6 => vec![note(52, 0.6)],
        10 => vec![note(48, 0.)],
        16 => vec![note(52, 0.)],
        _ => Vec::new(),
    }
}

trait Rack {
    fn prepare(state: &RackState) -> Self;
    fn render(&mut self, block: usize) -> Vec<[f32; 2]>;
    fn hold(&mut self, control: RackControl, parameter: u32, value: Option<f32>);
    fn play_macro(&mut self, index: usize, value: f32);
    fn controls(&self) -> Vec<(RackControl, u32, std::ops::RangeInclusive<f32>)>;
}

impl Rack for InstrumentRack {
    fn prepare(state: &RackState) -> Self {
        Self::prepare(&ProjectDocument::new(), state, RATE, BLOCK, &tempo()).unwrap()
    }

    fn render(&mut self, block: usize) -> Vec<Frame> {
        let events = played(block);
        let mut output = vec![[0.; 2]; BLOCK];
        heapless(|| self.process(&mut output, &events, context(block)));
        output
    }

    fn hold(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        heapless(|| self.preview_control(control, parameter, value));
    }

    fn play_macro(&mut self, index: usize, value: f32) {
        heapless(|| self.set_macro(index, value));
    }

    fn controls(&self) -> Vec<(RackControl, u32, std::ops::RangeInclusive<f32>)> {
        let mut controls = Vec::new();
        self.visit_controls(|control, index, range| controls.push((control, index, range)));
        controls
    }
}

impl Rack for AudioRack {
    fn prepare(state: &RackState) -> Self {
        Self::prepare(state, SPEC).unwrap()
    }

    fn render(&mut self, block: usize) -> Vec<Frame> {
        let mut output: Vec<Frame> = (0..BLOCK)
            .map(|frame| {
                let phase = (block * BLOCK + frame) as f32 * 0.031;
                [phase.sin() * 0.4, (phase * 1.7).cos() * 0.3]
            })
            .collect();
        heapless(|| self.process(&mut output, context(block)));
        output
    }

    fn hold(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        heapless(|| self.preview_control(control, parameter, value));
    }

    fn play_macro(&mut self, index: usize, value: f32) {
        heapless(|| self.set_parameter(index as u32, value));
    }

    fn controls(&self) -> Vec<(RackControl, u32, std::ops::RangeInclusive<f32>)> {
        let mut controls = Vec::new();
        self.visit_controls(|control, index, range| controls.push((control, index, range)));
        controls
    }
}

impl Rack for MidiRack {
    fn prepare(state: &RackState) -> Self {
        Self::prepare(state, RATE, &tempo()).unwrap()
    }

    /// Note numbers and velocities stand in for the audio of the other racks.
    fn render(&mut self, block: usize) -> Vec<[f32; 2]> {
        let events = played(block);
        let mut output = Vec::with_capacity(256);
        heapless(|| {
            self.process((block * BLOCK) as u64, BLOCK as u32, &events, |event| {
                output.push(match event.kind {
                    MidiEventKind::NoteOn {
                        pitch, velocity, ..
                    } => [f32::from(pitch), velocity],
                    MidiEventKind::NoteOff { pitch, .. } => [-f32::from(pitch), 0.],
                    _ => [0.; 2],
                });
            });
        });
        output
    }

    fn hold(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        heapless(|| self.preview_control(control, parameter, value));
    }

    fn play_macro(&mut self, index: usize, value: f32) {
        assert!(heapless(|| self.set_macro(index, value)));
    }

    fn controls(&self) -> Vec<(RackControl, u32, std::ops::RangeInclusive<f32>)> {
        let mut controls = Vec::new();
        self.visit_controls(|control, index, range| controls.push((control, index, range)));
        controls
    }
}

type Edit = fn(&mut RackState, f32);

/// Hold one value, then release it, and compare every block with saved racks.
fn check<R: Rack>(
    name: &str,
    state: &RackState,
    control: RackControl,
    parameter: u32,
    value: f32,
    edit: Edit,
) {
    let mut saved = state.clone();
    edit(&mut saved, value);
    let mut rack = R::prepare(state);
    assert!(
        rack.controls()
            .iter()
            .any(|(id, index, range)| *id == control
                && *index == parameter
                && range.contains(&value)),
        "{name}: {control:?} {parameter} is not offered"
    );
    let mut expected = R::prepare(&saved);
    let mut original = R::prepare(state);
    rack.hold(control, parameter, Some(value));
    let mut changed = false;
    for block in 0..96 {
        let held = rack.render(block);
        assert_eq!(held, expected.render(block), "{name}: block {block}");
        changed |= held != original.render(block);
    }
    assert!(changed, "{name}: the held value made no difference");

    // A hold taken away before anything sounds leaves no trace.
    let mut released = R::prepare(state);
    released.hold(control, parameter, Some(value));
    released.hold(control, parameter, None);
    let mut original = R::prepare(state);
    for block in 0..96 {
        assert_eq!(released.render(block), original.render(block), "{name}");
    }
}

fn mapping(chain: i32, device: i32, parameter: i32, min: f32, max: f32) -> MacroMapping {
    MacroMapping {
        macro_index: 2,
        chain,
        device,
        parameter,
        min,
        max,
        curve: 1,
    }
}

fn child(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

fn synth(index: usize, value: f32) -> Payload {
    Payload::Bytes(ndms_instruments::with_parameter_value(0, None, index, value).unwrap())
}

fn keys() -> RackState {
    let mut state = RackState::empty(RackKind::Instrument);
    state.mono = true;
    state.glide = 0.1;
    state.chains = vec![
        Chain {
            instrument: child(0),
            midi: vec![child(4)],
            effects: vec![child(4)],
            ..Chain::default()
        },
        Chain {
            instrument: child(0),
            gain: 0.6,
            ..Chain::default()
        },
    ];
    state
}

fn kit() -> RackState {
    let sample = |step: f32| EmbeddedSample {
        root: 60,
        loop_enabled: false,
        channels: 1,
        frames: 12_000,
        sample_rate: f64::from(RATE),
        samples: (0..12_000).map(|i| (i as f32 * step).sin() * 0.5).collect(),
    };
    let mut state = RackState::empty(RackKind::Drum);
    state.chains = [(48, 0.05), (52, 0.11)]
        .map(|(trigger, step)| Chain {
            trigger,
            instrument: child(1),
            sampler: Some(sample(step)),
            ..Chain::default()
        })
        .into();
    state
}

#[test]
fn held_instrument_rack_controls_sound_like_their_saved_values() {
    use RackControl::*;
    let check = check::<InstrumentRack>;
    let state = keys();
    check("volume", &state, Volume, 0, 2.5, |rack, v| rack.volume = v);
    check("glide", &state, Glide, 0, 0.35, |rack, v| rack.glide = v);
    check("gain", &state, Gain(0), 0, 0.2, |rack, v| {
        rack.chains[0].gain = v;
    });
    check("pan", &state, Pan(1), 0, -0.7, |rack, v| {
        rack.chains[1].pan = v;
    });
    check("synth", &state, Instrument(0), 1, 0.9, |rack, v| {
        rack.chains[0].instrument.payload = synth(1, v);
    });
    let velocity = Midi { chain: 0, slot: 0 };
    check("velocity", &state, velocity, 0, 0.4, |rack, v| {
        rack.chains[0].midi[0].params = vec![v];
    });

    let state = kit();
    check("swing", &state, Swing, 0, 0.9, |rack, v| rack.swing = v);
    check("humanize", &state, Humanize, 0, 0.8, |rack, v| {
        rack.humanize = v;
    });
    check("tune", &state, Tune(1), 0, -7., |rack, v| {
        rack.chains[1].tune = v as i32;
    });
    check("decay", &state, Decay(0), 0, 0.2, |rack, v| {
        rack.chains[0].decay = v;
    });
}

#[test]
fn a_held_macro_drives_every_mapped_target_through_its_curve() {
    let mut state = keys();
    state.mappings = vec![
        mapping(0, -2, 0, 0.2, 1.8),
        mapping(0, -2, 1, -1., 0.5),
        mapping(0, -1, 1, 0.1, 0.9),
        mapping(0, -1000, 0, 0.3, 3.),
        mapping(0, 0, 0, 0.5, 1.5),
    ];
    check::<InstrumentRack>("keys", &state, RackControl::Macro, 2, 0.7, |rack, v| {
        rack.macro_values[2] = v;
    });
    let mut kit = kit();
    kit.mappings = vec![mapping(0, -2, 2, -5., 9.), mapping(1, -2, 3, 0.1, 0.6)];
    check::<InstrumentRack>("kit", &kit, RackControl::Macro, 2, 0.6, |rack, v| {
        rack.macro_values[2] = v;
    });
    let mut outer = RackState::empty(RackKind::Instrument);
    outer.chains = vec![Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(kit)),
            ..Child::default()
        },
        ..Chain::default()
    }];
    outer.mappings = vec![mapping(0, -1, 2, 0.2, 0.9)];
    check::<InstrumentRack>("nested", &outer, RackControl::Macro, 2, 0.8, |rack, v| {
        rack.macro_values[2] = v;
    });
}

#[test]
fn held_effect_rack_controls_sound_like_their_saved_values() {
    use RackControl::*;
    let check = check::<AudioRack>;
    let mut state = RackState::empty(RackKind::Audio);
    state.dry_wet = 0.5;
    state.chains = [[0, 63], [64, 127]]
        .map(|velocity| Chain {
            velocity,
            effects: vec![child(4)],
            ..Chain::default()
        })
        .into();
    state.chains[1].gain = 0.3;
    check("volume", &state, Volume, 0, 3., |rack, v| rack.volume = v);
    check("dry/wet", &state, DryWet, 0, 0.9, |rack, v| {
        rack.dry_wet = v;
    });
    check("gain", &state, Gain(0), 0, 2.2, |rack, v| {
        rack.chains[0].gain = v;
    });
    check("pan", &state, Pan(1), 0, 0.8, |rack, v| {
        rack.chains[1].pan = v;
    });
    state.mode = 1;
    check("series gain", &state, Gain(1), 0, 1.7, |rack, v| {
        rack.chains[1].gain = v;
    });
    state.mode = 2;
    state.selector = 0.1;
    check("selector", &state, Selector, 0, 0.9, |rack, v| {
        rack.selector = v;
    });
    state.mappings = vec![
        mapping(-1, -3, 0, 0., 1.),
        mapping(1, 0, 0, 0.2, 1.4),
        mapping(1, -2, 0, 0.5, 2.),
        mapping(1, -2, 1, 0., 1.),
    ];
    check("macro", &state, Macro, 2, 0.95, |rack, v| {
        rack.macro_values[2] = v;
    });
}

#[test]
fn held_midi_rack_controls_play_like_their_saved_values() {
    use RackControl::*;
    let check = check::<MidiRack>;
    let mut state = RackState::empty(RackKind::Midi);
    state.chains = [[0, 63], [64, 127]]
        .map(|select| Chain {
            select,
            midi: vec![child(4)],
            ..Chain::default()
        })
        .into();
    state.chains[1].transpose = 12;
    check("transpose", &state, Transpose(0), 0, -5., |rack, v| {
        rack.chains[0].transpose = v as i32;
    });
    check("scale", &state, VelocityScale(1), 0, 0.5, |rack, v| {
        rack.chains[1].velocity_scale = v;
    });
    let velocity = Midi { chain: 1, slot: 0 };
    check("velocity", &state, velocity, 0, 0.3, |rack, v| {
        rack.chains[1].midi[0].params = vec![v];
    });
    state.mode = 2;
    state.selector = 0.1;
    check("selector", &state, Selector, 0, 0.9, |rack, v| {
        rack.selector = v;
    });
    state.mappings = vec![mapping(-1, -3, 0, 0., 1.), mapping(1, -1000, 0, 0.3, 2.)];
    check("macro", &state, Macro, 2, 0.95, |rack, v| {
        rack.macro_values[2] = v;
    });
}

/// Lanes keep moving under a held macro. Release must land on the latest played value.
#[test]
fn a_released_macro_returns_to_the_latest_played_value() {
    fn check<R: Rack>(state: &RackState) {
        let mut rack = R::prepare(state);
        let mut held = R::prepare(state);
        let mut played = R::prepare(state);
        held.play_macro(2, 0.9);
        rack.hold(RackControl::Macro, 2, Some(0.9));
        for block in 0..24 {
            rack.play_macro(2, 0.3);
            assert_eq!(rack.render(block), held.render(block), "held {block}");
        }
        // Compare from a stopped rack, so the notes above leave no history.
        let mut rack = R::prepare(state);
        rack.hold(RackControl::Macro, 2, Some(0.9));
        rack.play_macro(2, 0.3);
        rack.hold(RackControl::Macro, 2, None);
        played.play_macro(2, 0.3);
        for block in 0..24 {
            assert_eq!(rack.render(block), played.render(block), "released {block}");
        }
    }
    let mut state = keys();
    state.mappings = vec![
        mapping(0, -2, 0, 0.2, 1.8),
        mapping(0, -1, 1, 0.1, 0.9),
        mapping(0, -1000, 0, 0.3, 3.),
        mapping(0, 0, 0, 0.5, 1.5),
    ];
    check::<InstrumentRack>(&state);
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![Chain {
        effects: vec![child(4)],
        ..Chain::default()
    }];
    state.mappings = vec![mapping(0, 0, 0, 0.2, 1.4), mapping(0, -2, 0, 0.5, 2.)];
    check::<AudioRack>(&state);
    let mut state = RackState::empty(RackKind::Midi);
    state.chains = vec![Chain {
        midi: vec![child(4)],
        ..Chain::default()
    }];
    state.mappings = vec![mapping(0, -1000, 0, 0.3, 2.)];
    check::<MidiRack>(&state);
}

/// A plug-in that joins while the rack plays must find the same list of controls. The list is
/// addressed by position, and the audio thread refuses a graph with another one.
#[test]
fn a_loading_plugin_does_not_change_the_controls_of_its_rack() {
    struct Worker;
    impl HostedInstrument for Worker {
        fn identifier(&self) -> &str {
            "vst2:0000002a"
        }
        fn process(&mut self, _: &mut [Frame], _: &[MidiEvent], _: ProcessContext<'_>) {}
        fn latency_frames(&self) -> usize {
            0
        }
        fn reset(&mut self) {}
        fn bind_macro_parameter(&mut self, _: u32) -> bool {
            true
        }
        fn is_prepared_live(&self) -> bool {
            true
        }
    }
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: Child {
            plugin_id: "vst2:0000002a".into(),
            ..Child::default()
        },
        ..Chain::default()
    });
    state.mappings.push(MacroMapping {
        macro_index: 2,
        chain: 0,
        device: -1,
        parameter: 0,
        min: 0.,
        max: 1.,
        curve: 0,
    });
    let project = ProjectDocument::new();
    let rack = |instruments| {
        let hosts = RackHosts {
            allow_unavailable: true,
            instruments,
            ..RackHosts::default()
        };
        InstrumentRack::prepare_with_hosted(&project, &state, SPEC, &tempo(), Some(0), hosts)
            .unwrap()
    };
    let address = HostedInstrumentAddress {
        chain: 0,
        drum: None,
    };
    let worker: Box<dyn HostedInstrument> = Box::new(Worker);
    let loading = rack(Default::default());
    let mut ready = rack([(address, worker)].into());
    assert_eq!(ready.controls(), loading.controls());
    assert!(ready.can_attach_hosted_from(&loading));
    heapless(|| ready.set_macro(2, 0.5));
}
