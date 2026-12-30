// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// RePitch playback geometry in ClipWarpOps.cpp and WarpStream.cpp at Nota ea4778c2.

use std::{
    ops::Range,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use ndms_media::{Audio, DiskAudio, ScratchAudio};
use serde_json::{Value, json};

use crate::{
    ClipError, ClipPages, ClipTempo, finite, interpolate, interpolate_from, invalid, list,
    retained::{Retained, RetainedWarpSource},
    sample_value, setting,
    stretch::{self, Mode},
    validate_frame,
};

#[derive(Clone, Debug)]
pub(crate) enum WarpPlayback {
    RePitch(WarpPlan),
    Cached {
        cache: WarpCache,
        start_frame: i64,
        reversed: bool,
        /// This clip's own window on a cache that lies on disk.
        pages: Option<Arc<ClipPages>>,
    },
}

/// Stretched audio longer than this plays from disk.
pub const LONG_WARP_FRAMES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct WarpPlan {
    start_frame: i64,
    pub(crate) cache_frames: u64,
    clock: WarpClock,
    anchors: Vec<Anchor>,
}

#[derive(Clone, Debug, PartialEq)]
enum WarpClock {
    Flat {
        offset_frames: f64,
        samples_per_beat: f64,
        reversed: bool,
    },
    Mapped {
        tempo: ClipTempo,
        sample_rate: f64,
        origin: f64,
        start_beat: f64,
        window: Range<f64>,
        reversed: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Anchor {
    position: f64,
    source_frame: f64,
}

#[derive(Clone)]
pub(crate) enum WarpSource {
    Memory(Arc<Audio>),
    Disk(Arc<DiskAudio>),
}

impl WarpSource {
    pub(crate) fn sample_rate(&self) -> u32 {
        match self {
            Self::Memory(audio) => audio.sample_rate,
            Self::Disk(audio) => audio.sample_rate,
        }
    }

    pub(crate) fn frames(&self) -> usize {
        match self {
            Self::Memory(audio) => audio.frames.len(),
            Self::Disk(audio) => audio.frames,
        }
    }

    fn same_pcm(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Disk(a), Self::Disk(b)) => Arc::ptr_eq(a, b),
            (Self::Memory(a), Self::Memory(b)) => {
                a.sample_rate == b.sample_rate
                    && (Arc::ptr_eq(a, b)
                        || (a.frames.len() == b.frames.len()
                            && a.frames
                                .iter()
                                .zip(&b.frames)
                                .all(|(a, b)| a.map(f32::to_bits) == b.map(f32::to_bits))))
            }
            _ => false,
        }
    }
}

/// The settings of a warp cache. Equal settings on the same source give the same audio.
#[derive(Clone)]
pub struct WarpInputs {
    plan: WarpPlan,
    source_rate: u32,
    source_frames: usize,
    channels: u16,
    rate: f64,
    pitch: f32,
    mode: Option<Mode>,
}

impl PartialEq for WarpInputs {
    fn eq(&self, other: &Self) -> bool {
        self.channels == other.channels
            && self.rate == other.rate
            && self.pitch == other.pitch
            && self.mode == other.mode
            && self.source_rate == other.source_rate
            && self.source_frames == other.source_frames
            && self.plan.cache_frames == other.plan.cache_frames
            && self.plan.anchors == other.plan.anchors
            && match (&self.plan.clock, &other.plan.clock) {
                (
                    WarpClock::Flat {
                        offset_frames: a,
                        samples_per_beat: b,
                        ..
                    },
                    WarpClock::Flat {
                        offset_frames: x,
                        samples_per_beat: y,
                        ..
                    },
                ) => a == x && b == y,
                (a, b) => a == b,
            }
    }
}

/// Control-side DSP request for a single warp cache.
#[derive(Clone)]
pub struct WarpRequest {
    inputs: WarpInputs,
    source_region: Range<f64>,
    audio: WarpSource,
    shares_source_window: bool,
}

impl WarpRequest {
    pub fn frames(&self) -> u64 {
        self.inputs.plan.cache_frames
    }

    /// The full warp length, before cropping to the current play window.
    pub fn total_beats(&self) -> f64 {
        self.inputs.plan.anchors.last().unwrap().position
    }

    /// Rebase the saved warp to the integer PCM crop used by SamplerSliceProgram.FromClipWarp.
    pub fn sampler_markers(&self, region: Range<usize>) -> Vec<[f64; 2]> {
        let anchors = &self.inputs.plan.anchors;
        let beat_at = |frame: usize| {
            let frame = frame as f64;
            let right = anchors
                .partition_point(|a| a.source_frame < frame)
                .clamp(1, anchors.len() - 1);
            let a = anchors[right - 1];
            let b = anchors[right];
            let t = (frame - a.source_frame) / (b.source_frame - a.source_frame);
            a.position + t * (b.position - a.position)
        };
        let start = beat_at(region.start);
        let span = beat_at(region.end) - start;
        if !span.is_finite() || span <= 0. {
            return Vec::new();
        }
        let mut markers = vec![[0., 0.]];
        for anchor in anchors {
            let frame = anchor.source_frame.round_ties_even() - region.start as f64;
            let beat = anchor.position - start;
            let [previous, last_beat] = markers[markers.len() - 1];
            if previous < frame && frame < region.len() as f64 && last_beat < beat && beat < span {
                markers.push([frame, beat]);
            }
        }
        markers.push([region.len() as f64, span]);
        markers
    }

    /// Check the stretch pitch without creating a cache or decoding PCM.
    pub fn validate_stretch_pitch(&self) -> Result<(), ClipError> {
        let inputs = &self.inputs;
        if inputs.mode.is_some() && self.frames() != 0 {
            stretch::pitch_factor(inputs.pitch, f64::from(inputs.source_rate) / inputs.rate)?;
        }
        Ok(())
    }

    /// Compare DSP inputs. The provider must also verify the source asset identity.
    pub fn matches(&self, other: &Self) -> bool {
        self.inputs == other.inputs
    }

    pub fn inputs(&self) -> &WarpInputs {
        &self.inputs
    }

    pub fn same_source_pcm(&self, other: &Self) -> bool {
        self.inputs.channels == other.inputs.channels && self.audio.same_pcm(&other.audio)
    }

    pub fn same_source_region(&self, other: &Self) -> bool {
        self.source_region == other.source_region
    }

    pub fn same_tempo(&self, other: &Self) -> bool {
        self.inputs.rate == other.inputs.rate
            && match (&self.inputs.plan.clock, &other.inputs.plan.clock) {
                (
                    WarpClock::Flat {
                        samples_per_beat: a,
                        ..
                    },
                    WarpClock::Flat {
                        samples_per_beat: b,
                        ..
                    },
                ) => a == b,
                (WarpClock::Mapped { tempo: a, .. }, WarpClock::Mapped { tempo: b, .. }) => a == b,
                _ => false,
            }
    }

    pub fn shares_source_window(&self) -> bool {
        self.shares_source_window
    }

    /// Re-Pitch reads decoded audio at the callback, without a cache.
    pub fn plays_directly(&self) -> bool {
        matches!(self.audio, WarpSource::Memory(_)) && self.inputs.mode.is_none()
    }

    pub fn requires_direct_repitch(&self) -> bool {
        self.plays_directly() && self.frames() > LONG_WARP_FRAMES
    }

    /// Build in memory, whatever the length, as ClipWarpOps.cpp does.
    pub fn start(self) -> Result<WarpWork, ClipError> {
        let mut frames = Vec::new();
        usize::try_from(self.frames())
            .ok()
            .and_then(|length| frames.try_reserve_exact(length).ok())
            .ok_or_else(|| ClipError::Storage("not enough memory for the warped audio".into()))?;
        self.start_into(Output::Memory(frames))
    }

    /// Build in an unnamed temporary file. Its clip reads ahead through [`ClipPages`].
    pub fn start_on_disk(self) -> Result<WarpWork, ClipError> {
        let file = ScratchAudio::create(self.frames()).map_err(disk_error)?;
        self.start_into(Output::Disk {
            file,
            block: Vec::new(),
        })
    }

    fn start_into(self, output: Output) -> Result<WarpWork, ClipError> {
        let inputs = &self.inputs;
        let stretch = inputs
            .mode
            .filter(|_| self.frames() != 0)
            .map(|mode| {
                stretch::Work::new(
                    &self.audio,
                    inputs.channels,
                    inputs.rate,
                    inputs.pitch,
                    mode,
                    &inputs.plan,
                )
            })
            .transpose()?;
        Ok(WarpWork {
            request: self,
            stretch,
            written: 0,
            output,
            disk_input: DiskInput::default(),
        })
    }
}

fn disk_error(error: std::io::Error) -> ClipError {
    ClipError::Storage(format!("cannot store the warped audio on disk: {error}"))
}

/// Incremental construction lives off the render thread.
pub struct WarpWork {
    request: WarpRequest,
    stretch: Option<stretch::Work>,
    written: usize,
    output: Output,
    disk_input: DiskInput,
}

enum Output {
    Memory(Vec<[f32; 2]>),
    Disk {
        file: ScratchAudio,
        block: Vec<[f32; 2]>,
    },
}

#[derive(Default)]
struct DiskInput {
    first: usize,
    frames: Vec<[f32; 2]>,
}

impl DiskInput {
    fn interpolate(&mut self, audio: &DiskAudio, source: f64) -> Result<[f32; 2], ClipError> {
        let index = source.floor() as i64;
        // Read the interpolation successor even if it crosses an input window.
        let frame = index.max(0) as usize;
        if frame < audio.frames
            && (frame < self.first
                || (frame + 1).min(audio.frames - 1) >= self.first + self.frames.len())
        {
            self.first = frame / crate::PAGE_FRAMES * crate::PAGE_FRAMES;
            let count = (audio.frames - self.first).min(crate::PAGE_FRAMES + 1);
            self.frames.resize(count, [0.0; 2]);
            let read = audio
                .read_frames(self.first, &mut self.frames)
                .map_err(|error| invalid(format!("cannot read RePitch input: {error}")))?;
            if read != count {
                return Err(invalid("truncated RePitch input"));
            }
        }
        Ok(interpolate_from(source, i64::MAX, |frame| {
            (frame as usize)
                .checked_sub(self.first)
                .and_then(|offset| self.frames.get(offset))
                .copied()
                .unwrap_or([0.0; 2])
        }))
    }
}

impl WarpWork {
    pub fn remaining(&self) -> u64 {
        self.request.frames() - self.written as u64
    }

    pub fn step(&mut self, budget: usize) -> Result<(), ClipError> {
        let mut left = budget.min(self.remaining() as usize);
        while left > 0 {
            let count = left.min(stretch::BLOCK);
            let block = match &mut self.output {
                Output::Memory(frames) => {
                    frames.resize(self.written + count, [0.0; 2]);
                    &mut frames[self.written..]
                }
                Output::Disk { block, .. } => {
                    block.resize(count, [0.0; 2]);
                    &mut block[..]
                }
            };
            let audio = &self.request.audio;
            let plan = &self.request.inputs.plan;
            if let Some(stretch) = &mut self.stretch {
                stretch.fill(audio, plan, block)?;
            } else {
                for (index, frame) in (self.written as u64..).zip(block) {
                    *frame = match audio {
                        WarpSource::Memory(audio) => plan.repitch(audio, index),
                        WarpSource::Disk(audio) => self
                            .disk_input
                            .interpolate(audio, plan.repitch_source(index, audio.frames))?,
                    };
                }
            }
            if let Output::Disk { file, block } = &mut self.output {
                file.write(block).map_err(disk_error)?;
            }
            self.written += count;
            left -= count;
        }
        Ok(())
    }

    pub fn finish(self) -> Option<Arc<WarpPcm>> {
        (self.remaining() == 0).then(|| {
            let inputs = &self.request.inputs;
            Arc::new(WarpPcm {
                reverse_source: inputs.plan.reverse_source(),
                frames: match self.output {
                    Output::Memory(frames) => Frames::Memory(frames),
                    Output::Disk { file, .. } => {
                        Frames::Disk(Arc::new(file.finish((inputs.rate as u32).max(1))))
                    }
                },
            })
        })
    }

    /// Finish the whole cache at once.
    pub fn complete(mut self) -> Result<Arc<WarpPcm>, ClipError> {
        self.step(usize::MAX)?;
        self.finish()
            .ok_or_else(|| invalid("missing completed warp cache"))
    }
}

/// A fully built cache. Construction and ownership are separate from playback.
#[derive(Debug)]
pub struct WarpPcm {
    reverse_source: bool,
    frames: Frames,
}

#[derive(Debug)]
enum Frames {
    Memory(Vec<[f32; 2]>),
    Disk(Arc<DiskAudio>),
}

/// A cache as one clip reads it.
#[derive(Clone, Copy)]
pub(crate) struct WarpAudio<'a> {
    pcm: &'a WarpPcm,
    pages: Option<&'a ClipPages>,
}

