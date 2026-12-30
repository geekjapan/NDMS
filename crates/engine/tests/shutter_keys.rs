// SPDX-License-Identifier: AGPL-3.0-only
//! Shutter takes an audio key for its gate and notes for its pattern at the same time. Nota feeds
//! both and asks for the notes on every block: Shutter.h:154, RenderSessionAndMonitor.cpp:475-485
//! and RenderBlockLoop.cpp:817-842.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use serde_json::{Value, json};

struct CallbackAllocator;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CallbackAllocator = CallbackAllocator;

fn count_heap_op() {
    let _ = HEAP_OPS.try_with(|ops| {
        if let Some(count) = ops.get() {
            ops.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
}

const RATE: u32 = 48_000;
const FRAMES: usize = 14_400;
const EXTERNAL: usize = 15;
const TARGET: usize = 16;
const DEPTH: usize = 18;
const RETRIGGER: usize = 24;
const GATED: usize = 25;
/// Chain 1 of the source rack hears only the high notes.
const HIGH: i64 = 1;

/// A stepped volume pattern behind a gate, with the given controls changed.
fn shutter(changes: &[(usize, f32)]) -> Vec<f32> {
    let mut params: Vec<f32> = ndms_effects::builtin_parameters(19)
        .unwrap()
        .iter()
        .map(|info| info.default)
        .collect();
    params[0] = 0.0;
    params[TARGET] = 0.5;
    params[17] = 0.0;
    params[DEPTH] = 1.0;
    params[GATED] = 1.0;
    params[22] = 0.0;
    for step in 0..8 {
        params[28 + step] = (8 - step) as f32 / 8.0;
    }
    for &(index, value) in changes {
        params[index] = value;
    }
    params
}

fn insert(changes: &[(usize, f32)], key: Value) -> Value {
    let mut device = json!({"builtinKind":19,"params":shutter(changes)});
    device
        .as_object_mut()
        .unwrap()
        .extend(key.as_object().unwrap().clone());
    device
}

fn part_key(part: i64) -> Value {
    json!({"sidechainSource":1,"sidechainPart":part})
}

/// A held chord on track 1 with these fields, and a two-part rack that plays low, then high.
fn song(document: ProjectDocument, fields: Value) -> ProjectDocument {
    let mut source = RackState::empty(RackKind::Instrument);
    for key in [[0, 59], [60, 127]] {
        source.chains.push(Chain {
            key,
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            ..Chain::default()
        });
    }
    let (document, state) = document
        .with_plugin_state(&source.encode().unwrap())
        .unwrap();
    let mut listener = json!({
        "type":1, "volume":1.0, "instrument":{"kind":0},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
            {"pitch":57,"start":0,"length":0.9,"velocity":0.8}
        ]}]
    });
    listener
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    document
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[listener, {
                "type":1, "volume":1.0, "instrument":{"kind":3,"state":state},
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":45,"start":0.07,"length":0.1,"velocity":0.9},
                    {"pitch":76,"start":0.31,"length":0.1,"velocity":0.9}
                ]}]
            }]
        }))
        .unwrap()
}

fn on_track(changes: &[(usize, f32)], key: Value) -> ProjectDocument {
    song(
        ProjectDocument::new(),
        json!({"devices":[insert(changes, key)]}),
    )
}

