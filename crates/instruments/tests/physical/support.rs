// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;

use ndms_instruments::{Instrument, InstrumentError};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::json;

pub const RATE: u32 = 48_000;

struct CountingAllocator;

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count() {
    let _ = COUNT.try_with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
}

pub fn no_allocations(callback: impl FnOnce()) {
    COUNT.set(Some(0));
    callback();
    assert_eq!(COUNT.replace(None), Some(0));
}

pub fn prepare(
    kind: i32,
    state: &[u8],
    format: u32,
    sample_rate: u32,
) -> Result<Instrument, InstrumentError> {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::create_dir(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/state.bin"), state).unwrap();
    let manifest = json!({
        "formatVersion": format,
        "tracks": [{"type": 1, "instrument": {"kind": kind, "state": "plugin-states/state.bin"}}],
    });
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(root).unwrap();
    Instrument::prepare(&doc, &doc.manifest()["tracks"][0], sample_rate)
}

pub fn data(params: impl IntoIterator<Item = f32>) -> Vec<u8> {
    params.into_iter().flat_map(f32::to_le_bytes).collect()
}

pub fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

pub fn note(frame: u32, pitch: u8, velocity: u8) -> MidiEvent {
    let note_id = u64::from(pitch);
    let kind = if velocity > 0 {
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
    event(frame, kind)
}

pub fn pedal(frame: u32, value: u8) -> MidiEvent {
    event(
        frame,
        MidiEventKind::ControlChange {
            controller: 64,
            value,
        },
    )
}

pub fn compare(frames: &[[f32; 2]], reference: &[u8]) {
    assert_eq!(frames.len() * 8, reference.len());
    let mut peak_error = 0.0_f32;
    for (actual, expected) in frames.iter().flatten().zip(reference.chunks_exact(4)) {
        let expected = f32::from_le_bytes(expected.try_into().unwrap());
        assert!(actual.is_finite() && expected.is_finite());
        peak_error = peak_error.max((actual - expected).abs());
    }
    assert!(peak_error <= 2e-6, "peak error {peak_error:e}");
    eprintln!("peak error {peak_error:e}");
}
