// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use ndms_racks::{Chain, Child, MacroMapping, MidiRack, RackKind, RackState};
use ndms_transport::TempoMap;

const RATE: u32 = 48_000;

struct Tracked;

thread_local! {
    static HEAP_CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_heap_call() {
    HEAP_CALLS.with(|calls| {
        if let Some(count) = calls.get() {
            calls.set(Some(count + 1));
        }
    });
}

// SAFETY: Allocation is delegated to System and the fixed thread-local counter does not allocate.
unsafe impl GlobalAlloc for Tracked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_heap_call();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record_heap_call();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracked = Tracked;

fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 2,
        role: 1,
        channel: 3,
        kind,
    }
}

fn on(offset: u32, note_id: u64, pitch: u8, velocity: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(velocity),
        },
    )
}

fn off(offset: u32, note_id: u64, pitch: u8) -> MidiEvent {
    event(
        offset,
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        },
    )
}

fn prepare(state: &RackState) -> MidiRack {
    MidiRack::prepare(state, RATE, &TempoMap::constant(120.0).unwrap()).unwrap()
}

fn render(rack: &mut MidiRack, start: u64, input: &[MidiEvent]) -> Vec<MidiEvent> {
    let mut output = Vec::with_capacity(4096);
    HEAP_CALLS.set(Some(0));
    rack.process(start, 256, input, |event| output.push(event));
    assert_eq!(HEAP_CALLS.replace(None), Some(0));
    output
}

// Captured through Nota ea4778c2's MidiRack serializer. The v9 variant removes the
// two empty instrument-preview fields and was loaded and rendered by that binary.
const V9: &str = concat!(
    "4e524b31090000000000000000000000000000000000000000000000000000000000000000000000",
    "0000803f000000000000000000000000000000000000000000000000000000000000000000000000",
    "0000000000000000000000000000803f010000003f0000010100000000020000000000803f000000",
    "000000ffffffff000000003b000000000000007f00000000000000000000000000803f00000000ff",
    "ffffff000000000000000000000000000000007f0000000c0000000000803f010000000400000000",
    "090000000000803f0402013f000000000000803e000000400000803f000000000000000000000000",
    "000000000000803f000000000000ffffffff3c0000007f000000500000007f000000000000000000",
    "00000000803f00000000ffffffff000000000000000000000000000000007f000000f4ffffff0000",
    "003f00000000",
);

fn legacy_bytes() -> Vec<u8> {
    V9.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn native_v9_restore_matches_golden_events_and_upgrades() {
    let bytes = legacy_bytes();
    let state = RackState::decode(RackKind::Midi, &bytes).unwrap();
    assert_eq!(state.version, 9);
    assert_eq!(state.chains[0].transpose, 12);
    assert_eq!(state.chains[1].velocity, [80, 127]);
    assert_eq!(state.chains[0].midi[0].kind, 4);
    let input = [
        on(2, 11, 48, 100),
        on(10, 22, 72, 100),
        off(30, 11, 48),
        off(38, 22, 72),
        on(40, 33, 72, 70),
        off(48, 33, 72),
    ];
    let expected = [
        on(2, 11, 60, 64),
        off(38, 11, 60),
        on(40, 33, 72, 70),
        off(48, 33, 72),
    ];
    let mut rack = prepare(&state);
    assert_eq!(render(&mut rack, 0, &input), expected);

    let rebuilt = RackState::decode(RackKind::Midi, &state.encode().unwrap()).unwrap();
    assert_eq!(rebuilt.version, 11);
    assert_eq!(rebuilt.chains, state.chains);
    assert_eq!(render(&mut prepare(&rebuilt), 0, &input), expected);
    assert!(RackState::decode(RackKind::Midi, &bytes[..bytes.len() - 1]).is_err());
}

#[test]
fn select_macro_changes_next_notes_and_retains_held_route() {
    let mut state = RackState::empty(RackKind::Midi);
    state.mode = 2;
    state.chains = vec![
        Chain {
            select: [0, 63],
            transpose: 12,
            ..Chain::default()
        },
        Chain {
            select: [64, 127],
            transpose: -12,
            ..Chain::default()
        },
    ];
    state.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -3,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    });
    let mut rack = prepare(&state);
    assert_eq!(
        render(&mut rack, 0, &[on(7, 1, 60, 100)]),
        [on(7, 1, 72, 100)]
    );
    assert!(rack.set_macro(0, 1.0));
    assert_eq!(
        render(&mut rack, 256, &[off(17, 1, 60), on(17, 2, 60, 100)]),
        [off(17, 1, 72), on(17, 2, 48, 100)]
    );
    assert_eq!(render(&mut rack, 512, &[off(0, 2, 60)]), [off(0, 2, 48)]);
}

