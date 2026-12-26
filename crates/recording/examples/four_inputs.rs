// SPDX-License-Identifier: AGPL-3.0-only

//! Run with `cargo run --release -p ndms-recording --example four_inputs`.
//! Append `-- --paced` to dispatch in real time and check timing budgets.
//! On macOS `-- --paced-mach` uses the same guarded thread policy as rt-check.
//! All modes record and verify 600 seconds of synthetic PCM (about 922 MB on disk).

use std::fs::File;
use std::time::{Duration, Instant};

use ndms_media::WavReader;
use ndms_recording::{AudioRoute, CaptureStats, RecordingConfig, Source, Take, open};

#[path = "../tests/support/callback_allocator.rs"]
mod callback_allocator;

use callback_allocator::count_heap_operations;

#[cfg(target_os = "macos")]
#[path = "../../../tools/rt-check/policy.rs"]
mod policy;

const BLOCK: usize = 128;
const RATE: u32 = 48_000;
const SECONDS: u64 = 600;
const FRAMES: usize = RATE as usize * SECONDS as usize;
const INPUTS: usize = 4;
const START_FRAME: u64 = 2 * BLOCK as u64;
const PUSH_BUDGET: Duration = Duration::from_micros(2_130);
const TAKE_BUDGET: Duration = Duration::from_secs(1);

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    let paced = match (mode.as_deref(), args.next()) {
        (None, None) => false,
        (Some("--paced"), None) => true,
        #[cfg(target_os = "macos")]
        (Some("--paced-mach"), None) => true,
        _ => panic!("usage: four_inputs [--paced | --paced-mach (macOS)]"),
    };
    let root = tempfile::tempdir().expect("scratch recording directory");
    let latency = [24, 0, 36, 0];
    let plan = RecordingConfig {
        generation: 1,
        sample_rate: RATE,
        start_frame: START_FRAME,
        punch_in: None,
        punch_out: None,
        loop_frames: None,
        project_loop: None,
        audio: latency
            .iter()
            .enumerate()
            .map(|(track, &frames)| AudioRoute {
                track,
                channels: 2,
                source: if frames == 0 {
                    Source::Internal
                } else {
                    Source::Physical {
                        input_frames: frames - 8,
                        output_frames: 8,
                    }
                },
            })
            .collect(),
        midi: Vec::new(),
        session_slots: false,
        audio_queue_frames: 32_768,
        event_queue_capacity: 16,
    };
    let (mut streams, recorder) = open(root.path(), plan).expect("prepare four inputs");
    let mut block_times = Vec::with_capacity(FRAMES / BLOCK);
    let mut waits = 0;
    let mut short_callbacks = 0;
    let mut heap_operations = 0;
    let mut period_misses = 0;
    #[cfg(target_os = "macos")]
    let mach = (mode.as_deref() == Some("--paced-mach")).then(|| {
        let clock = policy::Clock::new();
        let guard = policy::Realtime::enter(&clock).expect("apply Mach policy");
        let anchor = clock.read();
        (clock, guard, anchor)
    });
    let start = Instant::now();
    let wait = |frame| {
        #[cfg(target_os = "macos")]
        if let Some((clock, _, anchor)) = &mach {
            let block = frame / BLOCK;
            // Do not replay a backlog at real-time priority.
            assert!(
                clock.read() < clock.deadline(*anchor, block + 1),
                "expired callback slot at frame {frame}"
            );
            assert_eq!(clock.wait(clock.deadline(*anchor, block)), 0);
            return;
        }
        wait_until(start + frame_time(frame));
    };
    for index in (0..FRAMES).step_by(BLOCK) {
        let blocks = std::array::from_fn::<_, INPUTS, _>(|route| {
            std::array::from_fn::<_, BLOCK, _>(|offset| sample(route, index + offset))
        });
        if paced {
            wait(index);
        } else {
            while streams
                .audio
                .iter()
                .any(|input| input.available_frames() < BLOCK)
            {
                assert!(!recorder.writer_failed(), "recording writer failed");
                assert!(
                    start.elapsed() < Duration::from_secs(SECONDS),
                    "accelerated capture failed to drain within its nominal duration"
                );
                std::thread::sleep(Duration::from_micros(100));
                waits += 1;
            }
        }
        let ((began, ended, accepted), operations) = count_heap_operations(|| {
            let began = Instant::now();
            let accepted = std::array::from_fn::<_, INPUTS, _>(|route| {
                let raw_frame = START_FRAME + index as u64 + u64::from(latency[route]);
                streams.audio[route].push(1, raw_frame, &blocks[route])
            });
            (began, Instant::now(), accepted)
        });
        block_times.push(ended - began);
        short_callbacks += usize::from(accepted.iter().any(|&frames| frames != BLOCK));
        heap_operations += operations;
        period_misses += usize::from(paced && ended > start + frame_time(index + BLOCK));
    }
    if paced {
        wait(FRAMES);
    }
    let stop = Instant::now();
    let capture_wall = stop - start;
    #[cfg(target_os = "macos")]
    if let Some((clock, guard, _)) = mach {
        let receipt = root.path().join("policy.json");
        let unchanged = guard.finish(&clock, &receipt).expect("restore timeshare");
        println!(
            "period_ns={} policy={}",
            clock.ns(clock.deadline(0, 1)),
            std::fs::read_to_string(receipt).unwrap().trim()
        );
        assert!(unchanged, "Mach scheduling changed during capture");
    }
    let stop_frame = START_FRAME + FRAMES as u64;
    assert!(recorder.audio_frames_ready(stop_frame));
    let recording = recorder.finish(stop_frame).expect("finalize");
    let selected = recording.selected_take().expect("finished take available");
    let take = &recording.takes()[selected];
    let finalize = stop.elapsed();

    let overs = block_times
        .iter()
        .filter(|&&time| time > PUSH_BUDGET)
        .count();
    block_times.sort_unstable();
    let p99 = block_times[(block_times.len() * 99).div_ceil(100) - 1];
    let stats = recording.stats();
    println!(
        "paced={paced} routes={INPUTS} frames_per_route={FRAMES} callback_count={} callback_frames={BLOCK} sample_rate={RATE}",
        block_times.len()
    );
    println!(
        "producer_p99_ns={} producer_max_ns={} producer_budget_ns={} producer_budget_overruns={overs} short_callbacks={short_callbacks} overrun_frames={} callback_heap_operations={heap_operations}",
        p99.as_nanos(),
        block_times.last().unwrap().as_nanos(),
        PUSH_BUDGET.as_nanos(),
        stats.dropped_audio_frames,
    );
    println!(
        "capture_wall_s={:.3} stop_to_selected_wav_take_ms={:.3} pre_callback_queue_waits={waits}",
        capture_wall.as_secs_f64(),
        finalize.as_secs_f64() * 1000.0
    );
    if paced {
        println!("synthetic_period_deadline_misses={period_misses}");
    }

    assert_eq!(block_times.len(), FRAMES / BLOCK);
    assert_eq!(stats, CaptureStats::default());
    assert_eq!(short_callbacks, 0);
    assert_eq!(heap_operations, 0);
    assert!(!recording.interrupted());
    assert_eq!(recording.takes().len(), 1);
    assert_eq!(selected, 0);
    verify_take(take);
    println!("verified_pcm_frames={} wav_files={INPUTS}", FRAMES * INPUTS);
    if paced {
        assert!(p99 <= PUSH_BUDGET, "capture producer p99 exceeded 2.13 ms");
        assert_eq!(overs, 0, "capture producer exceeded its processing budget");
        assert_eq!(period_misses, 0, "missed a synthetic callback period");
        assert!(finalize <= TAKE_BUDGET, "selected WAV take took over 1 s");
    }
}

