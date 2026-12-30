// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// ClipLoopRegion.h and RenderAudioClips.cpp at Nota ea4778c2.

use std::ops::Range;

use ndms_media::Audio;
use serde_json::Value;

use crate::{
    ClipError, ClipTempo, PAGE_FRAMES, PageWindow, edge_gain,
    envelope::Envelopes,
    finite, invalid,
    retained::Retained,
    setting, settle, validate_frame,
    warp::{WarpAudio, WarpPlayback},
};

#[derive(Clone, Debug)]
pub(crate) struct LoopPlayback {
    timing: Clock,
    source_clock: SourceClock,
    start_beat: f64,
    region: Region,
    source: Source,
    fade_frames: Range<f64>,
    shape_offset: f64,
    shape_duration: f64,
    fixed_edges: Option<u8>,
    pub(crate) joined_edges: u8,
    pub(crate) beat_extent: Option<Range<f64>>,
}

#[derive(Clone, Debug)]
struct Clock {
    tempo: ClipTempo,
    sample_rate: f64,
    flat_spb: Option<f64>,
}

#[derive(Clone, Debug)]
enum SourceClock {
    Project {
        anchor_beat: f64,
        anchor_frame: f64,
    },
    RetainedFlat(f64),
    RetainedMapped {
        tempo: ClipTempo,
        original_start: f64,
        start_seconds: f64,
    },
}

#[derive(Clone, Debug)]
struct Region {
    begin: f64,
    period: f64,
    phase: f64,
    duration: f64,
}

#[derive(Clone, Copy)]
struct Occurrence {
    instance_begin: f64,
    instance_end: f64,
    source_begin: f64,
}

#[derive(Clone, Debug)]
pub(crate) enum Source {
    Varispeed {
        frames: Range<f64>,
        ratio: f64,
        reversed: bool,
    },
    Warp(WarpPlayback),
}

impl LoopPlayback {
    pub(crate) fn warp(&self) -> Option<&WarpPlayback> {
        match &self.source {
            Source::Warp(warp) => Some(warp),
            Source::Varispeed { .. } => None,
        }
    }

    pub(crate) fn prepare(
        clip: &Value,
        tempo: &ClipTempo,
        retained: Option<&Retained>,
        nominal_extent: Range<f64>,
        sample_rate: f64,
        source: Source,
        joined_edges: u8,
    ) -> Result<(Self, Range<u64>), ClipError> {
        let loop_ = &clip["loop"];
        if !loop_.is_object() {
            return Err(invalid("loop must be an object"));
        }
        let begin = finite(loop_, "begin", 0.0)?;
        let end = finite(loop_, "end", 0.0)?;
        let duration = finite(loop_, "duration", 0.0)?;
        if begin < 0.0 || end <= begin || duration <= 0.0 {
            return Err(invalid("invalid audio loop region or duration"));
        }
        let period = end - begin;
        let phase = finite(loop_, "offset", 0.0)?.rem_euclid(period);
        let phase = if phase < period { phase } else { 0.0 };
        let start_beat = nominal_extent.start;
        let timing = Clock {
            tempo: tempo.clone(),
            sample_rate,
            flat_spb: tempo.flat_bpm().map(|bpm| sample_rate * 60.0 / bpm),
        };
        let start = timing.at_beat(start_beat);
        let finish = timing.at_beat(start_beat + duration);
        validate_frame(start)?;
        validate_frame(finish)?;

        let saved = &clip["loopTiming"];
        let (shape_offset, shape_duration, fixed_edges) = if saved.is_null() {
            (0.0, duration, None)
        } else {
            if !saved.is_object() {
                return Err(invalid("loopTiming must be an object"));
            }
            let offset = finite(saved, "offset", 0.0)?;
            let full = finite(saved, "duration", 0.0)?;
            if full <= 0.0 {
                return Err(invalid("invalid retained loop duration"));
            }
            let fades = setting::<i32>(saved, "fades", 3)?;
            (offset, full, Some((!fades & 3) as u8))
        };
        let anchor_beat = start_beat - shape_offset;
        let fade_frames = timing.at_beat(anchor_beat)..timing.at_beat(anchor_beat + shape_duration);
        validate_frame(fade_frames.start)?;
        validate_frame(fade_frames.end)?;
        let source_clock = match retained {
            Some(r) => match r.clock.flat_bpm() {
                Some(bpm) => SourceClock::RetainedFlat(sample_rate * 60.0 / bpm),
                None => SourceClock::RetainedMapped {
                    tempo: r.clock.clone(),
                    original_start: r.original_start,
                    start_seconds: r.seconds.start,
                },
            },
            None => SourceClock::Project {
                anchor_beat,
                anchor_frame: fade_frames.start,
            },
        };
        Ok((
            Self {
                timing,
                source_clock,
                start_beat,
                region: Region {
                    begin,
                    period,
                    phase,
                    duration,
                },
                fade_frames,
                shape_offset,
                shape_duration,
                fixed_edges,
                joined_edges,
                beat_extent: matches!(source, Source::Varispeed { .. }).then_some(nominal_extent),
                source,
            },
            start.ceil() as u64..finish.ceil() as u64,
        ))
    }

