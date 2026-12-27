// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;
use std::path::Path;

use ndms_instruments::Instrument;
use ndms_media::Audio;
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

pub const RATE: u32 = 48_000;

struct CallbackAllocator;

thread_local! {
    static IN_CALLBACK: Cell<bool> = const { Cell::new(false) };
    static CALLBACK_OPERATIONS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_callback_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_callback_operation();
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CallbackAllocator = CallbackAllocator;

fn count_callback_operation() {
    if IN_CALLBACK.try_with(Cell::get).unwrap_or(false) {
        let _ = CALLBACK_OPERATIONS.try_with(|count| count.set(count.get() + 1));
    }
}

pub fn without_allocations(run: impl FnOnce()) {
    CALLBACK_OPERATIONS.set(0);
    IN_CALLBACK.set(true);
    run();
    IN_CALLBACK.set(false);
    assert_eq!(CALLBACK_OPERATIONS.get(), 0);
}

pub fn open(root: &Path, instrument: &Value, bytes: &[u8]) -> ProjectDocument {
    if !bytes.is_empty() {
        fs::create_dir_all(root.join("plugin-states")).unwrap();
        fs::write(root.join("plugin-states/device.bin"), bytes).unwrap();
    }
    fs::write(
        root.join("project.json"),
        json!({"formatVersion":39, "tracks":[track(instrument.clone())]}).to_string(),
    )
    .unwrap();
    ProjectDocument::open(root).unwrap()
}

pub fn track(instrument: Value) -> Value {
    json!({"type":1, "instrument":instrument})
}

pub fn sample(path: &Path) {
    Audio {
        sample_rate: 32_000,
        frames: (0..2048)
            .map(|i| [(i % 13 - 6) as f32 / 32.0, (i % 17 - 8) as f32 / 32.0])
            .collect(),
    }
    .write_pcm16(path)
    .unwrap();
}

pub fn note_on(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOn {
        note_id: u64::from(pitch),
        pitch,
        velocity: ndms_midi::normalized_velocity(100),
    })
}

pub fn note_off(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOff {
        note_id: u64::from(pitch),
        pitch,
        velocity: 0,
    })
}

pub fn event(kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

pub fn compare(device: &mut Instrument, pitch: u8, reference: &[u8]) {
    let mut output = [[0.0; 2]; 8192];
    without_allocations(|| {
        for (block, frames) in output.chunks_exact_mut(128).enumerate() {
            match block {
                0 => device.process(frames, &[note_on(pitch)]),
                32 => device.process(frames, &[note_off(pitch)]),
                _ => device.process(frames, &[]),
            }
        }
    });
    assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-3));
    assert_eq!(output.len().div_ceil(37) * 8, reference.len());
    for (actual, expected) in output
        .iter()
        .step_by(37)
        .flatten()
        .zip(reference.chunks_exact(4))
    {
        let expected = f32::from_le_bytes(expected.try_into().unwrap());
        assert!(
            (actual - expected).abs() < 3e-6,
            "{actual} differs from {expected}"
        );
    }
}
