// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_midi_effects::{MidiChain, MidiEffectKind};
use ndms_transport::TempoMap;
use serde_json::{Value, json};

struct Allocator;
thread_local! {
    static REALTIME: Cell<bool> = const { Cell::new(false) };
    static REALTIME_HEAP_OPS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if REALTIME.get() {
            REALTIME_HEAP_OPS.set(REALTIME_HEAP_OPS.get() + 1);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if REALTIME.get() {
            REALTIME_HEAP_OPS.set(REALTIME_HEAP_OPS.get() + 1);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn prepare(devices: Value) -> MidiChain {
    MidiChain::prepare(
        &json!({"midiEffects":devices}),
        48_000,
        &TempoMap::constant(120.0).unwrap(),
    )
    .unwrap()
}

fn defaults(kind: MidiEffectKind) -> Vec<f32> {
    (0..kind.param_count())
        .map(|i| kind.param(i).unwrap().default)
        .collect()
}

fn note(offset: u32, on: bool, pitch: u8, velocity: u8, note_id: u64) -> MidiEvent {
    let kind = if on {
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
    };
    MidiEvent {
        frame_offset: offset,
        track: 2,
        role: 5,
        channel: 3,
        kind,
    }
}

fn run(fx: &mut MidiChain, start: u64, frames: u32, input: &[MidiEvent]) -> Vec<MidiEvent> {
    let mut output = Vec::new();
    fx.process(start, frames, input, |e| output.push(e));
    output
}

fn note_fields(event: MidiEvent) -> (u8, u8, u8, u64) {
    match event.kind {
        MidiEventKind::NoteOn {
            pitch,
            velocity,
            note_id,
        } => (1, pitch, ndms_midi::velocity_byte(velocity), note_id),
        MidiEventKind::NoteOff {
            pitch,
            velocity,
            note_id,
        } => (0, pitch, velocity, note_id),
        _ => panic!("expected note"),
    }
}

fn assert_reference(label: &str, observed: impl IntoIterator<Item = String>) {
    let mut found = false;
    for line in include_str!("reference/response.txt").lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some(label) {
            continue;
        }
        assert_eq!(
            observed.into_iter().collect::<Vec<_>>(),
            parts.collect::<Vec<_>>(),
            "{label}"
        );
        found = true;
        break;
    }
    assert!(found, "missing C++ event fixture for {label}");
}

fn compare_events(label: &str, start: u32, notes: &[MidiEvent]) {
    assert_reference(
        label,
        notes.iter().map(|&event| {
            assert_eq!((event.track, event.role, event.channel), (2, 5, 3));
            let (on, pitch, vel, id) = note_fields(event);
            format!("{},{on},{pitch},{vel},{id}", event.frame_offset + start)
        }),
    );
}

#[test]
fn velocity_matches_pinned_cpp_for_every_input_mode_and_random_direction() {
    let kind = MidiEffectKind::Velocity;
    let notes: Vec<_> = (1..=127u8)
        .map(|v| note(v.into(), true, 60, v, 1))
        .collect();
    for mode in 0..3 {
        for dir in 0..3 {
            let mut p = defaults(kind);
            p[0] = 0.42;
            p[2] = 0.95;
            p[5] = 0.05;
            p[4] = mode as f32;
            p[6] = dir as f32;
            p[7] = 1.0;
            p[1] = 0.75;
            p[3] = 0.8;
            let mut fx = prepare(json!([{"kind":4,"params":p}]));
            let got = run(&mut fx, 0, 128, &notes);
            assert_reference(
                &format!("velocity-{mode}-{dir}"),
                got.iter().map(|&n| note_fields(n).2.to_string()),
            );
            let mut written = 0;
            fx.process_limited(128, 128, &notes, 2, |_| None, |_| written += 1);
            assert_eq!(written, 2);
            let got = run(&mut fx, 256, 128, &[note(0, true, 60, 64, 1)]);
            assert_reference(
                &format!("overflow-{mode}-{dir}"),
                [note_fields(got[0]).2.to_string()],
            );
            let (count, latest) = fx.velocity_stats(0).unwrap();
            assert_eq!(count, 255);
            assert_eq!(latest[11], (64, note_fields(got[0]).2));
            assert!(fx.set_bypassed(0, true));
            let off = note(33, false, 60, 35, 1);
            assert_eq!(run(&mut fx, 384, 128, &[off]), [off]);
            assert_eq!(fx.velocity_stats(0).unwrap().0, 255);
        }
    }
}

#[test]
fn locked_random_repeats_the_pinned_cpp_sequence_after_reset() {
    let mut p = defaults(MidiEffectKind::Random);
    for (index, value) in [
        (0, 1.0),
        (1, 12.0),
        (2, 0.75),
        (3, 0.4),
        (5, 0.5),
        (6, 2.0),
        (9, 1.0),
        (10, 41.0),
    ] {
        p[index] = value;
    }
    let mut fx = prepare(json!([{"kind":5,"params":p}]));
    let notes: Vec<_> = (0..6)
        .flat_map(|i| {
            [
                note(1000 * i, true, 60, 80, u64::from(i + 1)),
                note(1000 * i + 333, false, 60, 0, u64::from(i + 1)),
            ]
        })
        .collect();
    compare_events("random", 0, &run(&mut fx, 0, 8192, &notes));
    fx.reset();
    compare_events("random-reset", 0, &run(&mut fx, 0, 8192, &notes));
}

#[test]
fn length_uses_known_duration_and_releases_once() {
    let mut p = defaults(MidiEffectKind::NoteLength);
    p[2] = 2.0;
    p[4] = 25.0;
    let mut fx = prepare(json!([{"kind":3,"params":p}]));
    let mut got = Vec::new();
    fx.process_with_note_lengths(
        0,
        4096,
        &[note(11, true, 60, 99, 12)],
        |id| (id == 12).then_some(0.5),
        |e| got.push(e),
    );
    compare_events("length-note", 0, &got);
    compare_events(
        "length-off",
        4096,
        &run(&mut fx, 4096, 4096, &[note(900, false, 60, 0, 12)]),
    );
}

#[test]
fn length_triggers_legato_on_release_and_stops_at_the_bar() {
    let mut p = defaults(MidiEffectKind::NoteLength);
    p[5] = 1.0; // Note-off trigger.
    p[9] = 1.0; // Legato.
    p[10] = 1.0; // Clip to bar.
    let mut fx = prepare(json!([{"kind":3,"params":p}]));
    let moves = [
        note(4800, true, 60, 99, 12),
        note(12_000, false, 60, 0, 12),
        note(14_400, true, 64, 88, 13),
        note(19_200, false, 64, 0, 13),
    ];
    assert_eq!(
        run(&mut fx, 72_000, 24_000, &moves),
        [
            note(12_000, true, 60, 99, 12),
            note(19_200, false, 60, 0, 12),
            note(19_200, true, 64, 88, 13),
        ]
    );
    assert_eq!(run(&mut fx, 96_000, 512, &[]), [note(0, false, 64, 0, 13)]);
    assert!(run(&mut fx, 96_512, 512, &[]).is_empty());

    let before_bar = run(&mut fx, 72_000, 24_000, &moves);
    assert_eq!(before_bar.len(), 3);
    fx.reset();
    assert!(run(&mut fx, 96_000, 512, &[]).is_empty());
}

#[test]
fn chord_and_scale_follow_chain_order() {
    let mut chord = defaults(MidiEffectKind::Chord);
    chord[6] = 0.0;
    let chord = json!({"kind":1,"params":chord});
    let scale = json!({"kind":2,"params":defaults(MidiEffectKind::Scale)});
    let notes = [note(5, true, 61, 100, 42), note(26, false, 61, 0, 42)];
    compare_events(
        "chord-scale",
        0,
        &run(&mut prepare(json!([&chord, &scale])), 0, 128, &notes),
    );
    compare_events(
        "scale-chord",
        0,
        &run(&mut prepare(json!([&scale, &chord])), 0, 128, &notes),
    );
}

#[test]
fn arp_uses_the_transport_beat_after_seek() {
    let mut p = defaults(MidiEffectKind::Arpeggiator);
    p[9] = 2.0;
    let mut fx = prepare(json!([{"kind":0,"params":p}]));
    compare_events(
        "arp-start",
        0,
        &run(&mut fx, 0, 4096, &[note(10, true, 60, 100, 7)]),
    );
    compare_events("arp-seek", 9000, &run(&mut fx, 9000, 4096, &[]));
    compare_events("arp-seek-2", 15000, &run(&mut fx, 15000, 4096, &[]));
}

#[test]
fn legacy_parameter_lists_reload_to_the_native_registration() {
    let input = json!([
        {"kind":0},
        {"kind":1,"params":[0,5,0]},
        {"kind":2},
        {"kind":3,"params":[2,0.9,0,250,100,0,0,0.3]},
        {"kind":4,"params":[0.1,0.75,0,0.80,0,1,0],"preset":{"id":"p","name":"Test","loaded":[]}},
        {"kind":5}
    ]);
    let first = prepare(input);
    let states: Vec<_> = (0..6).map(|i| first.device_state(i).unwrap()).collect();
    assert_eq!(states[1]["params"][16], 0.0);
    assert_eq!(states[1]["params"][17], 1.0);
    assert_eq!(states[3]["params"][11], 6.0);
    assert_eq!(states[3]["params"][7].as_f64().unwrap() as f32, -0.3);
    assert_eq!(states[4]["params"][7], 1.0);
    assert_eq!(states[4]["preset"]["id"], "p");
    let restored = prepare(json!(&states));
    for (i, kind) in MidiEffectKind::ALL.into_iter().enumerate() {
        assert_eq!(restored.kind(i), Some(kind));
        assert_eq!(restored.device_state(i).unwrap(), states[i]);
        assert_eq!(
            MidiEffectKind::from_identity(MidiEffectKind::CATEGORY, i as i64, kind.slug()),
            Some(kind)
        );
    }
}

#[test]
fn named_original_preset_and_unsupported_state_are_distinct() {
    let mut fx = MidiChain::prepare_preset(
        &json!({"Type":"builtin-midi-effect","BuiltinKind":4,"FormatVersion":1,"StateBase64":"","DisplayName":"Tight Groove",
            "NamedParams":{"Mode":1,"Drive":0.5,"Fixed": 100.0 / 127.0,"Out Low": 70.0 / 127.0,"Out High":115.0 / 127.0,
                "Random":5.0 / 64.0,"Random On":1,"Random Dir":0}}),
        48_000,
        &TempoMap::constant(120.0).unwrap(),
    ).unwrap();
    let input: Vec<_> = (1..=127).map(|v| note(v.into(), true, 60, v, 1)).collect();
    let output = run(&mut fx, 0, 128, &input);
    assert_reference(
        "tight-groove",
        output
            .into_iter()
            .map(|event| note_fields(event).2.to_string()),
    );
    for device in [
        json!({"kind":6}),
        json!({"kind":4,"slug":"random"}),
        json!({"kind":0,"ccDestDevice":"-1","ccDestChain":0,"ccDestParam":3}),
    ] {
        assert!(
            MidiChain::prepare(
                &json!({"midiEffects":[device]}),
                48_000,
                &TempoMap::constant(120.0).unwrap()
            )
            .is_err()
        );
    }
    // Velocity reads no state. Nota drops it without a check (MidiDevice.h:72-73).
    let stated = json!({"kind":4,"state":"some/opaque/blob"});
    let chain = prepare(json!([stated]));
    assert_eq!(chain.device_state(0).unwrap()["state"], "some/opaque/blob");
}

#[test]
fn arp_keeps_the_hosts_nested_cc_address() {
    let authored = json!({
        "kind":0,"ccDestDevice":-1,"ccDestChain":1,"ccDestSlot":2,"ccDestParam":3,"ccDepth":0.6
    });
    let chain = prepare(json!([authored]));
    let saved = chain.device_state(0).unwrap();
    for field in [
        "ccDestDevice",
        "ccDestChain",
        "ccDestSlot",
        "ccDestParam",
        "ccDepth",
    ] {
        assert_eq!(saved[field], authored[field]);
    }
}

#[test]
fn disconnected_arp_keeps_its_authoring_selection_without_routing() {
    let mut baseline = prepare(json!([{"kind":0}]));
    let mut unarmed = prepare(json!([
        {"kind":0,"ccDestDevice":-1,"ccDestParam":3,"ccDepth":0.6}
    ]));
    let input = [note(0, true, 60, 100, 1)];
    assert_eq!(
        run(&mut baseline, 0, 512, &input),
        run(&mut unarmed, 0, 512, &input)
    );
}

#[test]
fn processing_and_reset_do_not_touch_the_heap() {
    let mut device_params = defaults(MidiEffectKind::Arpeggiator);
    device_params[6] = 5.0;
    device_params[61] = 8.0;
    let mut chain = prepare(json!([
        {"kind":4,"params":defaults(MidiEffectKind::Velocity)},
        {"kind":1,"params":defaults(MidiEffectKind::Chord)},
        {"kind":2,"params":defaults(MidiEffectKind::Scale)},
        {"kind":0,"params":device_params},
        {"kind":5,"params":defaults(MidiEffectKind::Random)},
        {"kind":3,"params":defaults(MidiEffectKind::NoteLength)}
    ]));
    let events: [MidiEvent; 16] =
        std::array::from_fn(|i| note(i as u32, true, 60 + i as u8, 70, i as u64));
    let observers: [_; 6] = std::array::from_fn(|index| chain.observe(index).unwrap());
    REALTIME.with(|active| {
        active.set(true);
        for i in 0..256 {
            if i == 64 {
                observers[3].command(1);
            }
            chain.process(i * 128, 128, if i == 0 { &events } else { &[] }, |event| {
                std::hint::black_box(event);
            });
        }
        chain.reset();
        active.set(false);
    });
    assert_eq!(REALTIME_HEAP_OPS.get(), 0);
    let mut scope = [0.0; ndms_midi_effects::MIDI_SCOPE_CAPACITY];
    assert!(
        observers
            .iter()
            .all(|observer| observer.scope(&mut scope) > 0)
    );
}

#[test]
fn stop_releases_the_pending_length_and_preserves_realtime_event_order() {
    let mut fx = prepare(json!([{"kind":3,"params":defaults(MidiEffectKind::NoteLength)}]));
    let on = note(0, true, 60, 80, 1);
    let stop = MidiEvent {
        frame_offset: 16,
        kind: MidiEventKind::AllNotesOff,
        ..on
    };
    let controller = MidiEvent {
        frame_offset: 18,
        kind: MidiEventKind::ControlChange {
            controller: 64,
            value: 0,
        },
        ..on
    };
    assert_eq!(
        run(&mut fx, 0, 128, &[on, stop, controller]),
        [on, stop, controller]
    );
    assert!(run(&mut fx, 128, 12_000, &[]).is_empty());
}

#[test]
fn split_blocks_share_the_note_budget_and_keep_control_events() {
    let mut fx = prepare(json!([{"kind":4,"params":defaults(MidiEffectKind::Velocity)}]));
    let on = note(0, true, 60, 80, 1);
    let stop = MidiEvent {
        frame_offset: 16,
        kind: MidiEventKind::AllNotesOff,
        ..on
    };
    let off = note(4, false, 60, 38, 1);
    let expression = MidiEvent {
        frame_offset: 4,
        kind: MidiEventKind::Expression {
            pitch: 60,
            note_id: 1,
            dimension: ndms_midi::ExpressionDimension::Pressure,
            value: 0.2,
        },
        ..on
    };
    let inputs = [on, off, expression, stop, note(18, true, 70, 100, 2)];
    let mut output = Vec::new();
    assert!(!fx.process_limited_checked(0, 128, &inputs, 2, |_| None, |e| output.push(e)));
    assert_eq!(output, &inputs[..4]);
    assert_eq!(fx.velocity_stats(0).unwrap().0, 2);
}

#[test]
fn arp_publishes_the_cc_lane_and_accepts_live_parameter_updates() {
    let mut p = defaults(MidiEffectKind::Arpeggiator);
    p[93] = 0.0;
    p[109] = 63.5;
    let mut fx = prepare(json!([{"kind":0,"params":p}]));
    assert_eq!(fx.cc_value(0), Some(0.0));
    assert!(run(&mut fx, 0, 128, &[note(0, true, 60, 90, 1)]).is_empty());
    assert_eq!(fx.cc_value(0), Some(0.5));
    assert!(fx.set_parameter(0, 110, 127.0));
    assert!(!fx.set_parameter(0, 110, f32::NAN));
    assert!(!fx.set_parameter(0, 127, 1.0));
    assert_eq!(run(&mut fx, 6_000, 128, &[]), [note(0, true, 60, 72, 1)]);
    assert_eq!(fx.cc_value(0), Some(1.0));
}

#[test]
fn chord_releases_the_original_pitches_and_route_after_bypass() {
    let mut p = defaults(MidiEffectKind::Chord);
    p[6] = 0.0;
    let mut fx = prepare(json!([{"kind":1,"params":p}]));
    let input = note(12, true, 60, 98, 17);
    let on = run(&mut fx, 0, 128, &[input]);
    assert_eq!(
        on.iter().map(|&e| note_fields(e).1).collect::<Vec<_>>(),
        [60, 64, 67, 71]
    );
    fx.set_bypassed(0, true);
    let off = run(&mut fx, 128, 128, &[note(44, false, 60, 27, 17)]);
    assert_eq!(
        off,
        [60, 64, 67, 71].map(|pitch| note(44, false, pitch, 27, 17))
    );
}

#[test]
fn export_tail_accounts_for_delays_and_arp_hold() {
    let mut length = defaults(MidiEffectKind::NoteLength);
    length[2] = 2.0;
    length[4] = 150.0;
    let mut random = defaults(MidiEffectKind::Random);
    random[3] = 0.5;
    let chain = prepare(json!([{"kind":3,"params":length},{"kind":5,"params":random}]));
    assert_eq!(chain.tail_frames(2.0), Some(26_400));

    let mut arp = defaults(MidiEffectKind::Arpeggiator);
    arp[8] = 1.0;
    let mut chain = prepare(json!([{"kind":0,"params":arp}]));
    assert_eq!(chain.tail_frames(0.0), None);
    assert!(chain.set_bypassed(0, true));
    assert_eq!(chain.tail_frames(0.0), Some(0));
}

#[test]
fn a_chased_live_chord_released_in_frame_zero_keeps_its_last_edge() {
    let mut fx = prepare(json!([{"kind":1,"params":defaults(MidiEffectKind::Chord)}]));
    let id = (1_u64 << 63) | 13;
    let on = note(0, true, 62, 100, id);
    let off = note(0, false, 62, 0, id);
    let result = run(&mut fx, 0, 128, &[on, off]);
    assert!(matches!(
        result.first().map(|e| e.kind),
        Some(MidiEventKind::NoteOn { .. })
    ));
    assert!(matches!(
        result.last().map(|e| e.kind),
        Some(MidiEventKind::NoteOff { .. })
    ));
    run(&mut fx, 128, 128, &[on]);
    let result = run(&mut fx, 256, 128, &[off, on]);
    assert!(matches!(
        result.first().map(|e| e.kind),
        Some(MidiEventKind::NoteOff { .. })
    ));
    assert!(matches!(
        result.last().map(|e| e.kind),
        Some(MidiEventKind::NoteOn { .. })
    ));
}

#[test]
fn a_replayed_chord_releases_old_voices_and_cancels_future_edges_in_the_same_block() {
    let mut p = defaults(MidiEffectKind::Chord);
    p[6] = 1.0;
    let mut fx = prepare(json!([{"kind":1,"params":p}]));
    let id = (1_u64 << 63) | 13;
    let press = note(0, true, 60, 100, id);
    let release = note(96, false, 60, 0, id);
    let mut result = Vec::new();
    assert!(fx.process_limited_observed(
        0,
        256,
        &[press, release],
        16,
        (|_| None, |event| event == press),
        |event, releases_replayed_voice| result.push((event, releases_replayed_voice)),
        |_| {},
    ));
    assert_eq!(
        result,
        [
            (note(0, true, 60, 100, id), false),
            (note(48, true, 64, 100, id), false),
            // Due on the key-up's own frame, so it sounds and stops there (MidiChord.cpp:127).
            (note(96, true, 67, 100, id), false),
            (note(96, false, 60, 0, id), false),
            (note(96, false, 64, 0, id), false),
            (note(96, false, 67, 0, id), false),
            (note(96, false, 71, 0, id), true),
        ]
    );
    assert!(run(&mut fx, 256, 256, &[]).is_empty());
}

fn tempo_events(tempo: &TempoMap, fx: Value, block: u32, end: u32) -> Vec<(u32, bool)> {
    let mut chain = MidiChain::prepare(&json!({"midiEffects":fx}), 48_000, tempo).unwrap();
    let mut events = vec![];
    let input = [note(0, true, 60, 90, 1), note(15_000, false, 60, 0, 1)];
    for start in (0..end).step_by(block as usize) {
        let mut piece = vec![];
        for mut event in input {
            if (start..start + block).contains(&event.frame_offset) {
                event.frame_offset -= start;
                piece.push(event);
            }
        }
        for event in run(&mut chain, u64::from(start), block, &piece) {
            events.push((
                start + event.frame_offset,
                matches!(event.kind, MidiEventKind::NoteOn { .. }),
            ));
        }
    }
    events
}

#[test]
fn synced_arp_and_length_cross_a_tempo_jump_and_ramp_at_the_mapped_samples() {
    let tempo = TempoMap::from_points(&[
        ndms_transport::TempoPoint {
            beat: 0.,
            bpm: 120.,
            curve: 0.,
        },
        ndms_transport::TempoPoint {
            beat: 0.125,
            bpm: 120.,
            curve: 0.,
        },
        ndms_transport::TempoPoint {
            beat: 0.125,
            bpm: 60.,
            curve: 0.,
        },
        ndms_transport::TempoPoint {
            beat: 0.75,
            bpm: 157.,
            curve: 0.,
        },
    ])
    .unwrap();
    let frame = |beat| tempo.beat_to_frame(beat, 48_000) as u32;
    for block in [17, 128, 379] {
        assert_eq!(
            tempo_events(&tempo, json!([{"kind":3}]), block, 30_000),
            [(0, true), (frame(0.5), false)]
        );
        let arp = json!([{"kind":0,"params":[5,1,8,0.5]}]);
        assert_eq!(
            tempo_events(&tempo, arp, block, 30_000),
            [
                (0, true),
                (3000, false),
                (frame(0.25), true),
                (frame(0.375), false)
            ]
        );
        let free = json!([{"kind":0,"params":[5,0,10,0.5]}]);
        assert_eq!(
            tempo_events(&tempo, free, block, 30_000),
            [
                (0, true),
                (2400, false),
                (4800, true),
                (7200, false),
                (9600, true),
                (12000, false),
                (14400, true),
                (16800, false)
            ]
        );
    }
}

#[test]
fn a_live_gate_waiting_for_release_cannot_hang_after_mode_or_trigger_changes() {
    for (parameter, value) in [(2, 1.), (5, 1.), (9, 1.)] {
        let mut chain = prepare(json!([{"kind":3,"params":[1,1,2,20,150]}]));
        let on = note(0, true, 60, 100, 1);
        assert_eq!(run(&mut chain, 0, 128, &[on]), [on]);
        assert!(chain.set_parameter(0, parameter, value));
        let events = run(&mut chain, 128, 110_000, &[note(4, false, 60, 0, 1)]);
        assert_eq!(
            events.first(),
            Some(&note(4, false, 60, 0, 1)),
            "parameter {parameter}"
        );
        let expected = if parameter == 5 { 3 } else { 1 };
        assert_eq!(events.len(), expected);
        assert!(matches!(
            events.last().unwrap().kind,
            MidiEventKind::NoteOff { .. }
        ));
    }
}

#[test]
fn a_zero_gate_arp_never_sorts_its_release_before_its_onset() {
    let mut chain = prepare(json!([{"kind":0,"params":[5,1,8,0]}]));
    let events = run(
        &mut chain,
        0,
        128,
        &[note(0, true, 60, 100, 1), note(50, false, 60, 0, 1)],
    );
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0].kind, MidiEventKind::NoteOn { .. }));
    assert!(matches!(events[1].kind, MidiEventKind::NoteOff { .. }));
    assert!(events[1].frame_offset > events[0].frame_offset);
}

