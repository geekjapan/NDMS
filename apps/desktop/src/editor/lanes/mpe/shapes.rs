// SPDX-License-Identifier: AGPL-3.0-only
// LineStroke, PaintStroke and CurveThinning adapted from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use controller::gesture::LineShape;

pub(super) enum Path {
    Draw(bend::StrokePath),
    Line {
        first: Point,
        step: f64,
        shape: LineShape,
    },
    Paint {
        samples: Vec<Point>,
        step: f64,
    },
}

impl Path {
    pub(super) fn begin(controls: Controls<'_>, first: Point, straight: bool) -> Self {
        match controls.tool {
            Tool::Line => Self::Line {
                first,
                step: controls.line_step,
                shape: controls.shape,
            },
            Tool::Paint => Self::Paint {
                samples: vec![first],
                step: controls.paint_step,
            },
            _ => Self::Draw(bend::StrokePath::new(first, straight)),
        }
    }

    pub(super) fn sample(&mut self, point: Point) {
        match self {
            Self::Draw(path) => path.sample(point),
            Self::Paint { samples, .. } => samples.push(point),
            Self::Line { .. } => (),
        }
    }

    pub(super) fn points(&self, last: Point) -> std::borrow::Cow<'_, [Point]> {
        match self {
            Self::Draw(path) => path.samples().into(),
            Self::Line { first, step, shape } => ramp(*first, last, *step, *shape).into(),
            Self::Paint { samples, step } => paint(samples, *step).into(),
        }
    }
}

fn ramp(first: Point, last: Point, step: f64, shape: LineShape) -> Vec<Point> {
    let (a, b) = if first.time <= last.time {
        (first, last)
    } else {
        (last, first)
    };
    let span = b.time - a.time;
    if span <= 1e-9 {
        return vec![b];
    }
    let mut points = Vec::new();
    match shape {
        LineShape::Line => points.push(a),
        LineShape::Curve => {
            let count = (span / step).ceil().clamp(2., 4096.) as u32;
            for i in 0..count {
                let t = f64::from(i) / f64::from(count);
                points.push(Point {
                    time: a.time + span * t,
                    value: interpolate(Point { curve: 0.6, ..a }, b, t),
                    curve: 0.,
                });
            }
        }
        LineShape::Steps => {
            let count = (span / step - 1e-9).ceil().clamp(1., 4096.) as u32;
            for i in 0..count {
                let time = a.time + f64::from(i) * step;
                let value = interpolate(a, b, (time - a.time) / span);
                let end = (time + step).min(b.time) - 0.001;
                points.push(Point {
                    time,
                    value,
                    curve: 0.,
                });
                if end > time {
                    points.push(Point {
                        time: end,
                        value,
                        curve: 0.,
                    });
                }
            }
        }
    }
    points.push(b);
    points
}

fn paint(samples: &[Point], step: f64) -> Vec<Point> {
    let slot = |p: &Point| (p.time / step + 1e-9).floor() as i64;
    let mut ordered = std::collections::BTreeMap::new();
    for &p in samples {
        ordered.insert(slot(&p), p.value);
    }
    let first = *ordered.first_key_value().unwrap().0;
    let last = *ordered.last_key_value().unwrap().0;
    let mut points = Vec::new();
    for index in (first..=last).take(4096) {
        let time = index as f64 * step;
        let value = ordered.get(&index).copied().unwrap_or_else(|| {
            let mid = time + step / 2.;
            samples
                .iter()
                .rev()
                .min_by(|a, b| (a.time - mid).abs().total_cmp(&(b.time - mid).abs()))
                .unwrap()
                .value
        });
        points.push(Point {
            time,
            value,
            curve: 0.,
        });
        points.push(Point {
            time: time + step - 0.001,
            value,
            curve: 0.,
        });
    }
    points
}

pub(super) fn thin(points: &mut Vec<Point>, tolerance: f64) {
    if points.len() <= 2 {
        return;
    }
    let end = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[end] = true;
    let mut stack = vec![(0, end)];
    while let Some((a, b)) = stack.pop() {
        let left = points[a];
        let right = points[b];
        let span = right.time - left.time;
        let mut worst = tolerance;
        let mut cut = None;
        for (i, p) in points[a + 1..b].iter().enumerate() {
            let t = if span > 0. {
                (p.time - left.time) / span
            } else {
                0.
            };
            let deviation = (interpolate(left, right, t) - p.value).abs();
            if deviation > worst {
                worst = deviation;
                cut = Some(a + 1 + i);
            }
        }
        if let Some(index) = cut {
            keep[index] = true;
            stack.extend([(a, index), (index, b)]);
        }
    }
    let mut flags = keep.into_iter();
    points.retain(|_| flags.next().unwrap());
}
