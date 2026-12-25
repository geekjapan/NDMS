// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Controller range junctions follow Nota ea4778c2.

use serde_json::{Value, json};

use crate::RecordingError;

const JUNCTION: f64 = 1.0 / 1024.0;
const EPSILON: f64 = 1e-9;

#[derive(Clone, Copy)]
struct Point {
    beat: f64,
    value: f64,
    curve: f64,
}

/// Splice time-ordered capture over an authored controller curve up to `stop`.
pub fn replace_controller(
    run: &mut Value,
    number: u8,
    recorded: impl Iterator<Item = (f64, f64)>,
    stop: f64,
) -> Result<(), RecordingError> {
    let switching = matches!(number, 64..=69);
    let mut recorded: Vec<_> = recorded
        .map(|(beat, value)| Point {
            beat,
            value,
            curve: 0.0,
        })
        .collect();
    if switching {
        recorded.dedup_by(|next, previous| next.value == previous.value);
    }
    let (Some(first), Some(last)) = (recorded.first().copied(), recorded.last().copied()) else {
        return Ok(());
    };

    let original = points(run)?;
    let mut before = original.partition_point(|point| point.beat < first.beat - EPSILON);
    let end = original.partition_point(|point| point.beat < stop - EPSILON);
    let mut result = Vec::with_capacity(before + recorded.len() + original.len() - end + 3);
    result.extend_from_slice(&original[..before]);

    let junction = first.beat - JUNCTION;
    if result.last().is_some_and(|point| point.beat < junction) {
        let value = value_at(&original, junction, switching);
        let boundary = if value != first.value {
            junction
        } else {
            first.beat
        };
        if value != first.value {
            result.push(Point {
                beat: junction,
                value,
                curve: 0.0,
            });
        }
        if before > 0 && !switching {
            before -= 1;
            result[before].curve = piece_shape(&original, result[before].beat, boundary);
        }
    }

    result.extend(recorded);
    let returns_to_authored = end < original.len();
    let release = matches!(number, 64..=69 | 128 | 129) && last.value != 0.0;
    if stop > last.beat + EPSILON && (returns_to_authored || release) {
        let value = if returns_to_authored {
            value_at(&original, stop, switching)
        } else {
            0.0
        };
        if !switching && stop - JUNCTION > last.beat + EPSILON && value != last.value {
            result.push(Point {
                beat: stop - JUNCTION,
                value: last.value,
                curve: 0.0,
            });
        }
        if original
            .get(end)
            .is_none_or(|point| (point.beat - stop).abs() > EPSILON)
        {
            result.push(Point {
                beat: stop,
                value,
                curve: piece_shape(&original, stop, f64::INFINITY),
            });
        }
    }
    result.extend_from_slice(&original[end..]);
    write_points(run, &result);
    Ok(())
}

/// Copy a controller interval, keeping the authored interpolation at each cut.
pub fn slice_controller(run: &Value, from: f64, to: f64) -> Result<Option<Value>, RecordingError> {
    if !(from.is_finite() && to.is_finite() && to > from) {
        return Err(RecordingError::Data("controller slice range"));
    }
    let source = points(run)?;
    let Some(first) = source.first() else {
        return Ok(None);
    };
    let switching = matches!(run["ctl"].as_u64(), Some(64..=69));
    let from_point = if switching {
        from.max(first.beat)
    } else {
        from
    };
    if from_point >= to {
        return Ok(None);
    }
    let mut output = vec![Point {
        beat: from_point,
        value: value_at(&source, from_point, switching),
        curve: 0.0,
    }];
    output.extend(
        source
            .iter()
            .copied()
            .filter(|point| point.beat > from_point && point.beat < to),
    );
    if !switching {
        output.push(Point {
            beat: to,
            value: value_at(&source, to, false),
            curve: 0.0,
        });
        for index in 1..output.len() {
            output[index - 1].curve =
                piece_shape(&source, output[index - 1].beat, output[index].beat);
        }
    }
    for point in &mut output {
        point.beat -= from;
    }
    let mut sliced = run.clone();
    write_points(&mut sliced, &output);
    Ok(Some(sliced))
}

fn write_points(run: &mut Value, points: &[Point]) {
    run["beats"] = json!(points.iter().map(|point| point.beat).collect::<Vec<_>>());
    run["values"] = json!(points.iter().map(|point| point.value).collect::<Vec<_>>());
    run["curves"] = json!(points.iter().map(|point| point.curve).collect::<Vec<_>>());
}

fn points(run: &Value) -> Result<Vec<Point>, RecordingError> {
    let field = |key: &str| {
        run[key]
            .as_array()
            .ok_or(RecordingError::Data("controller curve arrays"))
    };
    let beats = field("beats")?;
    let values = field("values")?;
    if beats.len() != values.len() {
        return Err(RecordingError::Data("controller curve shape"));
    }
    let shape = run["curves"].as_array();
    let scalar = |value: &Value| {
        value
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or(RecordingError::Data("controller curve number"))
    };
    let mut points = beats
        .iter()
        .zip(values)
        .enumerate()
        .map(|(index, (beat, value))| {
            Ok(Point {
                beat: scalar(beat)?,
                value: scalar(value)?,
                curve: shape
                    .and_then(|curve| curve.get(index))
                    .map_or(Ok(0.0), scalar)?,
            })
        })
        .collect::<Result<Vec<_>, RecordingError>>()?;
    points.sort_by(|left, right| left.beat.total_cmp(&right.beat));
    Ok(points)
}

fn value_at(points: &[Point], beat: f64, switch: bool) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let right = points.partition_point(|point| point.beat <= beat);
    let left = points[right.saturating_sub(1)];
    let Some(next) = points.get(right).filter(|_| right > 0 && !switch) else {
        return left.value;
    };
    let fraction = (beat - left.beat) / (next.beat - left.beat);
    let shape = -8.0 * left.curve;
    let fraction = if shape.abs() < 1e-6 {
        fraction
    } else {
        (fraction * shape).exp_m1() / shape.exp_m1()
    };
    left.value + (next.value - left.value) * fraction
}

/// Evaluate the authored shape of a persisted controller curve.
pub fn controller_value_at(run: &Value, beat: f64) -> Result<f64, RecordingError> {
    Ok(value_at(
        &points(run)?,
        beat,
        matches!(run["ctl"].as_u64(), Some(64..=69)),
    ))
}

fn piece_shape(points: &[Point], from: f64, to: f64) -> f64 {
    let index = points.partition_point(|point| point.beat <= from + EPSILON);
    if index == 0 || index == points.len() {
        return 0.0;
    }
    let left = points[index - 1];
    let right = points[index];
    left.curve * (to.min(right.beat) - from.max(left.beat)) / (right.beat - left.beat)
}
