// SPDX-License-Identifier: AGPL-3.0-only
//! Racks that spread their chains over spare threads during a device callback.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::{Cell, RefCell},
    sync::atomic::{AtomicUsize, Ordering},
};

use ndms_effects::{Frame, PrepareSpec, ProcessContext, Sidechain};
use ndms_instruments::Helpers;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_racks::{AudioRack, Chain, Child, InstrumentRack, Payload, RackKind, RackState};
use ndms_transport::TempoMap;

const MAX_BLOCK: usize = 512;

struct Allocator;

thread_local! {
    static CALLBACK: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = CALLBACK.try_with(|value| value.set(value.get().map(|current| current + 1)));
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

/// Runs the tasks last to first on this thread, as a late first worker would.
#[derive(Default)]
struct Backwards {
    runs: AtomicUsize,
    tasks: AtomicUsize,
}

impl Backwards {
    fn take(&self) -> (usize, usize) {
        let runs = self.runs.swap(0, Ordering::Relaxed);
        (runs, self.tasks.swap(0, Ordering::Relaxed))
    }
}

// SAFETY: every index runs once before the return.
unsafe impl Helpers for Backwards {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        self.tasks.fetch_add(count, Ordering::Relaxed);
        (0..count).rev().for_each(task);
    }
}

/// Real threads that offer no offline treatment.
struct Threads(rayon_core::ThreadPool);

// SAFETY: the pool's own implementation keeps the promise.
unsafe impl Helpers for Threads {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        Helpers::run(&self.0, count, task);
    }
}

fn note(frame_offset: u32, pitch: u8, velocity: u8) -> MidiEvent {
    let note_id = u64::from(pitch);
    MidiEvent {
        frame_offset,
        kind: if velocity > 0 {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: ndms_midi::normalized_velocity(velocity),
            }
        } else {
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            }
        },
        track: 0,
        role: 0,
        channel: 0,
    }
}

