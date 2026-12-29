// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::HashSet,
    path::Path,
    thread,
};

use ndms_engine::{ParallelOfflineRenderer, ParallelRenderError, RenderError, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const FRAMES: usize = 8_192;

struct CountingAllocator;

thread_local! {
    static ALLOCS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|value| {
            if let Some((allocations, frees)) = value.get() {
                value.set(Some((allocations + 1, frees)));
            }
        });
        // SAFETY: Keep the system allocator's layout unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = ALLOCS.try_with(|value| {
            if let Some((allocations, frees)) = value.get() {
                value.set(Some((allocations, frees + 1)));
            }
        });
        // SAFETY: The pointer and layout originated with the system allocator.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn reference() -> ProjectDocument {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    ProjectDocument::open(&path).unwrap()
}

fn routed_project() -> ProjectDocument {
    let doc = reference();
    let mut manifest = doc.manifest().clone();
    let mut a = manifest["tracks"][0].clone();
    let mut b = a.clone();
    let mut c = a.clone();
    let mut d = a.clone();
    a["cue"] = json!(true);
    a["volume"] = json!(0.35);
    a["sends"] = json!([0.75]);
    a["sendPre"] = json!([true]);
    a["groupId"] = json!(4);

    b["volume"] = json!(0.28);
    b["pan"] = json!(-0.7);
    b["audioClips"][0]["startBeat"] = json!(0.004713);
    b["audioClips"][0]["sourceOffsetFrames"] = json!(7.125);
    b["audioClips"][0]["pitchSemitones"] = json!(0.6);
    let mut utility = vec![0.0; 17];
    utility[2] = 100.0;
    utility[4] = 120.0;
    utility[13] = -14.0;
    utility[15] = 1.0;
    utility[16] = -1.0;
    b["devices"] = json!([{"builtinKind":4,"params":utility}]);

    c["volume"] = json!(0.21);
    c["audioClips"][0]["reversed"] = json!(true);
    c["audioClips"][0]["gain"] = json!(0.82);
    c["audioClips"][0]["lengthFrames"] = json!(1200);

    d["volume"] = json!(0.28);
    d["audioClips"][0]["startBeat"] = json!(0.00031);
    d["audioClips"][0]["gain"] = json!(-0.5);

    manifest["tracks"] = json!( [
        a, b, c, d,
        {"type":3,"volume":0.76},
        {"type":2,"returnIndex":0,"volume":0.59,"pan":0.7}
    ]);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn actual_worker_lanes_reproduce_main_cue_and_seek_pcm_in_the_prepared_graph() {
    let project = routed_project();
    let mut serial = Renderer::prepare(&project, RATE).unwrap();
    let mut parallel = ParallelOfflineRenderer::prepare(&project, RATE, 2).unwrap();
    assert_eq!(f64::from(parallel.sample_rate()), serial.sample_rate());
    assert_eq!(parallel.duration_frames(), serial.duration_frames());
    assert_eq!(serial.main_latency(), 16);

    let mut actual = [[f32::NAN; 2]; FRAMES];
    let mut actual_cue = actual;
    let mut expected = actual;
    let mut expected_cue = actual;

    for (main, cue) in actual.chunks_mut(641).zip(actual_cue.chunks_mut(641)) {
        parallel.process_with_cue(main, cue).unwrap();
    }
    for (main, cue) in expected.chunks_mut(127).zip(expected_cue.chunks_mut(127)) {
        serial.process_with_cue(main, cue).unwrap();
    }
    assert_eq!(actual, expected);
    assert_eq!(actual_cue, expected_cue);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.05));
    assert!(
        expected_cue
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.05)
    );
    assert_eq!(parallel.position(), FRAMES as u64);

    let stats = parallel.worker_stats().collect::<Vec<_>>();
    assert_eq!(stats.len(), 2);
    assert_eq!(
        stats
            .iter()
            .map(|worker| worker.thread)
            .collect::<HashSet<_>>()
            .len(),
        2
    );
    for worker in stats {
        assert_ne!(worker.thread, thread::current().id());
        assert_eq!(worker.finished_blocks, 38);
        assert_eq!(worker.finished_tracks, worker.finished_blocks * 2);
    }

    parallel.seek(200);
    serial.seek(200);
    let rerender = parallel.render(1739, 511).unwrap();
    assert_eq!(rerender.frames, serial.render(1739, 79).unwrap().frames);
    assert_eq!(parallel.position(), 1939);
}

