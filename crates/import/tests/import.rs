// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};

use ndms_import::{
    ImportError, ImportJob, InputFormat, Preview, Waveform, decode, decode_chamber_ir, decode_mono,
    decode_mono_wav_prefix, decode_with_metadata, stage_import, stage_import_with_progress,
};
use ndms_media::Audio;

// ffmpeg encoded an original 44.1 kHz mono PCM16 buffer of 5,000 frames,
// all zero except +24,576 at 600 and -13,107 at 4,200. MP3 uses libmp3lame
// at 128 kbit/s with Xing/LAME metadata enabled.
const FLAC: &[u8] = include_bytes!("fixtures/impulses.flac");
const MP3: &[u8] = include_bytes!("fixtures/impulses.mp3");

#[test]
fn decodes_real_flac_and_mp3_by_content_with_gapless_frame_positions() {
    let root = tempfile::tempdir().unwrap();
    let flac = root.path().join("mislabelled.mp3");
    let mp3 = root.path().join("mislabelled.wav");
    fs::write(&flac, FLAC).unwrap();
    fs::write(&mp3, MP3).unwrap();

    let lossless = decode_with_metadata(&flac).unwrap();
    assert_eq!(lossless.metadata.format, InputFormat::Flac);
    assert_eq!(lossless.metadata.channels, 1);
    assert_eq!(lossless.metadata.sample_rate, 44100);
    assert_eq!(lossless.metadata.frames, Some(5000));
    assert_eq!(lossless.metadata.delay_frames, None);
    assert_eq!(lossless.metadata.padding_frames, None);
    for (index, frame) in lossless.audio.frames.iter().copied().enumerate() {
        let sample = match index {
            600 => 0.75,
            4200 => -13107.0 / 32768.0,
            _ => 0.0,
        };
        assert_eq!(frame, [sample; 2]);
    }

    let lossy = decode_with_metadata(&mp3).unwrap();
    assert_eq!(lossy.metadata.format, InputFormat::Mp3);
    assert_eq!(lossy.metadata.channels, 1);
    assert_eq!(lossy.metadata.sample_rate, 44100);
    assert_eq!(lossy.metadata.frames, Some(5000));
    assert!(lossy.metadata.delay_frames.unwrap() > 0);
    assert!(lossy.metadata.padding_frames.unwrap() > 0);
    assert!(lossy.audio.frames.iter().all(|frame| frame[0] == frame[1]));
    let positive = lossy
        .audio
        .frames
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]))
        .unwrap();
    let negative = lossy
        .audio
        .frames
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]))
        .unwrap();
    assert!(positive.0.abs_diff(600) <= 2 && positive.1[0] > 0.45);
    assert!(negative.0.abs_diff(4200) <= 2 && negative.1[0] < -0.2);

    for (path, audio, tolerance) in [(&flac, &lossless.audio, 0.0), (&mp3, &lossy.audio, 1e-5)] {
        let mut preview = Preview::open(path).unwrap();
        let frames = preview.read_frames(4190, 50).unwrap();
        assert_eq!(frames.len(), 50);
        for (read, expected) in frames.iter().zip(&audio.frames[4190..4240]) {
            assert!(
                (read[0] - expected[0]).abs() <= tolerance,
                "{path:?}: {read:?} != {expected:?}"
            );
        }
    }
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let staged = stage_import(&mp3, &stage).unwrap();
    assert_eq!(staged.source, lossy.metadata);
    assert_eq!(staged.waveform, Waveform::analyze(&lossy.audio).unwrap());
    let (canonical, channels) = Audio::read_with_channels(&staged.wav_path).unwrap();
    assert_eq!(channels, lossy.metadata.channels);
    assert_eq!(canonical.frames, lossy.audio.frames);
}

#[test]
fn chamber_flac_retains_both_input_pairs_and_enforces_decode_limits() {
    let mut fixture = tempfile::tempfile().unwrap();
    // Generated from 64 frames of four-channel 48 kHz PCM16 with two sparse impulses.
    fixture
        .write_all(include_bytes!("fixtures/chamber-quad.flac"))
        .unwrap();
    let open = || fixture.try_clone().unwrap();
    let decoded = decode_chamber_ir(open(), 128, || false).unwrap();
    assert_eq!(decoded.metadata.format, InputFormat::Flac);
    assert_eq!(decoded.metadata.channels, 4);
    assert_eq!(decoded.metadata.sample_rate, 48_000);
    assert_eq!(decoded.metadata.frames, Some(64));
    let mut expected_left = vec![[0.0; 2]; 64];
    let mut expected_right = expected_left.clone();
    expected_left[0] = [0.25, -0.5];
    expected_right[0] = [0.75, -0.25];
    expected_left[15] = [0.0, 0.25];
    expected_right[15] = [0.0, -0.75];
    assert_eq!(decoded.audio.frames, expected_left);
    assert_eq!(decoded.right_input.unwrap().frames, expected_right);
    // Anywhere else the first two channels play (SampleBuffer.h:65).
    let (plain, channels) = ndms_import::decode_file(open()).unwrap();
    assert_eq!((plain.frames, channels), (expected_left, 2));
    assert!(matches!(
        decode_chamber_ir(open(), 127, || false),
        Err(ImportError::TooLarge)
    ));
    assert!(
        matches!(decode_chamber_ir(open(), 128, || true), Err(ImportError::Io(error)) if error.kind() == std::io::ErrorKind::Interrupted)
    );
}

