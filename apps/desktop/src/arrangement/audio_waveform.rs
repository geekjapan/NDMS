// SPDX-License-Identifier: AGPL-3.0-only
// Audio edge behavior follows Nota ClipArrangementOps.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::sync::Arc;

use super::*;
use crate::song::Waveform;
use ndms_session::{ClipAdsr, ClipEnvelopeLane, ClipEnvelopePoint, ClipLoop, ClipWarp};

/// The channels of a stereo clip are stacked from this content height, a row of 80 px.
pub(super) const MIN_SPLIT_HEIGHT: f32 = 56.0;

pub(super) struct AudioWaveform<'a> {
    reference: &'a str,
    wave: &'a Arc<Waveform>,
    start: f64,
    length: f64,
    reverse: bool,
    gain: f32,
    source: Source,
    region: Option<ClipLoop>,
    loop_timing: Option<(f64, f64)>,
    pub(super) adsr: ClipAdsr,
    pub(super) volume: Vec<ClipEnvelopePoint>,
}

enum Source {
    Linear { offset: f64, end: f64, rate: f64 },
    Warped { mapping: ClipWarp, window: [f64; 2] },
}

impl<'a> AudioWaveform<'a> {
    pub(super) fn read(
        item: ClipTarget<'a>,
        wave: &'a Arc<Waveform>,
        authored: &Value,
        start: f64,
        length: f64,
    ) -> Self {
        let ClipContent::Audio {
            reference,
            gain,
            reverse,
            source_start,
        } = &item.clip.content
        else {
            unreachable!("waveforms require audio clips");
        };
        let offset = authored["sourceOffsetFrames"]
            .as_f64()
            .unwrap_or(*source_start as f64);
        let end = authored["lengthFrames"]
            .as_u64()
            .filter(|n| *n > 0)
            .map_or(wave.frames as f64, |n| offset + n as f64)
            .min(wave.frames as f64)
            .max(offset);
        let rate = f64::from(wave.sample_rate)
            * (authored["pitchSemitones"].as_f64().unwrap_or(0.) / 12.).exp2();
        let source = if authored["warpEnabled"].as_i64().unwrap_or(0) != 0
            && let Some(mapping) = warp::read_mapping(authored, offset..end, length, true)
        {
            Source::Warped {
                window: warp::play_window(authored, mapping.beats),
                mapping,
            }
        } else {
            Source::Linear { offset, end, rate }
        };
        let timing = &authored["loopTiming"];
        Self {
            reference,
            wave,
            start,
            length,
            reverse: *reverse,
            gain: *gain as f32,
            source,
            region: midi_loop(authored),
            loop_timing: timing["duration"]
                .as_f64()
                .map(|duration| (timing["offset"].as_f64().unwrap_or(0.), duration)),
            adsr: audio_view::read_adsr(authored),
            volume: audio_tools::read_points(authored, ClipEnvelopeLane::Volume),
        }
    }

    /// The clip with another loop and length, as a loop drag shows it.
    pub(super) fn looped(mut self, region: Option<ClipLoop>, length: f64) -> Self {
        self.region = region;
        self.length = length;
        self
    }

    pub(super) fn set_linear(&mut self, offset: f64, frames: f64, rate: f64) {
        self.source = Source::Linear {
            offset,
            end: offset + frames,
            rate,
        };
    }