#[test]
fn mapped_velocity_changes_the_target_branch_and_controls_pass_once() {
    let mut state = RackState::empty(RackKind::Midi);
    state.merge = false;
    let velocity = Child {
        kind: 4,
        params: vec![1.0, 1.0, 0.0, 0.0, 2.0],
        ..Child::default()
    };
    state.chains = vec![
        Chain {
            midi: vec![velocity],
            ..Chain::default()
        },
        Chain {
            transpose: 12,
            ..Chain::default()
        },
    ];
    state.mappings.push(MacroMapping {
        macro_index: 1,
        chain: 0,
        device: -1000,
        parameter: 1,
        min: 0.25,
        max: 0.75,
        curve: 1,
    });
    let mut rack = prepare(&state);
    let cc = event(
        5,
        MidiEventKind::ControlChange {
            controller: 74,
            value: 66,
        },
    );
    let pressure = event(
        9,
        MidiEventKind::Expression {
            note_id: 1,
            pitch: 60,
            dimension: ExpressionDimension::Pressure,
            value: 0.2,
        },
    );
    let pressure_at = |pitch| {
        event(
            9,
            MidiEventKind::Expression {
                note_id: 1,
                pitch,
                dimension: ExpressionDimension::Pressure,
                value: 0.2,
            },
        )
    };
    assert_eq!(
        render(
            &mut rack,
            0,
            &[cc, on(8, 1, 60, 100), pressure, off(10, 1, 60)]
        ),
        [
            cc,
            on(8, 1, 60, 33),
            on(8, 1, 72, 100),
            pressure_at(60),
            pressure_at(72),
            off(10, 1, 60),
            off(10, 1, 72)
        ]
    );
    assert!(rack.set_macro(1, 1.0));
    assert_eq!(
        render(&mut rack, 256, &[on(8, 2, 60, 100)]),
        [on(8, 2, 60, 96), on(8, 2, 72, 100)]
    );
}

#[test]
fn bypass_reset_and_budget_cannot_leave_held_output() {
    let mut state = RackState::empty(RackKind::Midi);
    state.merge = false;
    state.chains = vec![
        Chain {
            transpose: 12,
            ..Chain::default()
        },
        Chain {
            transpose: -12,
            ..Chain::default()
        },
    ];
    let mut rack = prepare(&state);
    assert_eq!(
        render(&mut rack, 0, &[on(3, 7, 60, 100)]),
        [on(3, 7, 72, 100), on(3, 7, 48, 100)]
    );
    rack.set_bypassed(true);
    assert_eq!(
        render(&mut rack, 256, &[on(3, 8, 60, 100)]),
        [off(0, 7, 72), off(0, 7, 48), on(3, 8, 60, 100)]
    );
    rack.set_bypassed(false);
    assert_eq!(render(&mut rack, 512, &[]), [off(0, 8, 60)]);

    let mut output = Vec::with_capacity(4);
    assert!(!rack.process_limited_checked(
        768,
        256,
        &[on(7, 1, 60, 100)],
        1,
        |_| None,
        |note| output.push(note)
    ));
    assert_eq!(
        output,
        [on(7, 1, 72, 100), event(7, MidiEventKind::AllNotesOff)]
    );
    assert!(render(&mut rack, 1024, &[off(10, 1, 60)]).is_empty());
}

#[test]
fn invalid_placement_has_an_explicit_error() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let mut state = RackState::empty(RackKind::Midi);
    state.mode = 1;
    assert!(MidiRack::prepare(&state, RATE, &tempo).is_err());
    state.mode = 0;
    state.chains = vec![Chain {
        midi: vec![Child {
            kind: 6,
            ..Child::default()
        }],
        ..Chain::default()
    }];
    assert!(MidiRack::prepare(&state, RATE, &tempo).is_err());
}

