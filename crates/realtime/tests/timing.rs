// SPDX-License-Identifier: AGPL-3.0-only

use std::hint::black_box;
use std::path::Path;
use std::time::{Duration, Instant};

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, connect};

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