#[test]
fn four_offline_workers_reproduce_zero_worker_pcm_bit_for_bit() {
    let project = routed_project();
    let mut serial = Renderer::prepare(&project, RATE).unwrap();
    let mut no_workers = ndms_engine::RenderWorkers::new(0).unwrap();
    let mut parallel = ParallelOfflineRenderer::prepare(&project, RATE, 4).unwrap();
    assert_eq!(no_workers.thread_count(), 0);

    let mut expected = vec![[f32::NAN; 2]; FRAMES];
    let mut expected_cue = expected.clone();
    let mut actual = expected.clone();
    let mut actual_cue = expected.clone();
    for (main, cue) in expected.chunks_mut(512).zip(expected_cue.chunks_mut(512)) {
        no_workers
            .process_offline_observed(&mut serial, main, Some(cue), |_, _, _| {}, |_| {})
            .unwrap();
    }
    for (main, cue) in actual.chunks_mut(512).zip(actual_cue.chunks_mut(512)) {
        parallel.process_with_cue(main, cue).unwrap();
    }

    for (sequential, parallel) in [(&expected, &actual), (&expected_cue, &actual_cue)] {
        assert!(sequential.iter().flatten().all(|sample| sample.is_finite()));
        assert!(
            sequential
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.05)
        );
        for (position, (expected, actual)) in sequential.iter().zip(parallel).enumerate() {
            assert_eq!(
                actual.map(f32::to_bits),
                expected.map(f32::to_bits),
                "frame {position}"
            );
        }
    }
    assert_eq!(serial.position(), FRAMES as u64);
    assert_eq!(parallel.position(), serial.position());

    let stats = parallel.worker_stats();
    assert_eq!(stats.len(), 4);
    let mut threads = HashSet::new();
    for worker in stats {
        assert_ne!(worker.thread, thread::current().id());
        assert!(threads.insert(worker.thread));
        assert!(worker.finished_blocks > 0);
        assert_eq!(worker.finished_tracks, worker.finished_blocks);
    }
}

#[test]
fn reusable_lanes_follow_the_actual_graph_across_edits_and_unwind() {
    let mut workers = ndms_engine::RenderWorkers::new(2).unwrap();
    for project in [routed_project(), reference(), routed_project()] {
        let mut serial = Renderer::prepare(&project, RATE).unwrap();
        let mut pooled = Renderer::prepare(&project, RATE).unwrap();
        for len in [1, 512, 127, 256, 64] {
            let mut expected = vec![[0.0; 2]; len];
            let mut expected_cue = expected.clone();
            let mut actual = expected.clone();
            let mut cue = actual.clone();
            serial
                .process_offline_observed(
                    &mut expected,
                    Some(&mut expected_cue),
                    |_, _, _| {},
                    |_| {},
                )
                .unwrap();
            workers
                .process_offline_observed(
                    &mut pooled,
                    &mut actual,
                    Some(&mut cue),
                    |_, _, _| {},
                    |_| {},
                )
                .unwrap();
            assert_eq!(expected, actual);
            assert_eq!(expected_cue, cue);
        }
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            workers
                .process_offline_observed(
                    &mut pooled,
                    &mut [[0.0; 2]; 64],
                    None,
                    |_, _, _| panic!("meter observer"),
                    |_| {},
                )
                .unwrap()
        }));
        assert!(stopped.is_err());
        serial.seek(0);
        pooled.seek(0);
        assert_eq!(
            serial.render(500, 128).unwrap().frames,
            pooled.render(500, 128).unwrap().frames
        );
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(workers.cpu_seconds().all(|v| v.is_finite() && v > 0.0));
}

#[test]
fn explicit_stop_and_cancellation_do_not_fall_back_to_serial() {
    let doc = routed_project();
    let mut renderer = ParallelOfflineRenderer::prepare(&doc, RATE, 16).unwrap();
    assert_eq!(renderer.worker_stats().len(), 4);
    renderer.process(&mut [[0.0; 2]; 128]).unwrap();
    let cancellation = renderer.cancellation();
    thread::spawn(move || cancellation.cancel()).join().unwrap();
    let before = renderer.position();
    let mut pcm = [[0.5; 2]; 128];
    assert!(matches!(
        renderer.process(&mut pcm),
        Err(RenderError::Parallel(ParallelRenderError::Cancelled))
    ));
    assert_eq!(renderer.position(), before);
    assert_eq!(pcm, [[0.0; 2]; 128]);
    assert!(
        renderer
            .worker_stats()
            .all(|worker| worker.finished_blocks == 1)
    );
    renderer.stop().unwrap();
    renderer.stop().unwrap();
    assert!(matches!(
        renderer.render(10, 64),
        Err(RenderError::Parallel(ParallelRenderError::Cancelled))
    ));
}