/// Interleaved float32 WAV with any channel count.
fn float_wav(channels: u16, sample_rate: u32, samples: &[f32]) -> fs::File {
    let mut bytes = b"RIFF".to_vec();
    let size = samples.len() as u32 * 4;
    bytes.extend((size + 36).to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x03\0");
    bytes.extend(channels.to_le_bytes());
    bytes.extend(sample_rate.to_le_bytes());
    bytes.extend((sample_rate * u32::from(channels) * 4).to_le_bytes());
    bytes.extend((channels * 4).to_le_bytes());
    bytes.extend(b"\x20\0data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    file
}

#[test]
fn chamber_ir_keeps_the_first_channels_and_cuts_silence_by_all_of_them() {
    // Chamber::loadFile (Chamber.cpp:564-608 at ea4778c2).
    for (channels, kept) in [(1, 1), (2, 2), (3, 2), (4, 4), (5, 4), (8, 4), (256, 4)] {
        let count = usize::from(channels);
        let mut samples = vec![0.0; 40 * count];
        let sample = |frame: usize, channel: usize| frame * count + channel;
        // -60 dB of the last channel's peak is not a sound yet, but anything louder is.
        samples[sample(3, 0)] = 0.001;
        samples[sample(20, count - 1)] = 0.001_01;
        samples[sample(30, 0)] = 0.25;
        samples[sample(39, count - 1)] = -1.0;
        let ir = decode_chamber_ir(float_wav(channels, 1000, &samples), 1000, || false).unwrap();
        assert_eq!(ir.metadata.channels, channels);
        assert_eq!(ir.metadata.frames, Some(40));
        assert_eq!(ir.right_input.is_some(), kept == 4);
        let pair = |first: usize| -> Vec<[f32; 2]> {
            samples[12 * count..]
                .chunks_exact(count)
                .map(|frame| [first, first + 1].map(|channel| frame[channel.min(count - 1)]))
                .collect()
        };
        assert_eq!(ir.audio.frames, pair(0), "{channels} channels");
        assert_eq!(ir.audio.sample_rate, 1000);
        if let Some(right) = ir.right_input {
            assert_eq!(right.frames, pair(2), "{channels} channels");
        }
    }
    assert!(decode_chamber_ir(float_wav(257, 1000, &[0.5; 2570]), 1000, || false).is_err());
}

#[test]
fn chamber_ir_stops_at_twenty_seconds_and_needs_eight_audible_frames() {
    let open = |channels: u16, frames: usize| {
        let mut samples = vec![0.0; frames * usize::from(channels)];
        if let Some(last) = samples.last_mut() {
            *last = 0.5;
        }
        samples[0] = 0.25;
        float_wav(channels, 1000, &samples)
    };
    for channels in [1, 3, 5] {
        let ir = decode_chamber_ir(open(channels, 25_000), 40_000, || false).unwrap();
        assert_eq!(ir.audio.frames.len(), 20_000);
        assert_eq!(ir.metadata.frames, Some(25_000));
        assert_eq!(
            decode_chamber_ir(open(channels, 8), 1000, || false)
                .unwrap()
                .audio
                .frames
                .len(),
            8
        );
        assert!(decode_chamber_ir(open(channels, 7), 1000, || false).is_err());
        let silent = float_wav(channels, 1000, &vec![1e-9; 40 * usize::from(channels)]);
        assert!(decode_chamber_ir(silent, 1000, || false).is_err());
    }
    assert!(matches!(
        decode_chamber_ir(open(5, 25_000), 39_999, || false),
        Err(ImportError::TooLarge)
    ));
    // A lost channel still fails the whole file.
    let mut samples = [0.5; 120];
    samples[119] = f32::NAN;
    assert!(decode_chamber_ir(float_wav(3, 1000, &samples), 1000, || false).is_err());
}

#[test]
fn chamber_flac_with_six_channels_keeps_two_pairs_in_file_order() {
    // 40 frames of 48 kHz PCM16. The fifth channel sounds first, at frame 10.
    let mut fixture = tempfile::tempfile().unwrap();
    fixture
        .write_all(include_bytes!("fixtures/chamber-six.flac"))
        .unwrap();
    let ir = decode_chamber_ir(fixture.try_clone().unwrap(), 128, || false).unwrap();
    assert_eq!(ir.metadata.channels, 6);
    let mut left = vec![[0.0; 2]; 38];
    let mut right = left.clone();
    left[18][0] = 0.25;
    left[19][1] = -0.5;
    right[20][0] = 0.125;
    right[21][1] = -0.25;
    assert_eq!(ir.audio.frames, left);
    assert_eq!(ir.right_input.unwrap().frames, right);
    // Anywhere else the first two channels play whole (SampleBuffer.h:65).
    let (plain, channels) = ndms_import::decode_file(fixture).unwrap();
    assert_eq!((plain.frames.len(), channels), (40, 2));
    assert_eq!(plain.frames[2..], left);
}

#[test]
fn f0903_an_import_plays_the_first_two_of_any_number_of_channels() {
    let root = tempfile::tempdir().unwrap();
    for channels in [3, 6, 256] {
        let count = usize::from(channels);
        let samples: Vec<f32> = (0..500 * count).map(|i| i as f32 / 1e6 - 0.05).collect();
        let path = root.path().join("multichannel.wav");
        let mut source = float_wav(channels, 48_000, &samples);
        source.rewind().unwrap();
        std::io::copy(&mut source, &mut File::create(&path).unwrap()).unwrap();
        let expected: Vec<_> = (samples.chunks_exact(count))
            .map(|frame| [frame[0], frame[1]])
            .collect();

        let staged = stage_import(&path, root.path()).unwrap();
        assert_eq!(staged.source.source_channels, channels);
        let (audio, kept) = Audio::read_with_channels(&staged.wav_path).unwrap();
        assert_eq!((audio.frames, kept), (expected.clone(), 2));
        let window = Preview::open_import(&path).unwrap().read_frames(490, 100);
        assert_eq!(window.unwrap(), expected[490..]);
        // A mono use takes the mean of every channel.
        let scale = 1.0 / count as f32;
        let mean = |frame: &[f32]| frame.iter().map(|sample| sample * scale).sum::<f32>();
        let mean: Vec<_> = samples.chunks_exact(count).map(mean).collect();
        let (mono, rate) = decode_mono(&path, |_| 400).unwrap();
        assert_eq!((mono.as_slice(), rate), (&mean[..400], 48_000));
        let wav = decode_mono_wav_prefix(File::open(&path).unwrap(), 1, 4_096).unwrap();
        let (mono, _) = Audio::read_wav_bytes_with_decoded_limit(&wav, 4_096).unwrap();
        assert!(mono.frames.iter().map(|frame| &frame[0]).eq(&mean));
        // A song from Nota keeps the original file.
        let (audio, kept) = Audio::read_with_channels(&path).unwrap();
        assert_eq!((audio.frames, kept), (expected, 2));
    }
    let path = root.path().join("none.wav");
    let mut source = float_wav(257, 48_000, &[0.0; 257]);
    source.rewind().unwrap();
    std::io::copy(&mut source, &mut File::create(&path).unwrap()).unwrap();
    assert!(stage_import(&path, root.path()).is_err());
}

/// SampleAnalysis.cpp:40-49 and TempoDetect.cpp:35-39.
#[test]
fn f0903_measurements_hear_every_channel_of_a_file() {
    let root = tempfile::tempdir().unwrap();
    let rate = 8_000;
    // Only the third of four channels sounds: a G major chord and two clicks a second.
    let mono: Vec<f32> = (0..rate * 8)
        .map(|frame| {
            let beat = (frame % (rate / 2)) as f32 / rate as f32;
            let turn = frame as f32 / rate as f32 * 400.0 * std::f32::consts::TAU;
            let tone: f32 = [1.0, 1.25, 1.5]
                .map(|ratio| (turn * ratio).sin())
                .iter()
                .sum();
            tone * 0.05 + if beat < 0.005 { 0.2 } else { 0.0 }
        })
        .collect();
    let quad: Vec<_> = mono
        .iter()
        .flat_map(|&s| [0.0, 0.0, s * 4.0, 0.0])
        .collect();
    let write = |name: &str, channels, samples: &[f32]| {
        let path = root.path().join(name);
        let mut source = float_wav(channels, rate, samples);
        source.rewind().unwrap();
        std::io::copy(&mut source, &mut File::create(&path).unwrap()).unwrap();
        path
    };
    let (quad, mono) = (write("quad.wav", 4, &quad), write("mono.wav", 1, &mono));
    let measured = |path: &std::path::Path| {
        let (summary, head) = ndms_import::inspect_sample(path, || false).unwrap();
        let tempo = stage_import(path, root.path()).unwrap().tempo_bpm;
        assert_eq!(tempo, Some(summary.bpm));
        let head: Vec<_> = head
            .frames
            .iter()
            .map(|frame| frame[0] * 0.5 + frame[1] * 0.5)
            .collect();
        (
            summary.duration,
            summary.bpm,
            summary.key,
            summary.tail_ratio,
            head,
        )
    };
    let expected = measured(&mono);
    assert_eq!((expected.0, expected.1, expected.2.0), (8.0, 120.0, 7));
    assert_eq!(measured(&quad), expected);
}

#[test]
fn mono_wav_keeps_first_frames_and_rejects_a_prefix_over_budget() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sound.bin");
    let mut frames = vec![[0.0; 2]; 8001];
    frames[0] = [0.75, -0.25];
    frames[1] = [f32::MAX; 2];
    frames[7999] = [0.0, -1.0];
    Audio {
        sample_rate: 8000,
        frames,
    }
    .write_wav(&path)
    .unwrap();
    let mut tail = fs::OpenOptions::new().write(true).open(&path).unwrap();
    tail.seek(SeekFrom::End(-4)).unwrap();
    tail.write_all(&f32::NAN.to_le_bytes()).unwrap();

    let decode =
        |seconds, budget| decode_mono_wav_prefix(File::open(&path).unwrap(), seconds, budget);
    let wav = decode(1, 32_000).unwrap();
    assert_eq!(wav.len(), 44 + 32_000);
    assert_eq!(&wav[20..24], &[3, 0, 1, 0]);
    assert_eq!(&wav[34..36], &[32, 0]);
    let (actual, channels) = Audio::read_wav_bytes_with_decoded_limit(&wav, 64_000).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(actual.sample_rate, 8000);
    assert_eq!(actual.frames.len(), 8000);
    assert_eq!(actual.frames[0], [0.25; 2]);
    assert_eq!(actual.frames[1], [f32::MAX; 2]);
    assert_eq!(actual.frames[7999], [-0.5; 2]);
    assert!(matches!(decode(1, 31_999), Err(ImportError::TooLarge)));
    assert!(matches!(
        decode(2, 32_004),
        Err(ImportError::Wave(ndms_media::MediaError::NonFiniteSample {
            frame: 8000,
            channel: 1
        }))
    ));
}

#[test]
fn mono_wav_rejects_invalid_rate_and_too_few_frames() {
    let root = tempfile::tempdir().unwrap();
    for (rate, frames) in [(7999, 2), (384001, 2), (48000, 1)] {
        let path = root.path().join(format!("{rate}.wav"));
        Audio {
            sample_rate: rate,
            frames: vec![[0.0; 2]; frames],
        }
        .write_wav(&path)
        .unwrap();
        assert!(matches!(
            decode_mono_wav_prefix(File::open(path).unwrap(), 600, 8),
            Err(ImportError::Unsupported(_) | ImportError::InvalidAudio(_))
        ));
    }
}

#[test]
fn mono_wav_accepts_compressed_sources_and_bounds_unknown_length_mp3() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("samples.bin");
    let mut untagged = MP3.to_vec();
    let info = untagged
        .windows(4)
        .position(|window| window == b"Info")
        .unwrap();
    untagged[info..info + 4].fill(0);

    for (data, known_length) in [(FLAC, true), (MP3, true), (untagged.as_slice(), false)] {
        fs::write(&path, data).unwrap();
        let expected = decode_with_metadata(&path).unwrap();
        assert_eq!(
            Preview::open(&path).unwrap().metadata().frames.is_some(),
            known_length
        );
        let budget = expected.audio.frames.len() * 4;
        let decode = |budget| decode_mono_wav_prefix(File::open(&path).unwrap(), 1, budget);
        let wav = decode(budget).unwrap();
        assert_eq!(wav.len(), 44 + budget);
        let (actual, channels) =
            Audio::read_wav_bytes_with_decoded_limit(&wav, (budget * 2) as u64).unwrap();
        assert_eq!(channels, 1);
        assert_eq!(actual.sample_rate, expected.audio.sample_rate);
        assert_eq!(actual.frames, expected.audio.frames);
        assert!(matches!(decode(budget - 1), Err(ImportError::TooLarge)));
    }

    let first_packet = untagged
        .windows(2)
        .position(|bytes| bytes == [0xff, 0xfb])
        .unwrap();
    let repeated_packets = untagged[first_packet..].repeat(9);
    fs::write(&path, repeated_packets).unwrap();
    let full = decode_with_metadata(&path).unwrap();
    assert!(full.audio.frames.len() > 44_100);
    let budget = 44_100 * 4;
    let wav = decode_mono_wav_prefix(File::open(&path).unwrap(), 1, budget).unwrap();
    let (prefix, _) = Audio::read_wav_bytes_with_decoded_limit(&wav, budget as u64).unwrap();
    assert_eq!(prefix.frames.len(), 44_100);
    assert_eq!(prefix.frames, full.audio.frames[..44_100]);
}