/// Nota leaves out what does not fit a device's own tables and plays the rest: addHeld in
/// Arpeggiator.cpp 241-249 and MidiNoteLength.h 119-126, the queues in MidiChord.cpp 222-223 and
/// MidiRandom.h 114-116. Reporting it as a fault would silence the whole song.
#[test]
fn f0853_keys_past_a_devices_limit_are_left_out_without_a_fault() {
    let keys = |pitches: std::ops::Range<u8>, channel| {
        pitches.map(move |pitch| MidiEvent {
            channel,
            ..note(
                0,
                true,
                pitch,
                100,
                1_000 * u64::from(channel) + u64::from(pitch),
            )
        })
    };
    let block = |kind: MidiEffectKind, params: Vec<f32>, input: &[MidiEvent]| {
        let mut fx = prepare(json!([{"kind": kind as i32, "params": params}]));
        let mut output = Vec::new();
        let fits = fx.process_limited_checked(0, 4_800, input, 1_024, |_| None, |e| output.push(e));
        assert!(fits, "{kind:?}");
        let on = |event: &&MidiEvent| matches!(event.kind, MidiEventKind::NoteOn { .. });
        output.iter().filter(on).count()
    };

    let arp = MidiEffectKind::Arpeggiator;
    let order = (0..arp.param_count()).find(|&i| arp.param(i).unwrap().name == "Order");
    let mut whole_chord = defaults(arp);
    whole_chord[order.unwrap()] = 5.0;
    let held: Vec<_> = keys(20..60, 0).collect();
    assert_eq!(block(arp, whole_chord, &held), 32);

    // The 65th key and later are only missing from the lengths Length measures.
    let held: Vec<_> = keys(0..100, 0).collect();
    let length = defaults(MidiEffectKind::NoteLength);
    assert_eq!(block(MidiEffectKind::NoteLength, length, &held), 100);

    // Two channels hold more keys than one keyboard has.
    let held: Vec<_> = keys(0..128, 0).chain(keys(0..20, 1)).collect();
    for kind in [
        MidiEffectKind::Chord,
        MidiEffectKind::Scale,
        MidiEffectKind::Random,
    ] {
        assert!(block(kind, defaults(kind), &held) >= 100, "{kind:?}");
    }
}

