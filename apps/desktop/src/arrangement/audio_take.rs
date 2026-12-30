// SPDX-License-Identifier: AGPL-3.0-only
// The live audio take follows Nota's ArrangementView.LaneControl.cs 1547-1590 and
// StereoWaveforms.cs 141-168 at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::record::live_audio::AudioTake;
use crate::song::Channels;
use ndms_recording::WaveChannel;

/// Draw what a track has recorded so far. It covers the clips that the take replaces.
pub(super) fn paint(
    painter: &Painter,
    lane: Rect,
    scale: Scale<'_>,
    tempo: &TempoMap,
    take: &AudioTake,
) {
    let frames = take.frames();
    let x = |frame: u64| scale.x(tempo.beat_at_sample(frame as f64, take.rate));
    let left = x(frames.start);
    let right = x(frames.end).max(left + 2.0);
    let clip = clip_rect(left, right, lane.top(), lane.height());
    let painter = painter.with_clip_rect(lane.intersect(painter.clip_rect()));
    if !painter.clip_rect().intersects(clip) {
        return;
    }
    let record = themed(DANGER);
    painter.rect_filled(clip.expand2(vec2(0.0, 1.0)), 0.0, themed(CANVAS));
    painter.rect(
        clip,
        2.0,
        record.gamma_multiply_u8(0x33),
        Stroke::new(1.5, record.gamma_multiply_u8(0xc0)),
        egui::StrokeKind::Middle,
    );
    let area = waveform_rect(clip);
    if area.width() >= 2.0 && area.height() > 2.0 {
        let ink = record.gamma_multiply_u8(0xe0);
        let split = take.is_stereo() && area.height() >= audio_waveform::MIN_SPLIT_HEIGHT;
        let frame = |x: f32| tempo.sample_at(scale.beat(x), take.rate).max(0.0);
        for (area, channels) in audio_view::channel_areas(area, split) {
            audio_view::channel_divider(&painter, area, channels, ink);
            let channel = match channels {
                Channels::Left => WaveChannel::Left,
                Channels::Right => WaveChannel::Right,
                Channels::Both => WaveChannel::Mix,
            };
            audio_view::waveform_columns(
                &painter,
                area,
                crate::theme::WaveformStyle::Solid,
                ink,
                |left, right| {
                    let frames = frame(left).floor() as u64..frame(right).ceil() as u64;
                    let [low, high] = take.levels(channel, frames);
                    [low, high, 0.0]
                },
            );
        }
    }
    if clip.width() > 34.0 {
        let text = painter.layout_no_wrap("REC".into(), readable(9.0), record);
        let top = clip.top() + 3.0;
        let disc = pos2(clip.left() + 8.5, top + text.size().y / 2.0);
        painter.circle_filled(disc, 3.5, record);
        painter.galley(pos2(clip.left() + 16.0, top), text, record);
    }
}
