// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EnvelopeRange, EnvelopeTransform, EnvelopeClipboard,
// EnvelopeShapes and EnvelopeCleanUp. Copyright (c) 2026 Nota DAW Team and contributors.

use super::{Lane, Point, curve_for_midpoint, minimum, segment_value, value_at};

pub(super) const GAP: f64 = 1.0 / 1024.0;

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    pub lane: Lane,
    pub length: f64,
}

impl Bounds {
    fn min(self) -> f64 {
        minimum(self.lane)
    }

    fn height(self, value: f64) -> f64 {
        (value - self.min()) / (1.0 - self.min())
    }

    fn value(self, height: f64) -> f64 {
        self.min() + height * (1.0 - self.min())
    }

    pub(super) fn shows(self, beat: f64) -> bool {
        (0.0..=self.length + 1e-9).contains(&beat)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TimeRange {
    pub start: f64,
    pub end: f64,
}

impl TimeRange {
    pub fn between(a: f64, b: f64, bounds: Bounds) -> Option<Self> {
        let start = a.min(b).clamp(0.0, bounds.length);
        let end = a.max(b).clamp(0.0, bounds.length);
        (end - start > 2.0 * GAP).then_some(Self { start, end })
    }

    pub fn holds(self, beat: f64) -> bool {
        (self.start - GAP / 2.0..=self.end + GAP / 2.0).contains(&beat)
    }

    fn split(self, points: &[Point], bounds: Bounds) -> Vec<Point> {
        let mut line = points.to_vec();
        for beat in [self.start - GAP, self.start, self.end, self.end + GAP] {
            if bounds.shows(beat)
                || (beat >= 0.0
                    && line
                        .last()
                        .is_some_and(|point| point.beat > beat - GAP / 2.0))
            {
                cut_at(&mut line, beat, bounds.lane);
            }
        }
        line
    }
}

fn cut_at(line: &mut Vec<Point>, beat: f64, lane: Lane) {
    let next = line.partition_point(|point| point.beat < beat);
    if [next.checked_sub(1), Some(next)]
        .into_iter()
        .flatten()
        .filter_map(|index| line.get(index))
        .any(|point| (point.beat - beat).abs() < GAP / 2.0)
    {
        return;
    }
    let value = value_at(line, lane, beat);
    let mut curve = 0.0;
    if next > 0 && next < line.len() {
        let right = line[next].beat;
        let left = &mut line[next - 1];
        let share = (beat - left.beat) / (right - left.beat);
        curve = left.curve * (1.0 - share);
        left.curve *= share;
    }
    line.insert(next, Point { beat, value, curve });
}

/// The envelope with a drawn ramp over it. A point at the old value ends or starts each segment
/// that the ramp cuts, so nothing changes outside it (EnvelopeLine.cs:22).
pub(super) fn laid_over(points: &[Point], ramp: Vec<Point>) -> Vec<Point> {
    let [Some(from), Some(to)] = [ramp.first(), ramp.last()] else {
        return points.to_vec();
    };
    let (from, to) = (from.beat - GAP, to.beat + GAP);
    // The later of two points on one beat holds from there on.
    let value = |beat: f64| {
        let next = points.partition_point(|point| point.beat <= beat);
        match (next.checked_sub(1), points.get(next)) {
            (Some(left), Some(&right)) => segment_value(points[left], right, beat),
            (Some(left), None) => points[left].value,
            (None, right) => right.map_or(0.0, |right| right.value),
        }
    };
    let kept = points.partition_point(|point| point.beat < from);
    let mut result = points[..kept].to_vec();
    if let Some(left) = result.last_mut() {
        if let Some(right) = points.get(kept) {
            left.curve *= ((from - left.beat) / (right.beat - left.beat)).clamp(0.0, 1.0);
        }
        result.push(Point {
            beat: from,
            value: value(from),
            curve: 0.0,
        });
    }
    result.extend(ramp);
    let next = points.partition_point(|point| point.beat < to);
    if let Some(right) = points.get(next) {
        let left = next.checked_sub(1).map(|index| points[index]);
        if left.is_none_or(|left| to > left.beat + 1e-9) {
            result.push(Point {
                beat: to,
                value: value(to),
                curve: left.map_or(0.0, |left| {
                    let share = (right.beat - to) / (right.beat - left.beat);
                    left.curve * share.clamp(0.0, 1.0)
                }),
            });
        }
        result.extend_from_slice(&points[next..]);
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Item {
    pub point: Point,
    pub selected: bool,
}

pub(super) fn cut(items: &[Item], range: TimeRange, bounds: Bounds) -> Vec<Item> {
    let points = items.iter().map(|item| item.point).collect::<Vec<_>>();
    range
        .split(&points, bounds)
        .into_iter()
        .map(|point| Item {
            selected: range.holds(point.beat) && bounds.shows(point.beat),
            point,
        })
        .collect()
}

pub(super) fn reset_range(items: &[Item], range: TimeRange, bounds: Bounds) -> Vec<Item> {
    let cut = cut(items, range, bounds);
    let level = value_at(&[], bounds.lane, 0.0);
    if cut
        .iter()
        .filter(|item| item.selected)
        .all(|item| (item.point.value - level).abs() < 1e-6)
    {
        return items.to_vec();
    }
    let mut outside = cut
        .into_iter()
        .filter(|item| !item.selected)
        .collect::<Vec<_>>();
    if !outside.is_empty() {
        outside.extend([range.start, range.end].map(|beat| Item {
            selected: true,
            point: Point {
                beat,
                value: level,
                curve: 0.0,
            },
        }));
        sort(&mut outside);
    }
    outside
}

pub(super) fn sort(items: &mut [Item]) {
    items.sort_by(|a, b| a.point.beat.total_cmp(&b.point.beat));
}

pub(super) fn span(items: &[Item]) -> Option<(Point, Point, f64, f64)> {
    let mut points = items
        .iter()
        .filter(|item| item.selected)
        .map(|item| item.point);
    let first = points.next()?;
    Some(points.fold(
        (first, first, first.value, first.value),
        |(first, _, low, high), point| (first, point, low.min(point.value), high.max(point.value)),
    ))
}

#[derive(Clone, Copy)]
pub(super) enum Transform {
    Stretch { anchor: f64, factor: f64 },
    Scale { anchor: f64, factor: f64, db: bool },
    Tilt { anchor: f64, rise: f64 },
    Reverse,
    Flip,
}

impl Transform {
    pub fn apply(self, items: &[Item], bounds: Bounds) -> Vec<Item> {
        let Some((first, last, low, high)) = span(items) else {
            return items.to_vec();
        };
        let duration = last.beat - first.beat;
        let mut result = items.to_vec();
        if matches!(self, Self::Reverse) {
            let selected = items
                .iter()
                .filter(|item| item.selected)
                .map(|item| item.point)
                .collect::<Vec<_>>();
            let mut mirror = selected.iter().rev().peekable();
            for item in result.iter_mut().filter(|item| item.selected) {
                let point = *mirror.next().expect("same selection");
                item.point = Point {
                    beat: first.beat + (last.beat - point.beat),
                    value: point.value,
                    curve: mirror.peek().map_or(last.curve, |previous| -previous.curve),
                };
            }
        } else if matches!(self, Self::Flip) {
            let sum = if bounds.min() < 0.0 { 0.0 } else { low + high };
            for item in result.iter_mut().filter(|item| item.selected) {
                item.point.value = (sum - item.point.value).clamp(bounds.min(), 1.0);
            }
        } else {
            let at = |point: Point, share: f64| {
                let mut next = point;
                match self {
                    Self::Stretch { anchor, factor } if factor != 1.0 => {
                        next.beat += (point.beat - anchor) * ((factor.max(0.02) - 1.0) * share);
                    }
                    Self::Scale { anchor, factor, db } if factor != 1.0 => {
                        let change = (factor.max(0.0) - 1.0) * share;
                        if db && point.value > 0.0 {
                            next.value *= (point.value / anchor.max(1e-3)).powf(change);
                        } else if !db {
                            next.value += (point.value - anchor) * change;
                        }
                    }
                    Self::Tilt { anchor, rise } if duration > 1e-9 => {
                        next.value += rise * share * (point.beat - anchor) / duration;
                    }
                    _ => {}
                }
                next
            };
            let fits = |share| {
                items.iter().filter(|item| item.selected).all(|item| {
                    let next = at(item.point, share);
                    (-1e-6..=bounds.length + 1e-6).contains(&next.beat)
                        && (bounds.min() - 1e-6..=1.0 + 1e-6).contains(&next.value)
                })
            };
            let mut share = 1.0;
            if !fits(share) {
                let mut above = 1.0;
                share = 0.0;
                for _ in 0..40 {
                    let middle = (share + above) * 0.5;
                    if fits(middle) {
                        share = middle;
                    } else {
                        above = middle;
                    }
                }
            }
            if share > 0.0 {
                for item in result.iter_mut().filter(|item| item.selected) {
                    item.point = at(item.point, share);
                    item.point.beat = item.point.beat.clamp(0.0, bounds.length);
                    item.point.value = item.point.value.clamp(bounds.min(), 1.0);
                }
            }
        }
        sort(&mut result);
        result
    }
}

pub(super) struct CopiedEnvelope {
    points: Vec<Point>,
    length: f64,
    is_range: bool,
}

impl CopiedEnvelope {
    pub fn new(items: &[Item], range: Option<TimeRange>, bounds: Bounds) -> Option<Self> {
        let cut = range.map(|range| cut(items, range, bounds));
        let items = cut.as_deref().unwrap_or(items);
        let (first, last, _, _) = span(items)?;
        let start = range.map_or(first.beat, |range| range.start);
        let end = range.map_or(last.beat, |range| range.end);
        let mut points = items
            .iter()
            .filter(|item| item.selected)
            .map(|item| Point {
                beat: (item.point.beat - start).max(0.0),
                value: bounds.height(item.point.value).clamp(0.0, 1.0),
                curve: item.point.curve,
            })
            .collect::<Vec<_>>();
        points.last_mut()?.curve = 0.0;
        Some(Self {
            points,
            length: end - start,
            is_range: range.is_some(),
        })
    }

    pub fn paste(
        &self,
        items: &[Item],
        at: f64,
        between: bool,
        bounds: Bounds,
    ) -> (Vec<Item>, Option<TimeRange>) {
        let at = at.clamp(0.0, bounds.length);
        let mut added = self
            .points
            .iter()
            .map(|point| Point {
                beat: at + point.beat,
                value: bounds.value(point.value),
                curve: point.curve,
            })
            .collect::<Vec<_>>();
        if added.last().is_some_and(|point| point.beat > bounds.length) {
            cut_at(&mut added, bounds.length, bounds.lane);
            added.retain(|point| point.beat <= bounds.length);
        }
        let range = (!between)
            .then(|| TimeRange::between(at, at + self.length, bounds))
            .flatten();
        let result = replace(items, range, added, true, bounds);
        (result, if self.is_range { range } else { None })
    }
}

fn replace(
    items: &[Item],
    range: Option<TimeRange>,
    added: Vec<Point>,
    selected: bool,
    bounds: Bounds,
) -> Vec<Item> {
    let mut result = if let Some(range) = range {
        cut(items, range, bounds)
            .into_iter()
            .filter(|item| !item.selected)
            .collect::<Vec<_>>()
    } else {
        items
            .iter()
            .map(|item| Item {
                selected: false,
                ..*item
            })
            .collect()
    };
    result.extend(added.into_iter().map(|point| Item { point, selected }));
    sort(&mut result);
    result
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Shape {
    Ramp,
    #[default]
    Sine,
    Triangle,
    Square,
    Adsr,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct ShapeOptions {
    pub shape: Shape,
    pub repeats: u32,
    pub low: f64,
    pub high: f64,
    pub combine: bool,
}

impl Default for ShapeOptions {
    fn default() -> Self {
        Self {
            shape: Shape::Sine,
            repeats: 2,
            low: 0.2,
            high: 0.9,
            combine: false,
        }
    }
}

pub(super) fn selected_range(items: &[Item], bounds: Bounds) -> Option<TimeRange> {
    let (first, last, _, _) = span(items)?;
    TimeRange::between(first.beat, last.beat, bounds)
}

impl ShapeOptions {
    pub fn insert(self, items: &[Item], range: Option<TimeRange>, bounds: Bounds) -> Vec<Item> {
        let placement = range.or_else(|| selected_range(items, bounds));
        let range = placement.unwrap_or(TimeRange {
            start: 0.0,
            end: bounds.length,
        });
        let mut line = self.line(range, bounds);
        if self.combine {
            line = combine(&line, items, range, bounds);
        }
        replace(items, Some(range), line, placement.is_some(), bounds)
    }

    fn line(self, range: TimeRange, bounds: Bounds) -> Vec<Point> {
        let repeats = self.repeats.clamp(1, 16);
        let length = (range.end - range.start) / f64::from(repeats);
        let gap = GAP.min(length / 32.0);
        let sine = |step: f64| (1.0 - (step * std::f64::consts::TAU / 8.0).cos()) * 0.5;
        let mut line = Vec::new();
        for index in 0..repeats {
            let start = range.start + f64::from(index) * length;
            let last = index + 1 == repeats;
            let mut add = |part: f64, height, curve, jump| {
                line.push(Point {
                    beat: (start + part * length).min(range.end) - if jump { gap } else { 0.0 },
                    value: bounds.value(self.low + height * (self.high - self.low)),
                    curve,
                });
            };
            match self.shape {
                Shape::Ramp => {
                    add(0.0, 0.0, 0.0, false);
                    add(1.0, 1.0, 0.0, !last);
                }
                Shape::Sine => {
                    for step in 0..8 {
                        let step = f64::from(step);
                        add(
                            step / 8.0,
                            sine(step),
                            curve_for_midpoint(sine(step), sine(step + 1.0), sine(step + 0.5)),
                            false,
                        );
                    }
                    if last {
                        add(1.0, 0.0, 0.0, false);
                    }
                }
                Shape::Triangle => {
                    add(0.0, 0.0, 0.0, false);
                    add(0.5, 1.0, 0.0, false);
                    if last {
                        add(1.0, 0.0, 0.0, false);
                    }
                }
                Shape::Square => {
                    add(0.0, 1.0, 0.0, false);
                    add(0.5, 1.0, 0.0, true);
                    add(0.5, 0.0, 0.0, false);
                    add(1.0, 0.0, 0.0, !last);
                }
                Shape::Adsr => {
                    add(0.0, 0.0, 0.3, false);
                    add(0.12, 1.0, 0.35, false);
                    add(0.35, 0.55, 0.0, false);
                    add(0.7, 0.55, 0.35, false);
                    if last {
                        add(1.0, 0.0, 0.0, false);
                    }
                }
            }
        }
        line
    }
}

fn combine(shape: &[Point], items: &[Item], range: TimeRange, bounds: Bounds) -> Vec<Point> {
    let there = items.iter().map(|item| item.point).collect::<Vec<_>>();
    let at = |beat| {
        let a = value_at(shape, bounds.lane, beat);
        let after = there.partition_point(|point| point.beat <= beat);
        let b = after
            .checked_sub(1)
            .and_then(|index| there.get(index))
            .filter(|point| point.beat == beat)
            .map_or_else(|| value_at(&there, bounds.lane, beat), |point| point.value);
        (if bounds.min() < 0.0 { a + b } else { a * b }).clamp(bounds.min(), 1.0)
    };
    let mut beats = shape.iter().map(|point| point.beat).collect::<Vec<_>>();
    for (i, point) in there.iter().enumerate() {
        if point.beat <= range.start || point.beat >= range.end {
            continue;
        }
        if i > 0 && point.beat - there[i - 1].beat < 1e-9 {
            beats.push((point.beat - GAP).max(range.start));
        }
        beats.push(point.beat);
    }
    beats.sort_by(f64::total_cmp);
    beats.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    let mut line = Vec::new();
    let tolerance = 0.002 * (1.0 - bounds.min());
    for pair in beats.windows(2) {
        follow(&mut line, &at, pair[0], pair[1], tolerance, 4);
    }
    if let Some(&beat) = beats.last() {
        line.push(Point {
            beat,
            value: at(beat),
            curve: 0.0,
        });
    }
    line
}

fn follow(
    line: &mut Vec<Point>,
    at: &impl Fn(f64) -> f64,
    from: f64,
    to: f64,
    tolerance: f64,
    depth: u8,
) {
    let value = at(from);
    let end = Point {
        beat: to,
        value: at(to),
        curve: 0.0,
    };
    let middle = (from + to) * 0.5;
    let start = Point {
        beat: from,
        value,
        curve: curve_for_midpoint(value, end.value, at(middle)),
    };
    let fits = depth == 0
        || to - from <= 4.0 * GAP
        || (1..8).all(|i| {
            let beat = from + (to - from) * f64::from(i) / 8.0;
            (segment_value(start, end, beat) - at(beat)).abs() <= tolerance
        });
    if fits {
        line.push(start);
    } else {
        follow(line, at, from, middle, tolerance, depth - 1);
        follow(line, at, middle, to, tolerance, depth - 1);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct CleanOptions {
    pub smooth: f64,
    pub simplify: f64,
    pub leave_selected: bool,
}

impl Default for CleanOptions {
    fn default() -> Self {
        Self {
            smooth: 0.0,
            simplify: 0.0,
            leave_selected: true,
        }
    }
}

impl CleanOptions {
    pub fn apply(self, authored: &[Item], range: Option<TimeRange>, bounds: Bounds) -> Vec<Item> {
        if authored.len() < 3 || (self.smooth <= 0.0 && self.simplify <= 0.0) {
            return authored.to_vec();
        }
        let cut = range
            .filter(|_| !self.leave_selected)
            .map(|range| cut(authored, range, bounds));
        let base = cut.as_deref().unwrap_or(authored);
        let mut items = base.to_vec();
        let points = base.iter().map(|item| item.point).collect::<Vec<_>>();
        let selection = items.iter().any(|item| item.selected);
        let alone = items
            .iter()
            .map(|item| {
                !bounds.shows(item.point.beat)
                    || (selection && item.selected == self.leave_selected)
            })
            .collect::<Vec<_>>();
        let mut keep = alone.clone();
        let last = items.len() - 1;
        keep[0] = true;
        keep[last] = true;
        if !self.leave_selected && range.is_some() {
            if let Some(i) = items.iter().position(|item| item.selected) {
                keep[i] = true;
            }
            if let Some(i) = items.iter().rposition(|item| item.selected) {
                keep[i] = true;
            }
        }
        if self.smooth > 0.0 {
            let mut gaps = points
                .windows(2)
                .map(|pair| pair[1].beat - pair[0].beat)
                .filter(|gap| *gap > 2.0 * GAP)
                .collect::<Vec<_>>();
            gaps.sort_by(f64::total_cmp);
            if let Some(&step) = gaps.get(gaps.len() / 2) {
                let mut first = 0;
                for last in 0..points.len() {
                    if last + 1 < points.len()
                        && points[last + 1].beat - points[last].beat > 2.0 * GAP
                    {
                        continue;
                    }
                    for i in first..=last {
                        if keep[i] {
                            continue;
                        }
                        let mut sum = 0.0;
                        let mut weights = 0.0;
                        for k in -3..=3 {
                            let weight = (-f64::from(k * k) / 4.0).exp();
                            sum += weight
                                * value_at(
                                    &points[first..=last],
                                    bounds.lane,
                                    points[i].beat + f64::from(k) * step,
                                );
                            weights += weight;
                        }
                        items[i].point.value += (sum / weights - points[i].value) * self.smooth;
                        items[i].point.value = items[i].point.value.clamp(bounds.min(), 1.0);
                    }
                    first = last + 1;
                }
            }
        }
        if self.simplify > 0.0 {
            for i in 0..last {
                keep[i + 1] |= alone[i] && points[i].curve != 0.0;
            }
            simplify(
                &mut items,
                &mut keep,
                self.simplify * 0.3 * (1.0 - bounds.min()),
            );
        }
        if items == base {
            authored.to_vec()
        } else {
            items
        }
    }
}

fn simplify(items: &mut Vec<Item>, keep: &mut [bool], tolerance: f64) {
    let points = items.iter().map(|item| item.point).collect::<Vec<_>>();
    let mut pending = Vec::new();
    let mut from = 0;
    for (to, &kept) in keep.iter().enumerate().skip(1) {
        if kept {
            pending.push((from, to));
            from = to;
        }
    }
    while let Some((from, to)) = pending.pop() {
        if to <= from + 1 {
            continue;
        }
        let a = points[from];
        let z = points[to];
        let duration = z.beat - a.beat;
        let slope = if duration > 1e-9 {
            (z.value - a.value) / duration
        } else {
            0.0
        };
        let error = |beat: f64, value: f64| (value - (a.value + (beat - a.beat) * slope)).abs();
        let mut worst = tolerance + 1e-7;
        let mut split = None;
        for i in from..to {
            let p = points[i];
            let q = points[i + 1];
            let distance = error(p.beat, p.value);
            if i > from && distance > worst {
                worst = distance;
                split = Some(i);
            }
            // The error's internal extremum is where the exponential has the straight line's slope.
            let k = -8.0 * p.curve;
            let rise = q.value - p.value;
            if k.abs() < 1e-6 || rise.abs() < 1e-9 {
                continue;
            }
            let t = (slope * (q.beat - p.beat) * k.exp_m1() / (rise * k)).ln() / k;
            if t > 0.0 && t < 1.0 {
                let beat = p.beat + (q.beat - p.beat) * t;
                let distance = error(beat, segment_value(p, q, beat));
                if distance > worst {
                    worst = distance;
                    split = Some(
                        if i == from
                            || (i + 1 < to && error(q.beat, q.value) > error(p.beat, p.value))
                        {
                            i + 1
                        } else {
                            i
                        },
                    );
                }
            }
        }
        if let Some(split) = split {
            keep[split] = true;
            pending.extend([(from, split), (split, to)]);
        }
    }
    let mut i = 0;
    items.retain_mut(|item| {
        let kept = keep[i];
        if keep.get(i + 1) == Some(&false) {
            item.point.curve = 0.0;
        }
        i += 1;
        kept
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOLUME: Bounds = Bounds {
        lane: Lane::Volume,
        length: 4.0,
    };

    fn item(beat: f64, value: f64, curve: f64, selected: bool) -> Item {
        Item {
            point: Point { beat, value, curve },
            selected,
        }
    }

    fn sample(items: &[Item], lane: Lane, beat: f64) -> f64 {
        value_at(
            &items.iter().map(|item| item.point).collect::<Vec<_>>(),
            lane,
            beat,
        )
    }

    // EnvelopeLine.cs:22-54. The segments under both ends of the ramp get a point at their old
    // value, 1/1024 beat outside it.
    #[test]
    fn a_line_changes_nothing_outside_its_ends() {
        let point = |beat, value, curve| Point { beat, value, curve };
        let envelope = [
            point(0.0, 1.0, 0.5),
            point(4.0, 0.0, -0.4),
            point(8.0, 0.8, 0.0),
        ];
        let ramp = vec![point(1.0, 0.2, 0.0), point(6.0, 0.9, 0.0)];
        let drawn = laid_over(&envelope, ramp.clone());
        let beats = drawn.iter().map(|point| point.beat).collect::<Vec<_>>();
        assert_eq!(beats, [0.0, 1.0 - GAP, 1.0, 6.0, 6.0 + GAP, 8.0]);
        assert_eq!(drawn[2..4], ramp);
        for step in 0..=80 {
            let beat = f64::from(step) * 0.1;
            if (1.0 - GAP..=6.0 + GAP).contains(&beat) {
                continue;
            }
            let [old, new] = [&envelope[..], &drawn[..]].map(|p| value_at(p, Lane::Volume, beat));
            assert!((old - new).abs() < 1e-9, "beat {beat}: {old} became {new}");
        }

        // Before the first point and behind the last one the end values hold.
        let one = [point(3.0, 0.7, 0.0)];
        assert_eq!(
            laid_over(&one, vec![point(0.0, 0.0, 0.0), point(1.0, 1.0, 0.0)]),
            [
                point(0.0, 0.0, 0.0),
                point(1.0, 1.0, 0.0),
                point(1.0 + GAP, 0.7, 0.0),
                one[0],
            ]
        );
        assert_eq!(
            laid_over(&one, vec![point(4.0, 0.0, 0.0), point(5.0, 1.0, 0.0)]),
            [
                one[0],
                point(4.0 - GAP, 0.7, 0.0),
                point(4.0, 0.0, 0.0),
                point(5.0, 1.0, 0.0),
            ]
        );
        assert_eq!(laid_over(&[], ramp.clone()), ramp);
    }

    #[test]
    fn transforms_fit_the_group_and_reverse_its_bends() {
        let items = [
            item(0.5, 0.2, 0.4, true),
            item(1.0, 0.4, -0.7, true),
            item(2.5, 0.8, 0.3, true),
            item(5.0, 0.6, 0.0, false),
        ];
        let stretched = Transform::Stretch {
            anchor: 0.5,
            factor: 3.0,
        }
        .apply(&items, VOLUME);
        assert!((stretched[1].point.beat - 1.375).abs() < 1e-6);
        assert_eq!(stretched[2].point.beat, 4.0);
        assert_eq!(stretched[3], items[3]);
        let reversed = Transform::Reverse.apply(&items, VOLUME);
        assert_eq!(
            reversed[..3],
            [
                item(0.5, 0.8, 0.7, true),
                item(2.0, 0.4, -0.4, true),
                item(2.5, 0.2, 0.3, true),
            ]
        );
        assert_eq!(Transform::Reverse.apply(&reversed, VOLUME), items);
        let scaled = Transform::Scale {
            anchor: 0.5,
            factor: 2.0,
            db: true,
        }
        .apply(
            &[item(0.0, 0.25, 0.0, true), item(1.0, 0.0, 0.0, true)],
            VOLUME,
        );
        assert_eq!(scaled[0].point.value, 0.125);
        assert_eq!(scaled[1].point.value, 0.0);
    }

    #[test]
    fn replacing_paste_converts_height_preserves_outside_and_ends_at_clip_boundary() {
        let source = [item(0.5, 0.25, 0.5, true), item(2.5, 0.75, 0.3, true)];
        let copy = CopiedEnvelope::new(&source, None, VOLUME).unwrap();
        let pan = Bounds {
            lane: Lane::Pan,
            ..VOLUME
        };
        let target = [
            item(0.0, -0.8, -0.6, false),
            item(3.5, 0.6, 0.4, false),
            item(5.0, 0.2, 0.0, false),
        ];
        let (pasted, range) = copy.paste(&target, 3.0, false, pan);
        assert!(range.is_none());
        assert_eq!(pasted.iter().filter(|item| item.selected).count(), 2);
        let start = pasted.iter().find(|item| item.selected).unwrap().point;
        assert_eq!((start.beat, start.value, start.curve), (3.0, -0.5, 0.25));
        let end = pasted.iter().rfind(|item| item.selected).unwrap().point;
        assert_eq!(end.beat, 4.0);
        assert!((end.value - 0.3807970779778824).abs() < 1e-10);
        for beat in [0.0, 0.5, 1.5, 2.9, 4.1, 5.0] {
            assert!(
                (sample(&target, pan.lane, beat) - sample(&pasted, pan.lane, beat)).abs() < 1e-10,
                "outside beat {beat}"
            );
        }
        let (between, _) = copy.paste(&target, 3.0, true, pan);
        assert!(between.contains(&target[1]));
        assert!(!pasted.contains(&target[1]));
    }

    #[test]
    fn generated_shapes_repeat_and_keep_the_original_curve_outside_the_range() {
        let original = [item(0.0, 0.5, 0.0, false), item(4.0, 0.5, 0.0, false)];
        let range = TimeRange::between(1.0, 3.0, VOLUME);
        for (shape, count) in [
            (Shape::Ramp, 4),
            (Shape::Sine, 17),
            (Shape::Triangle, 5),
            (Shape::Square, 8),
            (Shape::Adsr, 9),
        ] {
            let options = ShapeOptions {
                shape,
                repeats: 2,
                low: 0.2,
                high: 0.8,
                combine: false,
            };
            let result = options.insert(&original, range, VOLUME);
            assert_eq!(result.iter().filter(|item| item.selected).count(), count);
            assert!(
                result
                    .windows(2)
                    .all(|pair| pair[0].point.beat < pair[1].point.beat)
            );
            assert!((sample(&result, Lane::Volume, 0.5) - 0.5).abs() < 1e-12);
            assert!((sample(&result, Lane::Volume, 3.5) - 0.5).abs() < 1e-12);
            let combined = ShapeOptions {
                combine: true,
                ..options
            }
            .insert(&original, range, VOLUME);
            assert!(
                (sample(&combined, Lane::Volume, 1.25) - sample(&result, Lane::Volume, 1.25) * 0.5)
                    .abs()
                    < 0.002
            );
        }
        let pan = Bounds {
            lane: Lane::Pan,
            ..VOLUME
        };
        let options = ShapeOptions {
            shape: Shape::Triangle,
            repeats: 1,
            low: 0.5,
            high: 0.9,
            combine: true,
        };
        assert_eq!(
            sample(&options.insert(&original, range, pan), Lane::Pan, 2.0),
            1.0
        );
    }

    #[test]
    fn cleanup_preserves_selected_points_and_bounds_its_error_on_bent_lines() {
        let items = [
            item(0.0, 0.1, 0.8, false),
            item(0.5, 0.51, -0.6, false),
            item(1.0, 0.55, 0.0, false),
            item(1.5, 0.60, 0.0, false),
            item(2.0, 0.65, 0.0, true),
            item(3.0, 0.75, 0.0, false),
            item(4.0, 0.85, 0.0, false),
        ];
        let clean = CleanOptions {
            smooth: 0.0,
            simplify: 0.2,
            leave_selected: true,
        }
        .apply(&items, None, VOLUME);
        assert!(clean.len() < items.len());
        assert_eq!(clean.first(), items.first());
        assert_eq!(clean.last(), items.last());
        assert!(clean.contains(&items[4]));
        for i in 0..=400 {
            let beat = f64::from(i) / 100.0;
            assert!(
                (sample(&clean, Lane::Volume, beat) - sample(&items, Lane::Volume, beat)).abs()
                    <= 0.06 + 1e-7
            );
        }
        let smooth = CleanOptions {
            smooth: 0.75,
            simplify: 0.0,
            leave_selected: true,
        }
        .apply(&items, None, VOLUME);
        assert_ne!(smooth[1].point.value, items[1].point.value);
        assert_eq!(smooth[4], items[4]);
        assert_eq!(smooth.first(), items.first());
        assert_eq!(smooth.last(), items.last());
    }
}
