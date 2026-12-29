// SPDX-License-Identifier: AGPL-3.0-only
// Loop joints follow Nota ArrangementView.LaneControl.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy)]
struct Joint {
    x: f32,
    radius: f32,
}

pub(super) struct LoopOutline {
    rect: Rect,
    corner: f32,
    joints: Vec<Joint>,
}

impl LoopOutline {
    pub(super) fn visible(
        mut rect: Rect,
        lane: Rect,
        scale: Scale<'_>,
        start: f64,
        length: f64,
        region: ndms_session::ClipLoop,
    ) -> Option<Self> {
        const RADIUS: f32 = 6.;
        let period = region.end - region.begin;
        let first = start + period - region.offset.rem_euclid(period);
        rect.min.x = rect.left().max(lane.left() - RADIUS - 8.);
        rect.max.x = rect.right().min(lane.right() + RADIUS + 8.);
        let corner = RADIUS.min(rect.width() * 0.5).min(rect.height() * 0.5);
        let from = scale.beat(lane.left() - 2. * corner);
        let end = (start + length).min(scale.beat(lane.right() + 2. * corner));
        let mut beat = first + ((from - first) / period).ceil().max(0.) * period;
        if beat >= end || (end - beat) / period > f64::from(lane.width()) / 2. {
            return None;
        }
        let mut joints = Vec::new();
        while beat < end {
            let x = scale.x(beat);
            let spacing = (x - scale.x(beat - period)).min(scale.x(beat + period) - x);
            let edge = (x - rect.left()).min(rect.right() - x) - corner;
            let radius = corner.min(spacing * 0.5).min(edge);
            if radius >= 0.75 {
                joints.push(Joint { x, radius });
            }
            if beat + period <= beat {
                break;
            }
            beat += period;
        }
        (!joints.is_empty()).then_some(Self {
            rect,
            corner,
            joints,
        })
    }

    pub(super) fn paint(
        &self,
        painter: &Painter,
        body: Color32,
        title: Color32,
        stroke: Stroke,
    ) -> Painter {
        let rect = self.rect;
        let mut band = rect;
        band.max.y = rect.top() + if rect.height() > 30. { 17. } else { 2. };
        let title_painter = painter.with_clip_rect(band);
        let outer = |x| Joint {
            x,
            radius: self.corner,
        };
        let mut left = outer(rect.left());
        for right in self.joints.iter().copied().chain([outer(rect.right())]) {
            let mut top = Vec::with_capacity(10);
            for (joint, side) in [(left, -1.), (right, 1.)] {
                for step in 0..=4 {
                    let angle = std::f32::consts::FRAC_PI_2 * (step as f32 / 4.);
                    let (sin, cos) = angle.sin_cos();
                    let (dx, dy) = if side < 0. { (cos, sin) } else { (sin, cos) };
                    top.push(pos2(
                        joint.x - side * joint.radius * (1. - dx),
                        rect.top() + joint.radius * (1. - dy),
                    ));
                }
            }
            let bottom: Vec<_> = top
                .iter()
                .rev()
                .map(|p| pos2(p.x, rect.bottom() - (p.y - rect.top())))
                .collect();
            let polygon: Vec<_> = top.iter().chain(&bottom).copied().collect();
            painter.add(Shape::convex_polygon(polygon.clone(), body, Stroke::NONE));
            title_painter.add(Shape::convex_polygon(polygon, title, Stroke::NONE));
            painter.add(Shape::line(top, stroke));
            painter.add(Shape::line(bottom, stroke));
            left = right;
        }
        for x in [rect.left(), rect.right()] {
            painter.vline(
                x,
                rect.top() + self.corner..=rect.bottom() - self.corner,
                stroke,
            );
        }
        let seam = Stroke::new(stroke.width, stroke.color.linear_multiply(0.3));
        for joint in &self.joints {
            painter.vline(
                joint.x,
                rect.top() + joint.radius..=rect.bottom() - joint.radius,
                seam,
            );
        }
        painter.with_clip_rect(rect.shrink2(vec2(0., self.corner)))
    }
}
