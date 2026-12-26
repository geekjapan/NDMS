// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

use ndms_mixer::{Frame, Mixer, NodeId};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

const BLOCK: usize = 128;
const TRACKS: usize = 32;
const RETURNS: usize = 4;

struct CountingAllocator;

thread_local! {
    static COUNTS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocs, frees)) = counts.get() {
                counts.set(Some((allocs + 1, frees)));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = COUNTS.try_with(|counts| {
            if let Some((allocs, frees)) = counts.get() {
                counts.set(Some((allocs, frees + 1)));
            }
        });
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn fixture() -> (ProjectDocument, TempoMap) {
    let tracks: Vec<_> = (0..TRACKS)
        .map(|track| {
            let mut sends = [0.0; RETURNS];
            sends[track % RETURNS] = 0.15;
            json!({"volume":0.1,"pan":track as f32 / 16.0 - 1.0,"cue":track % 4 == 0,"sends":sends})
        })
        .chain((0..RETURNS).map(|bus| json!({"type":2,"returnIndex":bus})))
        .collect();
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
        .unwrap();
    (doc, TempoMap::constant(120.0).unwrap())
}

fn prepared(doc: &ProjectDocument, tempo: &TempoMap) -> Mixer {
    Mixer::prepare(doc, tempo, 48_000, BLOCK, |id| {
        if id == NodeId::Track(0) { BLOCK } else { 0 }
    })
    .unwrap()
}

fn process(
    mixer: &mut Mixer,
    start: u64,
    main: &mut [Frame; BLOCK],
    cue: &mut [Frame; BLOCK],
    delay: &mut [Frame; BLOCK],
) {
    mixer.process(
        start,
        main,
        Some(cue),
        |track, start, frames| {
            for (index, frame) in frames.iter_mut().enumerate() {
                let position = start as usize + index;
                *frame = if (track + position).is_multiple_of(64) {
                    [0.1, -0.2]
                } else {
                    [0.0; 2]
                };
            }
        },
        |id, _, frames, _| {
            if id == NodeId::Track(0) {
                frames.swap_with_slice(delay);
            }
        },
    );
}

#[test]
fn processing_and_reset_do_not_allocate_or_free() {
    let (doc, tempo) = fixture();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"] =
        json!([{"builtinKind":1,"sidechainSource":0,"sidechainTapPre":true}]);
    let feedback = doc.with_manifest(manifest).unwrap();
    for doc in [&doc, &feedback] {
        let mut mixer = prepared(doc, &tempo);
        let mut main = [[0.0; 2]; BLOCK];
        let mut cue = [[0.0; 2]; BLOCK];
        let mut delay = [[0.0; 2]; BLOCK];
        COUNTS.set(Some((0, 0)));
        for block in 0..20 {
            process(
                &mut mixer,
                block * BLOCK as u64,
                &mut main,
                &mut cue,
                &mut delay,
            );
            black_box((&main, &cue));
        }
        mixer.reset();
        let counts = COUNTS.replace(None);
        assert_eq!(counts, Some((0, 0)));
        assert!(main.iter().any(|frame| frame[0] > 0.0));
        assert!(cue.iter().any(|frame| frame[0] > 0.0));
    }
}

#[test]
#[ignore = "release timing harness"]
fn mix_32_tracks_and_four_returns() {
    let (doc, tempo) = fixture();
    let mut main = [[0.0; 2]; BLOCK];
    let mut cue = [[0.0; 2]; BLOCK];
    let mut delay = [[0.0; 2]; BLOCK];
    for run in 0..5 {
        let prepare_start = Instant::now();
        let mut mixer = prepared(&doc, &tempo);
        let prepare_ns = prepare_start.elapsed().as_nanos();
        let mut timings = Vec::with_capacity(2_000);
        let mut missed_deadlines = 0;
        let mut active_main = 0;
        let mut active_cue = 0;
        for block in 0..2_100 {
            let start = Instant::now();
            process(
                &mut mixer,
                block * BLOCK as u64,
                &mut main,
                &mut cue,
                &mut delay,
            );
            let ns = start.elapsed().as_nanos();
            if block >= 100 {
                timings.push(ns);
                missed_deadlines += usize::from(ns > 2_133_333);
                active_main += usize::from(main.iter().any(|frame| frame[0] > 0.0));
                active_cue += usize::from(cue.iter().any(|frame| frame[0] > 0.0));
            }
        }
        timings.sort_unstable();
        assert_eq!(active_main, timings.len());
        assert_eq!(active_cue, timings.len());
        println!(
            "run={run} prepare_ns={prepare_ns} block_p99_ns={} block_max_ns={} blocks={} deadline_misses={missed_deadlines}",
            timings[(timings.len() * 99).div_ceil(100) - 1],
            timings.last().unwrap(),
            timings.len()
        );
    }
}

#[test]
fn monitoring_a_soloed_destination_reads_the_previous_unbroken_post_fader_stream() {
    let tempo = TempoMap::constant(120.0).unwrap();
    let prepare = |source: i32| {
        let doc=ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"volume":0.5, "pan":-1.0}, {"recordInput":source, "monitor":true, "solo":true, "pan":-1.0}],
        })).unwrap();
        Mixer::prepare(&doc, &tempo, 48_000, 47, |_| 0).unwrap()
    };
    let render = |mixer: &mut Mixer, start: u64, block: &mut [Frame]| {
        mixer.process(
            start,
            block,
            None,
            |track, time, frames| {
                assert_eq!(track, 0);
                for (i, x) in frames.iter_mut().enumerate() {
                    *x = [(time as usize + i + 1) as f32 / 4096.0, 0.0];
                }
            },
            |_, _, _, _| {},
        );
    };
    let mut mixer = prepare(2);
    let mut out = [[0.0; 2]; BLOCK];
    COUNTS.set(Some((0, 0)));
    render(&mut mixer, 0, &mut out);
    assert!(out.iter().all(|&frame| frame == [0.0; 2]));
    render(&mut mixer, BLOCK as u64, &mut out[..53]);
    render(&mut mixer, (BLOCK + 53) as u64, &mut out[53..]);
    for (i, frame) in out.iter().enumerate() {
        assert_eq!(*frame, [(i + 1) as f32 / 8192.0, 0.0]);
    }
    mixer.reset();
    assert_eq!(COUNTS.replace(None), Some((0, 0)));
    render(&mut mixer, 0, &mut out);
    assert!(out.iter().all(|&frame| frame == [0.0; 2]));
    for invalid in [3, 500] {
        let mut silent = prepare(invalid);
        for t in [0, BLOCK as u64] {
            render(&mut silent, t, &mut out);
            assert!(out.iter().all(|&frame| frame == [0.0; 2]));
        }
    }
}