#[test]
fn arpeggiator_cc_is_available_only_at_its_address() {
    let mut state = RackState::empty(RackKind::Midi);
    let arp = ndms_midi_effects::MidiEffectKind::Arpeggiator;
    let mut params = (0..arp.param_count())
        .map(|index| arp.param(index).unwrap().default)
        .collect::<Vec<_>>();
    let step_cc = (0..arp.param_count())
        .find(|index| arp.param(*index).unwrap().name == "CC 1")
        .unwrap();
    params[step_cc] = 96.0;
    state.chains = vec![
        Chain {
            key: [0, 59],
            ..Chain::default()
        },
        Chain {
            key: [60, 127],
            midi: vec![Child {
                kind: 0,
                params,
                ..Child::default()
            }],
            ..Chain::default()
        },
    ];
    let mut rack = prepare(&state);
    render(&mut rack, 0, &[on(3, 10, 72, 100)]);
    assert_eq!(rack.cc_value(0, 0), None);
    assert_eq!(rack.cc_value(1, 0), Some(96.0 / 127.0));
}

#[test]
fn arpeggiator_hold_keeps_rack_pulses_after_a_replayed_keys_release() {
    let mut state = RackState::empty(RackKind::Midi);
    let arp = ndms_midi_effects::MidiEffectKind::Arpeggiator;
    let mut params = (0..arp.param_count())
        .map(|index| arp.param(index).unwrap().default)
        .collect::<Vec<_>>();
    params[8] = 1.0;
    state.chains.push(Chain {
        midi: vec![Child {
            kind: 0,
            params,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut rack = prepare(&state);
    let id = (1_u64 << 63) | 42;
    let mut output = Vec::with_capacity(16);
    HEAP_CALLS.set(Some(0));
    assert!(rack.process_limited_with_replays(
        0,
        256,
        &[on(0, id, 60, 100), off(0, id, 60)],
        16,
        (
            |_| None,
            |event| matches!(event.kind, MidiEventKind::NoteOn { .. })
        ),
        |note| output.push(note),
    ));
    assert_eq!(HEAP_CALLS.replace(None), Some(0));
    assert!(
        output
            .iter()
            .any(|note| matches!(note.kind, MidiEventKind::NoteOn { pitch: 60, .. }))
    );
    let subsequent = (256..12_000)
        .step_by(256)
        .flat_map(|start| render(&mut rack, start, &[]));
    assert!(
        subsequent
            .into_iter()
            .any(|note| matches!(note.kind, MidiEventKind::NoteOn { pitch: 60, .. }))
    );
}

#[test]
fn equal_frame_live_edges_keep_their_input_order_through_a_rack() {
    let mut state = RackState::empty(RackKind::Midi);
    state.chains.push(Chain::default());
    let mut rack = prepare(&state);
    let id = (1_u64 << 63) | 42;
    let press = on(0, id, 60, 100);
    let release = off(0, id, 60);
    assert_eq!(render(&mut rack, 0, &[press, release]), [press, release]);
    assert_eq!(render(&mut rack, 256, &[press]), [press]);
    assert_eq!(render(&mut rack, 512, &[release, press]), [release, press]);
}

#[test]
fn a_strum_edge_on_the_key_up_frame_starts_before_it_stops_in_a_rack() {
    let chord = ndms_midi_effects::MidiEffectKind::Chord;
    let mut params = (0..chord.param_count())
        .map(|index| chord.param(index).unwrap().default)
        .collect::<Vec<_>>();
    params[6] = 1.0;
    let mut state = RackState::empty(RackKind::Midi);
    state.chains.push(Chain {
        midi: vec![Child {
            kind: 1,
            params,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut rack = prepare(&state);
    let events = render(&mut rack, 0, &[on(0, 7, 60, 100), off(96, 7, 60)]);
    assert_eq!(
        events,
        [
            on(0, 7, 60, 100),
            on(48, 7, 64, 100),
            off(96, 7, 60),
            off(96, 7, 64),
            on(96, 7, 67, 100),
            off(96, 7, 67),
        ]
    );
    assert!(render(&mut rack, 256, &[]).is_empty());
}