#[test]
fn cancellation_at_decode_progress_never_publishes_a_staged_file() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let source = root.path().join("input.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.125, -0.125]; 8192],
    }
    .write_wav(&source)
    .unwrap();

    let mut progress = Vec::new();
    let error = stage_import_with_progress(&source, &stage, |metadata, decoded| {
        assert_eq!(metadata.frames, Some(8192));
        progress.push(decoded);
        if decoded > 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        Ok(())
    })
    .unwrap_err();
    assert!(
        matches!(error, ImportError::Io(error) if error.kind() == std::io::ErrorKind::Interrupted)
    );
    assert_eq!(progress.len(), 2);
    assert_eq!(progress[0], 0);
    assert!((1..=8192).contains(&progress[1]));
    assert_eq!(fs::read_dir(stage).unwrap().count(), 0);
}

#[test]
fn stages_on_a_worker_deduplicates_and_recomputes_missing_or_corrupt_waveforms() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let source = root.path().join("input.unknown");
    fs::write(&source, FLAC).unwrap();
    let staged = ImportJob::start(&source, &stage).unwrap().join().unwrap();
    assert!(!staged.waveform_cache_hit);
    assert_eq!(
        staged.wav_path.parent(),
        Some(stage.canonicalize().unwrap().as_path())
    );
    assert_eq!(staged.source.format, InputFormat::Flac);
    assert_eq!(
        staged.wav_path.file_name().unwrap(),
        "ndms-v1-e60cf2844b238e836f202474a4f12a7f5506f38df36754c39bb5279d2bfd4372.wav"
    );
    assert_eq!(staged.waveform.frame_count, 5000);
    let base = &staged.waveform.levels[0];
    assert_eq!(base.frames_per_peak, 512);
    assert_eq!(base.peaks.len(), 10);
    assert_eq!(base.peaks[1].max, [0.75; 2]);
    assert_eq!(base.peaks[8].min, [-13107.0 / 32768.0; 2]);
    assert_eq!(base.peaks[9].max, [0.0; 2]);
    let total = staged.waveform.levels.last().unwrap();
    assert_eq!(total.peaks.len(), 1);
    assert_eq!(total.peaks[0].min, [-13107.0 / 32768.0; 2]);
    assert_eq!(total.peaks[0].max, [0.75; 2]);

    let audio = decode_with_metadata(&staged.wav_path).unwrap();
    assert_eq!(audio.metadata.channels, 1);
    assert_eq!(audio.audio.frames.len(), 5000);
    let mut preview = staged.open_preview().unwrap();
    assert_eq!(
        preview.read_frames(4200, 1).unwrap(),
        [[-13107.0 / 32768.0; 2]]
    );
    let moved = root.path().join("renamed.flac");
    fs::rename(&source, &moved).unwrap();
    let reused = stage_import(&moved, &stage).unwrap();
    assert!(reused.waveform_cache_hit);
    assert_eq!(staged.wav_path, reused.wav_path);
    assert_eq!(staged.waveform, reused.waveform);
    assert_eq!(fs::read_dir(&stage).unwrap().count(), 2);
    let identical_wav = stage_import(&staged.wav_path, &stage).unwrap();
    assert_eq!(identical_wav.wav_path, staged.wav_path);
    assert_eq!(identical_wav.waveform, staged.waveform);
    assert!(identical_wav.waveform_cache_hit);

    let cache = staged.wav_path.with_extension("peaks");
    let mut corrupt = fs::read(&cache).unwrap();
    corrupt[48] ^= 1;
    fs::write(&cache, &corrupt).unwrap();
    let rebuilt = stage_import(&moved, &stage).unwrap();
    assert!(!rebuilt.waveform_cache_hit);
    assert_eq!(rebuilt.waveform, staged.waveform);
    assert_eq!(fs::read(&cache).unwrap(), corrupt);
    fs::remove_file(&cache).unwrap();
    assert!(!stage_import(&moved, &stage).unwrap().waveform_cache_hit);
    assert!(stage_import(&moved, &stage).unwrap().waveform_cache_hit);
    assert_eq!(fs::read(&moved).unwrap(), FLAC);

    fs::write(&staged.wav_path, b"foreign").unwrap();
    assert!(stage_import(&moved, &stage).is_err());
    assert_eq!(fs::read(&staged.wav_path).unwrap(), b"foreign");
}

