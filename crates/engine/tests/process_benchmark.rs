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

#[path = "process_benchmark/p18.rs"]
mod p18;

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

#[test]
#[ignore = "run explicitly in release mode to measure P11 routing and mixing"]
fn p11_mixer_budget_and_no_allocations() {
    use serde_json::json;

    const RATE: u32 = 48_000;
    const BLOCK: usize = 128;
    const DRAWS: usize = 256;

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let document = ProjectDocument::open(&fixture).unwrap();
    let mut manifest = document.manifest().clone();
    let mut leaf = manifest["tracks"][0].clone();
    leaf["volume"] = json!(0.025);
    leaf["sends"] = json!([0.1, 0.1, 0.1, 0.1]);
    let mut tracks = vec![leaf; 32];
    tracks.extend((0..4).map(|bus| json!({"type":2, "returnIndex":bus})));
    manifest["tracks"] = json!(tracks);
    let document = document.with_manifest(manifest).unwrap();

    let start = Instant::now();
    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    let prepare = start.elapsed();
    let mut output = [[0.0; 2]; BLOCK];
    let mut times = [Duration::ZERO; DRAWS];
    let mut expected = None;
    for time in &mut times {
        renderer.seek(200);
        COUNTS.set((0, 0));
        let start = Instant::now();
        black_box(&mut renderer).process(black_box(&mut output));
        *time = start.elapsed();
        assert_eq!(COUNTS.get(), (0, 0));
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
        let expected = expected.get_or_insert(output);
        assert_eq!(expected, &output);
        let peak = 0.5
            * 0.025
            * std::f32::consts::FRAC_1_SQRT_2
            * 32.0
            * (1.0 + 4.0 * 0.1 * std::f32::consts::FRAC_1_SQRT_2);
        assert!((output[57][0] - peak).abs() < 1e-6);
    }
    assert!(
        prepare <= Duration::from_millis(20),
        "prepare took {prepare:?}"
    );
    println!("P11 prepared 32 tracks and 4 returns in {prepare:?}");
    check_p99("P11 mix", &mut times);
}

#[test]
#[ignore = "run explicitly in release mode to measure P13 MIDI FX and Synth"]
fn p13_sixteen_voice_budget_and_no_allocations() {
    use serde_json::{Value, json};

    const RATE: u32 = 48_000;
    const BLOCK: usize = 128;
    const DRAWS: usize = 320;

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    let notes: Vec<Value> = (0..DRAWS)
        .flat_map(|block| {
            (48..64).map(move |pitch| {
                json!({
                    "pitch":pitch,
                    "start":(block * BLOCK) as f64 / 24_000.0,
                    "length":64.0 / 24_000.0,
                    "velocity":0.75
                })
            })
        })
        .collect();
    manifest["tracks"] = json!([{
        "type":1,
        "volume":0.25,
        "midiEffects":[{"kind":4, "params":[1,0.75,0,0,2,1,0,0,0]}],
        "midiClips":[{
            "startBeat":0,
            "lengthBeats":(DRAWS * BLOCK) as f64 / 24_000.0,
            "notes":notes
        }]
    }]);
    let document = document.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&document, RATE).unwrap();
    let mut output = [[0.0; 2]; BLOCK];
    let mut times = [Duration::ZERO; DRAWS];
    for time in &mut times {
        COUNTS.set((0, 0));
        let start = Instant::now();
        black_box(&mut renderer).process(black_box(&mut output));
        *time = start.elapsed();
        assert_eq!(COUNTS.get(), (0, 0));
        assert!(!renderer.faulted());
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
        assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-5));
    }
    check_p99("P13 MIDI FX + Synth", &mut times);
}

