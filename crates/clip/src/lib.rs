// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! Non-destructive arrangement audio playback. Prepare on the control side and
//! borrow the prepared clip during rendering.

mod envelope;
mod looping;
mod pages;
mod retained;
mod stretch;
#[doc(hidden)]
pub use stretch::{SamplerStretch, SamplerStretchInput};
mod tempo;
mod warp;

use std::{ops::Range, sync::Arc};

pub use envelope::Envelopes as ClipEnvelopes;
use envelope::Envelopes;
use looping::{LoopPlayback, Source};
use ndms_media::{Audio, DiskAudio};
use ndms_transport::TempoMap;
use retained::Retained;
use serde::de::DeserializeOwned;
use serde_json::Value;
use warp::{WarpPlayback, WarpSource};

pub use pages::{ClipPages, PAGE_FRAMES, PageObserver, PageRequest, PageStats, PageWindow};
pub use retained::on_project_clock;
pub use tempo::ClipTempo;
pub use warp::{
    LONG_WARP_FRAMES, WarpActivation, WarpCache, WarpInputs, WarpPcm, WarpRequest, WarpWork,
    warp_play_window, warp_window_markers,
};

const MAX_EXACT_FRAME: f64 = (1_u64 << 53) as f64;

#[derive(Debug, thiserror::Error)]
pub enum ClipError {
    #[error("{0}")]
    Invalid(String),
    #[error("unsupported {0}")]
    Unsupported(&'static str),
    /// The clip is sound, but there is no room for the audio that has to be prepared for it.
    #[error("{0}")]
    Storage(String),
}

#[derive(Clone, Debug)]
pub struct Clip {
    audio: ClipAudio,
    range: Range<u64>,
    gain: f32,
    playback: Playback,
    shape: Option<Shape>,
    active: bool,
}

#[derive(Clone, Debug)]
enum ClipAudio {
    Memory(Arc<Audio>),
    Disk {
        source: Arc<DiskAudio>,
        pages: Option<Arc<ClipPages>>,
    },
}

impl ClipAudio {
    fn sample_rate(&self) -> u32 {
        match self {
            Self::Memory(audio) => audio.sample_rate,
            Self::Disk { source, .. } => source.sample_rate,
        }
    }

    fn frames(&self) -> usize {
        match self {
            Self::Memory(audio) => audio.frames.len(),
            Self::Disk { source, .. } => source.frames,
        }
    }

    fn memory(&self) -> Option<&Audio> {
        match self {
            Self::Memory(audio) => Some(audio),
            Self::Disk { .. } => None,
        }
    }

    fn warp_source(&self) -> WarpSource {
        match self {
            Self::Memory(audio) => WarpSource::Memory(Arc::clone(audio)),
            Self::Disk { source, .. } => WarpSource::Disk(Arc::clone(source)),
        }
    }
}

/// Saved markers or a positive beat extent can anchor the warp cache.
pub fn has_warp_geometry(clip: &Value) -> bool {
    clip["warpMarkers"]
        .as_array()
        .is_some_and(|markers| markers.len() >= 2)
        || clip["warpBeats"].as_f64().is_some_and(|beats| beats > 0.0)
}

#[derive(Clone, Debug)]
enum Playback {
    Varispeed {
        start: f64,
        length: f64,
        edge: f64,
        source_offset: f64,
        ratio: f64,
        reverse_from: Option<f64>,
        joined_edges: u8,
        beat_extent: [f64; 2],
    },
    Loop(Box<LoopPlayback>),
    Warp(WarpPlayback),
}

#[derive(Clone, Debug)]
struct Shape {
    envelopes: Envelopes,
    tempo: ClipTempo,
    sample_rate: f64,
    start_beat: f64,
    length_beats: f64,
    offset_seconds: f64,
}

impl Clip {
    /// Prepare a canonical audio clip using already-decoded shared PCM.
    /// Inactive clips retain the legacy arrangement bounds and mix silence.
    /// Resolve track-level joins before passing their effective `joinedEdges` mask.
    pub fn prepare(
        clip: &Value,
        audio: Arc<Audio>,
        sample_rate: impl Into<f64>,
        tempo: &TempoMap,
        active: bool,
    ) -> Result<Self, ClipError> {
        Self::prepare_with_clock(
            clip,
            audio,
            sample_rate,
            &ClipTempo::prepare(tempo)?,
            active,
        )
    }

