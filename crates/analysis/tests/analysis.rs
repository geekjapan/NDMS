// SPDX-License-Identifier: AGPL-3.0-only

use ndms_analysis::{
    AnalysisError, AssetStatus, Cancellation, Candidate, Input, Job, Model, Pin, PitchControls,
    Progress, SampleKind, Stage, Stem, Tensor, TensorRunner, availability, rank_similar, separate,
    timbre, transcribe, transcribe_with,
};
use ndms_media::Audio;
use sha2::{Digest, Sha256};

struct BasicPitch {
    window: usize,
    broken: bool,
}

impl TensorRunner for BasicPitch {
    fn first_input_name(&self) -> Option<&str> {
        Some("audio")
    }

    fn run(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
        cancellation: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError> {
        cancellation.check()?;
        let [input] = inputs else {
            panic!("one model input")
        };
        let batch = input.shape[0];
        assert_eq!(input.name, "audio");
        assert_eq!(input.shape, [batch, 43_844, 1]);
        assert_eq!(input.data.len(), batch * 43_844);
        assert_eq!(
            outputs,
            ["StatefulPartitionedCall:1", "StatefulPartitionedCall:2"]
        );
        if self.window == 0 {
            assert!(input.data[..3840].iter().all(|&sample| sample == 0.0));
            assert!((input.data[3940] - 0.25).abs() < 0.0001);
        }
        let output_shape = vec![batch, 172, 88];
        let mut notes = vec![0.0; batch * 172 * 88];
        let mut onsets = notes.clone();
        for local in 0..batch {
            let key = match self.window {
                0 => Some((39, 22, 70)),
                1 => Some((43, 10, 35)),
                _ => None,
            };
            if let Some((key, start, end)) = key {
                let position = |frame| (local * 172 + 15 + frame) * 88 + key;
                // Left and right overlap margins are asserted through expected note time and count.
                for frame in start..end {
                    notes[position(frame)] = 0.85;
                }
                onsets[position(start)] = 0.95;
            }
            self.window += 1;
        }
        if self.broken {
            onsets[0] = f32::NAN;
        }
        Ok(vec![
            Tensor {
                shape: output_shape.clone(),
                data: notes,
            },
            Tensor {
                shape: output_shape,
                data: onsets,
            },
        ])
    }
}

fn pitch_input(rate: u32, seconds: u32) -> Audio {
    Audio {
        sample_rate: rate,
        frames: vec![[0.5, 0.0]; (seconds * rate) as usize],
    }
}

#[test]
fn pitch_windows_stitch_and_apply_controls() {
    let audio = pitch_input(44_100, 3);
    let cancellation = Cancellation::default();
    let mut stages = Vec::<Progress>::new();
    let mut record = |status| stages.push(status);
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut record,
    };
    let mut backend = BasicPitch {
        window: 0,
        broken: false,
    };
    let notes = transcribe(&audio, &mut backend, &mut job).unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(
        notes.iter().map(|note| note.midi).collect::<Vec<_>>(),
        [60, 64]
    );
    let scale = 256.0 / 22050.0;
    assert!((notes[0].start_seconds - 22.0 * scale).abs() < 1e-10);
    assert!((notes[0].end_seconds - 70.0 * scale).abs() < 1e-10);
    assert!((notes[1].start_seconds - 152.0 * scale).abs() < 1e-10);
    let correction = scale * (172.0 - 43844.0 / 256.0) + 0.0018;
    assert!((notes[1].end_seconds - (177.0 * scale - correction)).abs() < 1e-10);
    assert!((notes[0].amplitude - 0.85).abs() < 1e-6);
    assert!(
        stages
            .iter()
            .any(|progress| progress.stage == Stage::PrepareAudio && progress.completed > 0)
    );
    assert_eq!(stages.last().unwrap().stage, Stage::Decode);

    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let controls = PitchControls {
        low_midi: 61,
        ..PitchControls::default()
    };
    backend.window = 0;
    let notes = transcribe_with(&audio, &mut backend, controls, &mut job).unwrap();
    assert_eq!(notes.iter().map(|note| note.midi).collect::<Vec<_>>(), [64]);
}

