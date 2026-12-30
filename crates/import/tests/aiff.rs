// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::{self, File};

use ndms_import::{
    ImportError, InputFormat, Preview, decode_mono_wav_prefix, decode_with_metadata, stage_import,
};
use ndms_media::Audio;

const RATE_44100: [u8; 10] = [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
const RATE_48000: [u8; 10] = [0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0];

fn chunk(file: &mut Vec<u8>, name: &[u8; 4], contents: &[u8]) {
    file.extend_from_slice(name);
    file.extend_from_slice(&(contents.len() as u32).to_be_bytes());
    file.extend_from_slice(contents);
    if !contents.len().is_multiple_of(2) {
        file.push(0);
    }
}

fn aiff(channels: u16, bits: u16, frames: u32, rate: &[u8; 10], data: &[u8]) -> Vec<u8> {
    let mut file = b"FORM\0\0\0\0AIFF".to_vec();
    let mut common = Vec::new();
    common.extend_from_slice(&channels.to_be_bytes());
    common.extend_from_slice(&frames.to_be_bytes());
    common.extend_from_slice(&bits.to_be_bytes());
    common.extend_from_slice(rate);
    chunk(&mut file, b"COMM", &common);
    chunk(&mut file, b"ANNO", b"odd");
    let mut sound = Vec::new();
    sound.extend_from_slice(&4u32.to_be_bytes());
    sound.extend_from_slice(&0u32.to_be_bytes());
    sound.extend_from_slice(&[0x5a; 4]);
    sound.extend_from_slice(data);
    chunk(&mut file, b"SSND", &sound);
    chunk(&mut file, b"NAME", b"synthetic");
    let body_len = (file.len() - 8) as u32;
    file[4..8].copy_from_slice(&body_len.to_be_bytes());
    file
}

#[test]
fn decodes_seeks_and_stages_stereo_aiff_with_exact_pcm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("content.bin");
    let staging = dir.path().join("staging");
    fs::create_dir(&staging).unwrap();

    let mut expected = vec![[0.0; 2]; 9001];
    expected[0] = [0.5, -0.25];
    expected[8191] = [-1.0, 0.75];
    expected[8192] = [0.625, -0.5];
    expected[9000] = [-0.125, 0.25];
    let bytes: Vec<u8> = expected
        .iter()
        .flatten()
        .flat_map(|&sample| ((sample * 32768.0) as i16).to_be_bytes())
        .collect();
    let fixture = aiff(2, 16, 9001, &RATE_48000, &bytes);
    fs::write(&path, &fixture).unwrap();

    let decoded = decode_with_metadata(&path).unwrap();
    assert_eq!(decoded.metadata.format, InputFormat::Aiff);
    assert_eq!(decoded.wav_encoding, None);
    assert_eq!(decoded.metadata.channels, 2);
    assert_eq!(decoded.metadata.sample_rate, 48000);
    assert_eq!(decoded.metadata.frames, Some(9001));
    assert_eq!(decoded.audio.frames, expected);

    let wav = decode_mono_wav_prefix(File::open(&path).unwrap(), 1, 9001 * 4).unwrap();
    let (mono, channels) = Audio::read_wav_bytes_with_decoded_limit(&wav, 9001 * 8).unwrap();
    assert_eq!(channels, 1);
    assert_eq!(mono.sample_rate, 48000);
    assert_eq!(mono.frames.len(), 9001);
    assert_eq!(mono.frames[0], [0.125; 2]);
    assert_eq!(mono.frames[8191], [-0.125; 2]);
    assert_eq!(mono.frames[8192], [0.0625; 2]);
    assert_eq!(mono.frames[9000], [0.0625; 2]);

    let mut preview = Preview::open(&path).unwrap();
    assert_eq!(preview.metadata(), decoded.metadata);
    assert_eq!(preview.read_frames(8999, 50).unwrap(), expected[8999..]);
    assert_eq!(preview.read_frames(8191, 4).unwrap(), expected[8191..8195]);
    assert_eq!(preview.read_frames(0, 2).unwrap(), expected[..2]);
    assert!(preview.read_frames(u64::MAX, 1).unwrap().is_empty());

    let staged = stage_import(&path, &staging).unwrap();
    assert_eq!(staged.source, decoded.metadata);
    assert_eq!(staged.waveform.frame_count, 9001);
    let (wav, channels) = Audio::read_with_channels(&staged.wav_path).unwrap();
    assert_eq!(channels, 2);
    assert_eq!(wav.sample_rate, 48000);
    assert_eq!(wav.frames, expected);
    assert_eq!(
        stage_import(&staged.wav_path, &staging).unwrap().wav_path,
        staged.wav_path
    );
    assert_eq!(fs::read(path).unwrap(), fixture);
}