    /// Warped frames that a block starting at an exact song frame plays before the loop wraps.
    pub(crate) fn stream_range(&self, start: f64, frames: usize) -> Option<(Range<usize>, bool)> {
        let warp = self.warp()?;
        let local = |frame| (self.timing.beat_at(frame) - self.start_beat).max(0.0);
        let first = local(start);
        let span = self.region.occurrence(first)?;
        let last = local(start + frames.saturating_sub(1) as f64).min(span.instance_end);
        let at = |local| self.progress(span.source_begin + local - span.instance_begin);
        warp.stream_range(at(first)..at(last))
    }

    /// Warped frames that play right after the loop wraps.
    pub(crate) fn head_range(&self, frames: usize) -> Option<(Range<usize>, bool)> {
        let begin = self.progress(self.region.begin);
        self.warp()?.stream_range(begin..begin + frames as f64)
    }

    pub(crate) fn disk_window(&self) -> Option<PageWindow> {
        let Source::Varispeed {
            frames,
            ratio,
            reversed,
        } = &self.source
        else {
            let span = self.region.begin..self.region.begin + self.region.period;
            let (frames, reverse) = self
                .warp()?
                .stream_range(self.progress(span.start)..self.progress(span.end))?;
            return Some(PageWindow {
                first: frames.start / PAGE_FRAMES,
                last: (frames.end - 1) / PAGE_FRAMES,
                reverse,
            });
        };
        let source_at = |phase| varispeed_frame(frames, *ratio, *reversed, self.progress(phase));
        let first = source_at(self.region.begin);
        let end = source_at(self.region.begin + self.region.period);
        let low = first.min(end).max(frames.start);
        let high = first.max(end).min(frames.end);
        (low <= high).then(|| PageWindow {
            first: low as usize / PAGE_FRAMES,
            last: (high as usize).saturating_add(1).min(frames.end as usize) / PAGE_FRAMES,
            reverse: *reversed,
        })
    }

    fn progress(&self, phase: f64) -> f64 {
        match &self.source_clock {
            SourceClock::Project {
                anchor_beat,
                anchor_frame,
            } => self.timing.at_beat(anchor_beat + phase) - anchor_frame,
            SourceClock::RetainedFlat(spb) => phase * spb,
            SourceClock::RetainedMapped {
                tempo,
                original_start,
                start_seconds,
            } => {
                (tempo.seconds_at(original_start + phase) - start_seconds) * self.timing.sample_rate
            }
        }
    }

    pub(crate) fn frame_extent(&self) -> Range<f64> {
        self.timing.at_beat(self.start_beat)
            ..self.timing.at_beat(self.start_beat + self.region.duration)
    }

