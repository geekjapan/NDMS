// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::Cell,
    f64::consts::TAU,
    time::{Duration, Instant},
};

use ndms_analysis::{
    AnalysisError, Cancellation, Input, Job, Model, Progress, Stage, Tensor, TensorRunner,
    separate, transcribe,
};
use ndms_media::Audio;

const BOUNDARY: &str = "preprocessing probe reached final input";
const SEGMENT: usize = 343_980;
const SPECTRUM_FRAMES: usize = 336;
const BINS: usize = 2048;

fn calibration() -> Audio {
    // Keep the samples aligned with tools/reference/analysis/run.py's PCM16 fixture.
    let sample_rate = 48_000;
    let frames = (0..10 * sample_rate)
        .map(|frame| {
            let seconds = f64::from(frame) / f64::from(sample_rate);
            let envelope = ((seconds - 0.25) / 0.01)
                .min((1.65 - seconds) / 0.05)
                .clamp(0.0, 1.0);
            let phase = TAU * 440.0 * seconds;
            let tone =
                (14_500.0 * envelope * (phase.sin() + 0.1 * (2.0 * phase).sin())).round_ties_even();
            let impulse = if frame == 336_000 { 18_000.0 } else { 0.0 };
            [((tone + impulse) / 32768.0) as f32; 2]
        })
        .collect();
    Audio {
        sample_rate,
        frames,
    }
}

struct InputProbe<'a> {
    model: Model,
    started: &'a Cell<Option<Instant>>,
    intervals: Vec<Duration>,
    first_stem_output: Option<[Tensor; 2]>,
}

impl TensorRunner for InputProbe<'_> {
    fn first_input_name(&self) -> Option<&str> {
        Some("audio")
    }

    fn run(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
        _: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError> {
        let started = self.started.take().expect("preprocessing interval start");
        self.intervals.push(started.elapsed());

        match self.model {
            Model::BasicPitch => {
                let [audio] = inputs else {
                    panic!("expected one audio tensor")
                };
                assert_eq!(audio.name, "audio");
                assert_eq!(audio.shape, [7, 43_844, 1]);
                assert_eq!(audio.data.len(), 7 * 43_844);
                assert_eq!(
                    outputs,
                    ["StatefulPartitionedCall:1", "StatefulPartitionedCall:2"]
                );
                assert!(audio.data[..3840].iter().all(|&value| value == 0.0));
                assert!(audio.data[14_878] > 0.4, "missing 440 Hz calibration tone");
                assert!(
                    audio.data[4 * 43_844 + 13_534] > 0.2,
                    "missing seven-second impulse"
                );
            }
            Model::HtDemucs => {
                let [mix, mag] = inputs else {
                    panic!("expected waveform and spectrum tensors")
                };
                assert_eq!((mix.name, mag.name), ("mix", "mag"));
                assert_eq!(mix.shape, [1, 2, SEGMENT]);
                assert_eq!(mag.shape, [1, 4, BINS, SPECTRUM_FRAMES]);
                assert_eq!(outputs, ["spec", "wave"]);
                assert_eq!(mix.data.len(), 2 * SEGMENT);
                let plane = BINS * SPECTRUM_FRAMES;
                assert_eq!(mag.data.len(), 4 * plane);

                let first = self.intervals.len() == 1;
                let impulse = if first { 308_700 } else { 131_197 };
                let (left, right) = mix.data.split_at(SEGMENT);
                assert!(
                    left == right,
                    "the PCM16 fixture duplicates mono into stereo"
                );
                assert!(
                    left[impulse] > 1.0,
                    "missing normalized seven-second impulse"
                );
                let (left, right) = mag.data.split_at(2 * plane);
                assert!(left == right, "spectra differ for identical PCM channels");
                if first {
                    let bin = 41 * SPECTRUM_FRAMES + 32;
                    assert!(
                        left[bin].hypot(left[plane + bin]) > 1.0,
                        "missing 440 Hz spectral peak"
                    );
                    return Ok(self.first_stem_output.take().unwrap().into());
                }
                let bin = 100 * SPECTRUM_FRAMES + 128;
                assert!(
                    left[bin].hypot(left[plane + bin]) > 0.01,
                    "missing impulse spectrum"
                );
            }
        }
        Err(AnalysisError::Backend(BOUNDARY))
    }
}

fn measure(model: Model) {
    let audio = calibration();
    let cancel = Cancellation::default();
    let mut samples = Vec::new();
    for _ in 0..20 {
        let started = Cell::new(None);
        let mut progress = |status: Progress| {
            // Separation reports this after reconstruction, before preparing the next segment.
            if model == Model::HtDemucs && status.stage == Stage::Inference && status.completed == 1
            {
                started.set(Some(Instant::now()));
            }
        };
        let mut job = Job {
            cancellation: &cancel,
            progress: &mut progress,
        };
        let mut probe = InputProbe {
            model,
            started: &started,
            intervals: Vec::with_capacity(2),
            first_stem_output: (model == Model::HtDemucs).then(|| {
                [
                    Tensor {
                        shape: vec![1, 4, 4, BINS, SPECTRUM_FRAMES],
                        data: vec![0.0; 16 * BINS * SPECTRUM_FRAMES],
                    },
                    Tensor {
                        shape: vec![1, 4, 2, SEGMENT],
                        data: vec![0.0; 8 * SEGMENT],
                    },
                ]
            }),
        };
        started.set(Some(Instant::now()));
        let result = match model {
            Model::BasicPitch => transcribe(&audio, &mut probe, &mut job).map(|_| ()),
            Model::HtDemucs => separate(&audio, &mut probe, &mut job).map(|_| ()),
        };
        assert!(
            matches!(result, Err(AnalysisError::Backend(BOUNDARY))),
            "{result:?}"
        );
        assert_eq!(
            probe.intervals.len(),
            if model == Model::HtDemucs { 2 } else { 1 }
        );
        samples.push(probe.intervals.into_iter().sum::<Duration>());
    }

    let first = samples[0];
    samples.sort_unstable();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    println!(
        "{model:?} 10 s preprocessing, {} trials: first={first:?}, p50={:?}, p95={p95:?}, range={:?}..={:?}",
        samples.len(),
        samples[(samples.len() - 1) / 2],
        samples[0],
        samples.last().unwrap(),
    );
    assert!(
        p95 <= Duration::from_secs(2),
        "{model:?} preprocessing p95 {p95:?}"
    );
}

#[test]
#[ignore = "run explicitly in release mode to measure the P27 preprocessing budget"]
fn pitch_preprocessing_p95() {
    measure(Model::BasicPitch);
}

#[test]
#[ignore = "run explicitly in release mode to measure the P27 preprocessing budget"]
fn stems_preprocessing_p95() {
    measure(Model::HtDemucs);
}
