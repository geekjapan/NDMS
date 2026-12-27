// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(not(debug_assertions))]

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, EmbeddedSample, Payload, RackKind, RackState, read_state};
use serde_json::json;

#[test]
#[ignore = "run explicitly in release mode to measure P19 rack restoration"]
fn p19_saved_instrument_rack_restores_sixteen_drum_pads() {
    const PADS: usize = 16;
    const RUNS: usize = 30;
    const RATE: u32 = 48_000;
    const FRAMES_PER_BEAT: f64 = RATE as f64 / 2.0;
    const SAMPLE_FRAMES: usize = 4_800;
    const BLOCK: usize = 128;
    const PAD_SPACING: usize = 6_144;
    const FIRST_IMPULSE: usize = 257;
    const SECOND_IMPULSE: usize = 513;
    const FIRST_OUTPUT_END: usize = (FIRST_IMPULSE / BLOCK + 1) * BLOCK;
    const RESTORE_LIMIT: Duration = Duration::from_millis(500);
    const OUTPUT_LIMIT: Duration = Duration::from_secs(1);
    const STATE_PATH: &str = "plugin-states/rack.bin";

    let media = Audio::read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/impulse.wav"),
    )
    .unwrap();
    assert_eq!(media.sample_rate, RATE);
    assert_eq!(media.frames.len(), SAMPLE_FRAMES);
    let samples: Vec<_> = media.frames.into_iter().flatten().collect();

    let mut expected = vec![[0.0; 2]; PADS * PAD_SPACING];
    let mut drum = RackState::empty(RackKind::Drum);
    let mut notes = Vec::new();
    for pad in 0..PADS {
        let pitch = (36 + pad) as i32;
        let start = pad * PAD_SPACING;
        let gain = (pad + 1) as f32 / PADS as f32;
        let invert_left = pad % 2 == 1;
        let pan = if invert_left { 0.25 } else { -0.25 };
        drum.chains.push(Chain {
            name: format!("Pad {pitch}"),
            trigger: pitch,
            gain,
            pan,
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(EmbeddedSample {
                root: pitch,
                loop_enabled: false,
                channels: 2,
                frames: SAMPLE_FRAMES as i64,
                sample_rate: f64::from(RATE),
                samples: samples.clone(),
            }),
            effects: vec![Child {
                kind: 4,
                params: vec![
                    0.0,
                    0.0,
                    100.0,
                    0.0,
                    120.0,
                    0.0,
                    0.0,
                    f32::from(u8::from(invert_left)),
                ],
                ..Child::default()
            }],
            ..Chain::default()
        });
        notes.push(json!({
            "pitch":pitch,
            "velocity":1.0,
            "start":start as f64 / FRAMES_PER_BEAT,
            "length":SAMPLE_FRAMES as f64 / FRAMES_PER_BEAT,
        }));

        // The WAV impulses arrive after the Sampler attack. Center pan in the
        // Sampler and mixer scales each side by sqrt(1/2) twice.
        let levels = if invert_left {
            [-0.75, 1.0]
        } else {
            [1.0, 0.75]
        };
        expected[start + FIRST_IMPULSE][0] = 0.5 * levels[0] * gain / 2.0;
        expected[start + SECOND_IMPULSE][1] = -0.25 * levels[1] * gain / 2.0;
    }
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });

    let bundle = tempfile::tempdir().unwrap();
    fs::create_dir(bundle.path().join("plugin-states")).unwrap();
    let stored_state = rack.encode().unwrap();
    fs::write(bundle.path().join(STATE_PATH), &stored_state).unwrap();
    fs::write(
        bundle.path().join("project.json"),
        json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{
                "type":1,
                "instrument":{"kind":3,"state":STATE_PATH},
                "midiClips":[{"startBeat":0,"lengthBeats":5,"notes":notes}]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let mut restored = [Duration::ZERO; RUNS];
    let mut first_output = [Duration::ZERO; RUNS];
    let mut output = vec![[0.0; 2]; expected.len()];
    let mut peak_pcm_error = 0.0_f32;
    for run in 0..RUNS {
        output.fill([f32::NAN; 2]);
        let start = Instant::now();
        let doc = ProjectDocument::open(bundle.path()).unwrap();
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        restored[run] = start.elapsed();
        let (through_first_output, rest) = output.split_at_mut(FIRST_OUTPUT_END);
        for block in through_first_output.chunks_exact_mut(BLOCK) {
            renderer.process_offline(block).unwrap();
        }
        first_output[run] = start.elapsed();

        for block in rest.chunks_exact_mut(BLOCK) {
            renderer.process_offline(block).unwrap();
        }
        assert_eq!(renderer.position(), output.len() as u64);
        for (frame, (actual, expected)) in output.iter().zip(&expected).enumerate() {
            for (channel, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
                let error = (actual - expected).abs();
                assert!(
                    error <= 2e-6,
                    "draw {run}, pad {}, frame {frame}, channel {channel}: expected {expected}, got {actual}",
                    frame / PAD_SPACING,
                );
                peak_pcm_error = peak_pcm_error.max(error);
            }
        }
    }
    let doc = ProjectDocument::open(bundle.path()).unwrap();
    assert_eq!(
        read_state(&doc, RackKind::Instrument, Some(STATE_PATH)).unwrap(),
        rack
    );

    eprintln!(
        "P19 Rust-only headless, {RUNS} fresh opens of a {}-byte rack, {PADS} pads verified per draw, \
         {RATE} Hz/{BLOCK} frames, same recently written bundle (OS cache uncontrolled), \
         zero failures, peak PCM error {peak_pcm_error:e}",
        stored_state.len(),
    );
    let restore_max = report("open and prepare", &mut restored, RESTORE_LIMIT);
    let output_max = report(
        "open through first valid output block",
        &mut first_output,
        OUTPUT_LIMIT,
    );
    assert!(restore_max <= RESTORE_LIMIT);
    assert!(output_max <= OUTPUT_LIMIT);
}

fn report(label: &str, times: &mut [Duration], limit: Duration) -> Duration {
    times.sort_unstable();
    let p50 = times[times.len().div_ceil(2) - 1];
    let p95 = times[(times.len() * 95).div_ceil(100) - 1];
    let max = times[times.len() - 1];
    eprintln!(
        "{label}: min {:?}, p50 {p50:?}, p95 {p95:?}, max {max:?}, limit {limit:?}",
        times[0],
    );
    max
}