#[test]
fn rejects_empty_unsupported_and_truncated_inputs_without_staging_output() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let path = root.path().join("input.wav");
    for data in [
        &[][..],
        b"not an audio file",
        &FLAC[..FLAC.len() - 128],
        &MP3[..MP3.len() - 128],
    ] {
        fs::write(&path, data).unwrap();
        assert!(decode(&path).is_err(), "decoded {} input bytes", data.len());
        // Nota imports the MP3 frames before the cut (AudioImport.cpp 147-192). The cut FLAC has no
        // complete frame left.
        if data.len() == MP3.len() - 128 {
            continue;
        }
        assert!(stage_import(&path, &stage).is_err());
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);
    }
    assert!(stage_import(&path, &root.path().join("does-not-exist")).is_err());
}

/// Nota opens compressed WAV files through dr_wav (WavCodec.cpp:42-78).
#[test]
fn ima_adpcm_wav_is_previewed_and_staged_like_any_other_sample() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("coded.wav");
    let mut bytes = b"RIFF\x70\0\0\0WAVEfmt \x14\0\0\0\x11\0\x01\0".to_vec();
    bytes.extend(8000_u32.to_le_bytes());
    bytes.extend(4055_u32.to_le_bytes());
    bytes.extend(b"\x24\0\x04\0\x02\0\x41\0data\x48\0\0\0");
    for start in [8192_i16, -16384] {
        bytes.extend(start.to_le_bytes());
        bytes.extend([0; 34]);
    }
    fs::write(&path, bytes).unwrap();
    let decoded = decode_with_metadata(&path).unwrap();
    assert_eq!(decoded.metadata.format, InputFormat::Wav);
    assert_eq!(decoded.metadata.frames, Some(130));
    assert_eq!(decoded.audio.frames[0], [0.25; 2]);
    assert_eq!(decoded.audio.frames[65], [-0.5; 2]);
    let mut preview = Preview::open(&path).unwrap();
    let part = preview.read_frames(60, 20).unwrap();
    assert_eq!(part, decoded.audio.frames[60..80]);
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let staged = stage_import(&path, &stage).unwrap();
    let (canonical, channels) = Audio::read_with_channels(&staged.wav_path).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(canonical.frames, decoded.audio.frames);
}