    /// Prepare a clip using a clock compiled once for the arrangement.
    pub fn prepare_with_clock(
        clip: &Value,
        audio: Arc<Audio>,
        sample_rate: impl Into<f64>,
        tempo: &ClipTempo,
        active: bool,
    ) -> Result<Self, ClipError> {
        Self::prepare_with_source(clip, audio, 2, sample_rate, tempo, active)
    }

    /// Prepare using the source channel count reported by the decoder.
    pub fn prepare_with_source(
        clip: &Value,
        audio: Arc<Audio>,
        channels: u16,
        sample_rate: impl Into<f64>,
        tempo: &ClipTempo,
        active: bool,
    ) -> Result<Self, ClipError> {
        Self::prepare_inner(
            clip,
            ClipAudio::Memory(audio),
            channels,
            sample_rate.into(),
            tempo,
            active,
            None,
        )
    }

    /// Prepare bounded disk varispeed playback or a cache-backed warp.
    pub fn prepare_streamed(
        clip: &Value,
        (source, pages): (Arc<DiskAudio>, Option<Arc<ClipPages>>),
        channels: u16,
        sample_rate: impl Into<f64>,
        tempo: &ClipTempo,
        active: bool,
        deferred: Option<&mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>>,
    ) -> Result<Self, ClipError> {
        let warped = active && setting(clip, "warpEnabled", 0_i32)? != 0;
        if warped && !has_warp_geometry(clip) {
            return Err(ClipError::Unsupported("streaming with clip warp"));
        }
        if pages.is_none() && !warped {
            return Err(invalid("streamed varispeed clip requires source pages"));
        }
        Self::prepare_inner(
            clip,
            ClipAudio::Disk { source, pages },
            channels,
            sample_rate.into(),
            tempo,
            active,
            deferred,
        )
    }

    /// Validate an unwarped disk loop without allocating playback pages.
    pub fn validate_streamed_loop(
        clip: &Value,
        source: Arc<DiskAudio>,
        sample_rate: impl Into<f64>,
        tempo: &ClipTempo,
        active: bool,
    ) -> Result<(), ClipError> {
        let channels = source.channels;
        Self::prepare_inner(
            clip,
            ClipAudio::Disk {
                source,
                pages: None,
            },
            channels,
            sample_rate.into(),
            tempo,
            active,
            None,
        )
        .map(|_| ())
    }

    /// Use an externally staged warp cache while preserving normal clip geometry.
    pub fn prepare_with_warp(
        clip: &Value,
        audio: Arc<Audio>,
        channels: u16,
        sample_rate: impl Into<f64>,
        tempo: &ClipTempo,
        active: bool,
        deferred: &mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>,
    ) -> Result<Self, ClipError> {
        Self::prepare_inner(
            clip,
            ClipAudio::Memory(audio),
            channels,
            sample_rate.into(),
            tempo,
            active,
            Some(deferred),
        )
    }