fn effect(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

fn keyed() -> Child {
    Child {
        kind: 7,
        params: vec![0.55, 0.1, 0., 0., 0., 1., 0.],
        ..Child::default()
    }
}

fn synth(index: usize, effects: Vec<Child>) -> Chain {
    Chain {
        instrument: effect(if index.is_multiple_of(2) { 6 } else { 0 }),
        pan: (index % 5) as f32 * 0.25 - 0.5,
        effects,
        ..Chain::default()
    }
}

fn rack(chains: Vec<Chain>) -> RackState {
    RackState {
        chains,
        ..RackState::empty(RackKind::Instrument)
    }
}

/// One pad for each pitch from 36, with a keyed compressor on the odd ones.
fn drums(pads: usize) -> RackState {
    let pad = |index: usize| Chain {
        trigger: 36 + index as i32,
        ..synth(
            index,
            if index.is_multiple_of(2) {
                vec![]
            } else {
                vec![effect(1), keyed()]
            },
        )
    };
    RackState {
        chains: (0..pads).map(pad).collect(),
        ..RackState::empty(RackKind::Drum)
    }
}

fn carrier(kit: RackState, effects: Vec<Child>) -> Chain {
    Chain {
        instrument: Child {
            payload: Payload::Rack(Box::new(kit)),
            ..effect(4)
        },
        effects,
        ..Chain::default()
    }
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

fn bits(frames: &[Frame]) -> Vec<[u32; 2]> {
    frames.iter().map(|frame| frame.map(f32::to_bits)).collect()
}

fn prepare(state: &RackState) -> InstrumentRack {
    let project = ProjectDocument::new();
    let tempo = TempoMap::from_manifest(project.manifest()).unwrap();
    InstrumentRack::prepare(&project, state, 48_000, MAX_BLOCK, &tempo).unwrap()
}

fn key(frame: usize) -> [Frame; MAX_BLOCK] {
    std::array::from_fn(|i| [((frame + i) as f32 * 0.03).sin() * 0.8; 2])
}

type Path = ([(usize, usize); 2], usize);

/// Render both racks and require the same PCM and the same requests in the same order.
/// Returns the loudest sample.
fn compare(
    [whole, split]: &mut [InstrumentRack; 2],
    helpers: &dyn Helpers,
    blocks: &[(usize, Vec<MidiEvent>)],
) -> f32 {
    let mut peak = 0.0_f32;
    let mut at = 0;
    for (frames, events) in blocks {
        let key = key(at as usize);
        let render = |rack: &mut InstrumentRack, helpers| {
            let mut output = vec![[1.0; 2]; *frames];
            let requests: RefCell<Vec<(Path, u32)>> = RefCell::new(Vec::with_capacity(16_384));
            no_allocations(|| {
                rack.process_routed_offline(
                    &mut output,
                    events,
                    context(at),
                    |path| {
                        let mut steps = [(0, 0); 2];
                        steps[..path.len()].copy_from_slice(path);
                        requests.borrow_mut().push(((steps, path.len()), u32::MAX));
                        (path.last().unwrap().1 == 1).then_some(Sidechain {
                            frames: &key[..*frames],
                            gain_db: 0.0,
                            mix: 1.0,
                        })
                    },
                    |chain, event| {
                        let path = ([(chain, 0), (0, 0)], 1);
                        requests.borrow_mut().push((path, event.frame_offset));
                        true
                    },
                    helpers,
                );
            });
            (output, requests.into_inner())
        };
        let expected = render(whole, None);
        let actual = render(split, Some(helpers));
        assert_eq!(bits(&expected.0), bits(&actual.0), "block at {at}");
        assert_eq!(expected.1, actual.1, "block at {at}");
        peak = expected
            .0
            .iter()
            .flatten()
            .fold(peak, |peak, s| peak.max(s.abs()));
        at += *frames as u64;
    }
    peak
}

fn phrase() -> Vec<(usize, Vec<MidiEvent>)> {
    vec![
        (
            64,
            vec![note(0, 36, 110), note(3, 37, 95), note(63, 38, 90)],
        ),
        (1, vec![]),
        (
            128,
            vec![note(17, 39, 100), note(100, 40, 85), note(127, 36, 0)],
        ),
        (
            512,
            vec![note(1, 41, 70), note(311, 37, 0), note(512, 38, 0)],
        ),
        (64, vec![note(0, 39, 0)]),
        (512, vec![note(0, 40, 0), note(0, 41, 0)]),
    ]
}

/// A block below 16 frames is not worth waking a worker.
fn splittable(blocks: &[(usize, Vec<MidiEvent>)]) -> usize {
    blocks.iter().filter(|(frames, _)| *frames >= 16).count()
}

#[test]
fn a_callback_splits_what_the_reference_splits() {
    // RackInstrument.cpp:637 and DrumRack.cpp:236: five chains, or three with three effects.
    let plain = |count| rack((0..count).map(|index| synth(index, vec![])).collect());
    let with = |count, effects: [i32; 1]| {
        let effects = || effects.map(effect).to_vec();
        rack((0..count).map(|index| synth(index, effects())).collect())
    };
    let mut bypassed = with(3, [1]);
    bypassed.chains[0].effects[0].bypassed = true;
    let mut silent = plain(5);
    silent.chains[2].instrument = Child {
        kind: -1,
        ..Child::default()
    };
    for (state, tasks) in [
        (plain(4), 0),
        (plain(5), 5),
        (with(2, [1]), 0),
        (with(3, [1]), 3),
        (bypassed, 0),
        (silent, 0),
        (drums(4), 4),
        (drums(5), 5),
        (drums(2), 0),
    ] {
        let mut pair = [prepare(&state), prepare(&state)];
        let helpers = Backwards::default();
        assert!(compare(&mut pair, &helpers, &phrase()) > 0.01);
        assert_eq!(helpers.take(), (0, 0), "split without its buffers");
        assert_eq!(pair[1].reserve_helpers(), tasks);
        assert!(compare(&mut pair, &helpers, &phrase()) > 0.01);
        let blocks = splittable(&phrase());
        let expected = if tasks > 0 {
            (blocks, blocks * tasks)
        } else {
            (0, 0)
        };
        assert_eq!(helpers.take(), expected);
    }
}

#[test]
fn a_nested_drum_rack_keeps_its_keys_and_splits_when_its_carrier_does_not() {
    let kit = || carrier(drums(6), vec![effect(1), keyed()]);
    let alone = rack(vec![kit()]);
    let mut beside = rack((0..4).map(|index| synth(index, vec![effect(2)])).collect());
    beside.chains.insert(1, kit());
    // Beside others the kit is one task, and the pads stay on the thread that has it.
    for (state, tasks) in [(alone, 6), (beside, 5)] {
        let mut pair = [prepare(&state), prepare(&state)];
        assert_eq!(pair[1].reserve_helpers(), 6);
        let helpers = Backwards::default();
        assert!(compare(&mut pair, &helpers, &phrase()) > 0.01);
        let blocks = splittable(&phrase());
        assert_eq!(helpers.take(), (blocks, blocks * tasks));
    }
}

#[test]
fn more_chains_events_and_keys_than_one_round_holds_give_the_same_sound() {
    let chain = |index: usize| {
        let effects = if index.is_multiple_of(7) {
            vec![effect(1); 9]
        } else {
            vec![]
        };
        synth(index, effects)
    };
    let state = rack((0..70).map(chain).collect());
    let mut pair = [prepare(&state), prepare(&state)];
    assert_eq!(pair[1].reserve_helpers(), 70);
    // Every chain receives 200 events, so the shared list fills up as well.
    let crowd = (0..200)
        .map(|index| {
            note(
                index / 2,
                30 + (index % 60) as u8,
                90 * u8::from(index < 60),
            )
        })
        .collect();
    let helpers = Backwards::default();
    let blocks = [(128, crowd), (64, vec![]), (512, vec![])];
    assert!(compare(&mut pair, &helpers, &blocks) > 0.01);
    let (runs, tasks) = helpers.take();
    assert_eq!(tasks, 70 * blocks.len());
    assert!(runs > 2 * blocks.len(), "{runs}");
}

#[test]
fn chains_on_other_threads_sound_like_one_thread() {
    let threads = Threads(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap(),
    );
    let mut state = rack(
        (0..6)
            .map(|index| synth(index, vec![effect(1), keyed()]))
            .collect(),
    );
    state.chains.push(carrier(drums(5), vec![keyed()]));
    let mut pair = [prepare(&state), prepare(&state)];
    pair[1].reserve_helpers();
    let blocks: Vec<_> = (0..8).flat_map(|_| phrase()).collect();
    let mut at = 0;
    for (frames, events) in &blocks {
        let mut outputs = [vec![[0.0; 2]; *frames], vec![[0.0; 2]; *frames]];
        let helpers: [Option<&dyn Helpers>; 2] = [None, Some(&threads)];
        for ((rack, output), helpers) in pair.iter_mut().zip(&mut outputs).zip(helpers) {
            let resolve = |_: &[(usize, usize)]| None;
            rack.process_routed_offline(output, events, context(at), resolve, |_, _| true, helpers);
        }
        assert_eq!(bits(&outputs[0]), bits(&outputs[1]));
        at += *frames as u64;
    }
}

fn audio_rack(chains: usize, effects: &[Child], mode: i32) -> RackState {
    let chain = |index: usize| Chain {
        gain: 0.4 + index as f32 * 0.1,
        pan: (index % 3) as f32 * 0.4 - 0.4,
        // The chains have different delays, so each one is aligned after it renders.
        effects: effects
            .iter()
            .cycle()
            .skip(index % 2)
            .take(effects.len())
            .cloned()
            .collect(),
        velocity: [0, if index == 1 { 20 } else { 127 }],
        ..Chain::default()
    };
    RackState {
        chains: (0..chains).map(chain).collect(),
        dry_wet: 0.7,
        mode,
        ..RackState::empty(RackKind::Audio)
    }
}

#[test]
fn an_audio_rack_splits_its_parallel_chains_and_keeps_its_sound() {
    let effects = [effect(1), keyed()];
    let mut muted = audio_rack(5, &[], 0);
    muted.chains[4].mute = true;
    // RackDevice.cpp:253 and 339. In select mode only the chains in the zone count.
    for (state, reserved, tasks) in [
        (audio_rack(4, &[], 0), 0, 0),
        (audio_rack(5, &[], 0), 5, 5),
        (muted, 0, 0),
        (audio_rack(2, &effects, 0), 0, 0),
        (audio_rack(3, &effects, 0), 3, 3),
        (audio_rack(5, &effects, 1), 0, 0),
        (audio_rack(5, &effects, 2), 5, 4),
        (audio_rack(3, &effects, 2), 3, 0),
    ] {
        let state = RackState {
            selector: 0.5,
            ..state
        };
        let spec = PrepareSpec {
            sample_rate: 48_000,
            max_block: 256,
        };
        let mut whole = AudioRack::prepare(&state, spec).unwrap();
        let mut split = AudioRack::prepare(&state, spec).unwrap();
        let levels = [whole.observe(), split.observe()];
        assert_eq!(split.reserve_helpers(), reserved);
        let helpers = Backwards::default();
        let mut at = 0;
        // The last block is longer than the rack's own buffers.
        for frames in [64, 1, 256, 512] {
            let key = key(at);
            let mut outputs = [vec![[0.0; 2]; frames], vec![[0.0; 2]; frames]];
            let given: [Option<&dyn Helpers>; 2] = [None, Some(&helpers)];
            for ((rack, output), helpers) in [&mut whole, &mut split]
                .into_iter()
                .zip(&mut outputs)
                .zip(given)
            {
                for (index, frame) in output.iter_mut().enumerate() {
                    *frame = [((at + index) as f32 * 0.1).sin() * 0.5, 0.3];
                }
                let resolve = |path: &[(usize, usize)]| {
                    path[0].0.is_multiple_of(2).then_some(Sidechain {
                        frames: &key[..frames],
                        gain_db: 0.0,
                        mix: 1.0,
                    })
                };
                no_allocations(|| {
                    rack.process_with_helpers(output, context(at as u64), resolve, helpers);
                });
            }
            assert_eq!(bits(&outputs[0]), bits(&outputs[1]));
            assert!(outputs[0].iter().flatten().any(|sample| *sample != 0.0));
            for chain in 0..state.chains.len() {
                assert_eq!(levels[0].chain_level(chain), levels[1].chain_level(chain));
            }
            at += frames;
        }
        let expected = if tasks > 0 { (4, 4 * tasks) } else { (0, 0) };
        assert_eq!(helpers.take(), expected);
    }
}