/// The listener's strip after its inserts. The audio thread must not touch the heap.
fn play(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    assert_eq!(renderer.skipped_controls(), [""; 0]);
    let mut main = vec![[0.0; 2]; FRAMES];
    let mut strip = main.clone();
    HEAP_OPS.set(Some(0));
    for (main, strip) in main.chunks_mut(240).zip(strip.chunks_mut(240)) {
        renderer.process_track_tap(main, 0, strip).unwrap();
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(!renderer.faulted());
    assert!(strip.iter().any(|frame| frame[0].abs() > 0.01));
    strip
}

#[test]
fn the_part_keys_the_gate_while_retrigger_listens_to_notes() {
    // Without pattern depth only the gate shows, and retrigger must not take its key away.
    let gate = |retrigger, key| {
        let changes = [
            (0, 0.55),
            (EXTERNAL, 1.0),
            (DEPTH, 0.0),
            (RETRIGGER, retrigger),
        ];
        play(&on_track(&changes, key))
    };
    let high = gate(0.0, part_key(HIGH));
    let whole = gate(0.0, part_key(-1));
    assert_ne!(high, whole);
    assert!(
        gate(1.0, part_key(HIGH)) == high,
        "the part's audio is lost"
    );
    assert!(
        gate(1.0, part_key(-1)) == whole,
        "the track's audio is lost"
    );
}

#[test]
fn retrigger_with_a_part_key_hears_the_whole_tracks_notes() {
    let pattern = |retrigger, key| play(&on_track(&[(EXTERNAL, 0.0), (RETRIGGER, retrigger)], key));
    let whole = pattern(1.0, part_key(-1));
    assert_ne!(whole, pattern(0.0, part_key(-1)));
    // Track 1's own notes start the pattern elsewhere, so the source is what is heard.
    assert_ne!(whole, pattern(1.0, json!({})));
    assert!(pattern(1.0, part_key(HIGH)) == whole);
}

#[test]
fn a_lane_can_switch_retrigger_and_the_pattern_target() {
    for (control, on) in [(RETRIGGER, 1.0_f32), (TARGET, 0.5)] {
        let saved = [(RETRIGGER, 1.0), (TARGET, 0.5)];
        let off: Vec<_> = saved
            .iter()
            .map(|&(index, value)| (index, if index == control { 0.0 } else { value }))
            .collect();
        for part in [-1, HIGH] {
            let expected = play(&on_track(&saved, part_key(part)));
            let moved = song(
                ProjectDocument::new(),
                json!({
                    "devices":[insert(&off, part_key(part))],
                    "automation":[{"target":2,"deviceIndex":0,"paramIndex":control,
                                   "points":[{"beat":0,"value":on}]}]
                }),
            );
            assert!(play(&moved) == expected, "control {control}, part {part}");
        }
    }
}

#[test]
fn a_shutter_in_a_rack_takes_both_keys_and_a_macro_can_switch_retrigger() {
    let changes = [(0, 0.55), (EXTERNAL, 1.0)];
    let with = |retrigger| [changes[0], changes[1], (RETRIGGER, retrigger)];
    for part in [-1, HIGH] {
        let expected = play(&on_track(&with(1.0), part_key(part)));
        assert_ne!(expected, play(&on_track(&with(0.0), part_key(part))));
        for by_macro in [false, true] {
            let mut rack = RackState::empty(RackKind::Audio);
            rack.chains.push(Chain {
                effects: vec![Child {
                    kind: 19,
                    params: shutter(&with(if by_macro { 0.0 } else { 1.0 })),
                    ..Child::default()
                }],
                ..Chain::default()
            });
            if by_macro {
                rack.macro_values[0] = 1.0;
                rack.mappings.push(MacroMapping {
                    macro_index: 0,
                    chain: 0,
                    device: 0,
                    parameter: RETRIGGER as i32,
                    min: 0.0,
                    max: 1.0,
                    curve: 0,
                });
            }
            let (document, state) = ProjectDocument::new()
                .with_plugin_state(&rack.encode().unwrap())
                .unwrap();
            let document = song(
                document,
                json!({
                    "devices":[{"builtinKind":5,"state":state}],
                    "nestedSidechains":[
                        {"host":0,"chain":0,"slot":0,"source":1,"part":part}
                    ]
                }),
            );
            assert!(play(&document) == expected, "part {part}, macro {by_macro}");
        }
    }
}

#[test]
fn a_part_key_on_the_master_brings_no_notes() {
    let master = |changes: &[(usize, f32)], key: Value| {
        let document = song(ProjectDocument::new(), json!({}));
        let mut manifest = document.manifest().clone();
        manifest["master"]["devices"] = json!([insert(changes, key)]);
        let mut renderer =
            Renderer::prepare(&document.with_manifest(manifest).unwrap(), RATE).unwrap();
        renderer.render(FRAMES, 240).unwrap().frames
    };
    let retrigger = [(EXTERNAL, 0.0), (RETRIGGER, 1.0)];
    let silent = master(&retrigger, json!({}));
    assert_ne!(master(&retrigger, part_key(-1)), silent);
    assert!(master(&retrigger, part_key(HIGH)) == silent);
    let gate = [(0, 0.55), (EXTERNAL, 1.0), (DEPTH, 0.0)];
    let audio = master(&gate, part_key(HIGH));
    assert_ne!(audio, master(&gate, part_key(-1)));
    let both = [gate[0], gate[1], gate[2], (RETRIGGER, 1.0)];
    assert!(master(&both, part_key(HIGH)) == audio);
}
