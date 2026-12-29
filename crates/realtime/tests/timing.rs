// SPDX-License-Identifier: AGPL-3.0-only

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use ndms_engine::{GraphMap, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, connect};
use serde_json::json;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const RUNS: usize = 5;
const WARMUP: usize = 1_000;
const SAMPLES: usize = 10_000;
const ACQUISITION_LIMIT: Duration = Duration::from_micros(100);
const CALLBACK_LIMIT: Duration = Duration::from_micros(2_130);

#[test]
#[ignore = "software benchmark, run with --release --test timing -- --ignored --nocapture"]
fn software_callback_at_48_khz() {
    if cfg!(debug_assertions) {
        panic!("run the software benchmark in release mode");
    }
    let minimum_phase = std::env::var("NDMS_REALTIME_BENCH_SECONDS_PER_PHASE")
        .ok()
        .map(|value| {
            let seconds = value.parse().expect("positive benchmark seconds per phase");
            assert!(seconds > 0, "benchmark seconds per phase must be positive");
            Duration::from_secs(seconds)
        });
    let doc = ProjectDocument::open(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota"),
    )
    .unwrap();

    for run in 1..=RUNS {
        // A zero-frame callback includes acquisition, transport, and snapshot publication.
        let acquisition = measure(&doc, 0, minimum_phase, ACQUISITION_LIMIT);
        let callback = measure(&doc, BLOCK, minimum_phase, CALLBACK_LIMIT);
        println!(
            "run={run} rate={RATE} frames={BLOCK} swaps={} acquire_p99={:?} acquire_max={:?} \
             callbacks={} callback_p99={:?} callback_max={:?} deadline_overruns={}",
            acquisition.samples,
            acquisition.p99,
            acquisition.max,
            callback.samples,
            callback.p99,
            callback.max,
            callback.overruns,
        );
        assert!(acquisition.p99 <= ACQUISITION_LIMIT);
        assert!(callback.p99 <= CALLBACK_LIMIT);
        assert_eq!(callback.overruns, 0);
    }
}

struct Timing {
    samples: usize,
    p99: Duration,
    max: Duration,
    overruns: usize,
}

fn measure(
    doc: &ProjectDocument,
    frames: usize,
    minimum_phase: Option<Duration>,
    limit: Duration,
) -> Timing {
    let initial = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(Renderer::prepare(doc, RATE).unwrap(), initial);
    let mut output = [[0.0; 2]; BLOCK];
    let mut durations = Vec::with_capacity(SAMPLES);
    let mut deadline = None;
    control.play();

    for iteration in 0.. {
        if iteration == WARMUP {
            deadline = minimum_phase.map(|duration| {
                Instant::now()
                    .checked_add(duration)
                    .expect("benchmark duration fits the monotonic clock")
            });
        }
        let stamp = GraphStamp {
            revision: (iteration + 1) as u64,
            ..initial
        };
        control
            .publish(stamp, Renderer::prepare(doc, RATE).unwrap())
            .unwrap();
        control.seek(200);
        let output = black_box(&mut output[..frames]);
        let start = Instant::now();
        audio.process(output);
        let elapsed = start.elapsed();

        let snapshot = control.snapshot();
        assert_eq!(snapshot.stamp, stamp);
        assert_eq!(snapshot.position, 200 + frames as u64);
        assert_eq!(snapshot.rejected, 0);
        if frames != 0 {
            assert!(output[57][0] > 0.17);
        }
        assert_eq!(control.reclaim(), 1);
        if iteration >= WARMUP {
            durations.push(elapsed);
            if durations.len() >= SAMPLES && deadline.is_none_or(|end| Instant::now() >= end) {
                break;
            }
        }
    }

    durations.sort_unstable();
    Timing {
        samples: durations.len(),
        p99: durations[(durations.len() * 99).div_ceil(100) - 1],
        max: *durations.last().unwrap(),
        overruns: durations.iter().filter(|elapsed| **elapsed > limit).count(),
    }
}

/// The callback that installs the graph of an edited song, next to the callbacks around it.
#[test]
#[ignore = "software benchmark, run with --release --test timing -- --ignored --nocapture"]
fn an_edit_of_a_64_track_song_at_48_khz() {
    if cfg!(debug_assertions) {
        panic!("run the software benchmark in release mode");
    }
    const TRACKS: usize = 64;
    const EDITS: usize = 300;
    let song = |volume: f64| {
        let tracks: Vec<_> = (0..TRACKS)
            .map(|track| {
                let notes: Vec<_> = (0..3)
                    .map(|note| json!({"pitch":48 + track % 24 + note * 4,"length":4000.0}))
                    .collect();
                json!({"type":1,"volume":if track == 0 { volume } else { 0.01 },
                    "instrument":{"kind":0},"midiEffects":[{"kind":4}],
                    "devices":[{"builtinKind":2},{"builtinKind":3},{"builtinKind":1}],
                    "midiClips":[{"startBeat":0.0,"lengthBeats":4000.0,"notes":notes}]})
            })
            .collect();
        let manifest = json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks,
            "master":{"devices":[{"builtinKind":2}]}});
        ProjectDocument::new().with_manifest(manifest).unwrap()
    };
    let songs = [song(0.01), song(0.02)];
    let (mut plain, mut replaced, mut continued) = (vec![], vec![], vec![]);
    let (mut mapping, mut preparing) = (vec![], vec![]);
    for hand_over in [false, true] {
        let stamp = |revision| GraphStamp {
            generation: 1,
            revision,
        };
        let renderer = Renderer::prepare(&songs[0], RATE).unwrap();
        let (mut control, mut audio) = connect(renderer, stamp(0));
        let mut output = [[0.0; 2]; BLOCK];
        control.play();
        for _ in 0..200 {
            audio.process(&mut output);
        }
        for revision in 1..=EDITS {
            let (old, next) = (&songs[(revision - 1) % 2], &songs[revision % 2]);
            let start = Instant::now();
            let renderer = Renderer::prepare(next, RATE).unwrap();
            preparing.push(start.elapsed());
            let start = Instant::now();
            let map = GraphMap::in_place(old, next);
            mapping.push(start.elapsed());
            let stamp = stamp(revision as u64);
            if hand_over {
                control.publish_edit(stamp, renderer, map).unwrap();
            } else {
                control.publish(stamp, renderer).unwrap();
            }
            for block in 0..5 {
                let start = Instant::now();
                audio.process(black_box(&mut output));
                let elapsed = start.elapsed();
                match (block, hand_over) {
                    (0, true) => continued.push(elapsed),
                    (0, false) => replaced.push(elapsed),
                    _ => plain.push(elapsed),
                }
            }
            assert_eq!(control.snapshot().stamp, stamp);
            assert_eq!(control.reclaim(), 1);
        }
    }
    for (name, times) in [
        ("block without an edit", &mut plain),
        ("block that replaces the graph", &mut replaced),
        ("block that hands it over", &mut continued),
        ("GraphMap on the control thread", &mut mapping),
        ("Renderer::prepare on the control thread", &mut preparing),
    ] {
        times.sort_unstable();
        let at = |percent: usize| times[(times.len() * percent).div_ceil(100) - 1];
        println!(
            "{name}: p10={:?} p50={:?} p99={:?} max={:?}",
            at(10),
            at(50),
            at(99),
            at(100)
        );
    }
}
