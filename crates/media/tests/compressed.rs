// SPDX-License-Identifier: AGPL-3.0-only
//! The compressed WAV kinds that Nota reads through dr_wav (WavCodec.cpp:42-78).

use std::io::Write;

use ndms_media::{Audio, MediaError, WavEncoding, WavReader};

mod compressed_data;
use compressed_data::*;

const MS_COEFFICIENTS: [i16; 14] = [
    256, 0, 512, -256, 0, 0, 192, 64, 240, 0, 460, -208, 392, -232,
];

fn chunk(wave: &mut Vec<u8>, tag: &[u8; 4], bytes: &[u8]) {
    wave.extend(tag);
    wave.extend((bytes.len() as u32).to_le_bytes());
    wave.extend(bytes);
    if !bytes.len().is_multiple_of(2) {
        wave.push(0);
    }
}

fn format(tag: u16, channels: u16, bits: u16, align: u16, extra: &[u8]) -> Vec<u8> {
    let mut format = Vec::new();
    for value in [tag, channels] {
        format.extend(value.to_le_bytes());
    }
    format.extend(8000_u32.to_le_bytes());
    format.extend((8000 * u32::from(align)).to_le_bytes());
    for value in [align, bits, extra.len() as u16] {
        format.extend(value.to_le_bytes());
    }
    format.extend(extra);
    format
}

fn wave(format: &[u8], fact: Option<u32>, data: &[u8]) -> Vec<u8> {
    let mut wave = b"RIFF\0\0\0\0WAVE".to_vec();
    chunk(&mut wave, b"fmt ", format);
    if let Some(frames) = fact {
        chunk(&mut wave, b"fact", &frames.to_le_bytes());
    }
    chunk(&mut wave, b"data", data);
    let size = wave.len() as u32 - 8;
    wave[4..8].copy_from_slice(&size.to_le_bytes());
    wave
}

fn ima(channels: u16, align: u16, data: &[u8]) -> Vec<u8> {
    let frames = (align - 4 * channels) * 2 / channels + 1;
    let format = format(0x11, channels, 4, align, &frames.to_le_bytes());
    wave(&format, None, data)
}

fn microsoft(channels: u16, align: u16, fact: Option<u32>, data: &[u8]) -> Vec<u8> {
    let frames = (align - 7 * channels) * 2 / channels + 2;
    let mut extra = [frames, 7].map(u16::to_le_bytes).concat();
    extra.extend(MS_COEFFICIENTS.map(i16::to_le_bytes).concat());
    wave(&format(2, channels, 4, align, &extra), fact, data)
}

fn reader(bytes: &[u8]) -> Result<WavReader, MediaError> {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    WavReader::open(file)
}

fn import(bytes: &[u8]) -> Result<WavReader, MediaError> {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(bytes).unwrap();
    WavReader::open_import(file, false)
}

fn read(bytes: &[u8]) -> Result<Vec<[i16; 2]>, MediaError> {
    let (audio, _) = Audio::read_wav_bytes_with_decoded_limit(bytes, 1 << 20)?;
    let whole = |value: f32| (value * 32768.0) as i16;
    Ok(audio.frames.iter().map(|frame| frame.map(whole)).collect())
}

/// Reading from any frame gives what reading from the start gives there.
fn check_seeks(bytes: &[u8]) {
    let (audio, _) = Audio::read_wav_bytes_with_decoded_limit(bytes, 1 << 20).unwrap();
    let mut reader = reader(bytes).unwrap();
    assert_eq!(reader.len(), audio.frames.len());
    for start in (0..=audio.frames.len()).rev() {
        for length in [1, 7, 70] {
            let mut part = vec![[9.0; 2]; length];
            let count = reader.read_frames(start, &mut part).unwrap();
            assert_eq!(count, length.min(audio.frames.len() - start));
            assert_eq!(part[..count], audio.frames[start..start + count]);
            assert!(part[count..].iter().all(|frame| *frame == [9.0; 2]));
        }
    }
}