#[test]
fn rf64_preview_uses_ds64_for_metadata_seek_and_decode_limits() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rf64.bin");
    let header = |frames: u64| {
        let mut bytes = b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0".to_vec();
        bytes.extend((frames + 72).to_le_bytes());
        bytes.extend(frames.to_le_bytes());
        bytes.extend(frames.to_le_bytes());
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend(b"fmt \x10\0\0\0\x01\0\x01\0");
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(8000_u32.to_le_bytes());
        bytes.extend(b"\x01\0\x08\0data\xff\xff\xff\xff");
        bytes
    };
    let mut bytes = header(4);
    bytes.extend([0, 128, 192, 255]);
    fs::write(&path, &bytes).unwrap();
    let decoded = ndms_import::decode_preview(&path, 4, || false).unwrap();
    assert_eq!(decoded.wav_encoding, Some(ndms_media::WavEncoding::Pcm8));
    assert_eq!(
        decoded.audio.frames,
        [[-1.; 2], [0.; 2], [0.5; 2], [127. / 128.; 2]]
    );
    for (offset, value) in [
        (0, 0),
        (4, 0),
        (12, 0),
        (16, 16),
        (20, 0),
        (28, 5),
        (36, 2),
        (44, 1),
        (76, 1),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        fs::write(&path, bad).unwrap();
        assert!(
            Preview::open(&path).is_err(),
            "accepted RF64 edit at {offset}"
        );
    }
    #[cfg(all(unix, target_pointer_width = "64"))]
    {
        let frames = (1_u64 << 32) + 2;
        let mut file = File::create(&path).unwrap();
        file.write_all(&header(frames)).unwrap();
        file.seek(SeekFrom::Start(frames + 78)).unwrap();
        file.write_all(&[128, 192]).unwrap();
        drop(file);
        let mut preview = Preview::open(&path).unwrap();
        assert_eq!(preview.metadata().frames, Some(frames));
        assert_eq!(
            preview.read_frames(frames - 2, 10).unwrap(),
            [[0.; 2], [0.5; 2]]
        );
        assert!(matches!(
            ndms_import::decode_preview(&path, 1024, || false),
            Err(ImportError::TooLarge)
        ));
    }
}

#[test]
fn f1769_bounded_overview_includes_partial_peaks_and_cancels_between_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sparse.wav");
    let mut header = vec![];
    Audio {
        sample_rate: 48_000,
        frames: vec![],
    }
    .write_wav_to(&mut header, 2)
    .unwrap();
    for total in [16_777_215_u32, 16_777_216, 16_777_217] {
        let bytes = total * 8;
        header[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
        header[40..44].copy_from_slice(&bytes.to_le_bytes());
        let mut file = File::create(&path).unwrap();
        file.write_all(&header).unwrap();
        file.seek(SeekFrom::Start(44 + u64::from(bytes) - 8))
            .unwrap();
        file.write_all(&0.75f32.to_le_bytes()).unwrap();
        file.write_all(&(-0.5f32).to_le_bytes()).unwrap();
        drop(file);
        let mut seen = 0;
        let (head, peaks, _) = Preview::open(&path)
            .unwrap()
            .overview(
                1024,
                || false,
                |_, _, _| {},
                |peaks| {
                    // A file of this length fills in while it is read (PreviewPlayer.cs 826-833).
                    assert_eq!(peaks.frame_count, u64::from(total));
                    let level = &peaks.levels[0];
                    let read = level.peaks.len() as u64 * level.frames_per_peak;
                    assert!(read >= seen, "the overview went back");
                    seen = read;
                },
            )
            .unwrap();
        assert!(seen > 0 && seen < 2 * u64::from(total), "{seen}");
        assert_eq!(head.frames.len(), 1024);
        assert_eq!(peaks.frame_count, u64::from(total));
        for level in peaks.levels {
            assert!(level.peaks.len() <= 4096);
            assert_eq!(
                level.peaks.len() as u64,
                peaks.frame_count.div_ceil(level.frames_per_peak)
            );
            let last = level.peaks.last().unwrap();
            assert_eq!((last.max[0], last.min[1]), (0.75, -0.5));
        }
    }
    let blocks = std::cell::Cell::new(0);
    let mut started = false;
    let result = Preview::open(&path).unwrap().overview(
        1024,
        || {
            blocks.set(blocks.get() + 1);
            blocks.get() == 3
        },
        |prefix, total, encoding| {
            assert_eq!(encoding, Some(ndms_media::WavEncoding::Float32));
            assert_eq!(blocks.get(), 1);
            assert_eq!(prefix.frames.len(), 1024);
            assert_eq!(total, 16_777_217);
            started = true;
        },
        |_| {},
    );
    assert!(started);
    assert!(
        matches!(result,Err(ImportError::Io(e)) if e.kind() == std::io::ErrorKind::Interrupted)
    );
    assert_eq!(blocks.get(), 3);
}