    pub(crate) fn mix(
        &self,
        (audio, interpolate): (Option<&Audio>, impl Fn(f64, i64) -> [f32; 2]),
        output: &mut [[f32; 2]],
        start: f64,
        gain: f32,
        envelopes: Option<&Envelopes>,
    ) {
        let fade_length = self.fade_frames.end - self.fade_frames.start;
        let edge = (3.0 * self.timing.sample_rate / 1000.0).min(fade_length * 0.5);
        let joined = self.fixed_edges.unwrap_or(self.joined_edges);
        let cache = match &self.source {
            Source::Warp(warp) => warp.ready_cache(),
            _ => None,
        };
        let mut occurrence: Option<Occurrence> = None;
        for (i, output) in output.iter_mut().enumerate() {
            let frame = start + i as f64;
            let local = (self.timing.beat_at(frame) - self.start_beat).max(0.0);
            if occurrence.is_none_or(|span| local >= span.instance_end) {
                occurrence = self.region.occurrence(local);
            }
            let Some(span) = occurrence else {
                continue;
            };
            let phase = span.source_begin + local - span.instance_begin;
            let progress = self.progress(phase);
            let Some([left, right]) = self.source.sample(audio, progress, cache, &interpolate)
            else {
                continue;
            };
            let (volume, pan, adsr) = envelopes.map_or((1.0, 0.0, 1.0), |env| {
                env.loop_levels(phase, local + self.shape_offset, self.shape_duration)
            });
            let amplitude = gain
                * volume
                * adsr
                * edge_gain(frame - self.fade_frames.start, fade_length, edge, joined);
            output[0] += left * amplitude * (1.0 - pan.max(0.0));
            output[1] += right * amplitude * (1.0 + pan.min(0.0));
        }
    }
}

impl Source {
    fn sample(
        &self,
        audio: Option<&Audio>,
        progress: f64,
        cache: Option<WarpAudio<'_>>,
        interpolate: impl Fn(f64, i64) -> [f32; 2],
    ) -> Option<[f32; 2]> {
        match self {
            Self::Warp(warp) => warp.loop_sample(audio, progress, cache),
            Self::Varispeed {
                frames,
                ratio,
                reversed,
            } => {
                let frame = varispeed_frame(frames, *ratio, *reversed, progress);
                (frames.start..=frames.end)
                    .contains(&frame)
                    .then(|| interpolate(frame, frames.end as i64))
            }
        }
    }
}

fn varispeed_frame(frames: &Range<f64>, ratio: f64, reversed: bool, progress: f64) -> f64 {
    if reversed {
        frames.end - progress * ratio
    } else {
        frames.start + progress * ratio
    }
}

impl Clock {
    fn at_beat(&self, beat: f64) -> f64 {
        settle(if let Some(spb) = self.flat_spb {
            beat * spb
        } else {
            self.tempo.seconds_at(beat) * self.sample_rate
        })
    }

    fn beat_at(&self, frame: f64) -> f64 {
        if let Some(spb) = self.flat_spb {
            frame / spb
        } else {
            self.tempo.beat_at(frame / self.sample_rate)
        }
    }
}

impl Region {
    fn occurrence(&self, local: f64) -> Option<Occurrence> {
        if local >= self.duration {
            return None;
        }
        let first_end = self.period - self.phase;
        if local < first_end {
            return Some(Occurrence {
                instance_begin: 0.0,
                instance_end: first_end.min(self.duration),
                source_begin: self.begin + self.phase,
            });
        }
        let index = ((local - first_end) / self.period).floor();
        let (mut begin, mut end) = (
            index.mul_add(self.period, first_end),
            (index + 1.0).mul_add(self.period, first_end),
        );
        if begin > local {
            end = begin;
            begin = (index - 1.0).mul_add(self.period, first_end);
        } else if end <= local {
            begin = end;
            end = (index + 2.0).mul_add(self.period, first_end);
        }
        (begin <= local && local < end).then_some(Occurrence {
            instance_begin: begin,
            instance_end: end.min(self.duration),
            source_begin: self.begin,
        })
    }
}