#[test]
fn a_law_and_mu_law_decode_every_code() {
    let codes: Vec<u8> = (0..=255).collect();
    for (tag, encoding, negative) in [
        (6, WavEncoding::ALaw, A_LAW),
        (7, WavEncoding::MuLaw, MU_LAW),
    ] {
        let mono = wave(&format(tag, 1, 8, 1, &[]), Some(256), &codes);
        assert_eq!(reader(&mono).unwrap().encoding(), encoding);
        let positive = negative.iter().map(|value| -value);
        let expected: Vec<_> = negative.iter().copied().chain(positive).collect();
        let frames = read(&mono).unwrap();
        assert_eq!(frames.len(), 256);
        assert!(frames.iter().zip(&expected).all(|(a, b)| *a == [*b; 2]));
        check_seeks(&mono);
        let stereo = wave(&format(tag, 2, 8, 2, &[]), None, &codes);
        let pairs: Vec<_> = expected.as_chunks::<2>().0.to_vec();
        assert_eq!(read(&stereo).unwrap(), pairs);
    }
}

#[test]
fn ima_adpcm_decodes_each_block_and_seeks() {
    let mono = ima(1, 32, IMA_MONO);
    assert_eq!(reader(&mono).unwrap().encoding(), WavEncoding::ImaAdpcm);
    assert_eq!(read(&mono).unwrap(), IMA_FRAMES.map(|[left, _]| [left; 2]));
    check_seeks(&mono);
    let stereo = ima(2, 64, IMA_STEREO);
    assert_eq!(read(&stereo).unwrap(), IMA_FRAMES);
    check_seeks(&stereo);
    // A last block that was cut after a whole group still plays.
    let cut = ima(2, 64, &IMA_STEREO[..64 + 24]);
    assert_eq!(read(&cut).unwrap(), IMA_FRAMES[..57 + 17]);
    check_seeks(&cut);
}

#[test]
fn microsoft_adpcm_decodes_each_block_and_takes_its_length_from_the_fact_chunk() {
    // ffmpeg rounds the prediction toward zero, the file format rounds it down.
    let close = |frames: &[[i16; 2]], expected: &[[i16; 2]]| {
        assert_eq!(frames.len(), expected.len());
        for (index, (frame, expected)) in frames.iter().zip(expected).enumerate() {
            for (a, b) in frame.iter().zip(expected) {
                assert!(a.abs_diff(*b) <= 4, "{index}: {a} for {b}");
            }
        }
    };
    let mono = microsoft(1, 32, None, MS_MONO);
    assert_eq!(reader(&mono).unwrap().encoding(), WavEncoding::MsAdpcm);
    let left = MS_FRAMES.map(|[left, _]| [left; 2]);
    close(&read(&mono).unwrap(), &left);
    check_seeks(&mono);
    let stereo = microsoft(2, 64, None, MS_STEREO);
    close(&read(&stereo).unwrap(), &MS_FRAMES);
    check_seeks(&stereo);
    let exact = microsoft(2, 64, Some(100), MS_STEREO);
    close(&read(&exact).unwrap(), &MS_FRAMES[..100]);
    check_seeks(&exact);
}

#[test]
fn damaged_compressed_files_are_refused() {
    let refused = |bytes: &[u8]| {
        assert!(matches!(
            read(bytes),
            Err(MediaError::InvalidWav(_) | MediaError::UnsupportedWav(_))
        ));
    };
    let mut index = IMA_MONO.to_vec();
    index[2] = 89;
    refused(&ima(1, 32, &index));
    refused(&ima(2, 60, &IMA_STEREO[..60]));
    refused(&wave(&format(0x11, 1, 3, 32, &[]), None, IMA_MONO));
    let headless = wave(&format(0x11, 1, 4, 32, &[]), None, &IMA_MONO[..3]);
    assert!(read(&headless).unwrap().is_empty());
    let mut predictor = MS_MONO.to_vec();
    predictor[0] = 7;
    refused(&microsoft(1, 32, None, &predictor));
    refused(&wave(&format(2, 1, 4, 6, &[]), None, MS_MONO));
    refused(&wave(&format(6, 1, 16, 2, &[]), None, MS_MONO));
    let limit = (IMA_FRAMES.len() * 8 - 1) as u64;
    assert!(matches!(
        Audio::read_wav_bytes_with_decoded_limit(&ima(2, 64, IMA_STEREO), limit),
        Err(MediaError::TooLarge)
    ));
}

