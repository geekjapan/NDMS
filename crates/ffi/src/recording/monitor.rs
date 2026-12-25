// SPDX-License-Identifier: AGPL-3.0-only
// Synthetic monitor capture based on Nota's EngineRecordingInputs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::{collections::VecDeque, slice};

use serde_json::Value;

use crate::{NotaEngine, NotaResult, access, state::Engine, track_io};

type Frame = [f32; 2];

const CAPACITY: usize = 65_536;

#[derive(Default)]
pub(crate) struct Monitor {
    enabled: bool,
    sample_rate: f64,
    block: usize,
    phase: f64,
    primed: bool,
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
            self.phase = 0.0;
            self.primed = false;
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
        self.queue.drain(..remove);
        self.queue
            .try_reserve(frames.len())
            .map_err(|_| NotaResult::Unknown)?;
        self.queue.extend(
            frames
                .iter()
                .map(|frame| frame.map(|sample| if sample.is_finite() { sample } else { 0.0 })),
        );
        Ok(())
    }

    fn read(&mut self, rate: u32, output: &mut [Frame]) {
        if output.is_empty() {
            return;
        }
        let ratio = if self.sample_rate > 0.0 {
            self.sample_rate / f64::from(rate)
        } else {
            1.0
        };
        let cushion = self.block.clamp(64, 4096);
        let needed = (self.phase + (output.len() - 1) as f64 * ratio).ceil() as usize;
        let keep = needed.saturating_add(1 + cushion);
        if self.queue.len() > keep.saturating_add(cushion + 256) {
            self.queue.drain(..self.queue.len() - keep);
        }
        if !self.primed && self.queue.len() < keep {
            return;
        }
        self.primed = true;
        let mut cursor = self.phase;
        for target in output {
            let index = cursor as usize;
            let mix = cursor.fract() as f32;
            let Some(&first) = self.queue.get(index) else {
                self.primed = false;
                break;
            };
            if mix == 0.0 {
                *target = first;
            } else if let Some(&second) = self.queue.get(index + 1) {
                *target = std::array::from_fn(|channel| {
                    first[channel] + (second[channel] - first[channel]) * mix
                });
            } else {
                self.primed = false;
                break;
            }
            cursor += ratio;
        }
        self.queue.drain(..(cursor as usize).min(self.queue.len()));
        self.phase = if self.primed { cursor.fract() } else { 0.0 };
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