    pub(super) fn trim_playback(
        mut self,
        item: ClipTarget<'_>,
        edge: TrimEdge,
        target: f64,
        authored: &Value,
    ) -> Option<TrimEdit<'a>> {
        let end = self.start + self.length;
        let (first, last, minimum) = if self.region.is_some() {
            (0., f64::INFINITY, 1e-4)
        } else if let Source::Warped {
            mapping,
            window: [low, high],
        } = &self.source
        {
            let saved = &authored["warpSourceWindow"];
            let (first, last) = if saved.is_null() {
                (0., mapping.beats)
            } else {
                (saved["playStart"].as_f64()?, saved["playEnd"].as_f64()?)
            };
            if first < 0. || first > *low || *high > last || last > mapping.beats {
                return None;
            }
            // Beats of material before the clip's start, and from its start to the far end.
            let (before, ahead) = if self.reverse {
                (last - high, high - first)
            } else {
                (low - first, last - low)
            };
            (
                (self.start - before).max(0.),
                self.start + ahead,
                mapping.beats.min(1e-4),
            )
        } else {
            return None;
        };
        let (start, end) = match edge {
            TrimEdge::Start => (
                target.clamp(first, (end - minimum).max(first)),
                end.min(last),
            ),
            TrimEdge::End => (
                self.start,
                target.clamp((self.start + minimum).min(last), last),
            ),
        };
        let delta = start - self.start;
        let length = end - start;
        // A kept clip can play more or fewer beats of its material than it spans in the song.
        let spans_window = match &self.source {
            Source::Warped { window, .. } if self.region.is_none() => {
                (window[1] - window[0] - self.length).abs() < 1e-9
            }
            _ => true,
        };
        if delta.abs() < 1e-9 && (length - self.length).abs() < 1e-9 && spans_window {
            return None;
        }
        let mut commands = Vec::new();
        if edge == TrimEdge::End
            && self.loop_timing.is_none()
            && let Some(region) = self.region
            && clear_loop_after_trim(region, self.length, length)
            && authored["loop"]
                .as_object()?
                .keys()
                .all(|key| matches!(key.as_str(), "begin" | "end" | "offset" | "duration"))
        {
            commands.push(Command::SetClipLoop {
                clip: item.id,
                loop_region: None,
            });
            self.region = None;
        }
        if let Some(region) = &mut self.region {
            region.offset += delta;
            if let Some((offset, _)) = &mut self.loop_timing {
                *offset += delta;
            }
        } else if let Source::Warped { window, .. } = &mut self.source {
            if self.reverse {
                window[1] -= delta;
                window[0] = window[1] - length;
            } else {
                window[0] += delta;
                window[1] = window[0] + length;
            }
        }
        self.start = start;
        self.length = length;
        commands.push(item.placement(start, length));
        Some(TrimEdit {
            start,
            end,
            commands,
            audio: Some(self),
        })
    }

    fn phase(&self, local: f64) -> f64 {
        self.region.map_or(local, |region| {
            region.begin + (region.offset + local).rem_euclid(region.end - region.begin)
        })
    }

    pub(super) fn paint(
        &self,
        painter: &Painter,
        area: Rect,
        ink: Color32,
        scene: ClipScene<'_>,
        detail: &mut audio_tools::Detail,
        retained: Option<&audio_tools::RetainedTime>,
    ) {
        let scale = scene.scale;
        let tempo = &scene.song.tempo;
        let duration = retained.map_or(self.length, |time| {
            time.local(tempo, self.start + self.length)
        });
        let (shape_offset, shape_length) = self.loop_timing.unwrap_or((0., duration));
        let anchor = self.start - shape_offset;
        let seconds = |beat| tempo.playback_sample_at(beat, 1.);
        let begin = seconds(anchor);
        let local = |x| {
            let song = scale.beat(x);
            retained
                .map_or(song - self.start, |time| time.local(tempo, song))
                .clamp(0., duration)
        };
        let position = |phase: f64| match &self.source {
            Source::Warped {
                window: [low, high],
                ..
            } => {
                if self.reverse {
                    high - phase
                } else {
                    low + phase
                }
            }
            Source::Linear { offset, end, rate } => {
                let frames = retained.map_or_else(
                    || seconds(anchor + phase) - begin,
                    |time| time.elapsed(phase),
                ) * rate;
                if self.reverse {
                    end - frames
                } else {
                    offset + frames
                }
            }
        };
        let source_at = |x| {
            let at = position(self.phase(local(x)));
            match &self.source {
                Source::Warped {
                    mapping,
                    window: [low, high],
                } => warp::source_at(&mapping.markers, at.clamp(*low, *high)),
                Source::Linear { offset, end, .. } => at.clamp(*offset, *end),
            }
        };
        // A repeated window can wrap between its edges. The two endpoints
        // alone then exclude material that is still visible in the middle.
        let (wave, base) = if self.region.is_some() {
            (self.wave.as_ref(), 0.)
        } else {
            detail.visible_source(
                scene.session,
                self.reference,
                self.wave,
                painter,
                area,
                source_at,
            )
        };
        audio_view::waveform_with_envelope(
            painter,
            area,
            wave,
            audio_view::WaveLook {
                style: waveform_style(),
                ink,
                shaped: self.adsr != ClipAdsr::default() || !self.volume.is_empty(),
                // Retained takes and rows with less room keep one shape for both channels.
                split: self.wave.stereo && retained.is_none() && area.height() >= MIN_SPLIT_HEIGHT,
            },
            |x| source_at(x) - base,
            |x| {
                let beat = local(x);
                let phase = self.phase(beat);
                if self.region.is_some() {
                    let at = position(phase);
                    let audible = match &self.source {
                        Source::Warped {
                            window: [low, high],
                            ..
                        } => (*low..=*high).contains(&at),
                        Source::Linear { offset, end, .. } => (*offset..=*end).contains(&at),
                    };
                    if !audible {
                        return 0.;
                    }
                }
                self.gain
                    * audio_view::gain_at(self.adsr, beat + shape_offset, shape_length)
                    * audio_tools::volume_at(&self.volume, phase)
            },
        );
    }
}

// Nota LoopResize.ShouldClear removes a zero-phase repeat when the right edge enters the first pass.
pub(super) fn clear_loop_after_trim(region: ClipLoop, previous: f64, length: f64) -> bool {
    let period = region.end - region.begin;
    let phase = region.offset.rem_euclid(period);
    length < previous - 1e-9
        && region.begin.abs() <= 1e-9
        && phase.min(period - phase) <= 1e-9
        && length <= period + 1e-9
}