/// The importer takes what a cut file still holds, here up to the last whole group of a block.
#[test]
fn a_cut_compressed_import_keeps_the_frames_before_the_cut() {
    let whole = |frames: Vec<[f32; 2]>| -> Vec<[i16; 2]> {
        let whole = |value: f32| (value * 32768.0) as i16;
        frames.into_iter().map(|frame| frame.map(whole)).collect()
    };
    let stereo = ima(2, 64, IMA_STEREO);
    let cut = &stereo[..stereo.len() - (IMA_STEREO.len() - 64 - 26)];
    assert!(reader(cut).is_err());
    let mut import_reader = import(cut).unwrap();
    assert_eq!(import_reader.declared_len(), IMA_FRAMES.len());
    assert_eq!(import_reader.len(), 57 + 17);
    let mut frames = vec![[0.0; 2]; 200];
    let count = import_reader.read_frames(0, &mut frames).unwrap();
    frames.truncate(count);
    assert_eq!(whole(frames), IMA_FRAMES[..57 + 17]);

    // The fact chunk still ends a whole Microsoft file early, and a cut one ends sooner.
    let exact = microsoft(2, 64, Some(100), MS_STEREO);
    assert_eq!(import(&exact).unwrap().len(), 100);
    let cut = &exact[..exact.len() - (MS_STEREO.len() - 64)];
    let first = import(cut).unwrap();
    assert_eq!((first.len(), first.declared_len()), (52, 100));

    // The reader for many channels gives the same samples in file order.
    for (bytes, channels) in [(&stereo, 2), (&ima(1, 32, IMA_MONO), 1)] {
        // A frame that does not fit whole is left out.
        let mut interleaved = vec![9.0; 6 * channels - 1];
        let mut pairs = [[0.0; 2]; 5];
        let mut reader = reader(bytes).unwrap();
        let fits = interleaved.len() / channels;
        assert_eq!(reader.read_interleaved(55, &mut interleaved).unwrap(), fits);
        reader.read_frames(55, &mut pairs).unwrap();
        let expected: Vec<_> = pairs.iter().flat_map(|pair| &pair[..channels]).collect();
        assert!(interleaved.iter().zip(expected).all(|(a, b)| a == b));
        assert!(
            interleaved[5 * channels..]
                .iter()
                .all(|value| *value == 9.0)
        );
        assert_eq!(
            reader
                .read_interleaved(usize::MAX, &mut interleaved)
                .unwrap(),
            0
        );
    }
}

#[test]
fn an_rf64_size_table_is_skipped() {
    let data = [0.5_f32, -0.25].map(f32::to_le_bytes).concat();
    let mut sizes = Vec::new();
    for size in [0, data.len() as u64, 2] {
        sizes.extend(size.to_le_bytes());
    }
    // One more chunk with a 64-bit size (EBU Tech 3306), which dr_wav does not look at.
    sizes.extend(1_u32.to_le_bytes());
    sizes.extend(b"levl");
    sizes.extend(0_u64.to_le_bytes());
    let mut bytes = b"RF64\xff\xff\xff\xffWAVE".to_vec();
    chunk(&mut bytes, b"ds64", &sizes);
    chunk(&mut bytes, b"fmt ", &format(3, 1, 32, 4, &[]));
    bytes.extend(b"data\xff\xff\xff\xff");
    bytes.extend(&data);
    let riff = bytes.len() as u64 - 8;
    bytes[20..28].copy_from_slice(&riff.to_le_bytes());
    let (audio, _) = Audio::read_wav_bytes_with_decoded_limit(&bytes, 1 << 20).unwrap();
    assert_eq!(audio.frames, [[0.5; 2], [-0.25; 2]]);
    let mut short = bytes.clone();
    short[16..20].copy_from_slice(&27_u32.to_le_bytes());
    assert!(Audio::read_wav_bytes_with_decoded_limit(&short, 1 << 20).is_err());
    // The importer skips the same table.
    let mut frames = [[0.0; 2]; 3];
    assert_eq!(
        import(&bytes).unwrap().read_frames(0, &mut frames).unwrap(),
        2
    );
    assert_eq!(frames[..2], audio.frames);
    let mut long = bytes;
    long[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(Audio::read_wav_bytes_with_decoded_limit(&long, 1 << 20).is_err());
}

#[test]
fn extreme_codes_stay_within_the_sample_range() {
    for code in 0..=255 {
        let mut loud = [code; 4096];
        loud[..7].copy_from_slice(&[1, 0xff, 0x7f, 0, 0x80, 0xff, 0x7f]);
        assert_eq!(read(&microsoft(1, 4096, None, &loud)).unwrap().len(), 8180);
        loud[..4].copy_from_slice(&[0xff, 0x7f, 88, 0]);
        assert_eq!(read(&ima(1, 4096, &loud)).unwrap().len(), 8185);
    }
}
