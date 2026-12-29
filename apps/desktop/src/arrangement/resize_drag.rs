// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView.LaneControl, ClipResize and LoopResize at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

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
            self.edit_grid(song).step(clip.start)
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
