// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Display snapshot layout and interpolation window follow Nota ea4778c2.

use std::{
    mem::{align_of, offset_of, size_of},
    sync::{
        OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

use ndms_transport::Exchange;

use crate::{NotaEngine, guarded, state::Engine};

const CAPACITY: usize = 1024;
static SLOTS: [Slot; CAPACITY] = [const { Slot::new() }; CAPACITY];
static CLOCK: OnceLock<Instant> = OnceLock::new();

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaTransportSnapshot {
    start_beat: f64,
    position_beats: f64,
    bpm: f64,
    loop_start: f64,
    loop_end: f64,
    duration_seconds: f64,
    elapsed_seconds: f64,
    playing: i32,
    looping: i32,
}

const _: () = {
    assert!(align_of::<NotaTransportSnapshot>() == align_of::<f64>());
    assert!(size_of::<NotaTransportSnapshot>() == 64);
    assert!(offset_of!(NotaTransportSnapshot, start_beat) == 0);
    assert!(offset_of!(NotaTransportSnapshot, position_beats) == 8);
    assert!(offset_of!(NotaTransportSnapshot, bpm) == 16);
    assert!(offset_of!(NotaTransportSnapshot, loop_start) == 24);
    assert!(offset_of!(NotaTransportSnapshot, loop_end) == 32);
    assert!(offset_of!(NotaTransportSnapshot, duration_seconds) == 40);
    assert!(offset_of!(NotaTransportSnapshot, elapsed_seconds) == 48);
    assert!(offset_of!(NotaTransportSnapshot, playing) == 56);
    assert!(offset_of!(NotaTransportSnapshot, looping) == 60);
};

struct Slot {
    owner: AtomicUsize,
    visible: AtomicUsize,
    played: Exchange<Played>,
}

/// What the last rendered block played, and when.
struct Played {
    /// Zero before the first block.
    timestamp: AtomicU64,
    values: [AtomicU64; 8],
}

impl Played {
    const fn new() -> Self {
        Self {
            timestamp: AtomicU64::new(0),
            values: [const { AtomicU64::new(0) }; 8],
        }
    }
}

impl Slot {
    const fn new() -> Self {
        Self {
            owner: AtomicUsize::new(0),
            visible: AtomicUsize::new(0),
            played: Exchange::new([const { Played::new() }; 3]),
        }
    }

    fn snapshot(&self, handle: usize) -> Option<NotaTransportSnapshot> {
        use Ordering::{Acquire, Relaxed};
        let (timestamp, values) = self.played.read(|played| {
            let values = played.values.each_ref().map(|field| field.load(Relaxed));
            (played.timestamp.load(Relaxed), values)
        });
        if timestamp == 0
            || self.visible.load(Acquire) != handle
            || self.owner.load(Acquire) != handle
        {
            return None;
        }
        let [
            start_beat,
            position_beats,
            bpm,
            loop_start,
            loop_end,
            duration_seconds,
            leading,
            flags,
        ] = values;
        Some(NotaTransportSnapshot {
            start_beat: f64::from_bits(start_beat),
            position_beats: f64::from_bits(position_beats),
            bpm: f64::from_bits(bpm),
            loop_start: f64::from_bits(loop_start),
            loop_end: f64::from_bits(loop_end),
            duration_seconds: f64::from_bits(duration_seconds),
            elapsed_seconds: now().saturating_sub(timestamp) as f64 * 1e-9
                - f64::from_bits(leading),
            playing: (flags & 1) as i32,
            looping: ((flags >> 1) & 1) as i32,
        })
    }

    fn publish(&self, timestamp: u64, values: [u64; 8]) {
        self.played.publish(|played| {
            for (field, value) in played.values.iter().zip(values) {
                field.store(value, Ordering::Relaxed);
            }
            played.timestamp.store(timestamp, Ordering::Relaxed);
        });
    }
}

/// Owns a slot until the Engine and any in-flight operations are released.
pub(super) struct Publisher(&'static Slot);

impl Publisher {
    pub(super) fn bind(handle: usize) -> Option<Self> {
        let slot = slots(handle).find(|slot| {
            slot.owner
                .compare_exchange(0, handle, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        })?;
        slot.publish(0, [0; 8]);
        slot.visible.store(handle, Ordering::Release);
        Some(Self(slot))
    }

    pub(super) fn invalidate(&mut self) {
        self.0.publish(0, [0; 8]);
    }

    pub(super) fn publish(&self, engine: &Engine, start: f64, leading: usize, frames: usize) {
        let playing = engine.playing();
        let project = &engine.document().manifest()["transport"];
        let loop_start = project["loopStart"].as_f64().unwrap_or(0.0);
        let loop_end = project["loopEnd"].as_f64().unwrap_or(0.0);
        let looping = playing && project["loopOn"].as_bool() == Some(true) && start < loop_end;
        let duration = if playing {
            frames.saturating_sub(leading) as f64 / engine.sample_rate()
        } else {
            0.0
        };
        let delay = leading as f64 / engine.sample_rate();
        let fields = [
            start.to_bits(),
            engine.position().to_bits(),
            engine.bpm().to_bits(),
            loop_start.to_bits(),
            loop_end.to_bits(),
            duration.to_bits(),
            delay.to_bits(),
            u64::from(playing) | (u64::from(looping) << 1),
        ];
        self.0.publish(now(), fields);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.0.visible.store(0, Ordering::Release);
        self.0.owner.store(0, Ordering::Release);
    }
}

fn now() -> u64 {
    CLOCK
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .min(u128::from(u64::MAX - 1)) as u64
        + 1
}

fn slots(handle: usize) -> impl Iterator<Item = &'static Slot> {
    let start = handle % CAPACITY;
    SLOTS[start..].iter().chain(SLOTS[..start].iter())
}

fn find(handle: usize) -> Option<&'static Slot> {
    if handle == 0 {
        return None;
    }
    slots(handle).find(|slot| {
        slot.owner.load(Ordering::Acquire) == handle
            && slot.visible.load(Ordering::Acquire) == handle
    })
}

pub(crate) fn hide_snapshot(handle: *const NotaEngine) {
    if let Some(slot) = find(handle.addr()) {
        let _ =
            slot.visible
                .compare_exchange(handle.addr(), 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

#[unsafe(no_mangle)]
/// # Safety
/// If non-null and aligned, out must point to writable storage for a snapshot.
pub unsafe extern "C" fn nota_transport_snapshot(
    handle: *const NotaEngine,
    out: *mut NotaTransportSnapshot,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    guarded(0, || {
        let Some(snapshot) = find(handle.addr()).and_then(|slot| slot.snapshot(handle.addr()))
        else {
            return 0;
        };
        unsafe { out.write(snapshot) };
        1
    })
}

#[test]
fn host_snapshot_spans_scratch_blocks_and_wraps_a_half_sample_seam() {
    use crate::{
        NotaResult::Ok, nota_engine_create, nota_engine_destroy, nota_engine_render_offline,
        nota_transport_play, nota_transport_seek, transport::nota_transport_set_loop,
    };
    let handle = nota_engine_create();
    assert_eq!(nota_transport_set_loop(handle, 1, 1.0, 1.25), Ok);
    assert_eq!(nota_transport_seek(handle, 1.0), Ok);
    assert_eq!(nota_transport_play(handle), Ok);
    let render = |frames: i32| {
        let mut buffer = vec![0.; frames as usize * 2];
        assert_eq!(
            unsafe { nota_engine_render_offline(handle, buffer.as_mut_ptr(), frames) },
            Ok
        );
        find(handle.addr())
            .unwrap()
            .snapshot(handle.addr())
            .unwrap()
    };
    let first = render(5512);
    assert_eq!(first.start_beat, 1.0);
    assert_eq!(first.duration_seconds, 5512.0 / 44100.0);
    let second = render(1024);
    assert_eq!(second.start_beat, 1.0);
    assert!((second.position_beats - (1.0 + 1024.0 / 22050.0)).abs() < 1e-12);
    nota_engine_destroy(handle);
}

#[test]
fn a_host_always_gets_a_whole_snapshot_while_the_engine_renders() {
    use std::sync::atomic::AtomicBool;
    const HANDLE: usize = usize::MAX - 7;
    let publisher = Publisher::bind(HANDLE).unwrap();
    let slot = publisher.0;
    assert!(slot.snapshot(HANDLE).is_none(), "nothing was rendered yet");
    let block = |value: u32| [f64::from(value).to_bits(); 8];
    slot.publish(now(), block(1));
    let done = AtomicBool::new(false);
    let bad = std::thread::scope(|threads| {
        threads.spawn(|| {
            let mut value = 1;
            while !done.load(Ordering::Relaxed) {
                value += 1;
                slot.publish(now(), block(value));
            }
        });
        let bad = (0..20_000).find(|_| {
            let Some(read) = slot.snapshot(HANDLE) else {
                return true;
            };
            let fields = [
                read.position_beats,
                read.bpm,
                read.loop_start,
                read.loop_end,
            ];
            fields.iter().any(|field| *field != read.start_beat)
        });
        done.store(true, Ordering::Relaxed);
        bad
    });
    assert_eq!(bad, None);
    let mut publisher = publisher;
    publisher.invalidate();
    assert!(slot.snapshot(HANDLE).is_none());
}
