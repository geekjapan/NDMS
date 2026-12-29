// SPDX-License-Identifier: AGPL-3.0-only
// Freeze and bounce ABI adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

mod paste;

use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, Weak},
};

use ndms_engine::{
    FrozenPlaybackSources, RenderError,
    freeze_blob::{Frozen, MAX_FRAMES, Mapping, Routing, capture_profile, valid_rate},
};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::{NotaEngine, NotaResult, access, state::Engine};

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
    audio: Weak<Audio<f64>>,
    mapping: Option<Arc<Mapping>>,
}

pub(crate) struct FrozenPlayback {
    bpm: f64,
    source: Option<Mapping>,
}

impl FrozenPlayback {
    pub(crate) fn flat(bpm: f64) -> Self {
        Self { bpm, source: None }
    }

    pub(crate) fn from_manifest(
        manifest: &Value,
        rate: impl Into<f64>,
        bpm: f64,
    ) -> Result<Self, NotaResult> {
        let rate = valid_rate(rate.into()).ok_or(NotaResult::InvalidArg)?;
        let source = capture_profile(manifest, rate, 0.0).ok_or(NotaResult::InvalidArg)?;
        Ok(Self { bpm, source })
    }
}

struct Capture {
    track: i32,
    pcm: Vec<[f32; 2]>,
    cursor: usize,
    rate: f64,
    samples_per_beat: f64,
    mapping: Option<Mapping>,
    routing: Routing,
}

impl FreezeState {
    pub(crate) fn has_frozen(&self) -> bool {
        !self.frozen.is_empty()
    }

    pub(crate) fn contains(&self, track: i32) -> bool {
        self.frozen.contains_key(&track)
    }

    pub(crate) fn for_mix(
        &self,
        doc: &ProjectDocument,
        rate: impl Into<f64>,
        tracks: &[i32],
    ) -> Result<FrozenPlaybackSources, NotaResult> {
        self.playback_sources(doc, rate.into(), |id| {
            tracks.iter().position(|&track| track == id)
        })
        .map_err(|_| NotaResult::InvalidArg)
    }

    pub(crate) fn retained_timing(&self, tracks: &[i32], clock: FrozenPlayback) -> FreezeTimings {
        FreezeTimings(
            tracks
                .iter()
                .filter_map(|&id| {
                    let frozen = self.frozen.get(&id)?;
                    Some((
                        id,
                        FreezeTiming {
                            audio: Arc::downgrade(&frozen.audio),
                            mapping: Some(
                                frozen.retained_mapping(clock.bpm, clock.source.as_ref()),
                            ),
                        },
                    ))
                })
                .collect(),
        )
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

    pub(crate) fn swap_timing(&mut self, mut timings: FreezeTimings) -> FreezeTimings {
        for (track, timing) in &mut timings.0 {
            if let Some(frozen) = self.frozen.get_mut(track)
                && std::ptr::eq(Arc::as_ptr(&frozen.audio), timing.audio.as_ptr())
            {
                std::mem::swap(&mut frozen.mapping, &mut timing.mapping);
            }
        }
        timings
    }

    pub(crate) fn capture_track(&self) -> Option<i32> {
        self.capture.as_ref().map(|capture| capture.track)
    }

    pub(crate) fn process_capture(
        &mut self,
        rate: f64,
        frames: &mut [[f32; 2]],
        mut render: impl FnMut(&mut [[f32; 2]], Option<&mut [[f32; 2]]>) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        if let Some(capture) = &mut self.capture {
            if rate != capture.rate {
                return Err(RenderError::InvalidSetting(
                    "cannot change sample rate during freeze capture".into(),
                ));
            }
            let count = frames.len().min(capture.pcm.len() - capture.cursor);
            if count > 0 {
                let (capture_output, remaining) = frames.split_at_mut(count);
                render(
                    capture_output,
                    Some(&mut capture.pcm[capture.cursor..capture.cursor + count]),
                )?;
                capture.cursor += count;
                if !remaining.is_empty() {
                    render(remaining, None)?;
                }
                return Ok(());
            }
        }
        render(frames, None)
    }

    pub(crate) fn playback_sources(
        &self,
        doc: &ProjectDocument,
        rate: f64,
        mut track_index: impl FnMut(i32) -> Option<usize>,
    ) -> Result<FrozenPlaybackSources, RenderError> {
        if self.frozen.is_empty() {
            return Ok(FrozenPlaybackSources::default());
        }
        let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest())?;
        let states = self
            .frozen
            .iter()
            .filter_map(|(&id, frozen)| Some((track_index(id)?, frozen)));
        FrozenPlaybackSources::from_states(states, &tempo, rate)
    }
}