impl WarpAudio<'_> {
    fn len(&self) -> usize {
        match &self.pcm.frames {
            Frames::Memory(frames) => frames.len(),
            Frames::Disk(audio) => audio.frames,
        }
    }

    fn frame(&self, index: usize) -> [f32; 2] {
        match &self.pcm.frames {
            Frames::Memory(frames) => frames[index],
            Frames::Disk(_) => self.pages.map_or([0.0; 2], |pages| pages.frame(index)),
        }
    }
}

/// One activation boundary shared by caches rebuilt for the same tempo change.
#[derive(Clone, Debug, Default)]
pub struct WarpActivation(Arc<AtomicBool>);

impl WarpActivation {
    pub fn publish(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn visible(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Clone, Debug)]
pub struct WarpCache(Arc<WarpCacheInner>);

#[derive(Debug)]
struct WarpCacheInner {
    previous: Option<Arc<WarpPcm>>,
    ready: OnceLock<Arc<WarpPcm>>,
    activation: Option<WarpActivation>,
}

impl WarpCache {
    pub fn new(previous: Option<Arc<WarpPcm>>, activation: Option<WarpActivation>) -> Self {
        Self(Arc::new(WarpCacheInner {
            previous,
            ready: OnceLock::new(),
            activation,
        }))
    }

