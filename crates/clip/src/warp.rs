// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

// RePitch playback geometry in ClipWarpOps.cpp and WarpStream.cpp at Nota ea4778c2.

use std::ops::Range;

use ndms_media::Audio;
use serde_json::Value;

use crate::{
    ClipError, ClipTempo, finite, interpolate, invalid, list, sample_value, setting,
    stretch::{self, Mode},
    validate_frame,
};

#[derive(Debug)]
pub(crate) enum WarpPlayback {
    RePitch(WarpPlan),
    Cached {
        samples: Vec<[f32; 2]>,
        start_frame: i64,
        reverse: bool,
    },
}

#[derive(Debug)]
pub(crate) struct WarpPlan {
    start_frame: i64,
    pub(crate) cache_frames: u64,
    clock: WarpClock,
    anchors: Vec<Anchor>,
}

#[derive(Debug)]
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

#[derive(Clone, Copy, Debug)]
struct Anchor {
    position: f64,
    source_frame: f64,
}

impl WarpPlayback {
    pub(crate) fn prepare(
        clip: &Value,
        timing: (&ClipTempo, f64, Option<Range<f64>>),
        sample_rate: u32,
        source_region: Range<f64>,
        source: (&Audio, u16),
        reversed: bool,
    ) -> Result<(Self, Range<u64>, f64), ClipError> {
        let (audio, channels) = source;
        let (tempo, start_beat, retained) = timing;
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

        let markers = markers(clip, source_region, audio.frames.len())?;
        let total = markers.last().unwrap().position;
        let trim_end = finite(clip, "warpPlayEnd", 0.0)?;
        let trim_start = finite(clip, "warpPlayStart", 0.0)?;
        let (from, to) = if trim_end > 0.0 {
            let minimum = total.min(1e-4);
            let from = trim_start.clamp(0.0, total - minimum);
            let to = trim_end.clamp((from + minimum).min(total), total);
            (from, to)
        } else {
            (0.0, total)
        };
        let length_beats = to - from;
        let rate = f64::from(sample_rate);
        let origin = tempo.seconds_at(start_beat);
        let end_seconds = tempo.seconds_at(start_beat + length_beats);
        let (start_seconds, timeline_end) =
            retained.map_or((origin, end_seconds), |range| (range.start, range.end));
        let start = (start_seconds * rate).round();
        let end = (timeline_end * rate).round();
        validate_frame(start)?;
        validate_frame(end)?;
        let samples_per_beat = tempo.flat_bpm().map(|bpm| rate * 60.0 / bpm);
        let cache_length = match samples_per_beat {
            Some(spb) => (length_beats * spb).round(),
            None => ((end_seconds - origin) * rate).round(),
        };
        validate_frame(cache_length)?;
        let end = (start + cache_length).min(end);
        let clock = if let Some(samples_per_beat) = samples_per_beat {
            WarpClock::Flat {
                offset_frames: from * samples_per_beat,
                samples_per_beat,
                reversed,
            }
        } else {
            WarpClock::Mapped {
                tempo: tempo.clone(),
                sample_rate: rate,
                origin,
                start_beat,
                window: from..to,
                reversed,
            }
        };
        let plan = WarpPlan {
            start_frame: start as i64,
            cache_frames: cache_length as u64,
            clock,
            anchors: markers,
        };
        let warp = match mode {
            Some(mode) => Self::Cached {
                samples: stretch::render(audio, channels, sample_rate, pitch, mode, &plan)?,
                start_frame: plan.start_frame,
                reverse: plan.cache_reversed(),
            },
            // RePitch changes pitch through marker spacing independently of transpose.
            None => Self::RePitch(plan),
        };
        let length_beats = samples_per_beat.map_or(length_beats, |spb| (end - start) / spb);
        Ok((warp, start as u64..end as u64, length_beats))
    }

    pub(crate) fn sample(&self, audio: &Audio, frame: u64) -> [f32; 2] {
        let origin = match self {
            Self::RePitch(plan) => plan.start_frame,
            Self::Cached { start_frame, .. } => *start_frame,
        };
        let elapsed = (frame as i64 - origin) as u64;
        self.cache_sample(audio, self.cache_index(elapsed))
    }

    pub(crate) fn loop_sample(&self, audio: &Audio, mut progress: f64) -> Option<[f32; 2]> {
        let last = self.cache_len().checked_sub(1)?;
        if self.is_reversed() {
            progress = last as f64 - progress;
        }
        if !(0.0..=last as f64).contains(&progress) {
            return None;
        }
        let index = progress as u64;
        let a = self.cache_sample(audio, index);
        let b = self.cache_sample(audio, (index + 1).min(last));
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
        }
    }

    fn is_reversed(&self) -> bool {
        match self {
            Self::RePitch(plan) => plan.cache_reversed(),
            Self::Cached { reverse, .. } => *reverse,
        }
    }

    fn cache_sample(&self, audio: &Audio, index: u64) -> [f32; 2] {
        match self {
            Self::RePitch(plan) => {
                let source = plan.stream_source_at(index as f64, audio.frames.len());
                let source = if plan.reverse_source() {
                    audio.frames.len() as f64 - 1.0 - source
                } else {
                    source
                };
                interpolate(audio, source)
            }
            Self::Cached { samples, .. } => samples[index as usize],
        }
    }
}

impl WarpPlan {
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