    fn prepare_inner(
        clip: &Value,
        audio: ClipAudio,
        channels: u16,
        rate: f64,
        tempo: &ClipTempo,
        active: bool,
        deferred: Option<&mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>>,
    ) -> Result<Self, ClipError> {
        if !clip.is_object()
            || !(f64::MIN_POSITIVE..=f64::from(u32::MAX)).contains(&rate)
            || audio.sample_rate() == 0
        {
            return Err(invalid("expected a clip object and positive sample rates"));
        }
        if !matches!(channels, 1 | 2) {
            return Err(invalid("expected mono or stereo clip audio"));
        }
        let (source_offset, source_length) = source_region(clip, audio.frames())?;
        let gain = sample_value(clip, "gain", 1.0)?;
        let start_beat = finite(clip, "startBeat", 0.0)?;
        let retained = if active {
            Retained::prepare(&clip["retainedTiming"])?
        } else {
            None
        };
        let start_beat = retained
            .as_ref()
            .map_or(start_beat, |timing| tempo.beat_at(timing.seconds.start));
        let start = settle(
            retained
                .as_ref()
                .map_or_else(|| tempo.seconds_at(start_beat), |t| t.seconds.start)
                * rate,
        );
        validate_frame(start)?;
        let reversed = active && setting(clip, "reversed", false)?;
        let warped = active && setting(clip, "warpEnabled", 0_i32)? != 0;
        let looped = !clip["loop"].is_null();
        if active && !looped && !clip["loopTiming"].is_null() {
            return Err(invalid("loopTiming requires a loop"));
        }
        let (shape_clock, envelope_start_beat, offset_seconds) = retained
            .as_ref()
            .map_or((tempo, start_beat, 0.0), Retained::shape_clock);
        let joined_edges = if active {
            setting::<u8>(clip, "joinedEdges", 0)?
        } else {
            0
        };
        if joined_edges > 3 {
            return Err(invalid("joinedEdges must be between 0 and 3"));
        }
        let (range, playback, length_beats) = if warped {
            let anchor = if looped {
                start_beat - finite(&clip["loopTiming"], "offset", 0.0)?
            } else {
                start_beat
            };
            let (warp, range, length_beats) = WarpPlayback::prepare(
                clip,
                retained
                    .as_ref()
                    .map_or((tempo, anchor, None, None), |timing| {
                        (
                            &timing.clock,
                            timing.original_start,
                            (!looped).then(|| timing.seconds.clone()),
                            (!looped).then_some(timing.warp_source).flatten(),
                        )
                    }),
                rate,
                source_offset..source_offset + source_length as f64,
                (audio.warp_source(), channels),
                reversed,
                deferred,
            )?;
            if looped {
                let (looped, range) = LoopPlayback::prepare(
                    clip,
                    tempo,
                    retained.as_ref(),
                    start_beat..start_beat + length_beats,
                    rate,
                    Source::Warp(warp),
                    joined_edges,
                )?;
                (range, Playback::Loop(Box::new(looped)), length_beats)
            } else {
                (range, Playback::Warp(warp), length_beats)
            }
        } else {
            let pitch = if active {
                sample_value(clip, "pitchSemitones", 0.0)?
            } else {
                0.0
            };
            let ratio = f64::from(audio.sample_rate()) / rate * (f64::from(pitch) / 12.0).exp2();
            if !ratio.is_finite() || ratio <= 0.0 {
                return Err(invalid("pitch exceeds the supported playback rate"));
            }
            if matches!(audio, ClipAudio::Disk { .. }) && ratio > 128.0 {
                return Err(ClipError::Unsupported(
                    "streaming beyond 128 source frames per output frame",
                ));
            }
            let length = source_length as f64 / ratio;
            let end = start + length;
            validate_frame(end)?;
            let end_beat = tempo.beat_at(end / rate);
            let shape_length =
                shape_clock.beat_at(end / rate - offset_seconds) - envelope_start_beat;
            let loop_playback = if looped {
                let prepared = LoopPlayback::prepare(
                    clip,
                    tempo,
                    retained.as_ref(),
                    start_beat..end_beat,
                    rate,
                    Source::Varispeed {
                        frames: source_offset..source_offset + source_length as f64 - 1.0,
                        ratio,
                        reversed,
                    },
                    joined_edges,
                );
                match prepared {
                    Ok(value) => Some(value),
                    Err(error) if active => return Err(error),
                    Err(_) => None,
                }
            } else {
                None
            };
            if let Some((playback, range)) = loop_playback {
                (range, Playback::Loop(Box::new(playback)), shape_length)
            } else {
                (
                    start.ceil() as u64..end.ceil() as u64,
                    Playback::Varispeed {
                        start,
                        length,
                        edge: (3.0 * rate / 1000.0).min(length * 0.5),
                        source_offset,
                        ratio,
                        reverse_from: reversed
                            .then_some(source_offset + source_length as f64 - 1.0),
                        joined_edges,
                        beat_extent: [start_beat, end_beat],
                    },
                    shape_length,
                )
            }
        };

        if matches!(audio, ClipAudio::Disk { .. })
            && let Playback::Loop(looped) = &playback
            && looped.warp().is_none()
            && let Some(window) = looped.disk_window()
            && window.last - window.first + 1 > pages::CACHE_PAGES
        {
            return Err(ClipError::Unsupported(
                "streaming a varispeed clip loop beyond eight WAV pages",
            ));
        }

        let shape = if active {
            Some(Shape {
                envelopes: Envelopes::prepare(clip)?,
                tempo: shape_clock.clone(),
                sample_rate: rate,
                start_beat: envelope_start_beat,
                length_beats,
                offset_seconds,
            })
        } else {
            None
        };
        Ok(Self {
            audio,
            range,
            gain,
            playback,
            shape,
            active,
        })
    }

