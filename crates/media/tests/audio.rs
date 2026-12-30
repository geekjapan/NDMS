// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_media::{Audio, MediaError, OutputFormat, WavEncoding, WavReader};

fn chunk(wave: &mut Vec<u8>, tag: &[u8; 4], bytes: &[u8]) {
    wave.extend(tag);
    wave.extend((bytes.len() as u32).to_le_bytes());
    wave.extend(bytes);
    if !bytes.len().is_multiple_of(2) {
        wave.push(0);
    }
}

fn fixture(tag: u16, channels: u16, bits: u16, data: &[u8]) -> Vec<u8> {
    let mut wave = b"RIFF\0\0\0\0WAVE".to_vec();
    let mut format = Vec::new();
    let align = channels * (bits / 8);
    format.extend(tag.to_le_bytes());
    format.extend(channels.to_le_bytes());
    format.extend(48000_u32.to_le_bytes());
    format.extend((48000 * u32::from(align)).to_le_bytes());
    format.extend(align.to_le_bytes());
    format.extend(bits.to_le_bytes());
    if tag == 0xfffe {
        format.extend(22_u16.to_le_bytes());
        format.extend(bits.to_le_bytes());
        format.extend(3_u32.to_le_bytes());
        format.extend([1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
    }
    chunk(&mut wave, b"fmt ", &format);
    chunk(&mut wave, b"JUNK", &[83]);
    chunk(&mut wave, b"data", data);
    set_riff_size(&mut wave);
    wave
}

fn set_riff_size(wave: &mut [u8]) {
    let riff_size = (wave.len() as u32) - 8;
    wave[4..8].copy_from_slice(&riff_size.to_le_bytes());
}

#[test]
fn decodes_integer_and_ieee_samples_with_padding() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("format.wav");
    for (tag, channels, bits, data, expected) in [
        (1, 2, 8, vec![0, 255], [-1.0, 127.0 / 128.0]),
        (0xfffe, 2, 8, vec![128, 192], [0.0, 0.5]),
        (1, 1, 16, vec![0, 128], [-1.0, -1.0]),
        (1, 1, 24, vec![0, 0, 192], [-0.5, -0.5]),
        (1, 2, 24, vec![0, 0, 64, 0, 0, 128], [0.5, -1.0]),
        (1, 2, 32, vec![0, 0, 0, 128, 0, 0, 0, 64], [-1.0, 0.5]),
        (0xfffe, 2, 24, vec![0, 0, 64, 0, 0, 128], [0.5, -1.0]),
        (3, 1, 32, 1.5f32.to_le_bytes().to_vec(), [1.5, 1.5]),
        (3, 1, 64, 1.5f64.to_le_bytes().to_vec(), [1.5, 1.5]),
    ] {
        fs::write(&path, fixture(tag, channels, bits, &data)).unwrap();
        let reader = WavReader::open(fs::File::open(&path).unwrap()).unwrap();
        let encoding = match (tag, bits) {
            (_, 8) => WavEncoding::Pcm8,
            (3, 32) => WavEncoding::Float32,
            (3, 64) => WavEncoding::Float64,
            (_, 16) => WavEncoding::Pcm16,
            (_, 24) => WavEncoding::Pcm24,
            (_, 32) => WavEncoding::Pcm32,
            _ => unreachable!(),
        };
        assert_eq!(reader.encoding(), encoding);
        let (audio, original_channels) = Audio::read_with_channels(&path).unwrap();
        assert_eq!(original_channels, channels);
        assert_eq!(audio.sample_rate, 48000);
        assert_eq!(audio.frames, [expected]);
    }
}

#[test]
fn reads_unsigned_pcm8_and_float64_with_padding_and_range_seeks() {
    let samples = [-1.0_f64, 0.0, 127.0 / 128.0];
    let doubles = samples
        .into_iter()
        .flat_map(f64::to_le_bytes)
        .collect::<Vec<_>>();
    for (tag, bits, data) in [(1, 8, &[0, 128, 255][..]), (3, 64, doubles.as_slice())] {
        let bytes = fixture(tag, 1, bits, data);
        let expected = samples.map(|value| [value as f32; 2]);
        let (audio, channels) = Audio::read_wav_bytes_with_decoded_limit(&bytes, 12).unwrap();
        assert_eq!(channels, 1);
        assert_eq!(audio.frames, expected);
        assert!(matches!(
            Audio::read_wav_bytes_with_decoded_limit(&bytes, 11),
            Err(MediaError::TooLarge)
        ));
        let mut file = tempfile::tempfile().unwrap();
        std::io::Write::write_all(&mut file, &bytes).unwrap();
        let mut reader = WavReader::open(file).unwrap();
        let mut out = [[0.; 2]; 2];
        assert_eq!(reader.read_frames(1, &mut out).unwrap(), 2);
        assert_eq!(out, expected[1..]);
    }
    for value in [f64::INFINITY, f64::NAN, f64::MAX] {
        let bytes = fixture(3, 1, 64, &value.to_le_bytes());
        assert!(matches!(
            Audio::read_wav_bytes_with_decoded_limit(&bytes, 4),
            Err(MediaError::NonFiniteSample {
                frame: 0,
                channel: 0
            })
        ));
    }
}

#[test]
fn reads_nota_kit_wav_without_final_data_pad_but_rejects_missing_audio() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Closed Hat.wav");
    let mut bytes = fixture(1, 1, 24, &[0, 0, 192]);
    bytes.pop();
    set_riff_size(&mut bytes);
    fs::write(&path, &bytes).unwrap();
    assert_eq!(Audio::read(&path).unwrap().frames, [[-0.5; 2]]);
    let mut trailing = bytes.clone();
    chunk(&mut trailing, b"JUNK", &[0]);
    set_riff_size(&mut trailing);
    fs::write(&path, trailing).unwrap();
    assert!(Audio::read(&path).is_err());
    bytes.pop();
    set_riff_size(&mut bytes);
    fs::write(&path, &bytes).unwrap();
    assert!(Audio::read(&path).is_err());
}