#[test]
fn seeks_to_tail_and_back_in_sparse_minute_long_stereo_wav() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("long.audio");
    let reference = root.path().join("header.wav");
    let rate = 48000;
    let total = rate * 60 + 17;
    Audio {
        sample_rate: rate,
        frames: Vec::new(),
    }
    .write_wav(&reference)
    .unwrap();
    let mut header = fs::read(reference).unwrap();
    let bytes = total * 8;
    header[4..8].copy_from_slice(&(bytes + 36).to_le_bytes());
    header[40..44].copy_from_slice(&bytes.to_le_bytes());
    let mut file = File::create(&path).unwrap();
    file.write_all(&header).unwrap();
    file.set_len(44 + u64::from(bytes)).unwrap();
    file.seek(SeekFrom::End(-8)).unwrap();
    file.write_all(&0.75f32.to_le_bytes()).unwrap();
    file.write_all(&(-0.5f32).to_le_bytes()).unwrap();
    drop(file);

    let mut preview = Preview::open(&path).unwrap();
    assert_eq!(preview.metadata().frames, Some(u64::from(total)));
    assert_eq!(
        preview.read_frames(u64::from(total) - 2, 12).unwrap(),
        [[0.0; 2], [0.75, -0.5]]
    );
    assert_eq!(preview.read_frames(0, 2).unwrap(), [[0.0; 2]; 2]);
    assert!(preview.read_frames(u64::from(total), 1).unwrap().is_empty());

    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let mut seen_tail = false;
    let staged = ndms_import::stage_import_with_peaks(&path, &stage, |tick| {
        assert!(tick.peaks.len() <= 2048);
        if tick.decoded < u64::from(total) {
            assert!(tick.peaks.iter().all(|&peak| peak == [0.; 2]));
        } else {
            assert_eq!(tick.peaks.len(), 2048);
            assert_eq!(tick.peaks.last(), Some(&[0.0, 0.125]));
            seen_tail = true;
        }
        Ok(())
    })
    .unwrap();
    assert!(seen_tail);
    assert_eq!(staged.source, preview.metadata());
    assert_eq!(staged.waveform.frame_count, u64::from(total));
    let peaks = &staged.waveform.levels[0].peaks;
    assert_eq!(peaks.len(), (total as usize).div_ceil(512));
    assert_eq!(peaks.last().unwrap().min, [0.0, -0.5]);
    assert_eq!(peaks.last().unwrap().max, [0.75, 0.0]);
    assert_eq!(
        staged
            .open_preview()
            .unwrap()
            .read_frames(u64::from(total) - 2, 8)
            .unwrap(),
        [[0.0; 2], [0.75, -0.5]]
    );

    let mut invalid = fs::OpenOptions::new().write(true).open(&path).unwrap();
    invalid.seek(SeekFrom::End(-4)).unwrap();
    invalid.write_all(&f32::NAN.to_le_bytes()).unwrap();
    assert!(stage_import(&path, &stage).is_err());
    assert_eq!(fs::read_dir(&stage).unwrap().count(), 2);
    assert_eq!(
        staged
            .open_preview()
            .unwrap()
            .read_frames(u64::from(total) - 1, 1)
            .unwrap(),
        [[0.75, -0.5]]
    );
}

fn metronome(seconds: usize) -> Audio {
    let mut frames = vec![[0.0; 2]; seconds * 48_000 + 173];
    for chunk in frames.chunks_mut(24_000) {
        chunk[..120].fill([0.5; 2]);
    }
    Audio {
        sample_rate: 48_000,
        frames,
    }
}

#[test]
fn import_publishes_tempo_alongside_peaks_including_on_cache_hits() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("拍 子.wav");
    let mut audio = metronome(4);
    audio.write_wav(&path).unwrap();
    for cached in [false, true] {
        let staged = ImportJob::start(&path, root.path())
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(staged.waveform_cache_hit, cached);
        assert_eq!(staged.tempo_bpm, Some(120.0));
        assert_eq!(staged.waveform.frame_count, audio.frames.len() as u64);
    }
    audio.frames.fill([0.0; 2]);
    let path = root.path().join("silence.wav");
    audio.write_wav(&path).unwrap();
    assert_eq!(stage_import(&path, root.path()).unwrap().tempo_bpm, None);
}

#[test]
#[ignore = "release-mode P15 decode and analysis timings"]
fn one_minute_stereo_import_latency() {
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ticks.wav");
    let mut audio = metronome(60);
    audio.frames.truncate(60 * 48_000);
    audio.write_wav(&path).unwrap();
    let start = Instant::now();
    let (decoded, channels) = decode(&path).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(channels, 2);
    assert_eq!(decoded.frames, audio.frames);
    let start = Instant::now();
    let staged = ImportJob::start(&path, root.path())
        .unwrap()
        .join()
        .unwrap();
    let ready = start.elapsed();
    assert!(!staged.waveform_cache_hit);
    assert_eq!(staged.waveform.frame_count, 60 * 48_000);
    assert_eq!(staged.tempo_bpm, Some(120.0));
    eprintln!("P15 decode={elapsed:?} import to waveform + tempo={ready:?}");
    assert!(elapsed < Duration::from_secs(1));
    assert!(ready < Duration::from_secs(5));
}