    /// Swap staged curves in place. The caller keeps the old storage for rollback.
    pub fn swap_envelopes(&mut self, replacement: &mut ClipEnvelopes) -> bool {
        let Some(shape) = &mut self.shape else {
            return false;
        };
        std::mem::swap(&mut shape.envelopes, replacement);
        true
    }

    pub fn end_frame(&self) -> u64 {
        self.range.end
    }

    /// Unwarped start and end beats for control-side take-join resolution.
    pub fn unwarped_beat_extent(&self) -> Option<Range<f64>> {
        match self.playback {
            Playback::Varispeed {
                beat_extent: [head, tail],
                ..
            } => Some(head..tail),
            Playback::Loop(ref looped) => looped.beat_extent.clone(),
            Playback::Warp(_) => None,
        }
    }

    /// Apply the effective joined-edge mask after comparing neighboring clips.
    pub fn set_joined_edges(&mut self, bits: u8) {
        match &mut self.playback {
            Playback::Varispeed { joined_edges, .. } => *joined_edges = bits & 3,
            Playback::Loop(looped) => looped.joined_edges = bits & 3,
            Playback::Warp(_) => {}
        }
    }

    /// Source pages needed for a timeline range, including the interpolation successor.
    pub fn stream_window(&self, block: Range<u64>) -> Option<(&ClipPages, PageWindow)> {
        self.stream_window_on_grid(block, 0.0)
    }

    /// Source pages for a render span starting at an exact song-frame coordinate.
    pub fn stream_window_at(&self, origin: f64, frames: usize) -> Option<(&ClipPages, PageWindow)> {
        let (block, phase) = sample_grid(origin, frames)?;
        self.stream_window_on_grid(block, phase)
    }

    fn stream_window_on_grid(
        &self,
        block: Range<u64>,
        phase: f64,
    ) -> Option<(&ClipPages, PageWindow)> {
        let pages = self.pages()?;
        let range = self.stream_source_range(block, phase, pages.frames())?;
        Some((pages, page_window(range)))
    }

    fn warp(&self) -> Option<&WarpPlayback> {
        match &self.playback {
            Playback::Varispeed { .. } => None,
            Playback::Loop(looped) => looped.warp(),
            Playback::Warp(warp) => Some(warp),
        }
    }

    fn pages(&self) -> Option<&ClipPages> {
        // A warped clip reads its stretched audio, never its source.
        if let Some(warp) = self.warp() {
            return warp.pages().map(Arc::as_ref);
        }
        match &self.audio {
            ClipAudio::Disk { pages, .. } => pages.as_deref(),
            ClipAudio::Memory(_) => None,
        }
    }

    /// Warped audio on disk that a worker has to read into this clip's pages.
    pub fn warp_stream(&self) -> Option<(&Arc<DiskAudio>, &Arc<ClipPages>)> {
        let warp = self.warp()?;
        Some((warp.disk()?, warp.pages()?))
    }

    fn stream_source_range(
        &self,
        block: Range<u64>,
        phase: f64,
        total: usize,
    ) -> Option<(Range<usize>, bool)> {
        let range = self.playback_range(phase);
        let begin = range.start.max(block.start);
        let end = range.end.min(block.end);
        if !self.active || end <= begin || total == 0 {
            return None;
        }
        let (start, source_offset, ratio, reverse_from) = match &self.playback {
            &Playback::Varispeed {
                start,
                source_offset,
                ratio,
                reverse_from,
                ..
            } => (start, source_offset, ratio, reverse_from),
            Playback::Warp(warp) => return warp.stream_frames(begin..end),
            Playback::Loop(looped) => {
                if self.pinned_loop_window().is_some() {
                    return None;
                }
                return looped.stream_range(begin as f64 + phase, (end - begin) as usize);
            }
        };
        let coordinate = |frame: u64| {
            source_coordinate(
                frame as f64 + phase,
                start,
                ratio,
                source_offset,
                reverse_from,
            )
        };
        let left = coordinate(begin);
        let right = coordinate(end - 1);
        let first = (left.min(right) as usize).min(total - 1);
        let end = (left.max(right) as usize).saturating_add(2).min(total);
        Some((first..end, reverse_from.is_some()))
    }

    /// A compact looping region fits in an immutable read-ahead window.
    pub fn pinned_loop_window(&self) -> Option<(&ClipPages, PageWindow)> {
        match &self.playback {
            Playback::Loop(looped) if self.active => {
                let pages = self.pages()?;
                let window = looped.disk_window()?;
                (window.last - window.first < pages::CACHE_PAGES).then_some((pages, window))
            }
            _ => None,
        }
    }