/// Pitches of the pinned MidiRandom for notes 60, 64 and 67 after 0 to 3 resets.
const PASSES: [[u8; 3]; 4] = [[71, 65, 72], [55, 60, 65], [72, 67, 69], [57, 65, 75]];

fn random_pitches(fx: &mut MidiChain) -> Vec<u8> {
    let input = [60, 64, 67]
        .into_iter()
        .enumerate()
        .map(|(i, pitch)| note(6000 * i as u32, true, pitch, 64, i as u64 + 1))
        .collect::<Vec<_>>();
    run(fx, 0, 24_000, &input)
        .into_iter()
        .map(|event| note_fields(event).1)
        .collect()
}

fn unlocked_random() -> MidiChain {
    let mut p = defaults(MidiEffectKind::Random);
    p[0] = 1.0;
    p[1] = 12.0;
    prepare(json!([{"kind":5,"params":p}]))
}

/// A track's devices are reset on their first block (RenderMidiAndSynth.cpp:654-661). Those
/// inside an instrument rack are not (RackInstrument.cpp:377-392), so they start at pass 0.
#[test]
fn random_counts_its_passes_from_the_first_roll_like_the_pinned_engine() {
    for (mut fx, first) in [(unlocked_random(), 1), (unlocked_random().nested(), 0)] {
        for expected in &PASSES[first..first + 3] {
            // A stop and the seek that follows it end one roll.
            fx.reset();
            fx.reset();
            assert_eq!(random_pitches(&mut fx), expected);
        }
    }
}

/// The pinned engine ends notes by pitch, so two keys that Random puts on one pitch end at the
/// first key-up (MidiRandom.cpp:151-156).
#[test]
fn random_ends_notes_that_share_a_pitch_together() {
    let mut p = defaults(MidiEffectKind::Random);
    p[0] = 1.0;
    p[1] = 12.0;
    p[9] = 1.0;
    let mut shared = 0;
    for seed in 0..200 {
        p[10] = seed as f32;
        let mut fx = prepare(json!([{"kind":5,"params":p}]));
        let out: Vec<_> = run(
            &mut fx,
            0,
            8192,
            &[
                note(0, true, 60, 80, 1),
                note(1000, true, 62, 80, 2),
                note(2000, false, 60, 0, 1),
                note(3000, false, 62, 0, 2),
            ],
        )
        .into_iter()
        .map(note_fields)
        .collect();
        let [first, second, end, last] = out[..] else {
            panic!("{out:?}")
        };
        assert_eq!((first.1, first.3), (end.1, end.3));
        assert_eq!((second.1, second.3), (last.1, last.3));
        shared += usize::from(first.1 == second.1);
        assert_eq!(second.3, if first.1 == second.1 { 1 } else { 2 });
    }
    assert!(shared > 0);
}
