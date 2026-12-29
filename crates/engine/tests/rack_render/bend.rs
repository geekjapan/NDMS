// SPDX-License-Identifier: AGPL-3.0-only

use super::{FPB, ProjectDocument, Value, json, note, tap};

fn lane(id: &str, points: &[(f64, f32, f32)]) -> Value {
    let points: Vec<_> = points
        .iter()
        .map(|(frame, value, curve)| json!({"beat":frame / FPB, "value":value, "curve":curve}))
        .collect();
    json!({"target":3, "deviceIndex":-1, "pluginParamId":id, "points":points})
}

fn song(kind: i32, lanes: Value, notes: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "instrument":{"kind":kind}, "automation":lanes,
                "midiClips":[{"startBeat":0, "lengthBeats":2, "notes":notes}]}]
        }))
        .unwrap()
}

fn assert_native(pcm: &[[f32; 2]], probes: &[(usize, f32, f32)]) {
    for &(frame, left, right) in probes {
        for (actual, expected) in pcm[frame].into_iter().zip([left, right]) {
            assert!(
                (actual - expected).abs() < 2e-6,
                "frame {frame}: {actual} vs {expected}"
            );
        }
    }
}

fn ramp(kind: i32) -> ProjectDocument {
    let bend = lane("bend", &[(1024., 0.5, 0.), (1152., 1., 0.)]);
    song(kind, json!([bend]), json!([note(69, 127, 0, 4500)]))
}

// Nota ea4778c2, renderWithAutomation at 48 kHz and 120 BPM.
#[test]
fn aurora_follows_the_ramp_between_grid_lines() {
    let doc = ramp(5);
    let pcm = tap(&doc, 0, 4096, 73);
    assert_native(
        &pcm,
        &[
            (1023, 0.17420009, 0.14480686),
            (1045, 0.018652827, 0.12486825),
            (1087, -0.12380835, -0.17046554),
            (1103, 0.039008252, -0.07933732),
            (1152, -0.026723688, 0.0875708),
            (2906, -0.017774781, -0.026644265),
            (4095, -0.1871651, -0.19250907),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 4096, 256));
}

#[test]
fn operator_bend_still_follows_the_song_grid() {
    let doc = ramp(9);
    let pcm = tap(&doc, 0, 4096, 73);
    assert_native(
        &pcm,
        &[
            (1023, -0.1957811, -0.1957811),
            (1045, -0.20003401, -0.20003401),
            (1087, 0.15323506, 0.15323506),
            (1103, 0.20164727, 0.20164727),
            (1152, -0.19940557, -0.19940557),
            (2906, 0.1906095, 0.1906095),
            (4095, -0.14830546, -0.14830546),
        ],
    );
    assert_eq!(pcm, tap(&doc, 0, 4096, 256));
}
