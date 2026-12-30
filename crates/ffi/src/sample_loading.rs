// SPDX-License-Identifier: AGPL-3.0-only
// ABI signatures follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{collections::HashSet, fs::File, path::Path, sync::Arc};

use ndms_media::{DiskAudio, WavReader};

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, SampleStorage},
};

pub(crate) mod overview;

pub(crate) fn decoded_bytes(frames: usize, channels: u16) -> u64 {
    frames as u64 * u64::from(channels) * size_of::<f32>() as u64
}

pub(crate) const DEFAULT_THRESHOLD: i64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Default)]
#[repr(i32)]
enum Policy {
    #[default]
    Auto = 0,
    Memory = 1,
    Disk = 2,
}

pub(crate) struct SampleLoading {
    policy: Policy,
    threshold: i64,
}

impl Default for SampleLoading {
    fn default() -> Self {
        Self {
            policy: Policy::Auto,
            threshold: DEFAULT_THRESHOLD,
        }
    }
}

impl SampleLoading {
    pub(crate) fn streams(&self, frames: usize, channels: u16) -> bool {
        matches!(self.policy, Policy::Disk)
            || (matches!(self.policy, Policy::Auto)
                && self.threshold > 0
                && decoded_bytes(frames, channels) > self.threshold as u64)
    }

    pub(crate) fn read(
        &self,
        path: &Path,
        resident_only: bool,
    ) -> Result<(SampleStorage, u16), NotaResult> {
        let file = File::open(path).map_err(|_| NotaResult::InvalidArg)?;
        if !resident_only
            && (matches!(self.policy, Policy::Disk)
                || matches!(self.policy, Policy::Auto) && self.threshold > 0)
            && let Ok(reader) =
                WavReader::open_import(file.try_clone().map_err(|_| NotaResult::InvalidArg)?)
        {
            let frames = reader.len();
            let channels = reader.channels();
            if self.streams(frames, reader.source_channels()) {
                let source = Arc::new(DiskAudio::new(reader));
                let overview =
                    overview::Overview::read(&source).map_err(|_| NotaResult::InvalidArg)?;
                return Ok((SampleStorage::Disk(source, Arc::new(overview)), channels));
            }
        }
        let (audio, channels) =
            ndms_import::decode_import(file, usize::MAX).map_err(|_| NotaResult::InvalidArg)?;
        Ok((SampleStorage::Memory(Arc::new(audio)), channels))
    }

    fn set_policy(&mut self, policy: i32) -> Result<(), NotaResult> {
        self.policy = match policy {
            0 => Policy::Auto,
            1 => Policy::Memory,
            2 => Policy::Disk,
            _ => return Err(NotaResult::InvalidArg),
        };
        Ok(())
    }
}

#[derive(Default)]
#[repr(C)]
pub struct NotaStreamingStats {
    active_streams: i32,
    stream_threshold_bytes: i64,
    stream_cache_bytes: i64,
    resident_sample_bytes: i64,
    pages_faulted: i64,
    pages_served_async: i64,
    pages_served_sync: i64,
    rt_underruns: i64,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<NotaStreamingStats>() == 64 && align_of::<NotaStreamingStats>() == 8);
    assert!(offset_of!(NotaStreamingStats, active_streams) == 0);
    assert!(offset_of!(NotaStreamingStats, pages_faulted) == 32);
    assert!(offset_of!(NotaStreamingStats, pages_served_async) == 40);
    assert!(offset_of!(NotaStreamingStats, pages_served_sync) == 48);
    assert!(offset_of!(NotaStreamingStats, resident_sample_bytes) == 24);
    assert!(offset_of!(NotaStreamingStats, rt_underruns) == 56);
    assert!(offset_of!(NotaStreamingStats, stream_cache_bytes) == 16);
    assert!(offset_of!(NotaStreamingStats, stream_threshold_bytes) == 8);
};

