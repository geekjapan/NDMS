// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
    path::Path,
};

use ndms_engine::{RenderError, Renderer};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FPB: f64 = 24_000.0;

struct Allocator;
thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn count() {
    let _ = HEAP_OPS.try_with(|counter| {
        if let Some(total) = counter.get() {
            counter.set(Some(total + 1));
        }
    });
}

// SAFETY: Delegate the unchanged pointer and layout to System.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) };
    }
}

fn project(root: &Path, tracks: Value, states: &[(&str, &[u8])]) -> ProjectDocument {
    let dir = root.join("plugin-states");
    fs::create_dir_all(&dir).unwrap();
    for (name, state) in states {
        fs::write(dir.join(name), state).unwrap();
    }
    let manifest = json!({"formatVersion":39,"tracks":tracks});
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn note(pitch: u8, velocity: u8, start: u32, end: u32) -> Value {
    json!({
        "pitch":pitch,
        "velocity":f64::from(velocity)/127.0,
        "start":f64::from(start)/FPB,
        "length":f64::from(end-start)/FPB,
    })
}

fn instrument(kind: i32, state: &str, notes: Value) -> Value {
    json!({
        "type":1,
        "instrument":{"kind":kind,"state":format!("plugin-states/{state}")},
        "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":notes}],
    })
}

fn tap(doc: &ProjectDocument, track: usize, frames: usize, block: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut signal = vec![[0.0; 2]; frames];
    let mut main = vec![[0.0; 2]; frames];
    HEAP_OPS.set(Some(0));
    for (main, signal) in main.chunks_mut(block).zip(signal.chunks_mut(block)) {
        renderer.process_track_tap(main, track, signal).unwrap();
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    signal
}

fn compare(samples: &[[f32; 2]], native: &[u8]) {
    assert_eq!(samples.len() * 8, native.len());
    let max_delta = samples
        .iter()
        .flatten()
        .zip(native.chunks_exact(4))
        .map(|(&sample, bytes)| {
            assert!(sample.is_finite());
            (sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs()
        })
        .fold(0.0_f32, f32::max);
    assert!(max_delta <= 2e-6, "maximum PCM error {max_delta:e}");
}

#[test]
fn instrument_and_nested_drum_racks_reach_the_engine_from_native_states() {
    let folder = tempfile::tempdir().unwrap();
    let instrument_bytes = include_bytes!("../../racks/tests/instrument/instrument-v11.bin");
    let nested_drum = include_bytes!("../../racks/tests/instrument/drum-v11.bin");
    let direct = instrument(
        3,
        "rack.bin",
        json!([note(59, 100, 17, 217), note(60, 91, 81, 217)]),
    );
    let doc = project(
        folder.path(),
        json!([direct]),
        &[("rack.bin", instrument_bytes)],
    );
    let native = include_bytes!("../../racks/tests/instrument/instrument-v11.f32le");
    compare(&tap(&doc, 0, 512, 127), native);

    let drum_notes = json!([note(36, 100, 5, 8), note(38, 91, 72, 76)]);
    let nested = instrument(3, "rack.bin", drum_notes.clone());
    let doc = project(folder.path(), json!([nested]), &[("rack.bin", nested_drum)]);
    let native = include_bytes!("../../racks/tests/instrument/drum-v11.f32le");
    compare(&tap(&doc, 0, 512, 127), native);

    let state = RackState::decode(RackKind::Instrument, nested_drum).unwrap();
    let drum_state = state.chains[0]
        .instrument
        .payload
        .rack()
        .unwrap()
        .encode()
        .unwrap();
    let direct = instrument(4, "rack.bin", drum_notes);
    let doc = project(folder.path(), json!([direct]), &[("rack.bin", &drum_state)]);
    let first = tap(&doc, 0, 512, 64);
    assert_ne!(first[42], [0.0; 2]);
    assert_eq!(first[94], [0.0; 2]);
    assert_ne!(first[109], [0.0; 2]);
    assert_eq!(first, tap(&doc, 0, 512, 127));
}

#[test]
fn midi_rack_transposition_reaches_synth_in_its_effect_chain_position() {
    let folder = tempfile::tempdir().unwrap();
    let synth = include_bytes!("../../instruments/tests/reference/synth.bin");
    let mut state = RackState::empty(RackKind::Midi);
    state.thru = false;
    state.chains.push(Chain {
        transpose: 12,
        ..Chain::default()
    });
    let bytes = state.encode().unwrap();
    let velocity = json!({"kind":4,"params":[1,90.0/126.0,0,0,2,1,0,0,0]});
    let mut track = instrument(0, "synth.bin", json!([note(57, 127, 17, 273)]));
    track["midiEffects"] = json!([
        velocity.clone(),
        {"kind":6,"state":"plugin-states/midi.bin"},
        {"kind":4,"bypassed":true},
    ]);
    let doc = project(
        folder.path(),
        json!([track]),
        &[("synth.bin", synth), ("midi.bin", &bytes)],
    );
    let expected = include_bytes!("../../instruments/tests/reference/synth.f32le");
    compare(&tap(&doc, 0, 1024, 128), expected);
}

#[test]
fn audio_rack_uses_saved_chain_gain_and_rejects_unwired_nested_routes() {
    let folder = tempfile::tempdir().unwrap();
    let sample_path = folder.path().join("samples");
    fs::create_dir_all(&sample_path).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/impulse.wav"),
        sample_path.join("impulse.wav"),
    )
    .unwrap();
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        gain: 0.5,
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let bytes = state.encode().unwrap();
    let mut track = json!({
        "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"}],
        "audioClips":[{"sample":"samples/impulse.wav"}],
    });
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("audio.bin", &bytes)],
    );
    let signal = tap(&doc, 0, 1024, 128);
    assert!((signal[257][0] - 0.25).abs() < 1e-6);
    assert!((signal[513][1] + 0.125).abs() < 1e-6);

    track["nestedSidechains"] = json!([{"host":0,"chain":0,"slot":0,"source":1}]);
    let doc = project(
        folder.path(),
        json!([track, {"type":0}]),
        &[("audio.bin", &bytes)],
    );
    assert!(matches!(
        Renderer::prepare(&doc, RATE),
        Err(RenderError::Mixer(_))
    ));
}

