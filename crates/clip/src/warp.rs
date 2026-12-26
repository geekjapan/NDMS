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

use ndms_media::Audio;
use serde_json::Value;

use crate::{
    ClipError, ClipTempo, finite, interpolate, invalid, list,
    retained::RetainedWarpSource,
    sample_value, setting,
    stretch::{self, Mode},
    validate_frame,
};

#[derive(Debug)]
pub(crate) enum WarpPlayback {
    RePitch(WarpPlan),
    Deferred {
        cache: WarpCache,
        start_frame: i64,
        reversed: bool,
    },
    Cached {
        samples: Vec<[f32; 2]>,
        start_frame: i64,
        reverse: bool,
    },
}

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

/// Control-side DSP request for a single warp cache.
#[derive(Clone)]
pub struct WarpRequest {
    plan: WarpPlan,
    source_region: Range<f64>,
    audio: Arc<Audio>,
    channels: u16,
    rate: u32,
    pitch: f32,
    mode: Option<Mode>,
    shares_source_window: bool,
}

impl WarpRequest {
    pub fn frames(&self) -> u64 {
        self.plan.cache_frames
    }

    /// Compare DSP inputs. The provider must also verify the source asset identity.
    pub fn matches(&self, other: &Self) -> bool {
        self.channels == other.channels
            && self.rate == other.rate
            && self.pitch == other.pitch
            && self.mode == other.mode
            && self.audio.sample_rate == other.audio.sample_rate
            && self.audio.frames.len() == other.audio.frames.len()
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

    pub fn same_source_pcm(&self, other: &Self) -> bool {
        self.channels == other.channels
            && self.audio.sample_rate == other.audio.sample_rate
            && (Arc::ptr_eq(&self.audio, &other.audio)
                || (self.audio.frames.len() == other.audio.frames.len()
                    && self
                        .audio
                        .frames
                        .iter()
                        .zip(&other.audio.frames)
                        .all(|(a, b)| {
                            a[0].to_bits() == b[0].to_bits() && a[1].to_bits() == b[1].to_bits()
                        })))
    }

    pub fn same_source_region(&self, other: &Self) -> bool {
        self.source_region == other.source_region
    }

    pub fn same_tempo(&self, other: &Self) -> bool {
        self.rate == other.rate
            && match (&self.plan.clock, &other.plan.clock) {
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

    pub fn requires_direct_repitch(&self) -> bool {
        self.mode.is_none() && self.frames() > stretch::MAX_CACHE_FRAMES as u64
    }

    pub fn start(self) -> Result<WarpWork, ClipError> {
        if self.frames() > stretch::MAX_CACHE_FRAMES as u64 {
            return Err(invalid("warp cache exceeds the clip frame limit"));
        }
        let stretch = self
            .mode
            .map(|mode| {
                stretch::Work::new(
                    &self.audio,
                    self.channels,
                    self.rate,
                    self.pitch,
                    mode,
                    &self.plan,
                )
            })
            .transpose()?;
        let mut repitch = Vec::new();
        if stretch.is_none() {
            repitch
                .try_reserve_exact(self.frames() as usize)
                .map_err(|_| invalid("unable to allocate the RePitch cache"))?;
        }
        Ok(WarpWork {
            request: self,
            stretch,
            repitch,
        })
    }
}

/// Incremental construction lives off the render thread.
pub struct WarpWork {
    request: WarpRequest,
    stretch: Option<stretch::Work>,
    repitch: Vec<[f32; 2]>,
}

impl WarpWork {
    pub fn remaining(&self) -> u64 {
        self.request.frames()
            - self
                .stretch
                .as_ref()
                .map_or(self.repitch.len(), stretch::Work::written) as u64
    }

    pub fn step(&mut self, budget: usize) -> Result<(), ClipError> {
        let audio = &self.request.audio;
        let plan = &self.request.plan;
        if let Some(stretch) = &mut self.stretch {
            stretch.step(audio, plan, budget)?;
        } else {
            let end = self
                .repitch
                .len()
                .saturating_add(budget)
                .min(plan.cache_frames as usize);
            for index in self.repitch.len()..end {
                self.repitch.push(plan.repitch(audio, index as u64));
            }
        }
        Ok(())
    }

    pub fn finish(self) -> Option<Arc<WarpPcm>> {
        (self.remaining() == 0).then(|| {
            Arc::new(WarpPcm {
                reverse_source: self.request.plan.reverse_source(),
                frames: self.stretch.map_or(self.repitch, stretch::Work::finish),
            })
        })
    }
}

/// A fully built cache. Construction and ownership are separate from playback.
#[derive(Debug)]
pub struct WarpPcm {
    reverse_source: bool,
    frames: Vec<[f32; 2]>,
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
        sample_rate: u32,
        source_region: Range<f64>,
        source: (&Arc<Audio>, u16),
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

        let markers = markers(clip, source_region.clone(), audio.frames.len())?;
        let total = markers.last().unwrap().position;
        let trim_end = finite(clip, "warpPlayEnd", 0.0)?;
        let trim_start = finite(clip, "warpPlayStart", 0.0)?;
        let window = &clip["warpSourceWindow"];
        let preserve = clip["loop"].is_null() && !window.is_null();
        let (from, to) =
            if preserve && 0.0 <= trim_start && trim_start < trim_end && trim_end <= total {
                (trim_start, trim_end)
            } else if trim_end > 0.0 {
                let minimum = total.min(1e-4);
                let from = trim_start.clamp(0.0, total - minimum);
                let to = trim_end.clamp((from + minimum).min(total), total);
                (from, to)
            } else {
                (0.0, total)
            };
        let length_beats = to - from;
        let rate = f64::from(sample_rate);
        let mut source_window = None;
        if preserve {
            let low = finite(window, "playStart", -1.0)?;
            let high = finite(window, "playEnd", -1.0)?;
            let anchor = finite(window, "startBeat", -1.0)?;
            if 0.0 <= low && low <= from && to <= high && high <= total {
                let offset = if reversed { high - to } else { from - low };
                let beat = if (start_beat - (anchor + offset)).abs() <= 1e-9 {
                    anchor
                } else {
                    start_beat - offset
                };
                source_window = Some(RetainedWarpSource {
                    beat,
                    seconds: tempo.seconds_at(beat),
                    from: low,
                    to: high,
                });
            }
        }
        // Split pieces read the original stretch on its frame grid, even after repeated cuts.
        let source_window = retained_source
            .filter(|source| source.from <= from && source.to >= to && source.to <= total)
            .or(source_window);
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
        let cache = if let Some(deferred) = deferred {
            deferred(WarpRequest {
                plan: plan.clone(),
                source_region,
                audio: Arc::clone(audio),
                channels,
                rate: sample_rate,
                pitch,
                mode,
                shares_source_window: source_window.is_some(),
            })?
        } else {
            None
        };
        let warp = match (cache, mode) {
            (Some(cache), _) => Self::Deferred {
                cache,
                start_frame: plan.start_frame,
                reversed,
            },
            (None, Some(mode)) => Self::Cached {
                samples: stretch::render(audio, channels, sample_rate, pitch, mode, &plan)?,
                start_frame: plan.start_frame,
                reverse: plan.cache_reversed(),
            },
            (None, None) => Self::RePitch(plan),
        };
        let length_beats = samples_per_beat.map_or(length_beats, |spb| (end - start) / spb);
        Ok((warp, start as u64..end as u64, length_beats))
    }

    /// Capture once per clip block so a worker cannot swap PCM between adjacent samples.
    pub(crate) fn ready_cache(&self) -> Option<&WarpPcm> {
        match self {
            Self::Deferred { cache, .. } => cache.current().map(Arc::as_ref),
            _ => None,
        }
    }

    pub(crate) fn sample(&self, audio: &Audio, frame: u64, pcm: Option<&WarpPcm>) -> [f32; 2] {
        if let Self::Deferred {
            start_frame,
            reversed,
            ..
        } = self
        {
            let Some(pcm) = pcm else { return [0.0; 2] };
            let elapsed = (frame as i64 - *start_frame) as usize;
            let len = pcm.frames.len();
            if elapsed >= len {
                return [0.0; 2];
            }
            return pcm.frames[if *reversed != pcm.reverse_source {
                len - 1 - elapsed
            } else {
                elapsed
            }];
        }
        let origin = match self {
            Self::RePitch(plan) => plan.start_frame,
            Self::Cached { start_frame, .. } => *start_frame,
            Self::Deferred { .. } => unreachable!(),
        };
        let elapsed = (frame as i64 - origin) as u64;
        self.cache_sample(audio, self.cache_index(elapsed))
    }

    pub(crate) fn loop_sample(
        &self,
        audio: &Audio,
        mut progress: f64,
        pcm: Option<&WarpPcm>,
    ) -> Option<[f32; 2]> {
        let pcm = match self {
            Self::Deferred { reversed, .. } => Some((pcm?, *reversed)),
            _ => None,
        };
        let (length, reversed) = pcm.map_or_else(
            || (self.cache_len(), self.is_reversed()),
            |(pcm, reversed)| (pcm.frames.len() as u64, reversed != pcm.reverse_source),
        );
        let last = length.checked_sub(1)?;
        if reversed {
            progress = last as f64 - progress;
        }
        if !(0.0..=last as f64).contains(&progress) {
            return None;
        }
        let index = progress as u64;
        let at = |index| {
            pcm.map_or_else(
                || self.cache_sample(audio, index),
                |(pcm, _)| pcm.frames[index as usize],
            )
        };
        let a = at(index);
        let b = at((index + 1).min(last));
        let t = progress - index as f64;
        Some(std::array::from_fn(|ch| {
            (f64::from(a[ch]) + f64::from(b[ch] - a[ch]) * t) as f32
        }))
    }

    fn cache_index(&self, elapsed: u64) -> u64 {
        if self.is_reversed() {
            self.cache_len() - 1 - elapsed
        } else {
            elapsed
        }
    }

    fn cache_len(&self) -> u64 {
        match self {
            Self::RePitch(plan) => plan.cache_frames,
            Self::Cached { samples, .. } => samples.len() as u64,
            Self::Deferred { .. } => unreachable!(),
        }
    }

    fn is_reversed(&self) -> bool {
        match self {
            Self::RePitch(plan) => plan.cache_reversed(),
            Self::Cached { reverse, .. } => *reverse,
            Self::Deferred { .. } => unreachable!(),
        }
    }

    fn cache_sample(&self, audio: &Audio, index: u64) -> [f32; 2] {
        match self {
            Self::RePitch(plan) => plan.repitch(audio, index),
            Self::Cached { samples, .. } => samples[index as usize],
            Self::Deferred { .. } => unreachable!(),
        }
    }
}

impl WarpPlan {
    fn repitch(&self, audio: &Audio, index: u64) -> [f32; 2] {
        let source = self.stream_source_at(index as f64, audio.frames.len());
        let source = if self.reverse_source() {
            audio.frames.len() as f64 - 1.0 - source
        } else {
            source
        };
        interpolate(audio, source)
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
    if anchors[0].position < 0.0
        || anchors[0].source_frame < 0.0
        || anchors.last().unwrap().source_frame > source_frames as f64
        || anchors.windows(2).any(|pair| {
            pair[0].position >= pair[1].position || pair[0].source_frame >= pair[1].source_frame
        })
    {
        return Err(invalid(
            "warp marker beats and source frames must increase within the clip and source",
        ));
    }
    Ok(anchors)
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
