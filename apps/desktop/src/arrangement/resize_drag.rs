// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.LaneControl, ClipResize and LoopResize at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

/// A clip while an edge or its loop is dragged. The clip itself takes the new length and its
/// contents stay in the song (ArrangementView.LaneControl.cs 557-622, 1747-1800 and 2359-2416).
pub(super) struct Reshape<'a> {
    pub length: f64,
    pub region: Option<ndms_session::ClipLoop>,
    shift: f64,
    stretch: f64,
    audio: Option<AudioWaveform<'a>>,
}

impl<'a> Reshape<'a> {
    pub(super) fn new(
        clip: &Clip,
        authored: &Value,
        placement: Placement,
        [start, end]: [f64; 2],
        commands: &[Command],
        audio: Option<AudioWaveform<'a>>,
    ) -> Self {
        let length = end - start;
        let shift = if matches!(placement, Placement::Trim(TrimEdge::Start)) {
            clip.start - start
        } else {
            0.
        };
        let changed = commands.iter().find_map(|command| match command {
            Command::SetClipLoop { loop_region, .. } => Some(*loop_region),
            _ => None,
        });
        let region = changed.unwrap_or_else(|| {
            midi_loop(authored).map(|mut region| {
                region.offset -= shift;
                region
            })
        });
        let stretched = matches!(placement, Placement::Stretch(_)) && region.is_none();
        Self {
            length,
            region,
            shift: if region.is_none() { shift } else { 0. },
            stretch: if stretched {
                length / (clip.end - clip.start)
            } else {
                1.
            },
            audio,
        }
    }

    /// Where a beat of the clip's notes lies now, from the clip's new start.
    pub(super) fn place(&self, beat: f64) -> f64 {
        self.shift + beat * self.stretch
    }

    /// The trimmed waveform, else the clip's own with the loop it gets.
    pub(super) fn waveform(
        &mut self,
        read: impl FnOnce() -> AudioWaveform<'a>,
    ) -> AudioWaveform<'a> {
        self.audio
            .take()
            .unwrap_or_else(|| read().looped(self.region, self.length))
    }
}

/// The read-out beside the pointer of a drag (ArrangementView.LaneControl.cs 1630-1645, 2281-2288).
pub(super) struct DragTip {
    pub pointer: Pos2,
    pub text: String,
}

impl DragTip {
    /// Bars of the meter at the playhead, then the beat (ArrangementView.cs 1606-1612).
    pub(super) fn beat(pointer: Pos2, beat: f64, bar: f64) -> Self {
        let index = (beat / bar).floor();
        let text = format!("{}.{}", index + 1., decimals(beat - index * bar + 1., 2));
        Self { pointer, text }
    }

    pub(super) fn paint(self, painter: &Painter) {
        let ink = role_color("TooltipText", themed(INK));
        let view = painter.clip_rect();
        let text = painter.layout_no_wrap(self.text, readable(10.), ink);
        let furthest = (view.right() - text.size().x - 10.).max(view.left() + 6.);
        let at = pos2(
            (self.pointer.x + 12.).clamp(view.left() + 6., furthest),
            (self.pointer.y - 24.).max(view.top() + 4.),
        );
        painter.rect_filled(
            Rect::from_min_size(at, text.size()).expand2(vec2(5., 3.)),
            4.,
            role_color("TooltipBg", themed(PANEL)).gamma_multiply_u8(0xDC),
        );
        painter.galley(at, text, ink);
    }
}

pub(super) fn decimals(value: f64, places: usize) -> String {
    let text = format!("{value:.places$}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl Arrangement {
    pub(super) fn clamp_edge(
        &self,
        song: &Song,
        clip: &Clip,
        edge: TrimEdge,
        beat: f64,
        free: bool,
    ) -> f64 {
        let step = if self.grid_settings.snap && !free {
            self.edit_grid(song).step()
        } else {
            0.
        };
        let minimum = step.max(1e-4).min(clip.end - clip.start);
        match edge {
            TrimEdge::Start => beat.min(clip.end - minimum).max(0.),
            TrimEdge::End => beat.max(clip.start + minimum),
        }
    }
}

pub(super) fn slip(id: ClipId, authored: &Value, delta: f64) -> Option<Command> {
    let mut region = midi_loop(authored)?;
    let offset = (region.offset - delta).rem_euclid(region.end - region.begin);
    if (offset - region.offset).abs() < 1e-9 {
        return None;
    }
    region.offset = offset;
    Some(Command::SetClipLoop {
        clip: id,
        loop_region: Some(region),
    })
}

pub(super) fn resize<'a>(
    item: ClipTarget<'a>,
    authored: &Value,
    placement: Placement,
    target: f64,
    song: &Song,
    assets: &'a Assets,
) -> Option<TrimEdit<'a>> {
    let edge = placement.edge()?;
    let clip = item.clip;
    let (start, end) = match edge {
        TrimEdge::Start => (target, clip.end),
        TrimEdge::End => (clip.start, target),
    };
    let original = clip.end - clip.start;
    let length_beats = end - start;
    if (length_beats - original).abs() < 1e-9 {
        return None;
    }
    let mut commands = Vec::new();
    match placement {
        Placement::Stretch(_) => {
            commands.push(Command::StretchMidiClip {
                clip: item.id,
                start_beat: start,
                length_beats,
            });
        }
        Placement::Loop => {
            let mut region = midi_loop(authored).unwrap_or(ndms_session::ClipLoop {
                begin: 0.,
                end: original,
                offset: 0.,
                duration: None,
            });
            if audio_waveform::clear_loop_after_trim(region, original, length_beats) {
                return trim_clip(item, target, edge, song, assets, authored);
            }
            region.duration = Some(length_beats);
            commands.push(Command::SetClipLoop {
                clip: item.id,
                loop_region: Some(region),
            });
            if matches!(clip.content, ClipContent::Midi(_)) {
                commands.push(Command::ResizeMidiClip {
                    clip: item.id,
                    length_beats,
                });
            }
        }
        _ => return trim_clip(item, target, edge, song, assets, authored),
    }
    Some(TrimEdit {
        start,
        end,
        commands,
        audio: None,
    })
}