#[test]
fn no_worker_path_is_reported_for_single_track_or_invalid_request() {
    assert!(matches!(
        ParallelOfflineRenderer::prepare(&reference(), RATE, 2),
        Err(RenderError::Parallel(
            ParallelRenderError::InsufficientTracks
        ))
    ));
    assert!(matches!(
        ParallelOfflineRenderer::prepare(&reference(), RATE, 1),
        Err(RenderError::Parallel(
            ParallelRenderError::InvalidWorkerCount
        ))
    ));
    let doc = routed_project();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["loopOn"] = json!(true);
    manifest["transport"]["loopStart"] = json!(0.0);
    manifest["transport"]["loopEnd"] = json!(0.5);
    assert!(matches!(
        ParallelOfflineRenderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE, 2),
        Err(RenderError::Parallel(
            ParallelRenderError::UnsupportedArrangement
        ))
    ));
}

#[test]
fn workers_keep_gain_ramps_as_long_as_the_serial_callback() {
    let doc = routed_project();
    let mut manifest = doc.manifest().clone();
    for track in &mut manifest["tracks"].as_array_mut().unwrap()[..2] {
        track["devices"] = json!([{"builtinKind":6}]);
        track["automation"] = json!([{"target":2, "deviceIndex":0, "paramIndex":6, "points":[
            {"beat":0,"value":2}, {"beat":743.0/24_000.0,"value":2}, {"beat":743.0/24_000.0,"value":8}
        ]}]);
    }
    let doc = doc.with_manifest(manifest).unwrap();
    let render = |block| {
        let mut serial = Renderer::prepare(&doc, RATE).unwrap();
        let mut parallel = ParallelOfflineRenderer::prepare(&doc, RATE, 2).unwrap();
        let expected = serial.render(FRAMES, block).unwrap().frames;
        assert_eq!(parallel.render(FRAMES, block).unwrap().frames, expected);
        expected
    };
    let short = render(256);
    let long = render(FRAMES);
    let first = long.iter().zip(&short).position(|(a, b)| a != b);
    assert_eq!(first, Some(743));
}

#[test]
fn serial_audio_callback_is_still_nonallocating_with_an_idle_offline_graph() {
    let doc = routed_project();
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let parallel = ParallelOfflineRenderer::prepare(&doc, RATE, 2).unwrap();
    let mut pcm = [[0.0; 2]; 640];

    ALLOCS.set(Some((0, 0)));
    serial.process(&mut pcm);
    let observed = ALLOCS.replace(None);
    assert_eq!(observed, Some((0, 0)));
    assert!(
        parallel
            .worker_stats()
            .all(|worker| worker.finished_blocks == 0)
    );
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.05));
}

#[test]
fn unwind_reclaims_waiting_workers_and_allows_a_fresh_render() {
    let doc = routed_project();
    let result = std::panic::catch_unwind(|| {
        let mut renderer = ParallelOfflineRenderer::prepare(&doc, RATE, 2).unwrap();
        renderer.process(&mut [[0.0; 2]; 513]).unwrap();
        panic!("offline caller unwound");
    });
    assert!(result.is_err());
    let mut fresh = ParallelOfflineRenderer::prepare(&doc, RATE, 2).unwrap();
    let mut pcm = [[0.0; 2]; 640];
    fresh.process(&mut pcm).unwrap();
    assert!(pcm.as_flattened().iter().any(|sample| sample.abs() > 0.05));
}