    /// Where a longer warped loop wraps to. Its pages must stay resident.
    pub fn loop_head_window(&self, frames: usize) -> Option<(&ClipPages, PageWindow)> {
        match &self.playback {
            Playback::Loop(looped) if self.active && self.pinned_loop_window().is_none() => {
                let pages = self.pages()?;
                Some((pages, page_window(looped.head_range(frames)?)))
            }
            _ => None,
        }
    }

    pub fn has_disk_pages(&self) -> bool {
        self.pages().is_some()
    }

    pub fn supports_lookahead(&self) -> bool {
        self.warp().is_none_or(WarpPlayback::supports_lookahead)
    }

    pub fn start_frame(&self) -> u64 {
        self.range.start
    }

    /// Add this clip to an existing block. The output slice starts at
    /// `block.start` and mixing stops at its length or `block.end`, whichever comes first.
    pub fn mix(&self, output: &mut [[f32; 2]], block: Range<u64>) {
        self.mix_with_pages(output, block, 0.0);
    }

    /// Mix a render span whose first sample is at an exact song-frame coordinate.
    pub fn mix_at(&self, output: &mut [[f32; 2]], origin: f64) {
        if let Some((block, phase)) = sample_grid(origin, output.len()) {
            self.mix_with_pages(output, block, phase);
        }
    }

    fn mix_with_pages(&self, output: &mut [[f32; 2]], block: Range<u64>, phase: f64) {
        let span = block.start
            ..block
                .end
                .min(block.start.saturating_add(output.len() as u64));
        if let Some((pages, window)) = self.stream_window_on_grid(span, phase) {
            pages.request(window, false);
        }
        let _ = self.mix_with_disk(output, block, phase, |output, block, _, pages| {
            self.mix_varispeed(output, block.start as f64 + phase, |source| {
                pages.interpolate(source)
            });
            Ok(())
        });
    }

    /// Render a decoded clip on a selection's sample grid, including fractional seeks.
    pub fn mix_bounce(&self, output: &mut [[f32; 2]], origin: f64) -> Result<(), ClipError> {
        validate_frame(origin)?;
        if origin < 0. {
            return Err(invalid("negative bounce origin"));
        }
        if self.audio.memory().is_none() {
            return Err(ClipError::Unsupported("bounce requires decoded PCM"));
        }
        let first = origin.round() as u64;
        let range = first..first.saturating_add(output.len() as u64);
        let phase = if matches!(self.playback, Playback::Warp(_)) {
            0.0
        } else {
            origin - first as f64
        };
        self.mix_with_disk(output, range, phase, |_, _, _, _| unreachable!())
    }

    /// Worker-only dry render. Read the bounded source window without changing the live cache.
    pub fn mix_ahead(
        &self,
        output: &mut [[f32; 2]],
        block: Range<u64>,
        scratch: &mut Vec<[f32; 2]>,
    ) -> Result<(), ClipError> {
        self.mix_with_disk(output, block, 0., |output, block, source, _| {
            let Some((frames, _)) = self.stream_source_range(block.clone(), 0.0, source.frames)
            else {
                return Ok(());
            };
            scratch.resize(frames.len(), [0.0; 2]);
            let read = source
                .read_frames(frames.start, scratch)
                .map_err(|error| invalid(format!("cannot read lookahead audio: {error}")))?;
            if read != frames.len() {
                return Err(invalid("truncated lookahead audio"));
            }
            self.mix_varispeed(output, block.start as f64, |position| {
                interpolate_from(position, i64::MAX, |frame| {
                    (frame as usize)
                        .checked_sub(frames.start)
                        .and_then(|offset| scratch.get(offset))
                        .copied()
                        .unwrap_or([0.0; 2])
                })
            });
            Ok(())
        })
    }

    fn playback_range(&self, phase: f64) -> Range<u64> {
        if phase == 0.0 {
            return self.range.clone();
        }
        let extent = match &self.playback {
            Playback::Varispeed { start, length, .. } => *start..*start + *length,
            Playback::Loop(looped) => looped.frame_extent(),
            // The warp cache uses the nearest integer sample on the prepared clock.
            Playback::Warp(_) => return self.range.clone(),
        };
        settle(extent.start - phase).ceil() as u64..settle(extent.end - phase).ceil() as u64
    }

