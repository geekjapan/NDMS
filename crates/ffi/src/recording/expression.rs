// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Note expression capture and thinning follow Nota ea4778c2.

use ndms_midi::ExpressionDimension;
use ndms_recording::EXPRESSION_FIELDS;
use serde_json::{Value, json};

use crate::{NotaResult, track_clip::NotaExprPoint};

const NEUTRAL: [f32; 3] = [0.0, 0.0, 0.5];
const TOLERANCE: [f32; 3] = [0.03, 0.01, 0.01];

#[derive(Clone, Default)]
pub(super) struct Captured([Vec<NotaExprPoint>; 3]);

impl Captured {
    pub(super) fn push(
        &mut self,
        dimension: ExpressionDimension,
        beat: f32,
        value: f32,
    ) -> Result<(), NotaResult> {
        let (dim, value) = match dimension {
            ExpressionDimension::Pitch => (0, value.clamp(-96.0, 96.0)),
            ExpressionDimension::Pressure => (1, value.clamp(0.0, 1.0)),
            ExpressionDimension::Timbre => (2, value.clamp(0.0, 1.0)),
        };
        let points = &mut self.0[dim];
        if let Some(last) = points.last_mut().filter(|last| last.beat >= beat) {
            last.value = value;
        } else {
            points.try_reserve(1).map_err(|_| NotaResult::Unknown)?;
            points.push(NotaExprPoint {
                dim: dim as i32,
                beat,
                value,
            });
        }
        Ok(())
    }

    pub(super) fn finish(mut self, store: &mut Vec<Vec<NotaExprPoint>>) -> Recorded {
        for (dim, points) in self.0.iter_mut().enumerate() {
            if points
                .iter()
                .any(|point| (point.value - NEUTRAL[dim]).abs() > TOLERANCE[dim])
            {
                thin(points, TOLERANCE[dim]);
            } else {
                points.clear();
            }
        }
        if self.0.iter().all(Vec::is_empty) {
            return Recorded::default();
        }
        let Ok(id) = i32::try_from(store.len().saturating_add(1)) else {
            return Recorded::default();
        };
        let mpe = self
            .0
            .iter()
            .zip(EXPRESSION_FIELDS)
            .filter(|(points, _)| !points.is_empty())
            .map(|(points, field)| {
                let flat: Vec<_> = points
                    .iter()
                    .flat_map(|point| [point.beat, point.value])
                    .collect();
                (field.to_owned(), json!(flat))
            })
            .collect();
        store.push(self.0.into_iter().flatten().collect());
        Recorded {
            id,
            mpe: Value::Object(mpe),
        }
    }

    pub(super) fn carry(&self) -> Self {
        Self(self.0.each_ref().map(|points| {
            points
                .last()
                .map(|point| NotaExprPoint {
                    beat: 0.0,
                    ..*point
                })
                .into_iter()
                .collect()
        }))
    }
}

#[derive(Default)]
pub(super) struct Recorded {
    id: i32,
    mpe: Value,
}

impl Recorded {
    pub(super) fn attach(&self, note: &mut Value) {
        if self.id > 0 {
            note["ndmsAbiExprId"] = json!(self.id);
            note["mpe"] = self.mpe.clone();
        }
    }
}

fn thin(points: &mut Vec<NotaExprPoint>, tolerance: f32) {
    if points.len() <= 2 {
        return;
    }
    let last = points.len() - 1;
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[last] = true;
    let mut spans = vec![(0, last)];
    while let Some((first, last)) = spans.pop() {
        let (a, b) = (points[first], points[last]);
        let slope = (b.value - a.value) / (b.beat - a.beat);
        let mut worst = tolerance;
        let mut split = None;
        for (offset, point) in points[first + 1..last].iter().enumerate() {
            let error = (point.value - (a.value + slope * (point.beat - a.beat))).abs();
            if error > worst {
                worst = error;
                split = Some(first + 1 + offset);
            }
        }
        if let Some(split) = split {
            keep[split] = true;
            spans.extend([(first, split), (split, last)]);
        }
    }
    let mut keep = keep.into_iter();
    points.retain(|_| keep.next().unwrap_or_default());
}
