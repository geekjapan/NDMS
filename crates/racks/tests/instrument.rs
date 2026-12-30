// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_effects::ProcessContext;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, InstrumentRack, MacroMapping, Payload, RackKind, RackState};
use ndms_transport::TempoMap;

const RATE: u32 = 48_000;
const LEGACY: &[u8] = include_bytes!("instrument/instrument-v8.bin");
const CURRENT: &[u8] = include_bytes!("instrument/instrument-v11.bin");
const DRUM: &[u8] = include_bytes!("instrument/drum-v11.bin");

struct Allocator;

thread_local! {
    static CALLBACK: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = CALLBACK.try_with(|value| {
        if let Some(current) = value.get() {
            value.set(Some(current + 1));
        }
    });
}

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn no_allocations(callback: impl FnOnce()) {
    CALLBACK.set(Some(0));
    callback();
    assert_eq!(CALLBACK.replace(None), Some(0));
}

fn midi(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        kind,
        track: 0,
        role: 0,
        channel: 0,
    }
}

fn note(at: u32, pitch: u8, velocity: u8) -> MidiEvent {
    let note_id = u64::from(pitch);
    midi(
        at,
        if velocity == 0 {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            }
        } else {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: ndms_midi::normalized_velocity(velocity),
            }
        },
    )
}

fn prepare(state: &RackState, max_block: usize) -> InstrumentRack {
    let project = ProjectDocument::new();
    let tempo = TempoMap::from_manifest(project.manifest()).unwrap();
    InstrumentRack::prepare(&project, state, RATE, max_block, &tempo).unwrap()
}