    fn mix_with_disk(
        &self,
        output: &mut [[f32; 2]],
        block: Range<u64>,
        phase: f64,
        disk: impl FnOnce(&mut [[f32; 2]], Range<u64>, &DiskAudio, &ClipPages) -> Result<(), ClipError>,
    ) -> Result<(), ClipError> {
        let range = self.playback_range(phase);
        let start = range.start.max(block.start);
        let end = range
            .end
            .min(block.end)
            .min(block.start.saturating_add(output.len() as u64));
        if !self.active || end <= start {
            return Ok(());
        }
        let begin = (start - block.start) as usize;
        let output = &mut output[begin..begin + (end - start) as usize];
        match &self.playback {
            Playback::Varispeed { .. } => match &self.audio {
                ClipAudio::Memory(audio) => {
                    self.mix_varispeed(output, start as f64 + phase, |source| {
                        interpolate(audio, source)
                    })
                }
                ClipAudio::Disk { source, pages } => {
                    disk(
                        output,
                        start..end,
                        source,
                        pages.as_ref().expect("prepared varispeed pages"),
                    )?;
                }
            },
            Playback::Loop(looped) => {
                let audio = self.audio.memory();
                let decode = |position, last| match &self.audio {
                    ClipAudio::Memory(audio) => interpolate_with_limit(audio, position, last),
                    ClipAudio::Disk { pages, .. } => pages
                        .as_ref()
                        .expect("prepared loop pages")
                        .interpolate_with_limit(position, last),
                };
                looped.mix(
                    (audio, decode),
                    output,
                    start as f64 + phase,
                    self.gain,
                    self.shape.as_ref().map(|shape| &shape.envelopes),
                );
            }
            Playback::Warp(warp) => {
                let cache = warp.ready_cache();
                let shape_start = start as f64 + phase;
                for (i, output) in output.iter_mut().enumerate() {
                    let frame = start + i as u64;
                    let sample = warp.sample(self.audio.memory(), frame, cache);
                    let shaped = self.apply_shape(sample, shape_start + i as f64);
                    output[0] += shaped[0] * self.gain;
                    output[1] += shaped[1] * self.gain;
                }
            }
        }
        Ok(())
    }

    fn mix_varispeed(
        &self,
        output: &mut [[f32; 2]],
        first: f64,
        interpolate: impl Fn(f64) -> [f32; 2],
    ) {
        let Playback::Varispeed {
            start,
            length,
            edge,
            source_offset,
            ratio,
            reverse_from,
            joined_edges,
            ..
        } = self.playback
        else {
            unreachable!("prepared varispeed clip")
        };
        // An aligned source between the two fades needs neither a second sample nor a per-frame clock.
        let elapsed = first - start;
        if ratio == 1.0
            && reverse_from.is_none()
            && self
                .shape
                .as_ref()
                .is_none_or(|shape| shape.envelopes.is_empty())
            && first.fract() == 0.0
            && start.fract() == 0.0
            && source_offset.fract() == 0.0
            && edge_gain(elapsed, length, edge, joined_edges) == 1.0
            && edge_gain(
                elapsed + (output.len() - 1) as f64,
                length,
                edge,
                joined_edges,
            ) == 1.0
            && let ClipAudio::Memory(audio) = &self.audio
            && let Some(source) = audio.frames.get((source_offset + elapsed) as usize..)
            && let Some(samples) = source.get(..output.len())
        {
            for (out, sample) in output.iter_mut().zip(samples) {
                out[0] += sample[0] * self.gain;
                out[1] += sample[1] * self.gain;
            }
            return;
        }
        for (i, output) in output.iter_mut().enumerate() {
            let frame = first + i as f64;
            let elapsed = frame - start;
            let source = source_coordinate(frame, start, ratio, source_offset, reverse_from);
            let fade = edge_gain(elapsed, length, edge, joined_edges);
            let sample = interpolate(source);
            let scaled = sample.map(|v| v * self.gain * fade);
            let shaped = self.apply_shape(scaled, frame);
            output[0] += shaped[0];
            output[1] += shaped[1];
        }
    }