#[test]
fn reads_wav_ranges_and_bounds_full_decode_by_source_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("range.wav");
    let data = (0..5000_i16).flat_map(i16::to_le_bytes).collect::<Vec<_>>();
    fs::write(&path, fixture(1, 1, 16, &data)).unwrap();
    let file = fs::File::open(&path).unwrap();
    assert!(matches!(
        Audio::read_wav_file_with_decoded_limit(&file, Some(19_999)),
        Err(MediaError::TooLarge)
    ));
    let (full, channels) = Audio::read_wav_file_with_decoded_limit(&file, Some(20_000)).unwrap();
    let mut reader = WavReader::open(file).unwrap();
    assert_eq!(reader.channels(), channels);
    assert_eq!(reader.sample_rate(), full.sample_rate);
    assert_eq!(reader.len(), full.frames.len());
    let untouched = [f32::MAX; 2];
    let mut output = vec![untouched; 4902];
    assert_eq!(reader.read_frames(100, &mut output).unwrap(), 4900);
    assert_eq!(&output[..4900], &full.frames[100..]);
    assert_eq!(&output[4900..], &[untouched; 2]);
    assert_eq!(reader.read_frames(usize::MAX, &mut output).unwrap(), 0);
    assert_eq!(reader.read_frames(40, &mut output[..2]).unwrap(), 2);
    assert_eq!(&output[..2], &full.frames[40..42]);
}

#[test]
fn rejects_bad_riff_chunks_invalid_metadata_and_nonfinite_samples() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("bad.wav");
    let good = fixture(1, 2, 16, &[0; 4]);
    let mut bytes = good.clone();
    bytes[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    fs::write(&path, bytes).unwrap();
    assert!(matches!(Audio::read(&path), Err(MediaError::InvalidWav(_))));
    for prefix_len in 0..good.len() {
        fs::write(&path, &good[..prefix_len]).unwrap();
        assert!(Audio::read(&path).is_err(), "accepted {prefix_len} bytes");
    }
    for (offset, byte) in [(28, 1), (32, 0), (40, 255), (50, 255)] {
        let mut bytes = good.clone();
        bytes[offset] = byte;
        fs::write(&path, bytes).unwrap();
        assert!(
            Audio::read(&path).is_err(),
            "accepted edit at byte {offset}"
        );
    }
    for bytes in [
        fixture(1, 2, 16, &[0; 3]),
        // dr_wav takes 1 to 256 channels.
        fixture(1, 0, 16, &[]),
        fixture(1, 257, 8, &[0; 257]),
        fixture(3, 2, 24, &[0; 6]),
    ] {
        fs::write(&path, bytes).unwrap();
        assert!(Audio::read(&path).is_err());
    }
    let mut duplicate = good;
    chunk(&mut duplicate, b"data", &[]);
    set_riff_size(&mut duplicate);
    fs::write(&path, duplicate).unwrap();
    assert!(matches!(Audio::read(&path), Err(MediaError::InvalidWav(_))));

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let samples = [0.0f32.to_le_bytes(), bad.to_le_bytes()].concat();
        fs::write(&path, fixture(3, 2, 32, &samples)).unwrap();
        assert!(matches!(
            Audio::read(&path),
            Err(MediaError::NonFiniteSample {
                frame: 0,
                channel: 1
            })
        ));
    }
}