#[test]
fn invalid_model_outputs_and_cancellation_are_errors() {
    let audio = pitch_input(22_050, 1);
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let mut backend = BasicPitch {
        window: 0,
        broken: true,
    };
    assert!(matches!(
        transcribe(&audio, &mut backend, &mut job),
        Err(AnalysisError::Tensor("non-finite output"))
    ));

    let mut cancel_prepare = |progress: Progress| {
        if progress.stage == Stage::PrepareAudio {
            cancellation.cancel();
        }
    };
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut cancel_prepare,
    };
    backend.window = 0;
    assert!(matches!(
        transcribe(&audio, &mut backend, &mut job),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(backend.window, 0);
    assert!(audio.frames.iter().all(|frame| *frame == [0.5, 0.0]));
}

struct Demucs {
    called: usize,
    cancel: bool,
}

impl TensorRunner for Demucs {
    fn first_input_name(&self) -> Option<&str> {
        Some("mix")
    }

    fn run(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
        cancellation: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError> {
        let [mix, mag] = inputs else {
            panic!("two model inputs")
        };
        self.called += 1;
        assert_eq!(mix.name, "mix");
        assert_eq!(mag.name, "mag");
        assert_eq!(mix.shape, [1, 2, 343_980]);
        assert_eq!(mag.shape, [1, 4, 2048, 336]);
        assert_eq!(outputs, ["spec", "wave"]);
        assert!(mag.data.iter().any(|value| value.abs() > 0.01));
        if self.cancel {
            cancellation.cancel();
            return Err(AnalysisError::Cancelled);
        }
        let mut spec = vec![0.0; mag.data.len() * 4];
        spec[..mag.data.len()].copy_from_slice(mag.data);
        let mut wave = vec![0.0; mix.data.len() * 4];
        for (output, input) in wave[mix.data.len()..].iter_mut().zip(mix.data) {
            *output = *input * 0.5;
        }
        Ok(vec![
            Tensor {
                shape: vec![1, 4, 4, 2048, 336],
                data: spec,
            },
            Tensor {
                shape: vec![1, 4, 2, 343_980],
                data: wave,
            },
        ])
    }
}

fn sine(rate: u32, len: usize, hz: f64) -> Audio {
    Audio {
        sample_rate: rate,
        frames: (0..len)
            .map(|i| {
                let phase = std::f64::consts::TAU * i as f64 * hz / f64::from(rate);
                let sample = (phase.sin() * 0.3) as f32;
                [sample, -sample * 0.5]
            })
            .collect(),
    }
}

#[test]
fn demucs_reconstructs_both_branches_and_keeps_source() {
    let mut audio = sine(44_100, 8192, 352.0);
    for (i, frame) in audio.frames.iter_mut().enumerate() {
        let gain = (i.min(8191 - i) as f32 / 128.0).min(1.0);
        *frame = frame.map(|sample| sample * gain);
    }
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let mut backend = Demucs {
        called: 0,
        cancel: false,
    };
    let result = separate(&audio, &mut backend, &mut job).unwrap();
    assert_eq!(backend.called, 1);
    let mean = audio
        .frames
        .iter()
        .map(|x| f64::from((x[0] + x[1]) * 0.5))
        .sum::<f64>()
        / 8192.0;
    for (stem, gain) in [
        (Stem::Drums, 1.0),
        (Stem::Bass, 0.5),
        (Stem::Other, 0.0),
        (Stem::Vocals, 0.0),
    ] {
        let track = result.get(stem);
        assert_eq!(track.sample_rate, 44_100);
        assert_eq!(track.frames.len(), audio.frames.len());
        for (&[left, right], &[l_out, r_out]) in audio.frames.iter().zip(&track.frames) {
            assert!(
                (l_out - (gain * left + (1.0 - gain) * mean as f32)).abs() < 1e-5,
                "{stem:?}"
            );
            assert!(
                (r_out - (gain * right + (1.0 - gain) * mean as f32)).abs() < 1e-5,
                "{stem:?}"
            );
        }
    }
    let original = audio.frames.clone();
    backend.cancel = true;
    assert!(matches!(
        separate(&audio, &mut backend, &mut job),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(audio.frames, original);
}

#[test]
fn demucs_overlap_add_is_continuous_across_segments() {
    let audio = sine(44_100, 344_236, 220.0);
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let mut backend = Demucs {
        called: 0,
        cancel: false,
    };
    let result = separate(&audio, &mut backend, &mut job).unwrap();
    assert_eq!(backend.called, 2);
    let output = result.get(Stem::Bass);
    let mean = audio
        .frames
        .iter()
        .map(|x| f64::from((x[0] + x[1]) * 0.5))
        .sum::<f64>()
        / audio.frames.len() as f64;
    for (expected, observed) in audio.frames.iter().zip(&output.frames) {
        for (input, output) in expected.iter().zip(observed) {
            assert!((output - (input + mean as f32) * 0.5).abs() < 1e-6);
        }
    }
}

#[test]
fn integrity_reports_absent_incomplete_corrupt_and_cancelled_assets() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("model.onnx");
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let model = Model::BasicPitch.pin();
    assert_eq!(
        availability(None, model, &mut job).unwrap(),
        AssetStatus::Missing
    );
    assert_eq!(
        availability(Some(&path), model, &mut job).unwrap(),
        AssetStatus::Missing
    );
    let bytes = vec![9; 256 * 1024];
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let pin = Pin {
        name: "model.onnx",
        bytes: bytes.len() as u64,
        sha256: &digest,
    };
    std::fs::write(&path, [9, 9]).unwrap();
    assert!(matches!(
        availability(Some(&path), pin, &mut job).unwrap(),
        AssetStatus::LengthMismatch { .. }
    ));
    std::fs::write(&path, vec![8; bytes.len()]).unwrap();
    assert_eq!(
        availability(Some(&path), pin, &mut job).unwrap(),
        AssetStatus::DigestMismatch
    );
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(
        availability(Some(&path), pin, &mut job).unwrap(),
        AssetStatus::Verified
    );
    let mut cancel_on_first_chunk = |progress: Progress| {
        if progress.completed > 0 {
            cancellation.cancel();
        }
    };
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut cancel_on_first_chunk,
    };
    assert!(matches!(
        availability(Some(&path), pin, &mut job),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn similarity_orders_timbre_and_keeps_sample_kind() {
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let make = |signal: Audio, job: &mut Job<'_>| timbre(&signal, job).unwrap();
    let query = make(sine(48_000, 8192, 450.0), &mut job);
    let similar = make(sine(48_000, 8192, 460.0), &mut job);
    let different = make(sine(48_000, 8192, 3800.0), &mut job);
    assert!((query.values()[12] - 0.45_f32.log2()).abs() < 0.03);
    assert!(query.values()[13] < 0.05);
    let candidate = |id, kind, timbre| Candidate { id, kind, timbre };
    let anchor = candidate("anchor", SampleKind::OneShot, query);
    let library = [
        candidate("far", SampleKind::OneShot, different),
        candidate("loop", SampleKind::Loop, query),
        candidate("near", SampleKind::OneShot, similar),
        anchor,
    ];
    let results = rank_similar(anchor, &library, 10, &mut job).unwrap();
    assert_eq!(
        results.iter().map(|result| result.id).collect::<Vec<_>>(),
        ["near", "far"]
    );
    assert!(results[0].distance < results[1].distance);
}

// Captured via nota_sample_analyze_file from the pinned native dylib, on 8,192
// frames of deterministic stereo PCM16 generated with the same integer formula.
#[test]
fn timbre_matches_pinned_native_feature_values() {
    let cases: [(u32, [f32; 16]); 3] = [
        (
            16_000,
            [
                -1.436_223_9,
                -1.224_760_8,
                -1.310_500_7,
                -1.105_168_2,
                -0.152_027_06,
                -0.154_261_98,
                -0.459_906_52,
                -0.293_620_5,
                -0.404_874_53,
                -0.452_441_78,
                -0.525_405_05,
                -3.0,
                0.295_611_86,
                0.013_606_683,
                -0.742_321_43,
                -0.831_357_96,
            ],
        ),
        (
            48_000,
            [
                -2.536_308_8,
                -1.658_712_4,
                -1.382_035_7,
                -1.207_628_7,
                -1.336_256_1,
                -1.103_501_2,
                -0.146_868_41,
                -0.190_665_14,
                -0.291_726_74,
                -0.325_422_32,
                -0.372_096_15,
                -0.424_756_17,
                1.615_780_5,
                0.009_847_17,
                -1.214_670_2,
                -2.180_059_4,
            ],
        ),
        (
            96_000,
            [
                -2.468_422_7,
                -2.523_842,
                -2.181_385,
                -1.350_885_2,
                -1.202_672_5,
                -1.410_540_2,
                -1.175_787_3,
                -1.057_807_9,
                -0.133_619_82,
                -0.135_530_84,
                -0.279_927_94,
                -0.396_606_03,
                2.217_680_7,
                0.006_144_989_3,
                -1.508_638_3,
                -2.885_410_8,
            ],
        ),
    ];
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    for (rate, reference) in cases {
        let audio = Audio {
            sample_rate: rate,
            frames: (0..8192)
                .map(|i| {
                    let factor = (1 + i / 144).min(20);
                    [
                        ((i * 17 % 385) - 192) * factor,
                        ((i * 11 % 449) - 224) * factor,
                    ]
                    .map(|value| value as f32 / 32768.0)
                })
                .collect(),
        };
        let actual = timbre(&audio, &mut job).unwrap();
        for (i, (value, reference)) in actual.values().iter().zip(reference).enumerate() {
            assert!(
                (value - reference).abs() < 0.0003,
                "{rate}Hz feature {i}: Rust {value}, Nota {reference}"
            );
        }
    }
}

#[test]
fn streamed_stems_match_full_resampling_and_discard_incomplete_segments() {
    use ndms_analysis::{OutputError, fit_stem, separate_wav};
    use ndms_media::WavReader;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("source.wav");
    let source = sine(48_000, 372_500, 231.0);
    source.write_wav(&path).unwrap();
    let mut reader = WavReader::open(std::fs::File::open(&path).unwrap()).unwrap();
    let range = 4200..371_737;
    let input = Audio {
        sample_rate: 48000,
        frames: source.frames[range.clone()].to_vec(),
    };
    let mut backend = Demucs {
        called: 0,
        cancel: false,
    };
    let token = Cancellation::default();
    let mut job = Job {
        cancellation: &token,
        progress: &mut |_| {},
    };
    let expected = separate(&input, &mut backend, &mut job).unwrap();
    let mut completed = Vec::new();
    let mut job = Job {
        cancellation: &token,
        progress: &mut |p| {
            if p.stage == Stage::Decode {
                completed.push(p.completed);
            }
        },
    };
    let files = separate_wav(&mut reader, range.clone(), &mut backend, &mut job).unwrap();
    assert!(completed.is_sorted());
    assert_eq!(completed.last(), Some(&(4 * range.len() as u64)));
    for (asset, stem) in files.iter().zip(Stem::ALL) {
        let actual = Audio::read(asset.path()).unwrap();
        let fitted = fit_stem(&expected, stem, &token).unwrap();
        assert_eq!(actual.sample_rate, 48000);
        assert_eq!(actual.frames.len(), source.frames.len());
        assert!(actual.frames[..range.start].iter().all(|x| *x == [0.; 2]));
        assert!(actual.frames[range.end..].iter().all(|x| *x == [0.; 2]));
        assert!(actual.frames[range.clone()] == fitted.frames, "{stem:?}");
    }
    let mut job = Job {
        cancellation: &token,
        progress: &mut |p| {
            if p.stage == Stage::Inference && p.completed == 1 {
                token.cancel();
            }
        },
    };
    let stopped = separate_wav(&mut reader, range, &mut backend, &mut job);
    assert!(matches!(
        stopped,
        Err(OutputError::Analysis(AnalysisError::Cancelled))
    ));
    assert_eq!(Audio::read(&path).unwrap().frames, source.frames);
}

#[test]
fn silent_ten_minute_region_produces_four_full_length_files_without_inference() {
    use ndms_analysis::separate_wav;
    use ndms_media::WavReader;
    use std::io::Seek;
    let frames = 600 * 44100;
    let mut file = tempfile::tempfile().unwrap();
    Audio::write_wav_header(&mut file, 44100, frames, 2).unwrap();
    file.set_len(44 + frames as u64 * 8).unwrap();
    file.rewind().unwrap();
    let mut reader = WavReader::open(file).unwrap();
    let mut backend = Demucs {
        called: 0,
        cancel: false,
    };
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |_| {},
    };
    let files = separate_wav(&mut reader, 0..frames, &mut backend, &mut job).unwrap();
    assert_eq!(backend.called, 0);
    for file in files {
        assert_eq!(file.source().frames, frames);
        let mut last = [[1.0; 2]; 1];
        assert_eq!(file.source().read_frames(frames - 1, &mut last).unwrap(), 1);
        assert_eq!(last, [[0.; 2]]);
    }
}

#[test]
fn pitch_batches_match_resident_input_across_a_long_trim_and_cancel_between_batches() {
    use ndms_analysis::transcribe_wav;
    use ndms_media::WavReader;
    let mut source = pitch_input(22050, 34);
    source.frames[..22050].fill([0.0; 2]);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("analysis.wav");
    source.write_wav(&path).unwrap();
    let mut reader = WavReader::open(std::fs::File::open(path).unwrap()).unwrap();
    let mut model = BasicPitch {
        window: 0,
        broken: false,
    };
    let token = Cancellation::default();
    let mut job = Job {
        cancellation: &token,
        progress: &mut |_| {},
    };
    let region = 22050..source.frames.len();
    let notes = transcribe_wav(&mut reader, region.clone(), &mut model, &mut job).unwrap();
    assert!(model.window > 16);
    model.window = 0;
    let expected = transcribe(&pitch_input(22050, 33), &mut model, &mut job).unwrap();
    assert_eq!(notes, expected);
    model.window = 0;
    let mut job = Job {
        cancellation: &token,
        progress: &mut |p| {
            if p.stage == Stage::Inference && p.completed > 0 {
                token.cancel();
            }
        },
    };
    assert!(matches!(
        transcribe_wav(&mut reader, region, &mut model, &mut job),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(model.window, 8);
}

#[cfg(feature = "onnx")]
#[test]
#[ignore = "requires approved HTDemucs and ONNX Runtime files and runs all ten minutes"]
fn pinned_demucs_separates_ten_minutes_of_synthetic_stereo() {
    use ndms_analysis::{OnnxRuntime, runtime_pin, separate_wav};
    use ndms_media::WavReader;
    use std::io::Seek;

    let folder = std::path::PathBuf::from(std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS").unwrap());
    let mut finished = 0;
    let mut job = Job {
        cancellation: &Cancellation::default(),
        progress: &mut |p| {
            if p.stage == Stage::Inference {
                finished = p.completed;
            }
        },
    };
    let runtime =
        OnnxRuntime::load_pinned(&folder.join(runtime_pin().unwrap().library.name), &mut job)
            .unwrap();
    let mut model = runtime
        .open_pinned(
            Model::HtDemucs,
            &folder.join(Model::HtDemucs.pin().name),
            1,
            &mut job,
        )
        .unwrap();
    let frames = 600 * 44100;
    let mut file = tempfile::tempfile().unwrap();
    Audio::write_wav_header(&mut file, 44100, frames, 2).unwrap();
    let block = sine(44100, 44100, 220.);
    for _ in 0..600 {
        block.write_wav_pcm(&mut file, 2).unwrap();
    }
    file.rewind().unwrap();
    let mut reader = WavReader::open(file).unwrap();
    let files = separate_wav(&mut reader, 0..frames, &mut model, &mut job).unwrap();
    assert_eq!(finished, 103);
    for file in files {
        assert_eq!(file.source().frames, frames);
        assert_eq!(file.source().sample_rate, 44100);
        for offset in [0, frames / 2, frames - 4096] {
            let mut part = [[0.0; 2]; 4096];
            assert_eq!(
                file.source().read_frames(offset, &mut part).unwrap(),
                part.len()
            );
            assert!(part.iter().flatten().any(|s| s.abs() > 1e-6));
        }
    }
}