/// Nota streams a file of any size (AudioImport.cpp:147).
#[test]
#[ignore = "release-mode import that writes 4.4 GB"]
fn f0903_an_import_past_4_gib_keeps_its_last_frames() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("long.wav");
    let frames = 1_100_000_000_u32;
    let mut header = Vec::new();
    Audio::write_wav_header(&mut header, 192_000, 0, 1).unwrap();
    // 16-bit PCM, silent up to its last four frames.
    header[20..22].copy_from_slice(&1_u16.to_le_bytes());
    header[28..32].copy_from_slice(&384_000_u32.to_le_bytes());
    header[32..36].copy_from_slice(&[2, 0, 16, 0]);
    header[4..8].copy_from_slice(&(36 + frames * 2).to_le_bytes());
    header[40..].copy_from_slice(&(frames * 2).to_le_bytes());
    let mut file = File::create(&path).unwrap();
    file.write_all(&header).unwrap();
    file.set_len(44 + u64::from(frames) * 2).unwrap();
    file.seek(SeekFrom::End(-8)).unwrap();
    for sample in [4096_i16, -8192, 12_288, -16_384] {
        file.write_all(&sample.to_le_bytes()).unwrap();
    }
    drop(file);

    let staged = stage_import(&path, root.path()).unwrap();
    assert_eq!(staged.source.frames, Some(u64::from(frames)));
    let file = File::open(&staged.wav_path).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 80 + u64::from(frames) * 4);
    let mut reader = ndms_media::WavReader::open(file).unwrap();
    assert_eq!(reader.len(), frames as usize);
    let mut tail = [[0.0; 2]; 4];
    reader.read_frames(frames as usize - 4, &mut tail).unwrap();
    assert_eq!(tail.map(|frame| frame[0]), [0.125, -0.25, 0.375, -0.5]);
}

#[test]
fn staging_measures_pitch_and_reclassifies_renamed_audio_on_cache_hits() {
    use ndms_import::{SampleFactSource, SampleKind};
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("plain.wav");
    let frames = (0..96_000)
        .map(|i| {
            let t = i as f64 * std::f64::consts::TAU / 48_000.;
            let tone = [261.626, 329.628, 391.995]
                .map(|hz| (t * hz).sin() as f32 * 0.15)
                .into_iter()
                .sum();
            [tone; 2]
        })
        .collect();
    Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&source)
    .unwrap();
    let plain = stage_import(&source, root.path()).unwrap();
    assert_eq!(plain.facts.key_source, SampleFactSource::Audio);
    assert_eq!(plain.facts.key.unwrap().to_string(), "C");
    let labeled = root.path().join("Loop_120_Am.wav");
    fs::rename(source, &labeled).unwrap();
    let cached = stage_import(&labeled, root.path()).unwrap();
    assert!(cached.waveform_cache_hit);
    assert_eq!(cached.wav_path, plain.wav_path);
    assert_eq!(cached.facts.kind, SampleKind::Loop);
    assert_eq!(cached.facts.key_source, SampleFactSource::Name);
    assert_eq!(cached.facts.adjustments(true, Some((2, false))), (120., 2));
    assert_eq!(ndms_import::sample_analysis_frames(48_000), 2_880_000);
}

#[test]
fn import_shows_only_decoded_mix_peaks_and_keeps_the_stereo_cache_intact() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("asymmetric.wav");
    let count = 32_771;
    let mut audio = Audio {
        sample_rate: 48_000,
        frames: vec![[0.5, -0.5]; count],
    };
    audio.frames[0] = [0.75, 0.25];
    audio.frames[15] = [-0.5, -1.0];
    audio.frames[16] = [0.0, 0.25];
    audio.frames[count - 1] = [1.0; 2];
    audio.write_wav(&source).unwrap();
    let original = fs::read(&source).unwrap();
    for cached in [false, true] {
        let mut partial = false;
        let mut complete = false;
        let staged = ndms_import::stage_import_with_peaks(&source, root.path(), |tick| {
            assert_eq!(tick.source.frames, Some(count as u64));
            assert_eq!(tick.frames_per_peak, count as f64 / 2048.0);
            let end = tick.decoded as usize;
            let ready = (0..2048).take_while(|i| count * i / 2048 < end).count();
            assert_eq!(tick.peaks.len(), ready);
            if end > 16 {
                assert_eq!(tick.peaks[0], [-0.75, 0.5]);
                assert_eq!(tick.peaks[1], [0.0, 0.125]);
                if end < count {
                    partial = true;
                    assert!(tick.peaks[2..].iter().all(|&peak| peak == [0.; 2]));
                } else {
                    complete = true;
                    assert_eq!(tick.peaks[2047], [0.0, 1.0]);
                }
            }
            Ok(())
        })
        .unwrap();
        assert!(partial && complete);
        assert_eq!(staged.waveform_cache_hit, cached);
        assert_eq!(staged.waveform, Waveform::analyze(&audio).unwrap());
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}