    /// A cache that is complete from the start. Only such a cache may lie on disk.
    pub fn installed(pcm: Arc<WarpPcm>) -> Self {
        let cache = Self::new(None, None);
        cache.install(pcm);
        cache
    }

    pub fn install(&self, pcm: Arc<WarpPcm>) {
        let _ = self.0.ready.set(pcm);
    }

    pub fn current(&self) -> Option<&Arc<WarpPcm>> {
        self.0
            .ready
            .get()
            .filter(|_| self.visible())
            .or(self.0.previous.as_ref())
    }

    pub fn same_slot(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn ready(&self) -> bool {
        self.0.ready.get().is_some() && self.visible()
    }

    fn visible(&self) -> bool {
        self.0
            .activation
            .as_ref()
            .is_none_or(WarpActivation::visible)
    }
}

impl WarpPlayback {
    pub(crate) fn prepare(
        clip: &Value,
        timing: (
            &ClipTempo,
            f64,
            Option<Range<f64>>,
            Option<RetainedWarpSource>,
        ),
        rate: f64,
        source_region: Range<f64>,
        source: (WarpSource, u16),
        reversed: bool,
        deferred: Option<&mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>>,
    ) -> Result<(Self, Range<u64>, f64), ClipError> {
        let (audio, channels) = source;
        let (tempo, start_beat, retained, retained_source) = timing;
        let mode = match setting::<i32>(clip, "warpMode", 0)? {
            0 => Some(Mode::Beats),
            1 => Some(Mode::Tones),
            2 => Some(Mode::Texture),
            3 => Some(Mode::Complex),
            4 => Some(Mode::ComplexPro),
            5 => None,
            _ => return Err(invalid("unknown warp mode")),
        };
        let pitch = sample_value(clip, "pitchSemitones", 0.0)?;

        let markers = markers(clip, source_region.clone(), audio.frames())?;
        let total = markers.last().unwrap().position;
        let window = preserved_window(clip)?;
        let Range {
            start: from,
            end: to,
        } = play_window(clip, total, window.is_some())?;
        let length_beats = to - from;
        let source_window = stretched_window(
            window,
            retained_source,
            (tempo, start_beat),
            &(from..to),
            total,
            reversed,
        );
        let source = source_window.unwrap_or_else(|| RetainedWarpSource {
            beat: start_beat,
            seconds: tempo.seconds_at(start_beat),
            from,
            to,
        });
        let source_end = tempo.seconds_at(source.beat + (source.to - source.from));
        let (start_seconds, timeline_end) = retained.map_or_else(
            || {
                let (head, tail) = if reversed {
                    (source.to - to, source.to - from)
                } else {
                    (from - source.from, to - source.from)
                };
                (
                    tempo.seconds_at(source.beat + head),
                    tempo.seconds_at(source.beat + tail),
                )
            },
            |range| (range.start, range.end),
        );
        let start = (start_seconds * rate).round();
        let end = (timeline_end * rate).round();
        let cache_origin = source_window.map_or(start_seconds, |source| source.seconds);
        let source_start = (cache_origin * rate).round();
        validate_frame(start)?;
        validate_frame(end)?;
        validate_frame(source_start)?;
        if source_start > start {
            return Err(invalid("retained warp starts before its source"));
        }
        let samples_per_beat = tempo.flat_bpm().map(|bpm| rate * 60.0 / bpm);
        let cache_length = match samples_per_beat {
            Some(spb) => ((source.to - source.from) * spb).round(),
            None => ((source_end - tempo.seconds_at(source.beat)) * rate).round(),
        };
        validate_frame(cache_length)?;
        if mode.is_some() && cache_length > 0.0 {
            stretch::validate_rate(rate)?;
        }
        let end = (source_start + cache_length).min(end);
        let clock = if let Some(samples_per_beat) = samples_per_beat {
            WarpClock::Flat {
                offset_frames: source.from * samples_per_beat,
                samples_per_beat,
                reversed,
            }
        } else {
            WarpClock::Mapped {
                tempo: tempo.clone(),
                sample_rate: rate,
                origin: tempo.seconds_at(source.beat),
                start_beat: source.beat,
                window: source.from..source.to,
                reversed,
            }
        };
        let plan = WarpPlan {
            start_frame: source_start as i64,
            cache_frames: cache_length as u64,
            clock,
            anchors: markers,
        };
        let request = WarpRequest {
            inputs: WarpInputs {
                plan: plan.clone(),
                source_rate: audio.sample_rate(),
                source_frames: audio.frames(),
                channels,
                rate,
                pitch,
                mode,
            },
            source_region,
            audio,
            shares_source_window: source_window.is_some(),
        };
        let cache = match deferred {
            Some(deferred) => deferred(request.clone())?,
            None => None,
        };
        let warp = if cache.is_none() && request.plays_directly() {
            Self::RePitch(plan)
        } else {
            let cache = match cache {
                Some(cache) => cache,
                None => WarpCache::installed(request.start()?.complete()?),
            };
            let pages = cache.current().and_then(|pcm| match &pcm.frames {
                Frames::Disk(audio) if audio.frames > 0 => {
                    Some(Arc::new(ClipPages::new(audio.sample_rate, audio.frames)))
                }
                _ => None,
            });
            Self::Cached {
                cache,
                start_frame: plan.start_frame,
                reversed,
                pages,
            }
        };
        let length_beats = samples_per_beat.map_or(length_beats, |spb| (end - start) / spb);
        Ok((warp, start as u64..end as u64, length_beats))
    }

