// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! Non-destructive arrangement audio playback. Prepare on the control side and
//! borrow the prepared clip during rendering.

mod envelope;
mod looping;
mod pages;
mod retained;
mod stretch;
mod tempo;
mod warp;

use std::{ops::Range, sync::Arc};

use envelope::Envelopes;
use looping::{LoopPlayback, Source};
use ndms_media::Audio;
use ndms_transport::TempoMap;
use retained::Retained;
use serde::de::DeserializeOwned;
use serde_json::Value;
use warp::WarpPlayback;

pub use pages::{ClipPages, PAGE_FRAMES, PageObserver, PageRequest, PageStats, PageWindow};
pub use tempo::ClipTempo;
pub use warp::{WarpActivation, WarpCache, WarpPcm, WarpRequest, WarpWork};

#[derive(Debug, thiserror::Error)]
pub enum ClipError {
    #[error("{0}")]
    Invalid(String),
    #[error("unsupported {0}")]
    Unsupported(&'static str),
}

#[derive(Debug)]
pub struct Clip {
    audio: ClipAudio,
    range: Range<u64>,
    gain: f32,
    playback: Playback,
    shape: Option<Shape>,
    active: bool,
}

#[derive(Debug)]
enum ClipAudio {
    Memory(Arc<Audio>),
    Pages(Arc<ClipPages>),
}

impl ClipAudio {
    fn sample_rate(&self) -> u32 {
        match self {
            Self::Memory(audio) => audio.sample_rate,
            Self::Pages(audio) => audio.sample_rate(),
        }
    }

    fn frames(&self) -> usize {
        match self {
            Self::Memory(audio) => audio.frames.len(),
            Self::Pages(audio) => audio.frames(),
        }
    }

