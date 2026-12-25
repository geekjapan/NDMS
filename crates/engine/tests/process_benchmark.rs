// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(not(debug_assertions))]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    path::Path,
    time::{Duration, Instant},
};

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;

struct CountingAllocator;

thread_local! {
    static COUNTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTS.try_with(|counts| {
            let (allocated, freed) = counts.get();
            counts.set((allocated.wrapping_add(1), freed));
        });
        // SAFETY: Forward the allocator's layout unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = COUNTS.try_with(|counts| {
            let (allocated, freed) = counts.get();
            counts.set((allocated, freed.wrapping_add(1)));
        });
        // SAFETY: All pointers come from System and retain their original layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

#[test]
#[ignore = "run explicitly in release mode to measure P04 processing"]
fn p04_processing_budget_and_no_allocations() {
    const FRAMES: usize = 8_192;
    const BLOCK_SIZE: usize = 128;
    const DRAWS: usize = 20;
    const GOLDEN: &[u8] = include_bytes!("../../../tests/reference/offline128.f32le");

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let document = ProjectDocument::open(&fixture).unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut output = vec![[0.0; 2]; FRAMES];
    let mut timings = [Duration::ZERO; DRAWS];
    let mut max_delta = 0.0_f32;
    assert_eq!(GOLDEN.len(), FRAMES * 2 * size_of::<f32>());

    for draw in 0..=DRAWS {
        renderer.seek(0);
        COUNTS.set((0, 0));
        let start = Instant::now();
        for block in output.chunks_mut(BLOCK_SIZE) {
            black_box(&mut renderer).process(black_box(block));
        }
        let elapsed = start.elapsed();
        assert_eq!(COUNTS.get(), (0, 0), "process allocated or freed memory");
        assert_eq!(renderer.position(), FRAMES as u64);

        for (sample, bytes) in output.iter().flatten().zip(GOLDEN.chunks_exact(4)) {
            assert!(sample.is_finite());
            let expected = f32::from_le_bytes(bytes.try_into().unwrap());
            max_delta = max_delta.max((sample - expected).abs());
        }
        if draw == 0 {
            println!("P04 first run: {elapsed:?}");
        } else {
            timings[draw - 1] = elapsed;
        }
    }

    timings.sort_unstable();
    let median = (timings[DRAWS / 2 - 1] + timings[DRAWS / 2]) / 2;
    let max = timings[DRAWS - 1];
    println!(
        "P04 {FRAMES} frames, {BLOCK_SIZE} per block, {DRAWS} draws: min {:?}, median {median:?}, max {max:?}, maximum PCM error {max_delta}, zero allocations or frees",
        timings[0]
    );
    assert!(max <= Duration::from_millis(20));
    assert!(max_delta <= 1e-6);
}