    /// A cache installed later would differ from pages that lookahead has already rendered.
    pub(crate) fn supports_lookahead(&self) -> bool {
        match self {
            Self::RePitch(_) => true,
            Self::Cached { cache, pages, .. } => cache.ready() && pages.is_none(),
        }
    }

    pub(crate) fn pages(&self) -> Option<&Arc<ClipPages>> {
        match self {
            Self::Cached { pages, .. } => pages.as_ref(),
            Self::RePitch(_) => None,
        }
    }

    /// The file behind this clip's pages.
    pub(crate) fn disk(&self) -> Option<&Arc<DiskAudio>> {
        match self {
            Self::Cached { cache, .. } => match &cache.current()?.frames {
                Frames::Disk(audio) => Some(audio),
                Frames::Memory(_) => None,
            },
            Self::RePitch(_) => None,
        }
    }

    /// Cache frames that play over a span counted from the start of the stretch, and whether they
    /// play backwards. Each span includes the frame after it for interpolation.
    pub(crate) fn stream_range(&self, progress: Range<f64>) -> Option<(Range<usize>, bool)> {
        let Self::Cached { reversed, .. } = self else {
            return None;
        };
        let audio = self.ready_cache()?;
        let last = audio.len().checked_sub(1)?;
        let backwards = *reversed != audio.pcm.reverse_source;
        let Range { start, end } = if backwards {
            last as f64 - progress.end..last as f64 - progress.start
        } else {
            progress
        };
        if end < 0.0 || start > last as f64 {
            return None;
        }
        let end = (end as usize).saturating_add(2).min(last + 1);
        Some((start.max(0.0) as usize..end, backwards))
    }

