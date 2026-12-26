// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

use ndms_recording::{AudioRoute, RecordingConfig, Source, open};

const BLOCK: usize = 128;
const RATE: u32 = 48_000;
const FRAMES: usize = RATE as usize * 600;
const INPUTS: usize = 4;

fn main() {
    let root = tempfile::tempdir().expect("scratch recording directory");
    let latency = [24, 0, 36, 0];
    let plan = RecordingConfig {
        generation: 1,
        sample_rate: RATE,
        start_frame: 0,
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
    let start = Instant::now();
    let mut waits = 0;
    let blocks = std::array::from_fn::<_, INPUTS, _>(|route| {
        let sample = (route + 1) as f32 * 0.125;
        [[sample, -sample]; BLOCK]
    });
    for index in (0..FRAMES).step_by(BLOCK) {
        while streams
            .audio
            .iter()
            .any(|input| input.available_frames() < BLOCK)
        {
            assert!(!recorder.writer_failed(), "recording writer failed");
            std::thread::sleep(Duration::from_micros(100));
            waits += 1;
        }
        let inner = Instant::now();
        for ((input, block), delay) in streams.audio.iter_mut().zip(&blocks).zip(latency) {
            assert_eq!(input.push(1, index as u64 + u64::from(delay), block), BLOCK);
        }
        block_times.push(inner.elapsed().as_nanos());
    }
    assert!(recorder.audio_frames_ready(FRAMES as u64));
    let capture_wall = start.elapsed();
    let stop = Instant::now();
    let recording = recorder.finish(FRAMES as u64).expect("finalize");
    let finalize = stop.elapsed();
    let stats = recording.stats();
    assert_eq!(stats.dropped_audio_frames, 0);
    assert_eq!(stats.invalid_callbacks, 0);
    assert_eq!(stats.stale_callbacks, 0);
    assert_eq!(recording.takes().len(), 1);
    let take = &recording.takes()[0];
    assert_eq!(take.frame_count, FRAMES as u64);
    assert_eq!(take.audio.len(), INPUTS);
    for (index, route) in take.audio.iter().enumerate() {
        assert_eq!(route.missing_frames, 0);
        let mut wave = File::open(&route.path).unwrap();
        let mut header = [0; 44];
        wave.read_exact(&mut header).unwrap();
        assert_eq!(&header[..4], b"RIFF");
        assert_eq!(&header[40..44], &((FRAMES * 8) as u32).to_le_bytes());
        assert_eq!(wave.metadata().unwrap().len(), 44 + FRAMES as u64 * 8);
        let expected = (index + 1) as f32 * 0.125;
        for frame in [0, FRAMES / 2, FRAMES - 1] {
            wave.seek(SeekFrom::Start(44 + frame as u64 * 8)).unwrap();
            let mut sample = [0; 8];
            wave.read_exact(&mut sample).unwrap();
            assert_eq!(&sample[..4], &expected.to_le_bytes());
            assert_eq!(&sample[4..], &(-expected).to_le_bytes());
        }
    }
    let deadline = 2_130_000;
    let misses = block_times.iter().filter(|&&ns| ns > deadline).count();
    block_times.sort_unstable();
    let p99 = block_times[block_times.len() * 99 / 100];
    println!(
        "routes={INPUTS} frames_per_route={FRAMES} callback_count={} callback_frames={BLOCK} sample_rate={RATE}",
        block_times.len()
    );
    println!(
        "producer_p99_ns={p99} producer_deadline_ns={deadline} deadline_misses={misses} overrun_frames={}",
        stats.dropped_audio_frames
    );
    println!(
        "capture_wall_s={:.3} finalize_wall_ms={:.3} pre_callback_queue_waits={waits}",
        capture_wall.as_secs_f64(),
        finalize.as_secs_f64() * 1000.0
    );
}