fn frame_time(frame: usize) -> Duration {
    Duration::from_nanos(frame as u64 * 1_000_000_000 / u64::from(RATE))
}

fn wait_until(when: Instant) {
    if let Some(delay) = when.checked_duration_since(Instant::now()) {
        std::thread::sleep(delay);
    }
}

fn sample(route: usize, frame: usize) -> [f32; 2] {
    // Together the channels distinguish every (route, frame) pair in this probe.
    let low = (frame % 65_536) as f32 / 65_536.0;
    let high = (frame / 65_536 + route * 512 + 1) as f32 / 2048.0;
    [low, -high]
}

fn verify_take(take: &Take) {
    assert_eq!(take.start_frame, START_FRAME);
    assert_eq!(take.frame_count, FRAMES as u64);
    assert_eq!(take.audio.len(), INPUTS);
    let mut buffer = [[0.0; 2]; 4096];
    for (index, route) in take.audio.iter().enumerate() {
        assert_eq!(route.track, index);
        assert_eq!(route.missing_frames, 0);
        let mut wave = WavReader::open(File::open(&route.path).unwrap()).unwrap();
        assert_eq!((wave.sample_rate(), wave.channels()), (RATE, 2));
        assert_eq!(wave.len(), FRAMES);
        for start in (0..FRAMES).step_by(buffer.len()) {
            let count = (FRAMES - start).min(buffer.len());
            assert_eq!(
                wave.read_frames(start, &mut buffer[..count]).unwrap(),
                count
            );
            for (offset, &actual) in buffer[..count].iter().enumerate() {
                let frame = start + offset;
                assert_eq!(actual, sample(index, frame), "track {index} frame {frame}");
            }
        }
    }
}