    /// Cache frames for a range of song frames.
    pub(crate) fn stream_frames(&self, block: Range<u64>) -> Option<(Range<usize>, bool)> {
        let Self::Cached { start_frame, .. } = self else {
            return None;
        };
        let at = |frame: u64| (frame as i64 - start_frame) as f64;
        self.stream_range(at(block.start)..at(block.end - 1))
    }

    /// Capture once per clip block so a worker cannot swap PCM between adjacent samples.
    pub(crate) fn ready_cache(&self) -> Option<WarpAudio<'_>> {
        match self {
            Self::Cached { cache, pages, .. } => Some(WarpAudio {
                pcm: cache.current()?,
                pages: pages.as_deref(),
            }),
            Self::RePitch(_) => None,
        }
    }

    pub(crate) fn sample(
        &self,
        source: Option<&Audio>,
        frame: u64,
        cache: Option<WarpAudio<'_>>,
    ) -> [f32; 2] {
        match self {
            Self::RePitch(plan) => {
                let elapsed = (frame as i64 - plan.start_frame) as u64;
                let index = if plan.cache_reversed() {
                    plan.cache_frames - 1 - elapsed
                } else {
                    elapsed
                };
                plan.repitch(source.expect("resident RePitch source"), index)
            }
            Self::Cached {
                start_frame,
                reversed,
                ..
            } => {
                let Some(audio) = cache else {
                    return [0.0; 2];
                };
                let elapsed = (frame as i64 - start_frame) as usize;
                if elapsed >= audio.len() {
                    return [0.0; 2];
                }
                audio.frame(if *reversed != audio.pcm.reverse_source {
                    audio.len() - 1 - elapsed
                } else {
                    elapsed
                })
            }
        }
    }

