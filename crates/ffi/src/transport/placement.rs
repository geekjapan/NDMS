// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Flat-tempo placement follows EngineTempoPlacement.cpp (Nota ea4778c2).

use serde_json::{Value, json};

pub(crate) fn flat_bpm(manifest: &Value) -> f64 {
    manifest["transport"]["bpm"].as_f64().unwrap_or(120.0)
}

/// Nota's 4 ms split fade, measured at the project BPM instead of the playhead's lane tempo.
pub(crate) fn split_fade_beats(manifest: &Value) -> f64 {
    let bpm = flat_bpm(manifest);
    0.004 * if bpm > 0.0 { bpm } else { 120.0 } / 60.0
}

pub(crate) fn warped(clip: &Value) -> bool {
    clip["warpEnabled"]
        .as_bool()
        .unwrap_or_else(|| clip["warpEnabled"].as_i64().unwrap_or_default() != 0)
}

pub(crate) fn place_audio_track(track: &mut Value, from: f64, to: f64, held: bool) {
    let ratio = to / from;
    let moves = !held && ratio != 1.0;
    if let Some(clips) = track.get_mut("audioClips").and_then(Value::as_array_mut) {
        for clip in clips {
            if let Some(time) = clip["retainedTiming"]["startSeconds"].as_f64() {
                clip["startBeat"] = json!(time * to / 60.0);
            } else if moves && !warped(clip) {
                scale_audio_clip(clip, ratio);
            }
        }
    }
    if moves && let Some(takes) = track.get_mut("takes").and_then(Value::as_array_mut) {
        for take in takes {
            scale_fields(take, &["originBeat"], ratio);
        }
    }
}

pub(crate) fn scale_audio_clip(clip: &mut Value, ratio: f64) {
    scale_fields(clip, &["startBeat"], ratio);
    for name in ["volumeEnvelope", "panEnvelope"] {
        if let Some(points) = clip.get_mut(name).and_then(Value::as_array_mut) {
            for point in points {
                scale_fields(point, &["beat"], ratio);
            }
        }
    }
    for (name, fields) in [
        ("adsr", &["attack", "decay", "release"][..]),
        ("loop", &["begin", "end", "offset", "duration"][..]),
        ("loopTiming", &["offset", "duration"][..]),
    ] {
        if let Some(node) = clip.get_mut(name) {
            scale_fields(node, fields, ratio);
        }
    }
}

fn scale_fields(row: &mut Value, fields: &[&str], ratio: f64) {
    for field in fields {
        if let Some(slot) = row.get_mut(field)
            && let Some(number) = slot.as_f64()
        {
            *slot = json!(number * ratio);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_tempo_moves_only_natural_rate_geometry() {
        let mut track = json!({
            "audioClips": [
                {"startBeat":2, "lengthFrames":12000, "volumeEnvelope":[{"beat":2,"value":0.5}],
                 "adsr":{"attack":1,"release":2,"sustain":0.5}, "loop":{"begin":1,"end":2,"offset":1,"duration":4},
                 "loopTiming":{"offset":1,"duration":4,"fades":3}},
                {"startBeat":4,"warpEnabled":true},
                {"startBeat":4,"warpEnabled":1,"retainedTiming":{"startSeconds":2,"endSeconds":3}}
            ],
            "takes":[{"originBeat":2,"sourceOffsetFrames":500,"lengthFrames":800}],
            "midiClips":[{"startBeat":2}]
        });
        place_audio_track(&mut track, 120., 150., false);
        let natural = &track["audioClips"][0];
        assert_eq!(natural["startBeat"], json!(2.5));
        assert_eq!(natural["lengthFrames"], json!(12000));
        assert_eq!(natural["volumeEnvelope"][0]["beat"], json!(2.5));
        assert_eq!(
            natural["adsr"],
            json!({"attack":1.25,"release":2.5,"sustain":0.5})
        );
        assert_eq!(
            natural["loopTiming"],
            json!({"offset":1.25,"duration":5.0,"fades":3})
        );
        assert_eq!(track["audioClips"][1]["startBeat"], json!(4));
        assert_eq!(track["audioClips"][2]["startBeat"], json!(5.0));
        assert_eq!(
            track["takes"][0],
            json!({"originBeat":2.5,"sourceOffsetFrames":500,"lengthFrames":800})
        );
        assert_eq!(track["midiClips"][0]["startBeat"], json!(2));

        place_audio_track(&mut track, 150., 90., true);
        assert_eq!(track["audioClips"][0]["startBeat"], json!(2.5));
        assert_eq!(track["audioClips"][2]["startBeat"], json!(3.0));
        assert_eq!(track["takes"][0]["originBeat"], json!(2.5));
    }
}