#[test]
fn decodes_signed_mono_aiff_with_padding_at_multiple_pcm_widths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mono.aif");
    for (bits, data) in [
        (8, &b"\xc0\x40\x80"[..]),
        (24, &b"\xc0\0\0\x40\0\0\x80\0\0"[..]),
        (32, &b"\xc0\0\0\0\x40\0\0\0\x80\0\0\0"[..]),
    ] {
        fs::write(&path, aiff(1, bits, 3, &RATE_44100, data)).unwrap();
        let decoded = decode_with_metadata(&path).unwrap();
        assert_eq!(decoded.metadata.channels, 1);
        assert_eq!(decoded.metadata.sample_rate, 44100);
        assert_eq!(decoded.audio.frames, [[-0.5; 2], [0.5; 2], [-1.0; 2]]);
    }
}

#[test]
fn rejects_invalid_aiff_without_writing_staged_assets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.aiff");
    let stage = dir.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let fixture = aiff(1, 16, 1, &RATE_44100, &[0; 2]);
    let mut truncated = fixture.clone();
    truncated.pop();
    let mut wrong_offset = fixture.clone();
    let sound = wrong_offset
        .windows(4)
        .position(|tag| tag == b"SSND")
        .unwrap();
    wrong_offset[sound + 8..sound + 12].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut oversized_chunk = fixture;
    oversized_chunk[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    for invalid in [
        truncated,
        wrong_offset,
        oversized_chunk,
        // dr_wav takes 1 to 256 channels.
        aiff(0, 16, 1, &RATE_44100, &[]),
        aiff(257, 8, 1, &RATE_44100, &[0; 257]),
        aiff(1, 16, 1, &[0; 10], &[0; 2]),
        aiff(1, 16, 0, &RATE_44100, &[]),
        aiff(1, 16, 2, &RATE_44100, &[0; 2]),
        aiff(1, 16, 1, &RATE_44100, &[0; 3]),
        aiff(1, 64, 1, &RATE_44100, &[0; 8]),
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(matches!(
            decode_with_metadata(&path),
            Err(ImportError::InvalidAudio(_) | ImportError::Unsupported(_))
        ));
        assert!(Preview::open(&path).is_err());
        assert!(stage_import(&path, &stage).is_err());
        assert_eq!(fs::read_dir(&stage).unwrap().count(), 0);
    }
}

#[test]
fn f0903_multichannel_aiff_plays_its_first_two_channels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("surround.aif");
    let bytes: Vec<u8> = (0..300 * 5)
        .flat_map(|i: i16| (i * 20).to_be_bytes())
        .collect();
    fs::write(&path, aiff(5, 16, 300, &RATE_48000, &bytes)).unwrap();
    let decoded = decode_with_metadata(&path).unwrap();
    assert_eq!(decoded.metadata.channels, 2);
    assert_eq!(decoded.metadata.source_channels, 5);
    let expected: Vec<_> = (0..300)
        .map(|i| [i * 100, i * 100 + 20].map(|sample| sample as f32 / 32768.0))
        .collect();
    assert_eq!(decoded.audio.frames, expected);
}