    #[inline]
    fn apply_shape(&self, mut sample: [f32; 2], frame: f64) -> [f32; 2] {
        if let Some(shape) = &self.shape
            && !shape.envelopes.is_empty()
        {
            let beat = shape
                .tempo
                .beat_at(frame / shape.sample_rate - shape.offset_seconds)
                - shape.start_beat;
            shape.envelopes.apply(&mut sample, beat, shape.length_beats);
        }
        sample
    }
}

fn source_coordinate(
    frame: f64,
    start: f64,
    ratio: f64,
    source_offset: f64,
    reverse_from: Option<f64>,
) -> f64 {
    let elapsed = frame - start;
    match reverse_from {
        Some(head) => (head - elapsed * ratio).max(source_offset),
        None => source_offset + elapsed * ratio,
    }
}

fn interpolate(audio: &Audio, source: f64) -> [f32; 2] {
    interpolate_with_limit(audio, source, i64::MAX)
}

fn interpolate_with_limit(audio: &Audio, source: f64, last: i64) -> [f32; 2] {
    interpolate_from(source, last, |i| {
        audio.frames.get(i as usize).copied().unwrap_or([0.0; 2])
    })
}

fn interpolate_from(source: f64, last: i64, fetch: impl Fn(i64) -> [f32; 2]) -> [f32; 2] {
    let index = source.floor() as i64;
    let fraction = source - index as f64;
    let first = fetch(index);
    let second = fetch(index.saturating_add(1).min(last));
    std::array::from_fn(|channel| {
        (f64::from(first[channel]) + f64::from(second[channel] - first[channel]) * fraction) as f32
    })
}

fn edge_gain(elapsed: f64, length: f64, edge: f64, joined_edges: u8) -> f32 {
    if edge <= 1.0 {
        return 1.0;
    }
    let head = if joined_edges & 1 == 0 { elapsed } else { edge };
    let tail = if joined_edges & 2 == 0 {
        length - elapsed
    } else {
        edge
    };
    (head.min(tail) / edge).clamp(0.0, 1.0) as f32
}

fn page_window((frames, reverse): (Range<usize>, bool)) -> PageWindow {
    PageWindow {
        first: frames.start / PAGE_FRAMES,
        last: (frames.end - 1) / PAGE_FRAMES,
        reverse,
    }
}

fn invalid(message: impl Into<String>) -> ClipError {
    ClipError::Invalid(message.into())
}

fn sample_grid(origin: f64, frames: usize) -> Option<(Range<u64>, f64)> {
    if !(0.0..MAX_EXACT_FRAME).contains(&origin) {
        return None;
    }
    let first = origin.round() as u64;
    Some((
        first..first.saturating_add(frames as u64),
        origin - first as f64,
    ))
}

/// A position that rounding error moved off its frame. Without this, a clip that starts a hair
/// late leaves its first frame silent, and the halves of a cut have a gap between them.
fn settle(frame: f64) -> f64 {
    let whole = frame.round();
    if (frame - whole).abs() < 1e-7 {
        whole
    } else {
        frame
    }
}

/// The source offset and the frames that play from it (Track.cpp:73).
fn source_region(clip: &Value, source_frames: usize) -> Result<(f64, usize), ClipError> {
    let offset = finite(clip, "sourceOffsetFrames", 0.0)?;
    if offset < 0.0 {
        return Err(invalid("has an invalid source offset"));
    }
    let available = source_frames.saturating_sub(offset as usize);
    let length = setting::<i64>(clip, "lengthFrames", 0)?;
    let length = if length > 0 {
        available.min(usize::try_from(length).unwrap_or(usize::MAX))
    } else {
        available
    };
    Ok((offset, length))
}

fn validate_frame(frame: f64) -> Result<(), ClipError> {
    if frame.is_finite() && frame.abs() < MAX_EXACT_FRAME {
        Ok(())
    } else {
        Err(invalid("exceeds the timeline frame range"))
    }
}

fn setting<T: DeserializeOwned>(object: &Value, field: &str, default: T) -> Result<T, ClipError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => T::deserialize(value).map_err(|error| invalid(format!("{field}: {error}"))),
    }
}

fn finite(object: &Value, field: &str, default: f64) -> Result<f64, ClipError> {
    let value = setting(object, field, default)?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(invalid(format!("{field} must be finite")))
    }
}

fn sample_value(object: &Value, field: &str, default: f32) -> Result<f32, ClipError> {
    let value = setting(object, field, default)?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(invalid(format!("{field} must be finite")))
    }
}

fn list<'a>(object: &'a Value, field: &str) -> Result<&'a [Value], ClipError> {
    match object.get(field) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(values)) => Ok(values),
        _ => Err(invalid(format!("{field} must be an array"))),
    }
}