#[test]
fn lengthless_import_coalesces_mix_peaks_until_the_final_duration_is_known() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("impulses.mp3");
    let mut data = MP3.to_vec();
    let info = data.windows(4).position(|tag| tag == b"Info").unwrap();
    data[info..info + 4].fill(0);
    fs::write(&source, data).unwrap();
    let audio = decode_with_metadata(&source).unwrap().audio;
    let mut final_count = None;
    ndms_import::stage_import_with_peaks(&source, root.path(), |tick| {
        assert!(tick.peaks.len() <= 2048);
        let width = tick.frames_per_peak as usize;
        let expected = audio.frames[..tick.decoded as usize]
            .chunks(width)
            .map(|frames| {
                frames.iter().fold(
                    [f32::INFINITY, f32::NEG_INFINITY],
                    |[low, high], &[v, _]| [low.min(v), high.max(v)],
                )
            });
        assert!(expected.eq(tick.peaks.iter().copied()));
        if tick.source.frames.is_some() {
            final_count = tick.source.frames;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(final_count, Some(audio.frames.len() as u64));
}

fn wav(declared_riff: u32, declared_data: u32, data: &[u8]) -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend(declared_riff.to_le_bytes());
    bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    bytes.extend(48_000_u32.to_le_bytes());
    bytes.extend(192_000_u32.to_le_bytes());
    bytes.extend(b"\x04\0\x10\0data");
    bytes.extend(declared_data.to_le_bytes());
    bytes.extend(data);
    bytes
}

// Nota keeps every whole frame that its WAV reader returns before the end of the file and does
// not look at the RIFF length (AudioImport.cpp 147-192, WavCodec.cpp 39-83).
#[test]
fn cut_or_mislabelled_wav_imports_its_complete_frames() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let path = root.path().join("take.wav");
    let data = (0..40_000_u16)
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let size = data.len() as u32;
    fs::write(&path, wav(size + 36, size, &data)).unwrap();
    let whole = decode_with_metadata(&path).unwrap().audio.frames;
    let mut trailing = data.clone();
    trailing.extend(b"junk after the audio");
    for (label, bytes, frames) in [
        ("cut", wav(size + 36, size, &data[..60_003]), 15_000),
        (
            "one byte short",
            wav(size + 36, size, &data[..79_999]),
            19_999,
        ),
        ("recorder", wav(u32::MAX, u32::MAX, &data), 20_000),
        ("trailing bytes", wav(size + 36, size, &trailing), 20_000),
        ("partial frame", wav(size + 38, size + 2, &trailing), 20_000),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(decode(&path).is_err(), "{label}: project audio stays exact");
        let mut ticks = Vec::new();
        let staged = stage_import_with_progress(&path, &stage, |source, decoded| {
            ticks.push((source.frames, decoded));
            Ok(())
        })
        .unwrap_or_else(|error| panic!("{label}: {error}"));
        assert_eq!(staged.source.frames, Some(frames), "{label}");
        assert_eq!(ticks.last(), Some(&(Some(frames), frames)), "{label}");
        assert_eq!(staged.waveform.frame_count, frames, "{label}");
        let staged = decode(&staged.wav_path).unwrap().0;
        assert_eq!(staged.frames, whole[..frames as usize], "{label}");
        let preview = ndms_import::decode_preview(&path, 20_000, || false).unwrap();
        assert_eq!(preview.audio.frames, staged.frames, "{label}");
        assert_eq!(preview.metadata.frames, Some(frames), "{label}");
        let (summary, head) = ndms_import::inspect_sample(&path, || false).unwrap();
        assert_eq!(summary.duration, frames as f64 / 48_000.0, "{label}");
        assert_eq!(head.frames, staged.frames, "{label}");
        let table = ndms_import::aurora::read_wavetable(&path);
        assert!(table.is_ok(), "{label}");
        let mut windows = Preview::open_import(&path).unwrap();
        assert_eq!(
            windows.read_frames(14_990, 6_000).unwrap(),
            whole[14_990..frames as usize],
            "{label}"
        );
    }
    let before = fs::read_dir(&stage).unwrap().count();
    for (label, bytes) in [
        ("header only", wav(size + 36, size, &[])),
        ("less than one frame", wav(size + 36, size, &data[..3])),
        ("no data chunk", wav(size + 36, size, &[])[..36].to_vec()),
        (
            "no fmt chunk",
            b"RIFF\xff\0\0\0WAVEdata\x04\0\0\0\0\0\0\0".to_vec(),
        ),
        ("tiny RIFF length", wav(0, size, &data)),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(stage_import(&path, &stage).is_err(), "{label}");
    }
    assert_eq!(fs::read_dir(&stage).unwrap().count(), before);
}

#[test]
fn cut_flac_and_mp3_import_the_frames_before_the_cut() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("staging");
    fs::create_dir(&stage).unwrap();
    let path = root.path().join("take");
    for (bytes, cut) in [(FLAC, 5), (MP3, 128), (MP3, 1400)] {
        fs::write(&path, bytes).unwrap();
        let whole = decode_with_metadata(&path).unwrap().audio.frames;
        fs::write(&path, &bytes[..bytes.len() - cut]).unwrap();
        let staged = stage_import(&path, &stage).unwrap();
        let frames = staged.source.frames.unwrap();
        assert!((1..whole.len() as u64).contains(&frames), "{frames}");
        assert_eq!(staged.waveform.frame_count, frames);
        let audio = decode(&staged.wav_path).unwrap().0;
        assert_eq!(audio.frames, whole[..frames as usize]);
        let head = ndms_import::decode_preview(&path, whole.len(), || false).unwrap();
        assert_eq!(head.audio.frames, audio.frames);
    }
}

#[test]
fn converting_keeps_the_readable_frames_within_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cut.flac");
    fs::write(&source, &FLAC[..FLAC.len() - 5]).unwrap();
    let convert = |max_frames, cancelled: bool| {
        let path = dir.path().join("out.wav");
        let mut out = File::create(&path).unwrap();
        let source = File::open(&source).unwrap();
        ndms_import::convert_to_wav(source, &mut out, max_frames, || cancelled)
            .map(|metadata| (metadata, Audio::read(&path).unwrap()))
    };
    let (metadata, audio) = convert(4608, false).unwrap();
    assert_eq!(metadata.frames, Some(4608));
    assert_eq!(audio.frames.len(), 4608);
    assert_eq!(audio.sample_rate, metadata.sample_rate);
    let path = dir.path().join("whole.flac");
    fs::write(&path, FLAC).unwrap();
    let whole = decode(&path).unwrap().0;
    assert_eq!(audio.frames, whole.frames[..4608]);
    assert!(matches!(convert(4607, false), Err(ImportError::TooLarge)));
    assert!(convert(4608, true).is_err());
}