fn context(start_frame: u64) -> ProcessContext<'static> {
    ProcessContext {
        start_frame,
        beat: start_frame as f64 / 24_000.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

fn compare(frames: &[[f32; 2]], expected: &[u8]) {
    assert_eq!(frames.len() * 8, expected.len());
    let max = frames
        .iter()
        .flatten()
        .zip(expected.chunks_exact(4))
        .map(|(&actual, bytes)| {
            let expected = f32::from_le_bytes(bytes.try_into().unwrap());
            assert!(actual.is_finite());
            (actual - expected).abs()
        })
        .fold(0.0, f32::max);
    assert!(max <= 2e-6, "peak sample error {max:e}");
    eprintln!("peak sample error {max:e}");
}

#[test]
fn sampler_lfo_is_local_to_the_sounding_rack_pad() {
    let mut state = RackState::empty(RackKind::Drum);
    for trigger in [36, 37] {
        state.chains.push(Chain {
            trigger,
            instrument: Child {
                kind: 1,
                ..Default::default()
            },
            sampler: Some(ndms_racks::EmbeddedSample {
                channels: 1,
                root: trigger,
                loop_enabled: false,
                frames: 512,
                sample_rate: 48_000.,
                samples: vec![0.25; 512],
            }),
            ..Default::default()
        });
    }
    let mut rack = prepare(&state, 128);
    let meters = rack.observe();
    let mut frames = [[0.; 2]; 128];
    let hit = [note(0, 37, 100)];
    no_allocations(|| rack.process(&mut frames, &hit, context(0)));
    assert_eq!(meters.lfo_playback(0, 0, 0).unwrap().phase, -1.);
    let live = meters.lfo_playback(1, 0, 0).unwrap();
    assert!(live.phase > 0.);
    assert!((live.value - (std::f32::consts::TAU * live.phase).sin()).abs() < 1e-6);
    for block in 1..=4 {
        no_allocations(|| rack.process(&mut frames, &[], context(128 * block)));
    }
    assert_eq!(meters.lfo_playback(1, 0, 0).unwrap().phase, -1.);
}

#[test]
fn stopped_rack_advances_idle_sources_without_starting_rhythm() {
    let mut state = RackState::empty(RackKind::Instrument);
    for kind in [12, 11] {
        state.chains.push(Chain {
            instrument: Child {
                kind,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let mut rack = prepare(&state, 128);
    let meters = rack.observe();
    let mut status = [0.0; 21];
    let mut frames = [[0.0; 2]; 128];
    for playing in [false, true, false] {
        let mut clock = context(0);
        clock.playing = playing;
        no_allocations(|| rack.process(&mut frames, &[], clock));
        assert_eq!(meters.instrument_scope(0, &mut status), 21);
        assert_eq!(status[0], if playing { 0.0 } else { -1.0 });
        assert!(rack.needs_stopped_idle_render());
    }
}

#[test]
fn local_pitch_wheel_changes_only_the_selected_chain_or_nested_pad() {
    let leaf = |kind| Chain {
        instrument: Child {
            kind,
            ..Child::default()
        },
        trigger: 61,
        ..Chain::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(leaf(6));
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(leaf(7));
    state.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut rack = prepare(&state, 1024);
    let root = rack.observe();
    let mut nested = None;
    rack.observe_nested_drums(|outer, readback| {
        assert_eq!(outer, 1);
        nested = Some(readback);
    });
    let nested = nested.unwrap();
    assert!(root.pitch_wheel(1).is_none());
    assert!(nested.pitch_wheel(1).is_none());
    let wheels = [root.pitch_wheel(0).unwrap(), nested.pitch_wheel(0).unwrap()];
    assert!(wheels[0] != wheels[1]);
    for index in 0..2 {
        rack.enable_part_tap(index).unwrap();
    }
    let render = |rack: &mut InstrumentRack| -> [Vec<[f32; 2]>; 2] {
        let mut frames = [[0.0; 2]; 1024];
        no_allocations(|| {
            rack.reset();
            rack.process(&mut frames, &[note(0, 61, 110)], context(0));
        });
        std::array::from_fn(|i| rack.part_output(i, true).unwrap().to_vec())
    };
    let reference = render(&mut rack);
    for (i, wheel) in wheels.into_iter().enumerate() {
        assert!(reference[i].iter().any(|frame| *frame != [0.0; 2]));
        wheel.set(12_288);
        let bent = render(&mut rack);
        assert_ne!(bent[i], reference[i]);
        assert_eq!(bent[1 - i], reference[1 - i]);
        wheel.release();
        assert_eq!(render(&mut rack), reference);
    }
}

/// A Twin's step record takes what reaches the instrument (TwinVoices.cpp:259-267 at ea4778c2),
/// so a pad of a nested drum rack records its tuned note (DrumRack.h:55-57, DrumRack.cpp:43-56).
#[test]
fn a_twin_on_a_chain_or_nested_pad_tells_the_notes_it_gets() {
    let twin = || Child {
        kind: 18,
        ..Child::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    for (trigger, tune) in [(61, 5), (62, 0)] {
        drum.chains.push(Chain {
            instrument: twin(),
            trigger,
            tune,
            ..Chain::default()
        });
    }
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: twin(),
        key: [0, 60],
        ..Chain::default()
    });
    state.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mut rack = prepare(&state, 128);
    let root = rack.observe();
    let mut nested = None;
    rack.observe_nested_drums(|_, readback| nested = Some(readback));
    let nested = nested.unwrap();
    assert!(root.twin_input(1).is_none());
    let inputs = [
        root.twin_input(0),
        nested.twin_input(0),
        nested.twin_input(1),
    ];
    let inputs = inputs.map(Option::unwrap);
    let mut cursors = inputs.map(|input| input.cursor());
    let played = [note(0, 60, 100), note(8, 61, 90), note(16, 61, 0)];
    let mut frames = [[0.0; 2]; 128];
    no_allocations(|| rack.process(&mut frames, &played, context(0)));
    let mut heard = [0, 1, 2].map(|i| inputs[i].read(&mut cursors[i]).unwrap());
    // A chain without MIDI effects passes every release on.
    heard[0].retain(|(pitch, velocity)| *velocity > 0 || *pitch == 60);
    assert_eq!(heard, [vec![(60, 100)], vec![(66, 90), (66, 0)], vec![]]);
}

#[test]
fn restores_native_key_split_macro_pan_and_levels() {
    let state = RackState::decode(RackKind::Instrument, CURRENT).unwrap();
    assert_eq!(state.encode().unwrap(), CURRENT);
    let mut instrument = prepare(&state, 128);
    let notes = [
        note(17, 59, 100),
        note(81, 60, 91),
        note(217, 59, 0),
        note(217, 60, 0),
    ];
    let mut frames = [[0.0; 2]; 512];
    no_allocations(|| instrument.process(&mut frames, &notes, context(0)));
    assert!(frames[..17].iter().all(|frame| *frame == [0.0; 2]));
    assert!(frames[17..81].iter().any(|frame| frame[0] != 0.0));
    assert!(frames[..81].iter().all(|frame| frame[1] == 0.0));
    assert!(frames[81..].iter().any(|frame| frame[1] != 0.0));
    compare(&frames, include_bytes!("instrument/instrument-v11.f32le"));
}

#[test]
fn restores_nested_drum_pcm_note_off_and_pad_choke() {
    let state = RackState::decode(RackKind::Instrument, DRUM).unwrap();
    assert_eq!(state.encode().unwrap(), DRUM);
    let drums = state.chains[0].instrument.payload.rack().unwrap();
    assert_eq!(drums.kind, RackKind::Drum);
    assert_eq!(drums.chains[0].sampler.as_ref().unwrap().samples.len(), 512);
    assert_eq!(
        drums.chains[1].sampler.as_ref().unwrap().samples.len(),
        1024
    );

    let mut rack = prepare(&state, 512);
    let notes = [
        note(5, 36, 100),
        note(8, 36, 0),
        note(72, 38, 91),
        note(76, 38, 0),
    ];
    let mut frames = [[0.0; 2]; 512];
    no_allocations(|| rack.process(&mut frames, &notes, context(0)));
    assert_ne!(frames[42], [0.0; 2], "pad keeps playing after note-off");
    assert_eq!(frames[94], [0.0; 2], "next pad chokes the first pad");
    assert_ne!(
        frames[109], [0.0; 2],
        "second pad keeps playing after note-off"
    );
    compare(&frames, include_bytes!("instrument/drum-v11.f32le"));
    no_allocations(|| rack.reset());
}

/// A Drum Rack passes controllers to every pad and leaves the pedal to it (DrumRack.h:29,
/// RackInstrument.cpp:394-425).
#[test]
fn pads_hear_the_wheels_and_only_a_damper_hears_the_pedal() {
    let play = |instrument: Child, extra: &[MidiEvent]| {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument,
            trigger: 36,
            tune: 12,
            ..Chain::default()
        });
        let mut events = vec![note(0, 36, 100), note(1_024, 36, 0)];
        events.extend(extra);
        events.sort_by_key(|event| event.frame_offset);
        let mut frames = vec![[0.0; 2]; 24_000];
        prepare(&drum, 24_000).process(&mut frames, &events, context(0));
        assert!(frames[..1_024].iter().any(|frame| *frame != [0.0; 2]));
        frames
    };
    let synth = || Child {
        kind: 0,
        ..Child::default()
    };
    let keys = || Child {
        kind: 16,
        ..Child::default()
    };
    let at = |frame, controller, value| midi(frame, MidiEventKind::controller(controller, value));

    let plain = play(synth(), &[]);
    let bent = play(synth(), &[at(512, 128, 1.0)]);
    assert_eq!(plain[..512], bent[..512]);
    assert_ne!(plain[512..], bent[512..]);
    let expression = MidiEventKind::Expression {
        note_id: 36,
        pitch: 48,
        dimension: ndms_midi::ExpressionDimension::Pitch,
        value: 2.0,
    };
    assert_ne!(play(synth(), &[midi(512, expression)]), plain);
    assert_eq!(play(synth(), &[at(512, 64, 1.0)]), plain);

    let plain = play(keys(), &[]);
    let held = play(keys(), &[at(512, 64, 1.0)]);
    assert_ne!(held[1_024..], plain[1_024..]);
}

#[test]
fn muted_pad_retains_independent_pre_and_post_keys() {
    let state = RackState::decode(RackKind::Instrument, DRUM).unwrap();
    let mut drums = state.chains[0].instrument.payload.rack().unwrap().clone();
    drums.chains[0].mute = true;
    let mut rack = prepare(&drums, 128);
    rack.enable_part_tap(0).unwrap();
    rack.enable_part_tap(1).unwrap();
    let mut frames = [[0.0; 2]; 128];
    no_allocations(|| rack.process(&mut frames, &[note(5, 36, 100)], context(0)));
    assert_eq!(frames, [[0.0; 2]; 128]);
    let pre = rack.part_output(0, true).unwrap();
    let post = rack.part_output(0, false).unwrap();
    assert_eq!(pre[5][0], pre[5][1]);
    assert!(post[42][1].abs() < pre[42][1].abs());
    assert_eq!(rack.part_output(1, true).unwrap(), &[[0.0; 2]; 128]);
}

#[test]
fn restores_legacy_fixture_without_mutating_chain_copies() {
    let mut state = RackState::decode(RackKind::Instrument, LEGACY).unwrap();
    assert_eq!(state.version, 8);
    assert_eq!(state.chains.len(), 3);
    assert_eq!(state.chains[0].name, "Low");
    assert!(state.chains[1].mute && state.chains[2].solo);
    assert_eq!(state.chains[2].velocity, [96, 127]);
    assert_eq!(state.macro_names[0], "Bright");
    assert_eq!(state.mappings.len(), 4);
    let original = state.clone();
    assert_eq!(state.move_chain(0, 2).unwrap(), [Some(2), Some(0), Some(1)]);
    assert_eq!(state.chains[2].name, "Low");
    assert_eq!(state.mappings[0].chain, 2);
    state.move_chain(2, 0).unwrap();
    assert_eq!(state, original);
    assert_eq!(state.duplicate_chain(0).unwrap(), 1);
    assert_eq!(
        state
            .mappings
            .iter()
            .filter(|mapping| mapping.chain == 1)
            .count(),
        2
    );
    state.chains[1].name = "Copy".into();
    state.chains[1].effects[0].params[0] = -8.0;
    assert_eq!(state.chains[0].name, "Low");
    assert_ne!(
        state.chains[0].effects[0].params[0],
        state.chains[1].effects[0].params[0]
    );
    let saved = state.encode().unwrap();
    state.version = 11;
    assert_eq!(
        RackState::decode(RackKind::Instrument, &saved).unwrap(),
        state
    );
}

#[test]
fn archived_v8_fixture_routes_to_solo_chain() {
    let state = RackState::decode(RackKind::Instrument, LEGACY).unwrap();
    let mut rack = prepare(&state, 512);
    let mut frames = [[0.0; 2]; 512];
    rack.process(
        &mut frames,
        &[note(17, 60, 100), note(217, 60, 0)],
        context(0),
    );
    compare(&frames, include_bytes!("instrument/instrument-v8.f32le"));
}

#[test]
fn detects_v1_v2_invalid_lengths_and_forbidden_placement() {
    for version in [1u32, 2] {
        let mut state = b"NRK1".to_vec();
        state.extend(version.to_le_bytes());
        state.extend([0; 36]); // 8 macros and no mappings
        state.extend(1u32.to_le_bytes());
        state.extend(1f32.to_le_bytes());
        state.extend([0; 6]); // pan, mute and solo
        if version == 2 {
            state.extend(36i32.to_le_bytes());
        }
        state.extend((-1i32).to_le_bytes());
        state.extend([0; 8]); // empty instrument state and no effects
        let parsed = RackState::decode(RackKind::Drum, &state).unwrap();
        assert_eq!(parsed.chains[0].trigger, if version == 2 { 36 } else { -1 });
    }
    for len in 0..CURRENT.len() {
        assert!(RackState::decode(RackKind::Instrument, &CURRENT[..len]).is_err());
    }
    let mut huge = CURRENT.to_vec();
    huge[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(RackState::decode(RackKind::Instrument, &huge).is_err());
    let child = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(RackState::empty(RackKind::Drum))),
        ..Child::default()
    };
    let mut forbidden = RackState::empty(RackKind::Drum);
    forbidden.chains.push(Chain {
        instrument: child,
        ..Chain::default()
    });
    assert!(forbidden.encode().is_err());
}

#[test]
fn children_move_and_copy_with_independent_macro_slots() {
    let mut rack = RackState::empty(RackKind::Instrument);
    let a = Child {
        kind: 4,
        params: vec![0.25],
        ..Child::default()
    };
    let b = Child {
        kind: 0,
        params: vec![0.75],
        ..Child::default()
    };
    rack.chains.push(Chain {
        effects: vec![a.clone(), b.clone()],
        midi: vec![b.clone(), a.clone()],
        ..Chain::default()
    });
    for device in [0, 1, -1000, -1001] {
        rack.mappings.push(MacroMapping {
            macro_index: 0,
            chain: 0,
            device,
            parameter: 0,
            min: 0.0,
            max: 1.0,
            curve: 0,
        });
    }
    assert_eq!(rack.move_child(0, false, 0, 1).unwrap(), [Some(1), Some(0)]);
    assert_eq!(rack.move_child(0, true, 0, 1).unwrap(), [Some(1), Some(0)]);
    assert_eq!(rack.chains[0].effects, [b.clone(), a.clone()]);
    assert_eq!(rack.chains[0].midi, [a.clone(), b.clone()]);
    rack.duplicate_child(0, false, 0, 0).unwrap();
    rack.duplicate_child(0, true, 1, 2).unwrap();
    assert_eq!(rack.chains[0].effects, [b.clone(), b.clone(), a.clone()]);
    assert_eq!(rack.chains[0].midi, [a, b.clone(), b]);
    assert_eq!(
        rack.mappings
            .iter()
            .map(|item| item.device)
            .collect::<Vec<_>>(),
        [2, 1, -1001, -1000, 0, -1002]
    );
    let before = rack.clone();
    assert!(rack.duplicate_child(0, true, 4, 0).is_err());
    assert_eq!(rack, before);
}

#[test]
fn f1669_hosted_drum_attachment_does_not_allocate_or_replay_released_notes() {
    use ndms_racks::{HostedInstrument, HostedInstrumentAddress, RackHosts};
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    struct PadWorker(Arc<AtomicU32>);
    impl HostedInstrument for PadWorker {
        fn identifier(&self) -> &str {
            "vst2:0000002a"
        }
        fn process(
            &mut self,
            frames: &mut [[f32; 2]],
            events: &[MidiEvent],
            _: ProcessContext<'_>,
        ) {
            for event in events {
                if let MidiEventKind::NoteOn {
                    note_id, pitch: 64, ..
                } = event.kind
                {
                    self.0.fetch_or(1 << note_id, Ordering::Relaxed);
                    frames.fill([0.25; 2]);
                }
            }
        }
        fn latency_frames(&self) -> usize {
            0
        }
        fn reset(&mut self) {}
        fn is_prepared_live(&self) -> bool {
            true
        }
    }

    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        instrument: Child {
            plugin_id: "vst2:0000002a".into(),
            ..Child::default()
        },
        trigger: 61,
        tune: 3,
        ..Chain::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let project = ProjectDocument::new();
    let tempo = TempoMap::constant(120.0).unwrap();
    let prepare = |hosts| {
        InstrumentRack::prepare_with_hosted(
            &project,
            &rack,
            ndms_effects::PrepareSpec {
                sample_rate: RATE,
                max_block: 64,
            },
            &tempo,
            Some(0),
            hosts,
        )
        .unwrap()
    };
    let mut previous = prepare(RackHosts {
        allow_unavailable: true,
        ..Default::default()
    });
    let played = Arc::new(AtomicU32::new(0));
    let mut hosts = RackHosts::default();
    hosts.instruments.insert(
        HostedInstrumentAddress {
            drum: Some(0),
            chain: 0,
        },
        Box::new(PadWorker(played.clone())),
    );
    let mut next = prepare(hosts);
    let note = |at, note_id, velocity| {
        midi(
            at,
            MidiEventKind::NoteOn {
                note_id,
                pitch: 61,
                velocity,
            },
        )
    };
    let events = [note(0, 1, 1.0), note(1, 1, 0.0), note(2, 2, 1.0)];
    let mut frames = [[1.0; 2]; 64];
    no_allocations(|| previous.process(&mut frames, &events, context(0)));
    assert_eq!(frames, [[0.0; 2]; 64]);
    no_allocations(|| {
        assert!(next.can_attach_hosted_from(&previous));
        next.continue_hosted_from(&mut previous);
        next.process(&mut frames, &[], context(64));
    });
    assert_eq!(played.load(Ordering::Relaxed), 1 << 2);
    assert!(frames.iter().any(|frame| frame[0] != 0.0));
    played.store(0, Ordering::Relaxed);
    no_allocations(|| next.process(&mut frames, &[], context(128)));
    assert_eq!(played.load(Ordering::Relaxed), 0);
}

#[test]
fn f1669_pending_drum_group_replays_only_the_pad_that_survived_choke() {
    use ndms_racks::{HostedInstrument, HostedInstrumentAddress, RackHosts};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    struct PadWorker(Arc<AtomicUsize>);
    impl HostedInstrument for PadWorker {
        fn identifier(&self) -> &str {
            "vst2:0000002a"
        }
        fn process(&mut self, _: &mut [[f32; 2]], events: &[MidiEvent], _: ProcessContext<'_>) {
            let attacks = events.iter().filter(|event| {
                matches!(event.kind, MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0)
            }).count();
            self.0.fetch_add(attacks, Ordering::Relaxed);
        }
        fn latency_frames(&self) -> usize {
            0
        }
        fn reset(&mut self) {}
        fn is_prepared_live(&self) -> bool {
            true
        }
    }

    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains = [60, 61]
        .map(|trigger| Chain {
            instrument: Child {
                plugin_id: "vst2:0000002a".into(),
                ..Child::default()
            },
            trigger,
            choke_group: 1,
            ..Chain::default()
        })
        .to_vec();
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let project = ProjectDocument::new();
    let tempo = TempoMap::constant(120.0).unwrap();
    let prepare = |hosts| {
        InstrumentRack::prepare_with_hosted(
            &project,
            &root,
            ndms_effects::PrepareSpec {
                sample_rate: RATE,
                max_block: 64,
            },
            &tempo,
            Some(0),
            hosts,
        )
        .unwrap()
    };
    let mut pending = prepare(RackHosts {
        allow_unavailable: true,
        ..Default::default()
    });
    let [first, second] = std::array::from_fn(|_| Arc::new(AtomicUsize::new(0)));
    let mut hosts = RackHosts::default();
    for (chain, worker) in [Arc::clone(&first), Arc::clone(&second)]
        .into_iter()
        .enumerate()
    {
        hosts.instruments.insert(
            HostedInstrumentAddress {
                drum: Some(0),
                chain,
            },
            Box::new(PadWorker(worker)),
        );
    }
    let mut ready = prepare(hosts);
    let mut frames = [[1.0; 2]; 64];
    no_allocations(|| {
        pending.process(&mut frames, &[note(1, 60, 100)], context(0));
        pending.process(&mut frames, &[note(2, 61, 100)], context(64));
    });
    assert_eq!(frames, [[0.0; 2]; 64]);
    no_allocations(|| {
        assert!(ready.can_attach_hosted_from(&pending));
        ready.continue_hosted_from(&mut pending);
        ready.process(&mut frames, &[], context(128));
    });
    assert_eq!(first.load(Ordering::Relaxed), 0);
    assert_eq!(second.load(Ordering::Relaxed), 1);
}

/// A note edit builds an equal rack. The pinned engine keeps its devices running.
#[test]
fn observed_effects_ring_on_unchanged_in_an_equal_rack() {
    const HALF: usize = 6_000;
    let mut restarted = Vec::new();
    let mut recounted = Vec::new();
    const RACK: u32 = 5;
    let effects = (0..31).filter(|&kind| ndms_effects::builtin_parameters(kind).is_some());
    for kind in effects.filter(|&kind| kind != RACK) {
        let state = RackState {
            chains: vec![Chain {
                instrument: Child {
                    kind: 0,
                    ..Child::default()
                },
                effects: vec![Child {
                    kind: kind as i32,
                    ..Child::default()
                }],
                ..Chain::default()
            }],
            ..RackState::empty(RackKind::Instrument)
        };
        let play = |replace: bool| {
            let mut rack = prepare(&state, HALF);
            let mut readback = rack.observe();
            let mut frames = vec![[0.0; 2]; 2 * HALF];
            rack.process(
                &mut frames[..HALF],
                &[note(0, 60, 100), note(5_500, 60, 0)],
                context(0),
            );
            let mut next = prepare(&state, HALF);
            if replace {
                readback = next.observe();
                no_allocations(|| assert!(next.continue_unchanged_from(&mut rack)));
                rack = next;
            }
            rack.process(&mut frames[HALF..], &[], context(HALF as u64));
            let mut scope = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
            if let Some(observer) = readback.effect(0, 0) {
                let shows = observer.read_desktop_scope(&mut scope) > 0;
                assert!(shows, "effect {kind} shows nothing");
                // Strata and Lens also number their processor.
                match kind {
                    15 => scope[34] = 0.0,
                    22 => scope[21] = 0.0,
                    _ => {}
                }
            }
            (frames, scope)
        };
        let ((kept, shown), (replaced, counted)) = (play(false), play(true));
        if kept != replaced {
            restarted.push(kind);
        }
        if shown != counted {
            recounted.push(kind);
        }
    }
    assert!(restarted.is_empty(), "{restarted:?}");
    // InstrumentRackEngine keeps its processors when notes change, so their meters go on.
    assert!(recounted.is_empty(), "{recounted:?}");
}

/// A reset for the playhead leaves a Strata take inside an instrument rack open,
/// and a Strata stop command closes it while keeping the recorded audio.
#[test]
fn a_strata_command_closes_the_take_of_a_strata_inside_the_rack() {
    let state = RackState {
        chains: vec![Chain {
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            effects: vec![Child {
                kind: 15,
                params: vec![100.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..Child::default()
            }],
            ..Chain::default()
        }],
        ..RackState::empty(RackKind::Instrument)
    };
    let mut rack = prepare(&state, 24_000);
    let readback = rack.observe();
    let recording = || {
        let status = readback.effect(0, 0).unwrap().strata_status();
        status.unwrap().recording
    };
    assert!(readback.effect_actions(0, 0).unwrap().enqueue(0, 0, 0.0));
    let mut frames = vec![[0.0; 2]; 2_400];
    rack.process(&mut frames, &[note(0, 60, 100)], context(0));
    assert!(recording());
    rack.reset();
    assert!(recording(), "a moved playhead leaves the take alone");
    assert!(readback.effect_actions(0, 0).unwrap().enqueue(3, 0, 0.0));
    no_allocations(|| rack.process(&mut frames, &[], context(2_400)));
    assert!(!recording());
    let stored = readback.effect(0, 0).unwrap().read_strata_loop(1 << 20);
    assert!(stored.unwrap().len() >= 2_400 * 8, "the take is kept");
}

#[test]
fn an_observed_loop_and_echo_play_on_in_an_equal_rack() {
    const LOOP: usize = 6_000;
    let mut saved = Vec::new();
    for word in [1, RATE as i32, LOOP as i32, 1, 1, 0, 0, 1] {
        saved.extend(word.to_le_bytes());
    }
    for _ in 0..2 * LOOP {
        saved.extend(0.25_f32.to_le_bytes());
    }
    let chain = |kind, payload| Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        effects: vec![Child {
            kind,
            payload,
            ..Child::default()
        }],
        ..Chain::default()
    };
    let state = RackState {
        chains: vec![
            chain(15, Payload::Bytes(saved)),
            chain(3, Child::default().payload),
        ],
        ..RackState::empty(RackKind::Instrument)
    };
    let mut running = prepare(&state, 24_000);
    let before = running.observe();
    assert!(before.effect_actions(0, 0).unwrap().enqueue(2, 0, 0.0));
    let mut frames = vec![[0.0; 2]; 24_000];
    running.process(
        &mut frames,
        &[note(0, 60, 100), note(2_000, 60, 0)],
        context(0),
    );

    let mut next = prepare(&state, 24_000);
    let after = next.observe();
    no_allocations(|| {
        assert!(next.continue_unchanged_from(&mut running));
        next.continue_strata_from(&mut running);
    });
    next.process(&mut frames[..256], &[], context(24_000));
    let scope = |readback: &ndms_racks::RackReadback| {
        let mut scope = [0.0; 35];
        let observer = readback.effect(0, 0).unwrap();
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        scope
    };
    let (old, new) = (scope(&before), scope(&after));
    assert_eq!((new[0], new[3]), (2.0, 1.0), "the loop plays on");
    assert_eq!(new[34], old[34], "the same processor");
    assert_ne!(new[2], old[2], "its position moves");
    assert_eq!(
        after.effect(0, 0).unwrap().read_strata_loop(1 << 20),
        before.effect(0, 0).unwrap().read_strata_loop(1 << 20)
    );
    assert!(after.chain_level(1).unwrap() > 0.0, "the echo rings on");
}

/// RackInstrument.h:95 and RackState.cpp:340-350. Nota adds up what the devices report and does
/// not line the chains up. Its plug-ins run in its own process, so there is no time of a worker.
#[test]
fn f1858_chains_stay_where_nota_plays_them_next_to_a_slow_worker() {
    use ndms_racks::{HostedInstrument, HostedInstrumentAddress, RackHosts};
    use std::collections::VecDeque;

    struct Click {
        queue: VecDeque<[f32; 2]>,
        worker: usize,
    }
    impl HostedInstrument for Click {
        fn identifier(&self) -> &str {
            "vst2:0000002a"
        }
        fn process(
            &mut self,
            frames: &mut [[f32; 2]],
            events: &[MidiEvent],
            _: ProcessContext<'_>,
        ) {
            for (at, frame) in frames.iter_mut().enumerate() {
                let starts = events.iter().any(|event| {
                    event.frame_offset as usize == at
                        && matches!(event.kind, MidiEventKind::NoteOn { .. })
                });
                self.queue.push_back([f32::from(u8::from(starts)); 2]);
                *frame = self.queue.pop_front().unwrap();
            }
        }
        fn latency_frames(&self) -> usize {
            self.queue.len()
        }
        fn pipeline_frames(&self) -> usize {
            self.worker
        }
        fn reset(&mut self) {}
    }

    let mut state = RackState::empty(RackKind::Instrument);
    state.chains = vec![
        Chain {
            instrument: Child {
                plugin_id: "vst2:0000002a".into(),
                ..Child::default()
            },
            ..Chain::default()
        };
        2
    ];
    state.chains[1].gain = 0.5;
    let project = ProjectDocument::new();
    let tempo = TempoMap::constant(120.0).unwrap();
    // The first plug-in reports 5 frames and has a worker that adds 8. The other one reports 3.
    let render = |align_workers| {
        let mut hosts = RackHosts {
            align_workers,
            ..Default::default()
        };
        for (chain, (reported, worker)) in [(5, 8), (3, 0)].into_iter().enumerate() {
            hosts.instruments.insert(
                HostedInstrumentAddress { drum: None, chain },
                Box::new(Click {
                    queue: vec![[0.0; 2]; reported + worker].into(),
                    worker,
                }),
            );
        }
        let mut rack = InstrumentRack::prepare_with_hosted(
            &project,
            &state,
            ndms_effects::PrepareSpec {
                sample_rate: RATE,
                max_block: 16,
            },
            &tempo,
            Some(0),
            hosts,
        )
        .unwrap();
        rack.enable_part_tap(1).unwrap();
        let (mut heard, mut taps) = (Vec::new(), Vec::new());
        for block in 0..4 {
            let mut frames = [[0.0; 2]; 16];
            let events = [note(0, 60, 127)];
            let events = if block == 0 { &events[..] } else { &[] };
            rack.process(&mut frames, events, context(block * 16));
            let sounds = |frames: &[[f32; 2]]| {
                frames
                    .iter()
                    .enumerate()
                    .filter(|(_, frame)| frame[0] != 0.0)
                    .map(|(at, frame)| (block as usize * 16 + at, frame[0]))
                    .collect::<Vec<_>>()
            };
            heard.extend(sounds(&frames));
            taps.extend(sounds(rack.part_output(1, true).unwrap()));
        }
        (rack.latency_frames(), rack.reported_latency(), heard, taps)
    };
    assert_eq!(
        render(true),
        (
            5 + 8,
            5,
            vec![(3 + 8, 0.5), (5 + 8, 1.0)],
            vec![(3 + 8, 1.0)]
        )
    );
    // A live graph keeps the chains where they are, so that a plug-in can attach unheard.
    assert_eq!(
        render(false),
        (13, 5, vec![(3, 0.5), (13, 1.0)], vec![(3, 1.0)])
    );
}