#[test]
fn writes_interleaved_float_and_quantized_pcm_without_clobbering() {
    let temp = tempfile::tempdir().unwrap();
    let float = temp.path().join("float.wav");
    let raw = temp.path().join("float.f32le");
    let pcm = temp.path().join("pcm.wav");
    let audio = Audio {
        sample_rate: 44100,
        frames: vec![[1.5, -2.0], [-0.0, 0.25]],
    };
    audio.write_wav(&float).unwrap();
    audio.write_f32le(&raw).unwrap();
    audio.write_pcm16(&pcm).unwrap();
    let float_bytes = fs::read(&float).unwrap();
    let raw_bytes = fs::read(&raw).unwrap();
    let pcm_bytes = fs::read(&pcm).unwrap();
    assert_eq!(float_bytes.len(), 60);
    assert_eq!(&float_bytes[20..24], &[3, 0, 2, 0]);
    assert_eq!(&float_bytes[44..], raw_bytes);
    assert_eq!(
        raw_bytes,
        audio
            .frames
            .iter()
            .flatten()
            .flat_map(|s| s.to_le_bytes())
            .collect::<Vec<_>>()
    );
    let reread = Audio::read(&float).unwrap();
    assert_eq!(reread.sample_rate, 44100);
    assert_eq!(reread.frames[1][0].to_bits(), (-0.0f32).to_bits());
    assert_eq!(&pcm_bytes[20..24], &[1, 0, 2, 0]);
    assert_eq!(&pcm_bytes[44..], &[255, 127, 1, 128, 0, 0, 0, 32]);
    assert_eq!(Audio::read(&pcm).unwrap().frames.len(), 2);

    let streamed = temp.path().join("streamed");
    for (path, before, result, format) in [
        (
            float.clone(),
            float_bytes,
            audio.write_wav(&float),
            OutputFormat::Wav,
        ),
        (
            raw.clone(),
            raw_bytes,
            audio.write_f32le(&raw),
            OutputFormat::F32le,
        ),
        (
            pcm.clone(),
            pcm_bytes,
            audio.write_pcm16(&pcm),
            OutputFormat::Pcm16,
        ),
    ] {
        assert!(
            matches!(result, Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
        );
        let write_frames = |path: &Path| {
            Audio::write_frames(
                path,
                audio.sample_rate,
                audio.frames.len(),
                format,
                audio.frames.iter().copied(),
            )
        };
        assert!(
            matches!(write_frames(&path), Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        write_frames(&streamed).unwrap();
        assert_eq!(fs::read(&streamed).unwrap(), before);
        fs::remove_file(&streamed).unwrap();
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 3);
}

#[test]
fn normalizes_mono_pcm16_to_mono_float_wav() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input.wav");
    let output = temp.path().join("normalized.wav");
    fs::write(&input, fixture(1, 1, 16, &[0, 64, 0, 128])).unwrap();
    let (mut audio, channels) = Audio::read_with_channels(&input).unwrap();
    assert_eq!(channels, 1);
    audio.frames[0][1] = 0.25;
    assert!(matches!(
        audio.write_wav_with_channels(&output, 3),
        Err(MediaError::UnsupportedWav(_))
    ));
    assert!(!output.exists());
    audio.write_wav_with_channels(&output, channels).unwrap();

    let samples = [0.5_f32.to_le_bytes(), (-1.0_f32).to_le_bytes()].concat();
    let mut expected = fixture(3, 1, 32, &samples);
    expected.drain(36..46);
    set_riff_size(&mut expected);
    assert_eq!(fs::read(&output).unwrap(), expected);
    let (read, channels) = Audio::read_with_channels(&output).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(read.frames, [[0.5, 0.5], [-1.0, -1.0]]);
    assert!(
        matches!(audio.write_wav_with_channels(&output, 1), Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(&output).unwrap(), expected);
}

#[test]
fn streamed_audio_is_published_only_after_complete_validation() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("stream.wav");
    for format in [OutputFormat::Wav, OutputFormat::Pcm16, OutputFormat::F32le] {
        for (count, frames) in [(2, vec![[0.0; 2]]), (1, vec![[0.0; 2]; 2])] {
            assert!(matches!(
                Audio::write_frames(&path, 48000, count, format, frames),
                Err(MediaError::FrameCountMismatch)
            ));
        }
        assert!(matches!(
            Audio::write_frames(&path, 48000, 2, format, [[0.0; 2], [f32::NAN, 0.0]]),
            Err(MediaError::NonFiniteSample {
                frame: 1,
                channel: 0
            })
        ));
        assert!(matches!(
            Audio::write_frames(&path, 0, 0, format, []),
            Err(MediaError::InvalidSampleRate(0))
        ));
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }
    for format in [OutputFormat::Wav, OutputFormat::Pcm16] {
        assert!(matches!(
            Audio::write_frames(&path, 48000, u32::MAX as usize, format, []),
            Err(MediaError::TooLarge)
        ));
        assert!(matches!(
            Audio::write_frames(&path, u32::MAX, 0, format, []),
            Err(MediaError::InvalidSampleRate(u32::MAX))
        ));
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);

    let frames = (0..9000).map(|i| [i as f32 / 9000.0, -0.5]);
    Audio::write_wav_frames(&path, 48000, 9000, frames.clone()).unwrap();
    assert!(Audio::read(&path).unwrap().frames.into_iter().eq(frames));
}

#[test]
fn concurrent_outputs_do_not_replace_each_other() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("same.wav");
    let barrier = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let write = |value| {
            let samples = std::iter::once_with(|| {
                barrier.wait();
                [value; 2]
            });
            (value, Audio::write_wav_frames(&path, 48000, 1, samples))
        };
        let first = scope.spawn(move || write(0.25));
        let second = scope.spawn(move || write(-0.5));
        [first.join().unwrap(), second.join().unwrap()]
    });
    let winners = results
        .iter()
        .filter(|(_, result)| result.is_ok())
        .collect::<Vec<_>>();
    assert_eq!(winners.len(), 1);
    assert_eq!(Audio::read(&path).unwrap().frames, [[winners[0].0; 2]]);
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn resamples_duration_alignment_passband_and_stopband() {
    let audio = Audio {
        sample_rate: 48000,
        frames: (0..4800)
            .map(|index| {
                let t = std::f64::consts::TAU * f64::from(index) / 48000.0;
                [(t * 1000.0).sin() as f32, (t * 18000.0).sin() as f32]
            })
            .collect(),
    };
    assert_eq!(audio.resample(48000).unwrap().frames, audio.frames);
    assert!(matches!(
        audio.resample(0),
        Err(MediaError::InvalidSampleRate(0))
    ));
    let converted = audio.resample(16000).unwrap();
    assert_eq!(converted.sample_rate, 16000);
    assert_eq!(converted.frames.len(), 1600);
    for (index, &[left, right]) in converted.frames.iter().enumerate().skip(100).take(1400) {
        assert!((left - audio.frames[index * 3][0]).abs() < 0.0002);
        assert!(right.abs() < 0.0002);
    }
    let audio = Audio {
        sample_rate: 44100,
        frames: vec![[0.25, -0.5]; 441],
    };
    let converted = audio.resample(96000).unwrap();
    assert_eq!(converted.frames.len(), 960);
    assert!(converted.frames.iter().all(|&frame| frame == [0.25, -0.5]));
}

