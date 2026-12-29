// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Tempo ownership and write sampling follow Nota's specs/146 and EngineAutomationWrite.cpp.

use ndms_transport::TempoMap;
use serde_json::{Value, json};

use super::clock;
use crate::NotaResult;

pub(crate) const TARGET: i32 = 6;

pub(crate) fn tempo_points(manifest: &Value) -> Option<&Value> {
    manifest["master"]["automation"]
        .as_array()?
        .iter()
        .find_map(|lane| {
            (lane["target"].as_i64() == Some(i64::from(TARGET))).then(|| &lane["points"])
        })
}

pub(crate) fn write_sample(
    points: &mut Vec<Value>,
    beat: f64,
    last: f64,
    value: f32,
    sampled: bool,
) {
    if sampled
        && beat == last
        && let Some(point) = points.iter_mut().rev().find(|point| beat_of(point) == beat)
    {
        *point = json!({"beat":beat,"value":value,"curve":0.0});
        return;
    }
    let (lo, hi) = (beat.min(last), beat.max(last));
    points.retain(|point| !(beat_of(point) > lo && beat_of(point) <= hi));
    let next = points.partition_point(|point| beat_of(point) <= beat);
    if next >= 2
        && beat_of(&points[next - 1]) == last
        && points[next - 1]["value"].as_f64() == Some(f64::from(value))
        && points[next - 2]["value"].as_f64() == Some(f64::from(value))
        && points[next - 2]["curve"].as_f64().unwrap_or_default() == 0.0
    {
        points.remove(next - 1);
        points.insert(next - 1, json!({"beat":beat,"value":value,"curve":0.0}));
    } else {
        points.insert(next, json!({"beat":beat,"value":value,"curve":0.0}));
    }
}

fn beat_of(point: &Value) -> f64 {
    point["beat"].as_f64().unwrap_or_default()
}

pub(crate) fn reproject_audio(
    manifest: &mut Value,
    from: &TempoMap,
    to: &TempoMap,
) -> Result<(), NotaResult> {
    if from == to {
        return Ok(());
    }
    let Some(tracks) = manifest.get_mut("tracks").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let moved = |beat: f64| {
        let beat = clock::beat_at_seconds(to, clock::seconds_at(from, beat));
        beat.is_finite()
            .then(|| json!(beat))
            .ok_or(NotaResult::InvalidArg)
    };
    for track in tracks {
        for take in track
            .get_mut("takes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            take["originBeat"] = moved(take["originBeat"].as_f64().unwrap_or_default())?;
        }
        let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) else {
            continue;
        };
        for clip in clips {
            let warped = clip["warpEnabled"]
                .as_bool()
                .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0);
            let time = clip["retainedTiming"]["startSeconds"].as_f64().or_else(|| {
                (!warped).then(|| {
                    clock::seconds_at(from, clip["startBeat"].as_f64().unwrap_or_default())
                })
            });
            if let Some(time) = time {
                let beat = clock::beat_at_seconds(to, time);
                if !beat.is_finite() {
                    return Err(NotaResult::InvalidArg);
                }
                clip["startBeat"] = json!(beat);
            }
        }
    }
    Ok(())
}

#[test]
fn tempo_change_does_not_add_empty_fields_to_midi_tracks() {
    let mut manifest =
        json!({"tracks":[{"type":1,"midiClips":[]},{"audioClips":[{"startBeat":2.0}]}]});
    let from = TempoMap::constant(120.0).unwrap();
    let to = TempoMap::constant(60.0).unwrap();
    reproject_audio(&mut manifest, &from, &to).unwrap();
    assert_eq!(manifest["tracks"][0], json!({"type":1,"midiClips":[]}));
    assert_eq!(manifest["tracks"][1]["audioClips"][0]["startBeat"], 1.0);
}
