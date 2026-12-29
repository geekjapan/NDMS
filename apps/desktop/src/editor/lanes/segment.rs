// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from ArrangementView.AutoEditor and SegmentBend at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::arrangement::Scale;

#[derive(Default, Clone, Copy)]
pub(super) struct CurveStyle {
    pub lane: Option<AutomationLane>,
    pub highlighted: Option<usize>,
}

impl AutomationLane {
    // Each half-level crossing becomes a vertical edge, even on a curved tempo axis.
    pub(super) fn stairs(self, a: Point, b: Point) -> impl Iterator<Item = Point> {
        let [lo, hi] = self.range;
        let step = (hi - lo) / f64::from(self.levels - 1);
        let level = |v: f64| ((v.clamp(lo, hi) - lo) / step).round() as i32;
        let (from, to) = (level(a.value), level(b.value));
        let direction = (to - from).signum();
        let at = move |time, q| Point {
            time,
            value: lo + f64::from(q) * step,
            curve: 0.,
        };
        std::iter::once(at(a.time, from))
            .chain((0..(to - from).abs()).flat_map(move |index| {
                let q = from + index * direction;
                let mid = lo + (f64::from(q) + f64::from(direction) * 0.5) * step;
                let t = range_move::inverse_shape((mid - a.value) / (b.value - a.value), a.curve);
                let time = a.time + t * (b.time - a.time);
                [at(time, q), at(time, q + direction)]
            }))
            .chain(std::iter::once(at(b.time, to)))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Plot<'a> {
    pub scale: Scale<'a>,
    pub rect: Rect,
    pub lane: AutomationLane,
}

impl Plot<'_> {
    pub fn pos(self, p: Point) -> Pos2 {
        let [lo, hi] = self.lane.range;
        pos2(
            self.scale.x(p.time),
            self.rect.bottom() - self.rect.height() * ((p.value - lo) / (hi - lo)) as f32,
        )
    }

    pub fn point_at(self, points: &[Point], p: Pos2) -> Option<usize> {
        points
            .iter()
            .enumerate()
            .filter_map(|(i, point)| {
                let distance = self.pos(*point).distance_sq(p);
                (distance <= 49.).then_some((i, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    pub fn secondary_click(self, points: &[Point], p: Pos2, out: &mut Vec<Command>) -> bool {
        let target = self.lane.target;
        if let Some(index) = self.point_at(points, p) {
            let beat = points[index].time;
            if !jump_beats(points).any(|time| time == beat) {
                out.push(Command::SetAutomationPoint {
                    target,
                    beat,
                    point: None,
                });
            }
            return true;
        }
        let Some(index) = self.hit(points, p) else {
            return false;
        };
        let left = points[index];
        if left.curve != 0. {
            out.push(Command::SetAutomationPoint {
                target,
                beat: left.time,
                point: Some(AutomationPoint {
                    value: left.value,
                    curve: 0.,
                }),
            });
        }
        true
    }

    pub fn hit(self, points: &[Point], p: Pos2) -> Option<usize> {
        if self.lane.holds_between_points() {
            return None;
        }
        let beat = self.scale.beat(p.x);
        let i = points.partition_point(|a| a.time < beat).checked_sub(1)?;
        let (a, b) = (points[i], *points.get(i + 1)?);
        if (a.value - b.value).abs() < 1e-4
            || i > 0 && points[i - 1].time == a.time
            || self.pos(a).distance_sq(p) <= 49.
            || self.pos(b).distance_sq(p) <= 49.
        {
            return None;
        }
        let hit = if self.lane.levels >= 2 {
            let mut path = self.lane.stairs(a, b).map(|pt| self.pos(pt));
            let mut last = path.next()?;
            path.any(|next| {
                let segment = Rect::from_two_pos(last, next);
                last = next;
                segment.expand(6.).contains(p)
            })
        } else {
            let t = (beat - a.time) / (b.time - a.time);
            let on_line = self.pos(Point {
                time: beat,
                value: interpolate(a, b, t),
                curve: 0.,
            });
            (on_line.y - p.y).abs() <= 6.
        };
        hit.then_some(i)
    }
}
