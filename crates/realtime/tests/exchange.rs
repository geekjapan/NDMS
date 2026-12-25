// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, PublishError, connect};

const RATE: u32 = 48_000;
const FIRST: GraphStamp = GraphStamp {
    generation: 1,
    revision: 0,
};

fn impulse() -> ProjectDocument {
    ProjectDocument::open(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota"),
    )
    .unwrap()
}

fn silent() -> Renderer {
    Renderer::prepare(&ProjectDocument::new(), RATE).unwrap()
}

fn revision(revision: u64) -> GraphStamp {
    GraphStamp { revision, ..FIRST }
}

#[test]
fn device_block_keeps_position_and_reports_peaks() {
    let doc = impulse();
    let mut offline = Renderer::prepare(&doc, RATE).unwrap();
    let mut first = [[0.0; 2]; 64];
    let mut second = [[0.0; 2]; 512];
    offline.process(&mut first);
    offline.process(&mut second);
    assert!(second[257 - first.len()][0] > 0.0);
    assert!(second[513 - first.len()][1] < 0.0);

    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    control.play();
    let mut small = [[0.0; 2]; 64];
    audio.process(&mut small);
    assert_eq!(small, first);

    let stamp = revision(1);
    control
        .publish(stamp, Renderer::prepare(&doc, RATE).unwrap())
        .unwrap();
    let mut large = [f32::NAN; 512 * 4 + 1];
    audio.process_interleaved(&mut large, 4);
    for (device, expected) in large.chunks_exact(4).zip(second) {
        assert_eq!(device, [expected[0], expected[1], 0.0, 0.0]);
    }
    assert_eq!(large[512 * 4], 0.0);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.stamp, stamp);
    assert_eq!(snapshot.position, 576);
    assert_eq!(snapshot.sample_rate, RATE);
    assert_eq!(
        snapshot.peak,
        second.iter().fold([0.0_f32; 2], |peak, frame| [
            peak[0].max(frame[0].abs()),
            peak[1].max(frame[1].abs()),
        ])
    );

    control.stop();
    control.seek(257);
    audio.process_interleaved(&mut large, 4);
    assert!(large.iter().all(|sample| *sample == 0.0));
    assert_eq!(control.snapshot().position, 257);
    assert!(!control.snapshot().playing);

    control.play();
    let mut mono = [0.0; 1];
    audio.process_interleaved(&mut mono, 1);
    let [left, right] = second[257 - first.len()];
    assert_eq!(mono, [left * 0.5 + right * 0.5]);
    assert_eq!(control.snapshot().position, 258);
}

#[test]
fn a_device_callback_uses_one_graph_even_when_publish_races_with_rendering() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    let (rendered, rendering) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    control.play();

    std::thread::scope(|scope| {
        let thread = scope.spawn(move || {
            let mut output = [0.0; 1024 * 2];
            let mut conversions = 0;
            audio.process_interleaved_with(&mut output, 2, |sample| {
                conversions += 1;
                if conversions == 3 {
                    rendered.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                sample
            });
            assert!(output[257 * 2] > 0.0);
            assert!(output[513 * 2 + 1] < 0.0);
            audio
        });

        rendering.recv_timeout(Duration::from_secs(5)).unwrap();
        control.publish(revision(1), silent()).unwrap();
        resume.send(()).unwrap();
        let mut audio = thread.join().unwrap();
        assert_eq!(control.snapshot().stamp, FIRST);
        let mut next = [[f32::NAN; 2]; 128];
        audio.process(&mut next);
        assert_eq!(control.snapshot().stamp, revision(1));
        assert_eq!(control.snapshot().position, 1152);
        assert_eq!(next, [[0.0; 2]; 128]);
    });
}

#[test]
fn full_queues_preserve_transport_and_allow_retry() {
    let (mut control, mut audio) = connect(silent(), FIRST);
    control.play();
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    assert_eq!(control.snapshot().position, 64);

    for number in 1..=4 {
        control.publish(revision(number), silent()).unwrap();
    }
    assert_eq!(
        control.publish(revision(5), silent()),
        Err(PublishError::Full)
    );
    control.stop();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);

    control.publish(revision(5), silent()).unwrap();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.reclaim(), 4);

    control.seek(19);
    control.play();
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(5));
    assert_eq!(control.snapshot().position, 83);

    drop(audio);
    assert_eq!(control.reclaim(), 2);
    assert_eq!(
        control.publish(revision(6), silent()),
        Err(PublishError::Closed)
    );
    assert_eq!(control.snapshot().rejected, 2);
}

