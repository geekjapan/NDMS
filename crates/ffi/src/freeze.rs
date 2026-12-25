// SPDX-License-Identifier: AGPL-3.0-only
// Freeze and bounce ABI adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod blob;
mod paste;

use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, Weak},
};

use ndms_engine::{RenderError, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::{NotaEngine, NotaResult, access, state::Engine};

use self::blob::{Frozen, MAX_FRAMES, Mapping, Routing, capture_profile};
pub use paste::nota_track_paste_audio_frames;

#[derive(Default)]
pub(crate) struct FreezeState {
    capture: Option<Capture>,
    frozen: HashMap<i32, Frozen>,
}

#[derive(Clone, Default)]
pub(crate) struct FreezeTimings(HashMap<i32, FreezeTiming>);

#[derive(Clone)]
struct FreezeTiming {
    audio: Weak<Audio>,
    mapping: Option<Arc<Mapping>>,
}

pub(crate) struct FrozenPlayback {
    bpm: f64,
    source: Option<Mapping>,
}

impl FrozenPlayback {
    pub(crate) fn from_manifest(manifest: &Value, rate: u32, bpm: f64) -> Result<Self, NotaResult> {
        let source = capture_profile(manifest, rate, 0.0).ok_or(NotaResult::InvalidArg)?;
        Ok(Self { bpm, source })
    }
}

struct Capture {
    track: i32,
    pcm: Vec<[f32; 2]>,
    cursor: usize,
    rate: u32,
    samples_per_beat: f64,
    mapping: Option<Mapping>,
    routing: Routing,
}

impl FreezeState {
    pub(crate) fn has_frozen(&self) -> bool {
        !self.frozen.is_empty()
    }

    pub(crate) fn retain_flat_audio_timing(&mut self, tracks: &[i32], bpm: f64) {
        for track in tracks {
            if let Some(frozen) = self.frozen.get_mut(track) {
                frozen.retain_audio_timing(bpm, None);
            }
        }
    }

    pub(crate) fn retain_mapped_audio_timing(&mut self, tracks: &[i32], clock: FrozenPlayback) {
        for track in tracks {
            if let Some(frozen) = self.frozen.get_mut(track) {
                frozen.retain_audio_timing(clock.bpm, clock.source.as_ref());
            }
        }
    }

    pub(crate) fn timing_snapshot(&self) -> FreezeTimings {
        FreezeTimings(
            self.frozen
                .iter()
                .map(|(&track, frozen)| {
                    (
                        track,
                        FreezeTiming {
                            audio: Arc::downgrade(&frozen.audio),
                            mapping: frozen.mapping.clone(),
                        },
                    )
                })
                .collect(),
        )
    }

    pub(crate) fn restore_timing(&mut self, timings: FreezeTimings) {
        for (track, timing) in timings.0 {
            if let Some(frozen) = self.frozen.get_mut(&track)
                && std::ptr::eq(Arc::as_ptr(&frozen.audio), timing.audio.as_ptr())
            {
                frozen.mapping = timing.mapping;
            }
        }
    }

    pub(crate) fn capture_track(&self) -> Option<i32> {
        self.capture.as_ref().map(|capture| capture.track)
    }

    pub(crate) fn process_capture(
        &mut self,
        renderer: &mut Renderer,
        track_index: usize,
        frames: &mut [[f32; 2]],
    ) -> Result<(), RenderError> {
        if let Some(capture) = &mut self.capture {
            if renderer.sample_rate() != capture.rate {
                return Err(RenderError::InvalidSetting(
                    "cannot change sample rate during freeze capture".into(),
                ));
            }
            let count = frames.len().min(capture.pcm.len() - capture.cursor);
            if count > 0 {
                let (capture_output, remaining) = frames.split_at_mut(count);
                renderer.process_offline_freeze_tap(
                    capture_output,
                    track_index,
                    &mut capture.pcm[capture.cursor..capture.cursor + count],
                )?;
                capture.cursor += count;
                if !remaining.is_empty() {
                    renderer.process_offline(remaining)?;
                }
                return Ok(());
            }
        }
        renderer.process_offline(frames)
    }

    pub(crate) fn playback_sources(
        &self,
        doc: &ProjectDocument,
        rate: u32,
        mut track_index: impl FnMut(i32) -> Option<usize>,
    ) -> Result<Vec<(usize, Arc<Audio>, usize)>, RenderError> {
        if self.frozen.is_empty() {
            return Ok(Vec::new());
        }
        let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest())?;
        self.frozen
            .iter()
            .filter_map(|(&id, frozen)| {
                let index = track_index(id)?;
                Some(
                    frozen
                        .for_playback(&tempo, rate)
                        .map(|audio| (index, audio, frozen.routing_latency(rate))),
                )
            })
            .collect()
    }
}

