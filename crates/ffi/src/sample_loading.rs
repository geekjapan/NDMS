// SPDX-License-Identifier: AGPL-3.0-only
// ABI signatures follow Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::HashSet,
    fs::File,
    path::Path,
    sync::{Arc, Mutex},
};

use ndms_media::{Audio, WavReader};

use crate::{
    NotaEngine, NotaResult, access, change,
    state::{Engine, SampleStorage},
};

const DEFAULT_THRESHOLD: i64 = 16 * 1024 * 1024;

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
    pub(crate) fn read(
        &self,
        path: &Path,
        resident_only: bool,
    ) -> Result<(SampleStorage, u16), NotaResult> {
        let file = File::open(path).map_err(|_| NotaResult::InvalidArg)?;
        if !resident_only
            && (matches!(self.policy, Policy::Disk)
                || matches!(self.policy, Policy::Auto) && self.threshold > 0)
        {
            let descriptor = file.try_clone().map_err(|_| NotaResult::InvalidArg)?;
            let reader = WavReader::open(descriptor).map_err(|_| NotaResult::InvalidArg)?;
            let frames = reader.len();
            let channels = reader.channels();
            let bytes = frames as u64 * u64::from(channels) * size_of::<f32>() as u64;
            if matches!(self.policy, Policy::Disk) || bytes > self.threshold as u64 {
                let sample_rate = reader.sample_rate();
                return Ok((
                    SampleStorage::Disk {
                        reader: Mutex::new(reader),
                        frames,
                        sample_rate,
                    },
                    channels,
                ));
            }
        }
        let (audio, channels) = Audio::read_wav_file(&file).map_err(|_| NotaResult::InvalidArg)?;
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
        assert_eq!(sample_usage(&engine), (0, 1));
        let path = sample.canonicalize().unwrap();
        let asset = engine.sample_by_path(&path).unwrap();
        assert!(asset.is_streaming());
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
        assert_eq!(sample_usage(&engine), (2048, 1));
        engine.reset();
        assert_eq!(sample_usage(&engine), (0, 0));
        assert_eq!(engine.sample_loading.policy as i32, 1);
        assert_eq!(engine.sample_loading.threshold, 2047);
    }
}