#[test]
fn parallel_dry_sources_still_follow_pre_insert_sidechain_dependencies() {
    use ndms_media::Audio;
    use std::fs;

    let root = tempfile::tempdir().unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.05; 2]; 4096],
    }
    .write_wav(&root.path().join("program.wav"))
    .unwrap();
    let mut key = vec![[0.0; 2]; 4096];
    key[777..2800].fill([0.8; 2]);
    Audio {
        sample_rate: RATE,
        frames: key,
    }
    .write_wav(&root.path().join("key.wav"))
    .unwrap();
    let manifest = json!({
        "formatVersion":39,
        "tracks":[
            {
                "audioClips":[{"sample":"program.wav","startBeat":0}],
                "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1],
                    "sidechainSource":1,"sidechainTapPre":true,"sidechainGain":-3}]
            },
            {
                "mainOutput":-1,
                "audioClips":[{"sample":"key.wav","startBeat":0}],
                "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]
            }
        ]
    });
    fs::write(root.path().join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(root.path()).unwrap();
    let mut parallel = ParallelOfflineRenderer::prepare(&doc, RATE, 2).unwrap();
    let actual = parallel.render(4200, 493).unwrap();
    let serial = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(4200, 127)
        .unwrap();
    assert_eq!(actual.frames, serial.frames);
    assert!(
        parallel
            .worker_stats()
            .all(|worker| worker.finished_tracks > 0)
    );

    let mut unkeyed = manifest;
    unkeyed["tracks"][0]["devices"][0]["sidechainTapPre"] = json!(false);
    let unkeyed_doc = doc.with_manifest(unkeyed).unwrap();
    let unkeyed = ParallelOfflineRenderer::prepare(&unkeyed_doc, RATE, 2)
        .unwrap()
        .render(4200, 512)
        .unwrap();
    assert_eq!(
        actual
            .frames
            .iter()
            .zip(&unkeyed.frames)
            .position(|(a, b)| a != b),
        Some(777)
    );
    assert!(actual.frames[1024][0] < unkeyed.frames[1024][0] / 10.0);
}

#[test]
#[ignore = "run in release mode to measure source-heavy serial and parallel rendering"]
fn source_render_timing_with_identical_pcm() {
    use std::{
        hint::black_box,
        time::{Duration, Instant},
    };

    let original = reference();
    let mut manifest = original.manifest().clone();
    let mut row = manifest["tracks"][0].clone();
    let clip = row["audioClips"][0].clone();
    row["audioClips"] = json!(
        (0..64)
            .map(|slot| {
                let mut clip = clip.clone();
                clip["startBeat"] = json!(slot as f64 / 96_000.0);
                clip["pitchSemitones"] = json!(slot as f64 / 21.0);
                clip["gain"] = json!(0.013);
                clip
            })
            .collect::<Vec<_>>()
    );
    manifest["tracks"] = json!(vec![row; 8]);
    let doc = original.with_manifest(manifest).unwrap();
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let mut parallel = ParallelOfflineRenderer::prepare(&doc, RATE, 4).unwrap();
    let mut serial_pcm = vec![[0.0; 2]; FRAMES];
    let mut parallel_pcm = serial_pcm.clone();

    let mut serial_times = [Duration::ZERO; 9];
    let mut parallel_times = [Duration::ZERO; 9];
    for (seq, concurrent) in serial_times.iter_mut().zip(&mut parallel_times) {
        serial.seek(0);
        let started = Instant::now();
        serial.process(black_box(&mut serial_pcm));
        *seq = started.elapsed();
        parallel.seek(0);
        let started = Instant::now();
        parallel.process(black_box(&mut parallel_pcm)).unwrap();
        *concurrent = started.elapsed();
        assert_eq!(serial_pcm, parallel_pcm);
    }
    serial_times.sort_unstable();
    parallel_times.sort_unstable();
    println!(
        "8 tracks × 64 overlapping clips, 8192 output frames, median serial {:?}, parallel {:?}",
        serial_times[4], parallel_times[4]
    );
    assert!(
        parallel
            .worker_stats()
            .all(|worker| worker.finished_blocks > 0)
    );
}