#[test]
#[ignore = "run explicitly in release mode to measure P18 Fusion Fine Clear"]
fn p18_fusion_fine_clear_processing_budget() {
    use serde_json::json;

    const RATE: u32 = 48_000;
    const BLOCK: usize = 128;
    const WARMUP: usize = 64;
    const DRAWS: usize = 1_280;
    const FINE_CLEAR_LATENCY: usize = 4_096;
    const TOTAL_TARGET: Duration = Duration::from_micros(2_130);
    const INCREMENT_TARGET: Duration = Duration::from_micros(1_500);
    const DEADLINE: Duration = Duration::from_nanos(BLOCK as u64 * 1_000_000_000 / RATE as u64);

    let sustained_clip = |pitch| {
        json!([{"startBeat":0,"lengthBeats":8,"notes":[
            {"pitch":pitch,"start":0,"length":8,"velocity":0.8}
        ]}])
    };
    let params = [
        0.5,
        0.5,
        0.64,
        0.35,
        8.0 / 14.0,
        1.0,
        0.65,
        0.5,
        0.5,
        0.35,
        0.45,
        0.6,
        1.0,
        0.0,
        0.45,
        0.9,
        0.7,
        1.0,
        0.75,
        1.0,
        5.0 / 6.0,
        0.0,
        0.0,
        0.3,
        0.7,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.6,
        0.0,
        0.0,
        0.0,
        1.0,
        1.0,
        0.5,
        1.0,
        0.0,
    ];
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "tracks":[
            {"type":1,"instrument":{"kind":0},"midiClips":sustained_clip(57),
                "devices":[{"builtinKind":29,"params":params.as_slice(),"sidechainSource":1,
                    "sidechainTapPre":true,"sidechainGain":-3}]},
            {"type":1,"instrument":{"kind":0},"midiClips":sustained_clip(64),"mainOutput":-1}
        ]
    });
    let [(dry, dry_p99), (wet, wet_p99)] = [
        ("bypass", true, 0),
        ("Fine Clear", false, FINE_CLEAR_LATENCY),
    ]
    .map(|(label, bypassed, latency)| {
        let mut manifest = manifest.clone();
        manifest["tracks"][0]["devices"][0]["bypassed"] = json!(bypassed);
        let document = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        assert_eq!(renderer.main_latency(), latency);
        let mut pcm = vec![[f32::NAN; 2]; (WARMUP + DRAWS) * BLOCK];
        let mut times = Vec::with_capacity(DRAWS);
        for (index, block) in pcm.chunks_exact_mut(BLOCK).enumerate() {
            COUNTS.set((0, 0));
            let start = Instant::now();
            black_box(&mut renderer).process(black_box(block));
            let elapsed = start.elapsed();
            assert_eq!(COUNTS.get(), (0, 0), "{label} callback {index}");
            assert!(!renderer.faulted(), "{label} callback {index}");
            assert_eq!(renderer.position(), ((index + 1) * BLOCK) as u64);
            assert!(block.iter().flatten().all(|sample| sample.is_finite()));
            if index >= WARMUP {
                assert!(block.iter().flatten().any(|sample| sample.abs() > 1e-5));
                times.push(elapsed);
            }
        }
        times.sort_unstable();
        let p99 = times[(times.len() * 99).div_ceil(100) - 1];
        let max = times[times.len() - 1];
        let overruns = times.iter().filter(|&&time| time > DEADLINE).count();
        println!(
            "P18 {label} at {RATE} Hz, {BLOCK} frames, {DRAWS} measured callbacks, p99 {p99:?}, \
                 max {max:?}, {overruns} callback deadline overruns, zero Rust allocations or frees"
        );
        (pcm, p99)
    });

    let start = WARMUP * BLOCK;
    let wet = &wet[start..];
    let aligned_dry = &dry[start - FINE_CLEAR_LATENCY..dry.len() - FINE_CLEAR_LATENCY];
    assert!(
        wet.iter()
            .flatten()
            .zip(aligned_dry.iter().flatten())
            .any(|(a, b)| (a - b).abs() > 1e-4),
        "Fine Clear PCM matched latency-aligned bypass"
    );
    let increment = wet_p99.saturating_sub(dry_p99);
    println!(
        "P18 Fine Clear integrated p99 {wet_p99:?} against {TOTAL_TARGET:?} target (met: {}), \
         p99 increase over bypass {increment:?} against {INCREMENT_TARGET:?} target (met: {})",
        wet_p99 <= TOTAL_TARGET,
        increment <= INCREMENT_TARGET
    );
}

fn check_p99(label: &str, times: &mut [Duration]) {
    times.sort_unstable();
    let p99 = times[(times.len() * 99).div_ceil(100) - 1];
    let max = times[times.len() - 1];
    println!(
        "{label}: {} blocks, p99 {p99:?}, max {max:?}, zero allocations or frees",
        times.len()
    );
    assert!(p99 <= Duration::from_micros(2_130));
    assert!(max <= Duration::from_micros(2_666));
}

#[test]
fn streamed_callback_and_seek_do_not_allocate() {
    use ndms_engine::StreamingPolicy;

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let document = ProjectDocument::open(&fixture).unwrap();
    let mut memory = Renderer::prepare(&document, 48_000).unwrap();
    let mut disk =
        Renderer::prepare_with_streaming(&document, 48_000, StreamingPolicy::Disk).unwrap();
    let mut expected = [[0.0; 2]; 512];
    let mut actual = expected;
    memory.seek(180);
    memory.process(&mut expected);

    COUNTS.set((0, 0));
    disk.seek(180);
    disk.process(&mut actual);
    assert_eq!(COUNTS.get(), (0, 0));
    assert_eq!(actual, expected);
    assert_eq!(disk.streaming_stats().rt_underruns, 0);
}