    pub(crate) fn loop_sample(
        &self,
        source: Option<&Audio>,
        mut progress: f64,
        cache: Option<WarpAudio<'_>>,
    ) -> Option<[f32; 2]> {
        let (length, reversed) = match self {
            Self::RePitch(plan) => (plan.cache_frames, plan.cache_reversed()),
            Self::Cached { reversed, .. } => {
                let audio = cache?;
                (audio.len() as u64, *reversed != audio.pcm.reverse_source)
            }
        };
        let last = length.checked_sub(1)?;
        if reversed {
            progress = last as f64 - progress;
        }
        if !(0.0..=last as f64).contains(&progress) {
            return None;
        }
        let index = progress as u64;
        let at = |index: u64| match (self, cache) {
            (Self::RePitch(plan), _) => {
                plan.repitch(source.expect("resident RePitch source"), index)
            }
            (Self::Cached { .. }, Some(audio)) => audio.frame(index as usize),
            (Self::Cached { .. }, None) => [0.0; 2],
        };
        let a = at(index);
        let b = at((index + 1).min(last));
        let t = progress - index as f64;
        Some(std::array::from_fn(|ch| {
            (f64::from(a[ch]) + f64::from(b[ch] - a[ch]) * t) as f32
        }))
    }
}

impl WarpPlan {
    fn repitch(&self, audio: &Audio, index: u64) -> [f32; 2] {
        interpolate(audio, self.repitch_source(index, audio.frames.len()))
    }

    fn repitch_source(&self, index: u64, frames: usize) -> f64 {
        let source = self.stream_source_at(index as f64, frames);
        if self.reverse_source() {
            frames as f64 - 1.0 - source
        } else {
            source
        }
    }

    pub(crate) fn cache_reversed(&self) -> bool {
        matches!(self.clock, WarpClock::Flat { reversed: true, .. })
    }

    pub(crate) fn reverse_source(&self) -> bool {
        matches!(self.clock, WarpClock::Mapped { reversed: true, .. })
    }

    pub(crate) fn ratio_span(&self) -> f64 {
        match self.clock {
            WarpClock::Flat {
                samples_per_beat, ..
            } => samples_per_beat,
            WarpClock::Mapped { sample_rate, .. } => sample_rate,
        }
    }