#[test]
fn pinned_nota_evidence_matches_all_frames() {
    let evidence = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference");
    let impulse = Audio::read(&evidence.join("impulse.wav")).unwrap();
    let saved_path = evidence.join("source.nota/samples/ff47098beae0010816e782aa79c123ed.wav");
    let saved = Audio::read(&saved_path).unwrap();
    assert_eq!(impulse.sample_rate, 48000);
    assert_eq!(saved.sample_rate, 48000);
    assert_eq!(impulse.frames.len(), 4800);
    assert_eq!(saved.frames, impulse.frames);
    for (index, frame) in saved.frames.iter().copied().enumerate() {
        let expected = match index {
            257 => [0.5, 0.0],
            513 => [0.0, -0.25],
            _ => [0.0; 2],
        };
        assert_eq!(frame, expected);
    }
    let temp = tempfile::tempdir().unwrap();
    let written = temp.path().join("saved.wav");
    saved.write_wav(&written).unwrap();
    let original_bytes = fs::read(saved_path).unwrap();
    assert_eq!(fs::read(written).unwrap(), original_bytes);
    let normalized = temp.path().join("normalized.wav");
    impulse.write_wav_with_channels(&normalized, 2).unwrap();
    assert_eq!(fs::read(normalized).unwrap(), original_bytes);

    let expected = fs::read(evidence.join("offline128.f32le")).unwrap();
    let mut comparison = saved;
    for sample in comparison.frames.iter_mut().flatten() {
        *sample *= std::f32::consts::FRAC_1_SQRT_2 * 0.5;
    }
    comparison.frames.resize(8192, [0.0; 2]);
    let written = temp.path().join("comparison.f32le");
    comparison.write_f32le(&written).unwrap();
    let actual = fs::read(written).unwrap();
    assert_eq!(expected.len(), actual.len());
    let samples = |bytes: &[u8; 4]| f32::from_le_bytes(*bytes);
    for (left, right) in actual
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0)
    {
        assert!((samples(left) - samples(right)).abs() <= 1e-6);
    }
}