#[test]
fn anticipative_workers_prime_exact_pcm_then_follow_ready_playback_and_seek() {
    use ndms_engine::{AnticipativeMissPolicy, AnticipativeRenderStatus, AnticipativeRenderer};
    use std::time::Duration;

    let doc = routed_project();
    let mut serial = Renderer::prepare(&doc, RATE).unwrap();
    let (mut playback, mut control) =
        AnticipativeRenderer::prepare(&doc, RATE, 2, AnticipativeMissPolicy::Silence).unwrap();
    let startup = control.stats();
    assert_eq!(startup.active_workers, 2);
    assert!(startup.worker_pages >= 64);
    assert_eq!(playback.sample_rate(), RATE);

    let mut expected = [[0.0; 2]; FRAMES];
    let mut expected_cue = expected;
    for (main, cue) in expected.chunks_mut(173).zip(expected_cue.chunks_mut(173)) {
        serial.process_with_cue(main, cue).unwrap();
    }
    let mut actual = [[0.0; 2]; FRAMES];
    let mut actual_cue = actual;
    let mut cursor = 0;
    for requested in [64, 128, 512, 251].into_iter().cycle() {
        let frames = (FRAMES - cursor).min(requested);
        if frames == 0 {
            break;
        }
        if cursor + frames > 4096 {
            control
                .wait_until_ready(cursor as u64, frames, Duration::from_secs(2))
                .unwrap();
        }
        ALLOCS.set(Some((0, 0)));
        let status = playback.process_with_cue(
            &mut actual[cursor..][..frames],
            &mut actual_cue[cursor..][..frames],
        );
        let operations = ALLOCS.replace(None);
        assert_eq!(operations, Some((0, 0)));
        assert_eq!(status, AnticipativeRenderStatus::Ready);
        cursor += frames;
    }
    assert_eq!(actual, expected);
    assert_eq!(actual_cue, expected_cue);
    assert_eq!(playback.position(), FRAMES as u64);
    assert_eq!(playback.stats().track_underruns, 0);
    assert_eq!(playback.stats().synchronous_pages, 0);
    assert!(playback.stats().worker_pages > startup.worker_pages);

    let seek = 513;
    ALLOCS.set(Some((0, 0)));
    playback.seek(seek);
    assert_eq!(ALLOCS.replace(None), Some((0, 0)));
    serial.seek(seek);
    control
        .wait_until_ready(seek, 512, Duration::from_secs(2))
        .unwrap();
    let mut sought = [[0.0; 2]; 512];
    assert_eq!(
        playback.process(&mut sought),
        AnticipativeRenderStatus::Ready
    );
    assert_eq!(sought, serial.render(512, 143).unwrap().frames.as_slice());

    let last = playback.position();
    let mut oversized = [[1.0; 2]; 4097];
    assert_eq!(
        playback.process(&mut oversized),
        AnticipativeRenderStatus::Oversized
    );
    assert_eq!(oversized, [[0.0; 2]; 4097]);
    assert_eq!(playback.position(), last);
    control.stop();
    assert_eq!(playback.stats().active_workers, 0);
    assert_eq!(
        playback.process(&mut sought),
        AnticipativeRenderStatus::Stopped
    );
    assert_eq!(sought, [[0.0; 2]; 512]);
    assert_eq!(playback.position(), last);
}

#[test]
fn synchronous_pool_preserves_instrument_events_and_source_order_across_edits() {
    let mut workers = ndms_engine::RenderWorkers::new(4).unwrap();
    for count in [6, 1, 3] {
        let tracks = (0..count)
            .map(|index| {
                json!({
                    "type":1, "volume":0.15, "pan": -0.4 + 0.1 * index as f64,
                    "instrument":{"kind":0},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[
                        {"pitch":48+index,"start":0,"length":0.012, "velocity":0.8},
                        {"pitch":60+index,"start":0.003,"length":0.03,"velocity":0.4}
                    ]}]
                })
            })
            .collect::<Vec<_>>();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},"tracks":tracks
            }))
            .unwrap();
        let mut serial = Renderer::prepare(&doc, RATE).unwrap();
        let mut pooled = Renderer::prepare(&doc, RATE).unwrap();
        let mut peak = 0.0_f32;
        for len in [128, 53, 501, 65, 63, 1024, 1, 256] {
            let mut expected = vec![[0.0; 2]; len];
            let mut actual = expected.clone();
            let mut serial_meters = Vec::new();
            let mut parallel_meters = Vec::new();
            serial
                .process_offline_observed(
                    &mut expected,
                    None,
                    |node, start, pcm| serial_meters.push((node, start, pcm.to_vec())),
                    |_| {},
                )
                .unwrap();
            workers
                .process_offline_observed(
                    &mut pooled,
                    &mut actual,
                    None,
                    |node, start, pcm| parallel_meters.push((node, start, pcm.to_vec())),
                    |_| {},
                )
                .unwrap();
            assert_eq!(actual, expected);
            assert_eq!(serial_meters, parallel_meters);
            assert_eq!(serial.position(), pooled.position());
            peak = actual.iter().flatten().fold(peak, |p, s| p.max(s.abs()));
        }
        assert!(peak > 0.001);
    }
    assert_eq!(workers.thread_count(), 4);
    assert_eq!(
        ndms_engine::RenderWorkers::new(0)
            .unwrap()
            .cpu_seconds()
            .len(),
        0
    );
}