    pub(crate) fn stream_source_at(&self, elapsed: f64, source_frames: usize) -> f64 {
        match &self.clock {
            WarpClock::Flat {
                offset_frames,
                samples_per_beat,
                ..
            } => {
                let beat = (*offset_frames + elapsed) / *samples_per_beat;
                position_at(&self.anchors, beat)
            }
            WarpClock::Mapped {
                tempo,
                sample_rate,
                origin,
                start_beat,
                window,
                reversed,
            } => {
                let local = (tempo.beat_at(*origin + elapsed / *sample_rate) - *start_beat)
                    .clamp(0.0, window.end - window.start);
                if *reversed {
                    source_frames as f64 - position_at(&self.anchors, window.end - local)
                } else {
                    position_at(&self.anchors, window.start + local)
                }
            }
        }
    }
}

fn markers(
    clip: &Value,
    source_region: Range<f64>,
    source_frames: usize,
) -> Result<Vec<Anchor>, ClipError> {
    let mut anchors = list(clip, "warpMarkers")?
        .iter()
        .map(|marker| {
            if !marker.is_object() {
                return Err(invalid("warp markers must be objects"));
            }
            Ok(Anchor {
                position: finite(marker, "beat", 0.0)?,
                source_frame: finite(marker, "src", 0.0)?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if anchors.len() < 2 {
        let beats = finite(clip, "warpBeats", 0.0)?;
        if beats <= 0.0 {
            return Err(ClipError::Unsupported(
                "warp without saved markers or a positive length",
            ));
        }
        anchors = vec![
            Anchor {
                position: 0.0,
                source_frame: source_region.start.min(source_frames as f64),
            },
            Anchor {
                position: beats,
                source_frame: source_region.end.min(source_frames as f64),
            },
        ];
    }
    anchors.sort_by(|a, b| a.source_frame.total_cmp(&b.source_frame));
    // The last marker may sit past the file, which plays as silence: a region that starts inside
    // a frame ends up to one frame late (seedAutoWarp, ClipWarpOps.cpp:176).
    if anchors[0].position < 0.0
        || anchors[0].source_frame < 0.0
        || anchors.windows(2).any(|pair| {
            pair[0].position >= pair[1].position || pair[0].source_frame >= pair[1].source_frame
        })
    {
        return Err(invalid(
            "warp marker beats and source frames must increase within the clip",
        ));
    }
    Ok(anchors)
}

/// The window that the stretch of a cut piece was made over, so that the piece reads the original
/// stretch on its frame grid even after repeated cuts. `None` when it has its own.
fn stretched_window(
    preserved: Option<[f64; 3]>,
    retained: Option<RetainedWarpSource>,
    (tempo, start_beat): (&ClipTempo, f64),
    played: &Range<f64>,
    total: f64,
    reversed: bool,
) -> Option<RetainedWarpSource> {
    // A direction change can put the saved cut at the opposite end of the stretch. In that case
    // render this piece from its own play window.
    let head = |low: f64, high: f64| {
        if reversed {
            high - played.end
        } else {
            played.start - low
        }
    };
    let holds = |low: f64, high: f64| low <= played.start && played.end <= high && high <= total;
    let retained = retained.filter(|source| {
        holds(source.from, source.to)
            && (source.beat + head(source.from, source.to) - start_beat).abs() <= 1e-6
    });
    if retained.is_some() {
        return retained;
    }
    let [low, high, anchor] = preserved.filter(|&[low, high, _]| 0.0 <= low && holds(low, high))?;
    let offset = head(low, high);
    let beat = if (start_beat - (anchor + offset)).abs() <= 1e-9 {
        anchor
    } else {
        start_beat - offset
    };
    Some(RetainedWarpSource {
        beat,
        seconds: tempo.seconds_at(beat),
        from: low,
        to: high,
    })
}

/// Largest error in source frames where markers replace a curve between two clocks.
const STRAIGHT: f64 = 0.5;

/// Move the markers and windows of a warped clip that keeps its own timing onto the project's
/// beats, so that it reads the same source frame at every moment of the song.
pub(crate) fn follow_project(
    clip: &mut Value,
    kept: &Retained,
    project: &ClipTempo,
    source_region: Range<f64>,
    source_frames: usize,
) -> Result<(), ClipError> {
    let reversed = setting(clip, "reversed", false)?;
    let anchors = markers(clip, source_region, source_frames)?;
    let (first, last) = (anchors[0].position, anchors.last().unwrap().position);
    let preserved = preserved_window(clip)?;
    let played = play_window(clip, last, preserved.is_some())?;
    let clock = &kept.clock;
    let own = RetainedWarpSource {
        beat: kept.original_start,
        seconds: kept.seconds.start,
        from: played.start,
        to: played.end,
    };
    let source = stretched_window(
        preserved,
        kept.warp_source,
        (clock, kept.original_start),
        &played,
        last,
        reversed,
    )
    .unwrap_or(own);

    // Beats from the head of the stretch, in the direction it plays.
    let elapsed = |position: f64| {
        if reversed {
            source.to - position
        } else {
            position - source.from
        }
    };
    let head = clock.seconds_at(source.beat);
    let seconds = |elapsed: f64| source.seconds + clock.seconds_at(source.beat + elapsed) - head;
    let song = |position: f64| project.beat_at(seconds(elapsed(position)));
    let zero = song(0.0);
    let moved = |position: f64| (song(position) - zero).abs();

    // Between two markers both clocks run straight except at their own nodes.
    let (low, high) = if reversed {
        (elapsed(last), elapsed(first))
    } else {
        (elapsed(first), elapsed(last))
    };
    let mut bends: Vec<f64> = clock
        .warp_anchors(source.beat + low, source.beat + high)
        .map(|(beat, _)| beat - source.beat)
        .chain(
            project
                .warp_anchors(
                    project.beat_at(seconds(low)),
                    project.beat_at(seconds(high)),
                )
                .map(|(_, at)| clock.beat_at(at - source.seconds + head) - source.beat),
        )
        .map(|beats| {
            if reversed {
                source.to - beats
            } else {
                source.from + beats
            }
        })
        .collect();
    bends.sort_by(f64::total_cmp);
    let point = |position: f64| [position_at(&anchors, position), moved(position)];
    let mut points = vec![point(first)];
    for pair in anchors.windows(2) {
        let (from, to) = (pair[0].position, pair[1].position);
        let begin = bends.partition_point(|&bend| bend <= from + 1e-6);
        let end = bends.partition_point(|&bend| bend < to - 1e-6);
        let span: Vec<_> = std::iter::once(from)
            .chain(bends[begin..end.max(begin)].iter().copied())
            .chain(std::iter::once(to))
            .map(point)
            .collect();
        straighten(&span, &mut points);
    }

    clip["warpMarkers"] = points
        .iter()
        .map(|[frame, beat]| json!({"src":frame, "beat":beat}))
        .collect();
    clip["warpBeats"] = json!(moved(last));
    let whole = played.start == 0.0 && played.end == last;
    clip["warpPlayStart"] = json!(if whole { 0.0 } else { moved(played.start) });
    clip["warpPlayEnd"] = json!(if whole { 0.0 } else { moved(played.end) });
    if (source.from, source.to) == (played.start, played.end) {
        clip.as_object_mut()
            .map(|clip| clip.remove("warpSourceWindow"));
    } else {
        clip["warpSourceWindow"] = json!({
            "playStart": moved(source.from),
            "playEnd": moved(source.to),
            "startBeat": project.beat_at(source.seconds),
        });
    }
    Ok(())
}

/// Append the points after the first that a straight line cannot stand in for.
fn straighten(points: &[[f64; 2]], kept: &mut Vec<[f64; 2]>) {
    let mut spans = vec![(0, points.len() - 1)];
    while let Some((from, to)) = spans.pop() {
        let ([a, start], [b, end]) = (points[from], points[to]);
        let furthest = (from + 1..to)
            .map(|index| {
                let [frame, beat] = points[index];
                let line = a + (b - a) * ((beat - start) / (end - start));
                (index, (frame - line).abs())
            })
            .max_by(|x, y| x.1.total_cmp(&y.1));
        match furthest {
            Some((index, error)) if error > STRAIGHT => {
                spans.push((index, to));
                spans.push((from, index));
            }
            _ => kept.push([b, end]),
        }
    }
}

fn preserved_window(clip: &Value) -> Result<Option<[f64; 3]>, ClipError> {
    let window = &clip["warpSourceWindow"];
    if !clip["loop"].is_null() || window.is_null() {
        return Ok(None);
    }
    Ok(Some([
        finite(window, "playStart", -1.0)?,
        finite(window, "playEnd", -1.0)?,
        finite(window, "startBeat", -1.0)?,
    ]))
}

fn play_window(clip: &Value, total: f64, preserved: bool) -> Result<Range<f64>, ClipError> {
    let end = finite(clip, "warpPlayEnd", 0.0)?;
    let start = finite(clip, "warpPlayStart", 0.0)?;
    if preserved && 0.0 <= start && start < end && end <= total {
        return Ok(start..end);
    }
    Ok(warp_play_window(start, end, total))
}

/// Resolve a saved play window in beats. An omitted or zero end follows the last warp marker.
pub fn warp_play_window(start: f64, end: f64, total: f64) -> Range<f64> {
    let minimum = total.min(1e-4);
    if end == 0.0 {
        let start = if (0.0..total).contains(&start) {
            start.min(total - minimum)
        } else {
            0.0
        };
        return start..total;
    }
    if end < 0.0 {
        return 0.0..total;
    }
    let start = start.clamp(0.0, total - minimum);
    start..end.clamp((start + minimum).min(total), total)
}

/// Absolute frame and beat pairs for the played window, including interpolated boundaries.
pub fn warp_window_markers(
    clip: &Value,
    source_region: Range<f64>,
    source_frames: usize,
) -> Result<Vec<[f64; 2]>, ClipError> {
    let anchors = markers(clip, source_region, source_frames)?;
    let preserved = preserved_window(clip)?.is_some();
    let window = play_window(clip, anchors.last().unwrap().position, preserved)?;
    let first = [position_at(&anchors, window.start), window.start];
    let last = [position_at(&anchors, window.end), window.end];
    Ok(std::iter::once(first)
        .chain(
            anchors
                .into_iter()
                .filter(|a| window.start < a.position && a.position < window.end)
                .map(|a| [a.source_frame, a.position]),
        )
        .chain(std::iter::once(last))
        .collect())
}

fn position_at(anchors: &[Anchor], position: f64) -> f64 {
    let next = anchors.partition_point(|anchor| anchor.position <= position);
    if next == 0 {
        return anchors[0].source_frame;
    }
    let a = anchors[next - 1];
    let Some(b) = anchors.get(next) else {
        return a.source_frame;
    };
    let t = (position - a.position) / (b.position - a.position);
    a.source_frame + (b.source_frame - a.source_frame) * t
}