#[test]
fn file_handle_reads_from_the_start_and_streaming_writer_matches_standalone_output() {
    use std::io::{Seek, SeekFrom};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("sample.wav");
    let audio = Audio {
        sample_rate: 48000,
        frames: vec![[0.25, -0.5], [0.0, 0.125]],
    };
    for channels in [1, 2] {
        if path.exists() {
            fs::remove_file(&path).unwrap();
        }
        audio.write_wav_with_channels(&path, channels).unwrap();
        let mut streamed = Vec::new();
        audio.write_wav_to(&mut streamed, channels).unwrap();
        assert_eq!(streamed, fs::read(&path).unwrap());

        let mut opened = fs::File::open(&path).unwrap();
        opened.seek(SeekFrom::End(0)).unwrap();
        let (decoded, native_channels) = Audio::read_wav_file(&opened).unwrap();
        assert_eq!(native_channels, channels);
        assert_eq!(decoded.sample_rate, 48_000);
        for (actual, expected) in decoded.frames.iter().zip(&audio.frames) {
            let expected = if channels == 1 {
                [expected[0]; 2]
            } else {
                *expected
            };
            assert_eq!(*actual, expected);
        }
    }
}

#[test]
fn f0903_speaker_positions_do_not_have_to_match_the_channels() {
    // dr_wav reads the mask and never checks it (WavCodec.cpp:50 takes the channel count).
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("mask.wav");
    fs::write(&path, fixture(0xfffe, 3, 8, &[192, 64, 255])).unwrap();
    let (audio, channels) = Audio::read_with_channels(&path).unwrap();
    assert_eq!((audio.frames.as_slice(), channels), (&[[0.5, -0.5]][..], 2));
}

#[test]
fn f0903_write_wav_header_uses_rf64_past_the_riff_limit() {
    use std::io::{Seek, SeekFrom, Write};

    // Nota streams audio of any length (AudioImport.cpp:147).
    let frames = 1_100_000_000_usize;
    let mut header = Vec::new();
    Audio::write_wav_header(&mut header, 48_000, frames, 1).unwrap();
    assert_eq!((&header[..4], header.len()), (&b"RF64"[..], 80));

    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&header).unwrap();
    file.set_len(80 + frames as u64 * 4).unwrap();
    file.seek(SeekFrom::End(-16)).unwrap();
    for sample in [0.125_f32, -0.25, 0.375, -0.5] {
        file.write_all(&sample.to_le_bytes()).unwrap();
    }
    let mut reader = WavReader::open(file).unwrap();
    assert_eq!(
        (reader.sample_rate(), reader.channels(), reader.len()),
        (48_000, 1, frames)
    );
    let mut tail = [[0.0; 2]; 4];
    assert_eq!(reader.read_frames(frames - 4, &mut tail).unwrap(), 4);
    assert_eq!(tail.map(|frame| frame[0]), [0.125, -0.25, 0.375, -0.5]);
}