#[test]
fn generation_switch_rewinds_and_rejects_stale_graphs() {
    let (mut control, mut audio) = connect(silent(), revision(8));
    let mut block = [[0.0; 2]; 64];
    control.seek(130);
    control.play();
    audio.process(&mut block);
    assert_eq!(control.snapshot().position, 194);
    assert_eq!(
        control.publish(revision(8), silent()),
        Err(PublishError::Stale)
    );

    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    let other_rate = Renderer::prepare(&ProjectDocument::new(), 44_100).unwrap();
    assert_eq!(
        control.publish(next, other_rate),
        Err(PublishError::SampleRateMismatch)
    );
    control.publish(next, silent()).unwrap();
    assert_eq!(
        control.publish(revision(u64::MAX), silent()),
        Err(PublishError::Stale)
    );
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(control.snapshot().position, 0);
    assert!(!control.snapshot().playing);
    assert_eq!(control.snapshot().rejected, 3);
}

#[test]
fn a_queued_new_project_silences_the_previous_graph() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    for number in 1..=4 {
        control
            .publish(revision(number), Renderer::prepare(&doc, RATE).unwrap())
            .unwrap();
    }
    control.seek(257);
    audio.process(&mut []);
    assert_eq!(control.snapshot().position, 257);

    let next = GraphStamp {
        generation: 2,
        revision: 0,
    };
    control.publish(next, silent()).unwrap();
    control.play();
    let mut block = [[1.0; 2]];
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, revision(4));
    assert_eq!(control.snapshot().position, 257);
    assert_eq!(block, [[0.0; 2]]);

    assert_eq!(control.reclaim(), 4);
    audio.process(&mut block);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(control.snapshot().position, 1);
    assert!(control.snapshot().playing);
}

#[test]
fn control_and_audio_threads_exchange_a_thousand_graphs() {
    let doc = impulse();
    let (mut control, mut audio) = connect(Renderer::prepare(&doc, RATE).unwrap(), FIRST);
    let (stop, stopped) = mpsc::channel::<()>();
    let audio_thread = std::thread::spawn(move || {
        let mut block = [[0.0; 2]; 128];
        while stopped.try_recv() == Err(TryRecvError::Empty) {
            assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
            assert!(block.iter().flatten().all(|sample| sample.is_finite()));
            std::thread::yield_now();
        }
        assert_eq!(memory_operations(|| drop(audio)), (0, 0));
    });

    control.play();
    let mut dropped = 0;
    let mut last_position = 0;
    for number in 1..=1000 {
        let stamp = revision(number);
        let renderer = Renderer::prepare(&doc, RATE).unwrap();
        control.publish(stamp, renderer).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = control.snapshot();
            if snapshot.stamp == stamp {
                assert!(snapshot.position > last_position);
                assert!(snapshot.playing);
                last_position = snapshot.position;
                break;
            }
            assert!(
                Instant::now() < deadline,
                "revision {number} did not activate"
            );
            std::thread::yield_now();
        }
        dropped += control.reclaim();
    }

    control.stop();
    let deadline = Instant::now() + Duration::from_secs(5);
    while control.snapshot().playing {
        assert!(Instant::now() < deadline, "stop did not reach the callback");
        std::thread::yield_now();
    }
    assert_eq!(control.snapshot().position, 0);

    stop.send(()).unwrap();
    audio_thread.join().unwrap();
    assert_eq!(dropped + control.reclaim(), 1001);
    assert_eq!(control.snapshot().rejected, 0);
}

thread_local! {
    static MEMORY_OPERATIONS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

fn memory_operations(run: impl FnOnce()) -> (usize, usize) {
    MEMORY_OPERATIONS.set(Some((0, 0)));
    run();
    MEMORY_OPERATIONS.replace(None).unwrap()
}

struct MeteredAllocator;

#[global_allocator]
static ALLOCATOR: MeteredAllocator = MeteredAllocator;

fn count(allocations: usize, frees: usize) {
    let _ = MEMORY_OPERATIONS.try_with(|counter| {
        if let Some((old_allocations, old_frees)) = counter.get() {
            counter.set(Some((old_allocations + allocations, old_frees + frees)));
        }
    });
}

// SAFETY: Each operation delegates to System with the exact original arguments.
unsafe impl GlobalAlloc for MeteredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(1, 0);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(0, 1);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(1, 1);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
