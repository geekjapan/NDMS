// SPDX-License-Identifier: AGPL-3.0-only
// Synthetic monitor capture based on Nota's EngineRecordingInputs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

mod resample;

use std::{collections::VecDeque, slice};

use serde_json::Value;

use self::resample::Resampler;
use crate::{NotaEngine, NotaResult, access, state::Engine, track_io};

type Frame = [f32; 2];

const CAPACITY: usize = 65_536;

#[derive(Default)]
pub(crate) struct Monitor {
    enabled: bool,
    sample_rate: f64,
    block: usize,
    direct_primed: bool,
    resampler: Option<Resampler>,
    queue: VecDeque<Frame>,
}

impl Monitor {
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    fn configure(&mut self, sample_rate: f64, block: i32) {
        self.enabled = true;
        let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            0.0
        };
        if rate != self.sample_rate {
            self.reset_reader();
            self.sample_rate = rate;
        }
        if block > 0 {
            self.block = block as usize;
        }
    }

    fn push(&mut self, frames: &[Frame]) -> Result<(), NotaResult> {
        self.enabled = true;
        let frames = &frames[frames.len().saturating_sub(CAPACITY)..];
        let remove = (self.queue.len() + frames.len()).saturating_sub(CAPACITY);
        self.queue
            .try_reserve(frames.len() - remove)
            .map_err(|_| NotaResult::Unknown)?;
        self.queue.drain(..remove);
        if let Some(resampler) = &mut self.resampler {
            resampler.discard_front(remove);
        }
        self.queue.extend(
            frames
                .iter()
                .map(|frame| frame.map(|sample| if sample.is_finite() { sample } else { 0.0 })),
        );
        Ok(())
    }

    fn reset_reader(&mut self) {
        if let Some(resampler) = self.resampler.take() {
            self.queue
                .drain(..resampler.history().min(self.queue.len()));
        }
        self.direct_primed = false;
    }

    fn read(&mut self, rate: u32, output: &mut [Frame]) {
        if rate == 0 || output.is_empty() {
            return;
        }
        let output_rate = f64::from(rate);
        let ratio = (self.sample_rate > 0.0 && (self.sample_rate - output_rate).abs() > 0.5)
            .then(|| (self.sample_rate / output_rate).max(f64::MIN_POSITIVE));
        if self.resampler.as_ref().map(Resampler::ratio) != ratio {
            self.reset_reader();
            self.resampler = ratio.map(Resampler::new);
        }
        let block = self.block.clamp(64, 4096);
        if let Some(resampler) = &mut self.resampler {
            resampler.read(&mut self.queue, output, output_rate, block);
        } else {
            let keep = output.len().saturating_add(block);
            if self.queue.len() > keep.saturating_add(block + 256) {
                self.queue.drain(..self.queue.len() - keep);
            }
            if !self.direct_primed && self.queue.len() < keep {
                return;
            }
            let count = self.queue.len().min(output.len());
            for (target, source) in output.iter_mut().zip(self.queue.drain(..count)) {
                *target = source;
            }
            self.direct_primed = count == output.len();
        }
    }
}

fn supported_route(track: &Value) -> Option<i64> {
    if track["monitor"] != true || track["type"].as_i64().unwrap_or(0) != 0 {
        return None;
    }
    match track["recordInput"].as_i64().unwrap_or(0) {
        route @ (-1 | 0) => Some(route),
        _ => None,
    }
}

pub(crate) fn prepare_document(
    document: &ndms_project::ProjectDocument,
) -> Result<Option<ndms_project::ProjectDocument>, NotaResult> {
    let Some(tracks) = document.manifest()["tracks"].as_array() else {
        return Ok(None);
    };
    if !tracks.iter().any(|track| supported_route(track).is_some()) {
        return Ok(None);
    }
    let mut manifest = document.manifest().clone();
    for track in manifest["tracks"].as_array_mut().expect("checked tracks") {
        if supported_route(track).is_some() {
            track["monitor"] = false.into();
        }
    }
    document
        .with_manifest(manifest)
        .map(Some)
        .map_err(|_| NotaResult::InvalidArg)
}

enum Route {
    Clips,
    Silence,
    Input([Option<usize>; 2], usize),
}

pub(crate) struct Block {
    routes: Vec<Route>,
    frames: Vec<Frame>,
}

impl Block {
    pub(crate) fn prepare(engine: &mut Engine, frames: usize) -> Result<Option<Self>, NotaResult> {
        if !engine.recording.monitor.enabled() || engine.runtime.running() {
            return Ok(None);
        }
        let Some(tracks) = engine.document().manifest()["tracks"].as_array() else {
            return Ok(None);
        };
        if !tracks.iter().any(|track| supported_route(track).is_some()) {
            return Ok(None);
        }
        let routes: Vec<_> = tracks
            .iter()
            .enumerate()
            .map(|(index, config)| match supported_route(config) {
                Some(0) => {
                    let Some((first, width)) = engine
                        .track_id(index)
                        .and_then(|id| track_io::input_pick(engine, id))
                    else {
                        return Route::Silence;
                    };
                    let pick = |channel: usize| {
                        (channel < 2 && !track_io::input_disabled(engine, channel))
                            .then_some(channel)
                    };
                    Route::Input([pick(first), pick(first + width - 1)], 0)
                }
                Some(_) => Route::Silence,
                None => Route::Clips,
            })
            .collect();
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(frames)
            .map_err(|_| NotaResult::Unknown)?;
        pcm.resize(frames, [0.0; 2]);
        let rate = engine.sample_rate();
        engine.recording.monitor.read(rate, &mut pcm);
        Ok(Some(Self {
            routes,
            frames: pcm,
        }))
    }

    pub(crate) fn render(&mut self, track: usize, output: &mut [Frame]) -> bool {
        match self.routes.get_mut(track) {
            Some(Route::Silence) => {
                output.fill([0.0; 2]);
                true
            }
            Some(Route::Input(picks, offset)) => {
                output.fill([0.0; 2]);
                let available = self.frames.get(*offset..).unwrap_or_default();
                for (target, frame) in output.iter_mut().zip(available) {
                    *target = picks.map(|pick| pick.map_or(0.0, |channel| frame[channel]));
                }
                *offset += output.len();
                true
            }
            _ => false,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_set_monitor_input_test(
    engine: *mut NotaEngine,
    sample_rate: f64,
    block_frames: i32,
) {
    access(engine, (), (), |engine| {
        engine
            .recording
            .monitor
            .configure(sample_rate, block_frames);
    });
}

/// # Safety
/// A non-null, aligned input must contain `frames * 2` readable floats.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_engine_push_monitor_frames(
    engine: *mut NotaEngine,
    stereo: *const f32,
    frames: i32,
) {
    if stereo.is_null()
        || !stereo.is_aligned()
        || !(1..=super::MAX_INPUT_FRAMES as i32).contains(&frames)
    {
        return;
    }
    access(engine, (), (), |engine| {
        let frames = unsafe { slice::from_raw_parts(stereo.cast::<Frame>(), frames as usize) };
        let _ = engine.recording.monitor.push(frames);
    });
}