fn capture(engine: &mut Engine, track: i32, start: f64, end: f64, tail: bool) -> Option<i64> {
    if !start.is_finite() || !end.is_finite() || start < 0.0 || end <= start || end > 1e8 {
        return None;
    }
    let index = engine.track_index(track)?;
    let doc = engine.document();
    let value = &doc.manifest()["tracks"][index];
    if !matches!(value["type"].as_i64().unwrap_or(0), 0 | 1)
        || value["instrument"]["builtinKind"].as_i64() == Some(19)
        || value["instrument"]["kind"].as_i64() == Some(19)
    {
        return None;
    }
    let rate = engine.sample_rate();
    let beats = engine.bpm();
    let seconds = engine.seconds_at_beat(end) - engine.seconds_at_beat(start);
    let frames =
        (seconds * f64::from(rate)).ceil() + if tail { f64::from(rate) * 2.0 } else { 0.0 };
    if !seconds.is_finite()
        || seconds <= 0.0
        || !beats.is_finite()
        || beats <= 0.0
        || !(1.0..=MAX_FRAMES as f64).contains(&frames)
    {
        return None;
    }
    let mapping = capture_profile(doc.manifest(), rate, start)?;
    let renderer = engine.session_renderer().ok()?;
    let latency = renderer.track_tap_latency(index)?;
    renderer.prepare_track_capture(index).ok()?;
    let frames = frames as usize;
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(frames).ok()?;
    pcm.resize(frames, [0.0; 2]);
    engine.freeze.capture = Some(Capture {
        track,
        pcm,
        cursor: 0,
        rate,
        samples_per_beat: f64::from(rate) * 60.0 / beats,
        mapping,
        routing: Routing::new(latency, rate),
    });
    Some(frames as i64)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_freeze_begin(engine: *mut NotaEngine, track: i32, beats: f64) -> i64 {
    access(engine, 0, 0, |engine| {
        capture(engine, track, 0.0, beats, true).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_bounce_begin(engine: *mut NotaEngine, track: i32, beats: f64) -> i64 {
    access(engine, 0, 0, |engine| {
        capture(engine, track, 0.0, beats, false).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_bounce_range_begin(
    engine: *mut NotaEngine,
    track: i32,
    start: f64,
    end: f64,
) -> i64 {
    access(engine, 0, 0, |engine| {
        capture(engine, track, start, end, false).unwrap_or(0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_freeze_end(engine: *mut NotaEngine, track: i32) {
    access(engine, (), (), |engine| {
        let Some(capture) = engine.freeze.capture.take() else {
            return;
        };
        if capture.track != track || engine.track_index(track).is_none() {
            return;
        }
        let frozen = Frozen {
            audio: Arc::new(Audio {
                frames: capture.pcm,
                sample_rate: capture.rate,
            }),
            samples_per_beat: capture.samples_per_beat,
            mapping: capture.mapping.map(Arc::new),
            routing: Some(capture.routing),
        };
        engine.freeze.frozen.insert(track, frozen);
        engine.invalidate_renderer();
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_freeze_cancel(engine: *mut NotaEngine) {
    access(engine, (), (), |engine| {
        engine.freeze.capture = None;
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_unfreeze(engine: *mut NotaEngine, track: i32) {
    access(engine, (), (), |engine| {
        if engine.track_index(track).is_some() && engine.freeze.frozen.remove(&track).is_some() {
            engine.invalidate_renderer();
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_is_frozen(engine: *const NotaEngine, track: i32) -> i32 {
    access(engine, 0, 0, |engine| {
        i32::from(engine.track_index(track).is_some() && engine.freeze.frozen.contains_key(&track))
    })
}

/// # Safety
/// For positive capacity a non-null output must hold that many stereo frames.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_freeze_take(
    engine: *mut NotaEngine,
    out: *mut f32,
    cap_frames: i64,
) -> i64 {
    access(engine, 0, 0, |engine| {
        let Some(capture) = engine.freeze.capture.take() else {
            return 0;
        };
        if cap_frames <= 0 || out.is_null() || !out.is_aligned() {
            return 0;
        }
        let written = usize::try_from(cap_frames)
            .unwrap_or(usize::MAX)
            .min(capture.cursor);
        unsafe { ptr::copy_nonoverlapping(capture.pcm.as_ptr(), out.cast(), written) };
        written as i64
    })
}

/// # Safety
/// A non-null output and positive capacity must describe a writable byte buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_freeze_get_state(
    engine: *const NotaEngine,
    track: i32,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    access(engine, 0, 0, |engine| {
        if engine.track_index(track).is_none() {
            return 0;
        }
        let Some(frozen) = engine.freeze.frozen.get(&track) else {
            return 0;
        };
        let Some(size) = frozen.size() else { return 0 };
        if !out.is_null() && capacity >= size {
            let Some(bytes) = frozen.encode(size as usize) else {
                return 0;
            };
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        }
        size
    })
}

/// # Safety
/// A non-null input and positive size must describe a readable byte buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_freeze_set_state(
    engine: *mut NotaEngine,
    track: i32,
    data: *const u8,
    size: i32,
) {
    if data.is_null() || size < 16 {
        return;
    }
    access(engine, (), (), |engine| {
        let Some(index) = engine.track_index(track) else {
            return;
        };
        if !matches!(
            engine.document().manifest()["tracks"][index]["type"]
                .as_i64()
                .unwrap_or(0),
            0 | 1
        ) {
            return;
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, size as usize) };
        if let Some(frozen) = Frozen::decode(bytes, engine.sample_rate()) {
            engine.freeze.frozen.insert(track, frozen);
            engine.invalidate_renderer();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_mapping_freeze_profile_restores_only_the_same_print() {
        let rate = 48_000;
        let audio = Arc::new(Audio {
            sample_rate: rate,
            frames: vec![[0.4; 2]; 8],
        });
        let frozen_print = |audio| Frozen {
            audio,
            samples_per_beat: f64::from(rate) / 2.0,
            mapping: None,
            routing: None,
        };
        let mut state = FreezeState::default();
        state.frozen.insert(1, frozen_print(audio.clone()));
        let original = state.timing_snapshot();
        let manifest = serde_json::json!({"master":{"automation":[{
            "target":6,"points":[{"beat":0.0,"value":120.0},{"beat":4.0,"value":120.0}]
        }]}});
        let old = FrozenPlayback::from_manifest(&manifest, rate, 120.0).unwrap();
        state.retain_mapped_audio_timing(&[1], old);

        let slowed = ndms_transport::TempoMap::constant(60.0).unwrap();
        let frozen = &state.frozen[&1];
        let blob = frozen.encode(frozen.size().unwrap() as usize).unwrap();
        let reload = Frozen::decode(&blob, rate).unwrap();
        assert_eq!(
            reload.for_playback(&slowed, rate).unwrap().frames,
            audio.frames
        );

        let retained = state.timing_snapshot();
        state.restore_timing(original);
        assert_eq!(
            state.frozen[&1]
                .for_playback(&slowed, rate)
                .unwrap()
                .frames
                .len(),
            16
        );
        state.restore_timing(retained.clone());
        assert_eq!(
            state.frozen[&1].for_playback(&slowed, rate).unwrap().frames,
            audio.frames
        );

        state
            .frozen
            .insert(1, frozen_print(Arc::new((*audio).clone())));
        state.restore_timing(retained);
        assert!(state.frozen[&1].mapping.is_none());
    }
}