fn set_frozen(engine: &mut Engine, track: i32, frozen: Option<Frozen>) {
    if let Some(print) = frozen {
        engine.freeze.frozen.insert(track, print);
    } else {
        engine.freeze.frozen.remove(&track);
    }
    if engine.runtime.has_output() && engine.refresh_automation_view(false).is_err() {
        // The void ABI cannot reject a thaw. Never keep playing the stale print.
        engine.stop_transport();
        engine.stop_runtime();
        engine.audio.set_output_state(
            None,
            "Audio output stopped after a track freeze change".into(),
            false,
            false,
        );
    }
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    engine.hosted.invalidate();
    engine.replace_renderer(false);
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
    let rate = valid_rate(engine.sample_rate())?;
    let samples_per_beat = rate * 60.0 / engine.bpm();
    let seconds = engine.seconds_at_beat(end) - engine.seconds_at_beat(start);
    let frames = (seconds * rate).ceil() + if tail { (rate * 2.0).trunc() } else { 0.0 };
    if !seconds.is_finite()
        || seconds <= 0.0
        || !samples_per_beat.is_finite()
        || samples_per_beat <= 0.0
        || !(1.0..=MAX_FRAMES as f64).contains(&frames)
    {
        return None;
    }
    let mapping = capture_profile(doc.manifest(), rate, start)?;
    let latency = engine.prepare_freeze_capture(index).ok()?;
    let frames = frames as usize;
    let mut pcm = Vec::new();
    pcm.try_reserve_exact(frames).ok()?;
    pcm.resize(frames, [0.0; 2]);
    engine.freeze.capture = Some(Capture {
        track,
        pcm,
        cursor: 0,
        rate,
        samples_per_beat,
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
        set_frozen(engine, track, Some(frozen));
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
        if engine.track_index(track).is_some() && engine.freeze.contains(track) {
            set_frozen(engine, track, None);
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
            let Some(bytes) = frozen.encoded() else {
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
            set_frozen(engine, track, Some(frozen));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_solo_distinguishes_legacy_frozen_pcm_from_a_printed_zero_delay() {
        use crate::{
            nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
            nota_engine_render_offline, nota_engine_set_offline_render, nota_track_set_pan,
            nota_track_set_solo, nota_transport_play, nota_transport_set_bpm,
            tracks::{nota_engine_add_return_track, nota_track_set_send},
        };

        let render = |latency: Option<usize>, solo: bool| {
            let engine = nota_engine_create();
            let source = nota_engine_add_audio_track(engine);
            let delayed = nota_engine_add_audio_track(engine);
            let bus = nota_engine_add_return_track(engine);
            let rate = 48_000.0;
            assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
            assert_eq!(
                nota_engine_set_offline_render(engine, 1, rate),
                NotaResult::Ok
            );
            assert_eq!(nota_track_set_pan(engine, source, -1.0), NotaResult::Ok);
            assert_eq!(nota_track_set_pan(engine, bus, -1.0), NotaResult::Ok);
            assert_eq!(nota_track_set_send(engine, source, 0, 0.5), NotaResult::Ok);
            assert_eq!(
                nota_track_set_solo(engine, bus, solo.into()),
                NotaResult::Ok
            );
            for (track, delay) in [(source, latency), (delayed, Some(16))] {
                let mut frames = vec![[0.0; 2]; 512];
                if track == source {
                    frames[257] = [0.125, 0.0];
                }
                let bytes = Frozen {
                    audio: Arc::new(Audio {
                        sample_rate: rate,
                        frames,
                    }),
                    samples_per_beat: rate / 2.0,
                    mapping: None,
                    routing: delay.map(|d| Routing::new(d, rate)),
                }
                .encoded()
                .unwrap();
                unsafe {
                    nota_track_freeze_set_state(engine, track, bytes.as_ptr(), bytes.len() as i32)
                };
                assert_eq!(nota_track_is_frozen(engine, track), 1);
            }
            assert_eq!(nota_transport_play(engine), NotaResult::Ok);
            let mut pcm = [[0.0_f32; 2]; 512];
            assert_eq!(
                unsafe { nota_engine_render_offline(engine, pcm.as_mut_ptr().cast(), 512) },
                NotaResult::Ok
            );
            nota_engine_destroy(engine);
            pcm
        };
        let mut expected = [[0.0; 2]; 512];
        expected[273] = [0.1875, 0.0];
        let mut legacy_mix = [[0.0; 2]; 512];
        legacy_mix[257] = [0.125, 0.0];
        legacy_mix[273] = [0.0625, 0.0];
        assert!(render(None, false) == legacy_mix);
        assert!(render(Some(0), false) == expected);
        assert!(render(Some(0), true) == expected);
        let legacy = render(None, true);
        assert_eq!(legacy[273], [0.0; 2]);
        assert!(legacy.iter().all(|frame| *frame == [0.0; 2]));
    }

    #[test]
    fn fractional_offline_freeze_captures_and_reloads_stereo() {
        use crate::{
            nota_engine_add_audio_track, nota_engine_create, nota_engine_destroy,
            nota_engine_render_offline, nota_engine_set_offline_render, nota_track_add_audio_clip,
            nota_transport_play, nota_transport_seek, nota_transport_set_bpm, nota_transport_stop,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic.wav");
        Audio {
            sample_rate: 8,
            frames: vec![[0.25, -0.5]; 64],
        }
        .write_wav(&path)
        .unwrap();
        let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();

        for (rate, expected_frames, rendered_frames) in [(48_000.5, 192_002, 2_048), (0.5, 2, 2)] {
            let engine = nota_engine_create();
            let track = nota_engine_add_audio_track(engine);
            assert!(track > 0);
            assert!(unsafe { nota_track_add_audio_clip(engine, track, path.as_ptr(), 0.0) } >= 0);
            assert_eq!(nota_transport_set_bpm(engine, 120.0), NotaResult::Ok);
            assert_eq!(
                nota_engine_set_offline_render(engine, 1, rate),
                NotaResult::Ok
            );
            assert_eq!(nota_track_freeze_begin(engine, track, 4.0), expected_frames);
            assert_eq!(
                nota_engine_set_offline_render(engine, 1, rate.ceil()),
                NotaResult::AlreadyRunning
            );
            assert_eq!(nota_transport_play(engine), NotaResult::Ok);
            let last = rendered_frames as usize - 1;
            let render = || {
                let mut stereo = vec![[9.0_f32; 2]; rendered_frames as usize + 1];
                assert_eq!(
                    unsafe {
                        nota_engine_render_offline(
                            engine,
                            stereo.as_mut_ptr().cast(),
                            rendered_frames,
                        )
                    },
                    NotaResult::Ok
                );
                assert_eq!(stereo[last + 1], [9.0; 2]);
                stereo[last]
            };
            let before = render();
            assert!(before[0] > 0.0 && before[1] < 0.0, "{rate}: {before:?}");
            nota_track_freeze_end(engine, track);
            let size = unsafe { nota_track_freeze_get_state(engine, track, ptr::null_mut(), 0) };
            assert_eq!(size, 32 + 8 * expected_frames as i32);
            let mut blob = vec![0_u8; size as usize];
            assert_eq!(
                unsafe { nota_track_freeze_get_state(engine, track, blob.as_mut_ptr(), size) },
                size
            );
            assert_eq!(&blob[blob.len() - 16..blob.len() - 12], b"FRT1");
            assert_eq!(&blob[blob.len() - 8..], &rate.to_ne_bytes());
            nota_track_unfreeze(engine, track);
            unsafe { nota_track_freeze_set_state(engine, track, blob.as_ptr(), size) };
            assert_eq!(nota_track_is_frozen(engine, track), 1);

            assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
            assert_eq!(nota_transport_seek(engine, 0.0), NotaResult::Ok);
            assert_eq!(nota_transport_play(engine), NotaResult::Ok);
            let after = render();
            for channel in 0..2 {
                assert!(
                    (before[channel] - after[channel]).abs() < 1e-6,
                    "{rate}: {before:?} vs {after:?}"
                );
            }
            nota_engine_destroy(engine);
        }
    }

    #[test]
    fn tempo_mapping_freeze_profile_restores_only_the_same_print() {
        let rate = 48_000.0;
        let audio = Arc::new(Audio {
            sample_rate: rate,
            frames: vec![[0.4; 2]; 8],
        });
        let frozen_print = |audio| Frozen {
            audio,
            samples_per_beat: rate / 2.0,
            mapping: None,
            routing: None,
        };
        let mut state = FreezeState::default();
        state.frozen.insert(1, frozen_print(audio.clone()));
        let manifest = serde_json::json!({"master":{"automation":[{
            "target":6,"points":[{"beat":0.0,"value":120.0},{"beat":4.0,"value":120.0}]
        }]}});
        let old = FrozenPlayback::from_manifest(&manifest, 48_000_u32, 120.0).unwrap();
        let pending = state.retained_timing(&[1], old);
        assert!(state.frozen[&1].mapping.is_none());
        let original = state.swap_timing(pending);

        let slowed = ndms_transport::TempoMap::constant(60.0).unwrap();
        let frozen = &state.frozen[&1];
        let blob = frozen.encoded().unwrap();
        let reload = Frozen::decode(&blob, rate).unwrap();
        assert_eq!(
            reload.for_playback(&slowed, rate).unwrap().frames,
            audio.frames
        );

        let retained = state.timing_snapshot();
        state.swap_timing(original);
        assert_eq!(
            state.frozen[&1]
                .for_playback(&slowed, rate)
                .unwrap()
                .frames
                .len(),
            16
        );
        state.swap_timing(retained.clone());
        assert_eq!(
            state.frozen[&1].for_playback(&slowed, rate).unwrap().frames,
            audio.frames
        );

        state
            .frozen
            .insert(1, frozen_print(Arc::new((*audio).clone())));
        state.swap_timing(retained);
        assert!(state.frozen[&1].mapping.is_none());
    }
}