#[test]
fn intrinsic_instrument_rack_delay_compensates_parallel_and_routed_sources() {
    let folder = tempfile::tempdir().unwrap();
    let synth = include_bytes!("../../instruments/tests/reference/synth.bin");
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: Child {
            kind: 0,
            payload: Payload::Bytes(synth.to_vec()),
            ..Child::default()
        },
        effects: vec![Child {
            kind: 4,
            params: vec![
                0.0, 0.0, 100.0, 0.0, 120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -14.0, 0.0,
                1.0, -1.0, 0.0,
            ],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let state = state.encode().unwrap();
    let notes = json!([note(69, 91, 17, 273)]);
    let mut routed = instrument(3, "rack.bin", notes.clone());
    let mut direct = instrument(0, "synth.bin", notes);
    routed["pan"] = json!(-1);
    direct["pan"] = json!(1);
    let assets = [
        ("rack.bin", state.as_slice()),
        ("synth.bin", synth.as_slice()),
    ];
    let doc = project(
        folder.path(),
        json!([routed.clone(), direct.clone()]),
        &assets,
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 16);
    let audio = renderer.render(512, 127).unwrap();
    assert_eq!(
        audio.frames.iter().position(|frame| *frame != [0.0; 2]),
        Some(33)
    );
    for frame in audio.frames {
        assert!((frame[0] - frame[1]).abs() <= 2e-6);
    }

    routed["mainOutput"] = json!(2);
    direct["mainOutput"] = json!(2);
    let doc = project(folder.path(), json!([routed, direct, {"type":3}]), &assets);
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 16);
    let audio = renderer.render(512, 127).unwrap();
    assert_eq!(
        audio.frames.iter().position(|frame| *frame != [0.0; 2]),
        Some(33)
    );
}