    fn memory(&self) -> &Arc<Audio> {
        match self {
            Self::Memory(audio) => audio,
            Self::Pages(_) => unreachable!("transformed clips need decoded PCM"),
        }
    }
}

#[derive(Debug)]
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

#[derive(Debug)]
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
        sample_rate: u32,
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
        sample_rate: u32,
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
        sample_rate: u32,
        tempo: &ClipTempo,
        active: bool,
    ) -> Result<Self, ClipError> {
        Self::prepare_inner(
            clip,
            ClipAudio::Memory(audio),
            channels,
            sample_rate,
            tempo,
            active,
            None,
        )
    }

    /// Prepare the same varispeed signal against a bounded on-disk PCM cache.
    /// Source transforms which require a decoded buffer remain memory-only.
    pub fn prepare_streamed(
        clip: &Value,
        audio: Arc<ClipPages>,
        channels: u16,
        sample_rate: u32,
        tempo: &ClipTempo,
        active: bool,
    ) -> Result<Self, ClipError> {
        if setting(clip, "warpEnabled", 0_i32)? != 0 {
            return Err(ClipError::Unsupported("streaming with clip warp"));
        }
        if !clip["loop"].is_null() {
            return Err(ClipError::Unsupported("streaming with a clip loop"));
        }
        Self::prepare_inner(
            clip,
            ClipAudio::Pages(audio),
            channels,
            sample_rate,
            tempo,
            active,
            None,
        )
    }

    /// Use an externally staged warp cache while preserving normal clip geometry.
    pub fn prepare_with_warp(
        clip: &Value,
        audio: Arc<Audio>,
        channels: u16,
        sample_rate: u32,
        tempo: &ClipTempo,
        active: bool,
        deferred: &mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>,
    ) -> Result<Self, ClipError> {
        Self::prepare_inner(
            clip,
            ClipAudio::Memory(audio),
            channels,
            sample_rate,
            tempo,
            active,
            Some(deferred),
        )
    }

    fn prepare_inner(
        clip: &Value,
        audio: ClipAudio,
        channels: u16,
        sample_rate: u32,
        tempo: &ClipTempo,
        active: bool,
        deferred: Option<&mut dyn FnMut(WarpRequest) -> Result<Option<WarpCache>, ClipError>>,
    ) -> Result<Self, ClipError> {
        if !clip.is_object() || sample_rate == 0 || audio.sample_rate() == 0 {
            return Err(invalid("expected a clip object and positive sample rates"));
        }
        if !matches!(channels, 1 | 2) {
            return Err(invalid("expected mono or stereo clip audio"));
        }
        let source_offset = finite(clip, "sourceOffsetFrames", 0.0)?;
        if source_offset < 0.0 {
            return Err(invalid("has an invalid source offset"));
        }
        let available = audio.frames().saturating_sub(source_offset as usize);
        let length_frames = setting::<i64>(clip, "lengthFrames", 0)?;
        let source_length = if length_frames > 0 {
            available.min(usize::try_from(length_frames).unwrap_or(usize::MAX))
        } else {
            available
        };
        let gain = sample_value(clip, "gain", 1.0)?;
        let start_beat = finite(clip, "startBeat", 0.0)?;
        let rate = f64::from(sample_rate);
        let retained = if active {
            Retained::prepare(&clip["retainedTiming"])?
        } else {
            None
        };
        let start_beat = retained
            .as_ref()
            .map_or(start_beat, |timing| tempo.beat_at(timing.seconds.start));
        let start = retained
            .as_ref()
            .map_or_else(|| tempo.seconds_at(start_beat), |t| t.seconds.start)
            * rate;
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
                sample_rate,
                source_offset..source_offset + source_length as f64,
                (audio.memory(), channels),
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
            if matches!(audio, ClipAudio::Pages(_)) && ratio > 128.0 {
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

        let shape = if active {
            Envelopes::prepare(clip)?.map(|envelopes| Shape {
                envelopes,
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
        let ClipAudio::Pages(pages) = &self.audio else {
            return None;
        };
        let Playback::Varispeed {
            start,
            source_offset,
            ratio,
            reverse_from,
            ..
        } = self.playback
        else {
            return None;
        };
        let begin = self.range.start.max(block.start);
        let end = self.range.end.min(block.end);
        if !self.active || end <= begin || pages.frames() == 0 {
            return None;
        }
        let reverse = reverse_from.is_some();
        let coordinate =
            |frame| source_coordinate(frame, start, ratio, source_offset, reverse_from);
        let left = coordinate(begin);
        let right = coordinate(end - 1);
        let first =
            (left.min(right) as usize / PAGE_FRAMES).min((pages.frames() - 1) / PAGE_FRAMES);
        let last = ((left.max(right) as usize).saturating_add(1) / PAGE_FRAMES)
            .min((pages.frames() - 1) / PAGE_FRAMES);
        Some((
            pages,
            PageWindow {
                first,
                last,
                reverse,
            },
        ))
    }

    pub fn start_frame(&self) -> u64 {
        self.range.start
    }

    /// Add this clip to an existing block. The output slice starts at
    /// `block.start` and mixing stops at its length or `block.end`, whichever comes first.
    pub fn mix(&self, output: &mut [[f32; 2]], block: Range<u64>) {
        let start = self.range.start.max(block.start);
        let end = self
            .range
            .end
            .min(block.end)
            .min(block.start.saturating_add(output.len() as u64));
        if !self.active || end <= start {
            return;
        }
        let begin = (start - block.start) as usize;
        let output = &mut output[begin..begin + (end - start) as usize];
        match &self.playback {
            Playback::Varispeed { .. } => match &self.audio {
                ClipAudio::Memory(audio) => {
                    self.mix_varispeed(output, start, |source| interpolate(audio, source))
                }
                ClipAudio::Pages(pages) => {
                    if let Some((_, window)) = self.stream_window(start..end) {
                        pages.request(window, false);
                    }
                    self.mix_varispeed(output, start, |source| pages.interpolate(source));
                }
            },
            Playback::Loop(looped) => {
                looped.mix(
                    self.audio.memory(),
                    output,
                    start,
                    self.gain,
                    self.shape.as_ref().map(|shape| &shape.envelopes),
                );
            }
            Playback::Warp(warp) => {
                let cache = warp.ready_cache();
                for (i, output) in output.iter_mut().enumerate() {
                    let frame = start + i as u64;
                    let sample = warp.sample(self.audio.memory(), frame, cache);
                    let shaped = self.apply_shape(sample, frame);
                    output[0] += shaped[0] * self.gain;
                    output[1] += shaped[1] * self.gain;
                }
            }
        }
    }

    fn mix_varispeed(
        &self,
        output: &mut [[f32; 2]],
        first: u64,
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
        let elapsed = first as f64 - start;
        if ratio == 1.0
            && reverse_from.is_none()
            && self.shape.is_none()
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
            let frame = first + i as u64;
            let elapsed = frame as f64 - start;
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
    fn apply_shape(&self, mut sample: [f32; 2], frame: u64) -> [f32; 2] {
        if let Some(shape) = &self.shape {
            let beat = shape
                .tempo
                .beat_at(frame as f64 / shape.sample_rate - shape.offset_seconds)
                - shape.start_beat;
            shape.envelopes.apply(&mut sample, beat, shape.length_beats);
        }
        sample
    }
}

fn source_coordinate(
    frame: u64,
    start: f64,
    ratio: f64,
    source_offset: f64,
    reverse_from: Option<f64>,
) -> f64 {
    let elapsed = frame as f64 - start;
    match reverse_from {
        Some(head) => (head - elapsed * ratio).max(source_offset),
        None => source_offset + elapsed * ratio,
    }
}

fn interpolate(audio: &Audio, source: f64) -> [f32; 2] {
    interpolate_with_limit(audio, source, i64::MAX)
}

fn interpolate_with_limit(audio: &Audio, source: f64, last: i64) -> [f32; 2] {
    // A reversed warp can interpolate the last in-bounds frame toward silence.
    let index = source.floor() as i64;
    let fraction = source - index as f64;
    let fetch = |i: i64| audio.frames.get(i as usize).copied().unwrap_or([0.0; 2]);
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

fn invalid(message: impl Into<String>) -> ClipError {
    ClipError::Invalid(message.into())
}

fn validate_frame(frame: f64) -> Result<(), ClipError> {
    const MAX_EXACT_FRAME: f64 = (1_u64 << 53) as f64;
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