fn sample_usage(engine: &Engine) -> (u64, u64) {
    let mut seen = HashSet::new();
    let mut bytes = 0_u64;
    let mut streams = 0_u64;
    let tracks = engine.document().manifest()["tracks"]
        .as_array()
        .into_iter()
        .flatten();
    for track in tracks {
        let samples = ["audioClips", "takes"]
            .into_iter()
            .flat_map(|field| track[field].as_array().into_iter().flatten())
            .chain(
                track["sessionSlots"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|slot| &slot["audio"]),
            );
        for path in samples.filter_map(|row| row["sample"].as_str()) {
            if let Some(sample) = engine.sample_by_path(Path::new(path))
                && seen.insert(sample.id)
            {
                bytes = bytes.saturating_add(sample.resident_bytes() as u64);
                streams = streams.saturating_add(u64::from(sample.is_streaming()));
            }
        }
    }
    (bytes, streams)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_sample_is_streaming(handle: *const NotaEngine, sample: i64) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(
            engine
                .sample(sample)
                .is_some_and(|asset| asset.is_streaming()),
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_stream_threshold_bytes(
    handle: *mut NotaEngine,
    bytes: i64,
) -> NotaResult {
    change(handle, |engine| {
        if bytes < 0 {
            return Err(NotaResult::InvalidArg);
        }
        engine.sample_loading.threshold = bytes;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_stream_threshold_bytes(handle: *const NotaEngine) -> i64 {
    access(handle, 0, 0, |engine| engine.sample_loading.threshold)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_sample_load_policy(
    handle: *mut NotaEngine,
    policy: i32,
) -> NotaResult {
    change(handle, |engine| engine.sample_loading.set_policy(policy))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_sample_load_policy(handle: *const NotaEngine) -> i32 {
    access(handle, Policy::Auto as i32, Policy::Auto as i32, |engine| {
        engine.sample_loading.policy as i32
    })
}

/// # Safety
/// A non-null output must point to one writable, aligned `NotaStreamingStats`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_streaming_stats(
    handle: *const NotaEngine,
    out: *mut NotaStreamingStats,
) -> NotaResult {
    if out.is_null() || !out.is_aligned() {
        return NotaResult::InvalidArg;
    }
    access(
        handle,
        NotaResult::InvalidArg,
        NotaResult::Unknown,
        |engine| {
            let (authoring_bytes, active_streams) = sample_usage(engine);
            let graph = engine.graph_streaming_stats();
            let bound = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
            let stats = NotaStreamingStats {
                active_streams: i32::try_from(active_streams).unwrap_or(i32::MAX),
                stream_threshold_bytes: engine.sample_loading.threshold,
                resident_sample_bytes: bound(
                    authoring_bytes.saturating_add(graph.resident_sample_bytes),
                ),
                stream_cache_bytes: bound(graph.stream_cache_bytes),
                pages_faulted: bound(graph.pages_faulted),
                pages_served_async: bound(graph.pages_served_async),
                pages_served_sync: bound(graph.pages_served_sync),
                rt_underruns: bound(graph.rt_underruns),
            };
            unsafe { out.write(stats) };
            NotaResult::Ok
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_media::Audio;

    #[test]
    fn compressed_sample_loads_and_saves_by_content_when_streaming_is_requested() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("音声.sample");
        let mut encoder =
            ndms_export::StreamingEncoder::open_flac(&path, 48_000, 16, false).unwrap();
        let frames = [[0.25, -0.25]; 16_385];
        encoder.write(&frames).unwrap();
        encoder.finish().unwrap();

        let mut engine = Engine::new();
        engine.sample_loading.set_policy(2).unwrap();
        let track = engine.add_track().unwrap();
        assert_eq!(engine.add_audio(track, &path, 0.0), Some(0));
        let asset = engine
            .sample_by_path(&path.canonicalize().unwrap())
            .unwrap();
        assert_eq!(asset.frame_count(), frames.len());
        assert_eq!(
            asset.pcm(16_384..16_385).unwrap().as_ref(),
            &frames[16_384..]
        );

        let destination = folder.path().join("normalized.nota");
        ndms_storage::save_as(engine.document(), &destination).unwrap();
        std::fs::remove_file(&path).unwrap();
        let saved = ndms_project::ProjectDocument::open(&destination).unwrap();
        let reference = saved.arrangement_sample_references().next().unwrap();
        assert!(reference.starts_with("samples/") && reference.ends_with(".wav"));
        let sample = saved.resolve_sample(reference).unwrap();
        let (audio, channels) = Audio::read_with_channels(&sample).unwrap();
        assert_eq!(channels, 2);
        assert_eq!(audio.sample_rate, 48_000);
        assert_eq!(audio.frames.as_slice(), &frames);
    }

    // decodeAudioFile keeps what its decoder reads from a file that is cut short (AudioFile.cpp 56-78).
    #[test]
    fn a_cut_wav_or_flac_loads_its_readable_frames() {
        let folder = tempfile::tempdir().unwrap();
        let frames: Vec<_> = (0..20_000)
            .map(|i| [(i as f32 * 0.05).sin() * 0.5; 2])
            .collect();
        let wav = folder.path().join("cut.wav");
        let audio = Audio {
            sample_rate: 48_000,
            frames,
        };
        audio.write_wav(&wav).unwrap();
        let bytes = std::fs::read(&wav).unwrap();
        std::fs::write(&wav, &bytes[..44 + 9_000 * 8 + 3]).unwrap();
        let flac = folder.path().join("cut.flac");
        let mut encoder =
            ndms_export::StreamingEncoder::open_flac(&flac, 48_000, 16, false).unwrap();
        encoder.write(&audio.frames).unwrap();
        encoder.finish().unwrap();
        let bytes = std::fs::read(&flac).unwrap();
        std::fs::write(&flac, &bytes[..bytes.len() * 3 / 4]).unwrap();

        for policy in [1, 2] {
            let mut engine = Engine::new();
            engine.sample_loading.set_policy(policy).unwrap();
            let track = engine.add_track().unwrap();
            for (clip, path) in [&wav, &flac].into_iter().enumerate() {
                assert_eq!(engine.add_audio(track, path, 0.0), Some(clip as i32));
            }
            let read = |path: &Path| {
                let asset = engine
                    .sample_by_path(&path.canonicalize().unwrap())
                    .unwrap();
                let count = asset.frame_count();
                (count, asset.pcm(0..count).unwrap().to_vec())
            };
            let (count, pcm) = read(&wav);
            assert_eq!(count, 9_000);
            assert_eq!(pcm, audio.frames[..9_000]);
            let (count, pcm) = read(&flac);
            assert!((8_192..20_000).contains(&count), "{count}");
            assert!((pcm[5_000][0] - audio.frames[5_000][0]).abs() < 0.001);
        }
    }

    #[test]
    fn cache_preserves_sample_storage_and_reads_streamed_pcm() {
        let folder = tempfile::tempdir().unwrap();
        let sample = folder.path().join("budget.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.5]; 256],
        }
        .write_wav(&sample)
        .unwrap();
        let second = folder.path().join("memory.wav");
        std::fs::copy(&sample, &second).unwrap();
        let mut engine = Engine::new();
        let track = engine.add_track().unwrap();
        engine.sample_loading.threshold = 2047;
        assert_eq!(engine.add_audio(track, &sample, 0.0), Some(0));
        let path = sample.canonicalize().unwrap();
        let asset = engine.sample_by_path(&path).unwrap();
        assert!(asset.is_streaming());
        let overview_bytes = asset.resident_bytes() as u64;
        assert!(overview_bytes > 0 && overview_bytes < 1024);
        assert_eq!(sample_usage(&engine), (overview_bytes, 1));
        assert_eq!(asset.pcm(253..256).unwrap().as_ref(), &[[0.5, -0.5]; 3]);
        assert_eq!(
            engine.edit_manifest(|manifest| {
                manifest["tracks"][0]["audioClips"][0]["warpEnabled"] = serde_json::json!(1);
                Ok(())
            }),
            Err(NotaResult::InvalidArg)
        );
        engine.set_playing(true);
        let mut output = [[0.0; 2]; 128];
        engine.render(&mut output, None, None).unwrap();
        assert!(
            output[64][0] > 0.0 && output[64][1] < 0.0,
            "{:?}",
            output[64]
        );
        assert!(engine.graph_streaming_stats().stream_cache_bytes > 0);
        engine.sample_loading.set_policy(1).unwrap();
        assert_eq!(engine.add_audio(track, &sample, 1.0), Some(1));
        assert_eq!(engine.add_audio(track, &second, 2.0), Some(2));
        assert_eq!(sample_usage(&engine), (2048 + overview_bytes, 1));
        engine.reset();
        assert_eq!(sample_usage(&engine), (0, 0));
        assert_eq!(engine.sample_loading.policy as i32, 1);
        assert_eq!(engine.sample_loading.threshold, 2047);
    }

    #[test]
    fn newly_prepared_stream_uses_the_open_capability_after_unlink() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("source.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.5]; 8192],
        }
        .write_wav(&path)
        .unwrap();
        let mut engine = Engine::new();
        engine.sample_loading.set_policy(2).unwrap();
        let track = engine.add_track().unwrap();
        assert_eq!(engine.add_audio(track, &path, 0.0), Some(0));
        std::fs::remove_file(path).unwrap();
        engine.set_playing(true);
        let mut frames = [[0.0; 2]; 512];
        engine.render(&mut frames, None, None).unwrap();
        assert!(frames[511][0] > 0.2);
        assert!(frames[511][1] < -0.2);
    }
}
