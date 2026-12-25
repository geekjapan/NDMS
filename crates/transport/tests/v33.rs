// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Fixtures and tolerances from TempoMigrationTests.cs at Nota ea4778c2.

use std::{fs, path::PathBuf};

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
enum Shape {
    Step,
    Linear,
    Curve([f64; 4]),
}

#[derive(Clone, Copy)]
struct LegacyPoint {
    beat: f64,
    bpm: f64,
    shape: Shape,
    arrival: f64,
}

fn point(beat: f64, bpm: f64, shape: Shape) -> LegacyPoint {
    LegacyPoint {
        beat,
        bpm,
        shape,
        arrival: bpm,
    }
}

impl LegacyPoint {
    fn manifest(self) -> Value {
        let (shape, [x1, y1, x2, y2]) = match self.shape {
            Shape::Step => (0, [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0]),
            Shape::Linear => (1, [1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0]),
            Shape::Curve(handles) => (2, handles),
        };
        json!({
            "beat": self.beat, "bpm": self.bpm, "incomingBpm": self.arrival,
            "shape": shape, "x1": x1, "y1": y1, "x2": x2, "y2": y2
        })
    }
}

struct TemporaryBundle(PathBuf);

impl Drop for TemporaryBundle {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn migrate(name: &str, points: &[LegacyPoint], bpm: f64) -> ProjectDocument {
    let path = std::env::temp_dir().join(format!("ndms-v33-{}-{name}.nota", std::process::id()));
    fs::create_dir(&path).unwrap();
    let bundle = TemporaryBundle(path);
    let manifest = json!({
        "formatVersion": 33,
        "app": "Nota",
        "transport": {"bpm": bpm, "timeSigNumerator": 4, "timeSigDenominator": 4},
        "tracks": [], "masterVolumeAutomation": [], "master": {"devices": []}, "sections": [],
        "tempoPoints": points.iter().copied().map(LegacyPoint::manifest).collect::<Vec<_>>()
    });
    fs::write(bundle.0.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(&bundle.0).unwrap()
}

fn bezier(t: f64, first: f64, second: f64) -> f64 {
    let u = 1.0 - t;
    3.0 * u * u * t * first + 3.0 * u * t * t * second + t * t * t
}

// Integrate in the old curve's parameter t. The derivative of x(t) converts
// the integral to beat time without using the migration's fitted lane.
fn legacy_seconds(points: &[LegacyPoint], beat: f64) -> f64 {
    let mut total = 0.0;
    for pair in points.windows(2) {
        let [a, b] = [pair[0], pair[1]];
        let width = b.beat - a.beat;
        let portion = ((beat - a.beat) / width).clamp(0.0, 1.0);
        if portion == 0.0 {
            break;
        }
        total += match a.shape {
            Shape::Step => width * portion * 60.0 / a.bpm,
            Shape::Linear => {
                let slope = (b.arrival - a.bpm) / width;
                if slope == 0.0 {
                    width * portion * 60.0 / a.bpm
                } else {
                    60.0 * (slope * width * portion / a.bpm).ln_1p() / slope
                }
            }
            Shape::Curve([x1, y1, x2, y2]) => {
                let (mut minimum, mut maximum) = (0.0, 1.0);
                for _ in 0..56 {
                    let mid = (minimum + maximum) * 0.5;
                    if bezier(mid, x1, x2) < portion {
                        minimum = mid;
                    } else {
                        maximum = mid;
                    }
                }
                let rate = |t: f64| {
                    let u = 1.0 - t;
                    let beat_derivative =
                        3.0 * width * (u * u * x1 + 2.0 * u * t * (x2 - x1) + t * t * (1.0 - x2));
                    let bpm = a.bpm + (b.arrival - a.bpm) * bezier(t, y1, y2);
                    60.0 * beat_derivative / bpm
                };
                let slices = 4096;
                let end = (minimum + maximum) * 0.5;
                let step = end / f64::from(slices);
                let mut integral = rate(0.0) + rate(end);
                for index in 1..slices {
                    integral +=
                        if index % 2 == 0 { 2.0 } else { 4.0 } * rate(f64::from(index) * step);
                }
                integral * step / 3.0
            }
        };
    }
    let last = points.last().unwrap();
    total + (beat - last.beat).max(0.0) * 60.0 / last.bpm
}

#[test]
fn migrated_v33_curve_keeps_200_bar_start_times() {
    let legacy = [
        point(0.0, 120.0, Shape::Step),
        point(16.0, 100.0, Shape::Linear),
        point(32.0, 140.0, Shape::Curve([0.25, 0.0, 0.75, 1.0])),
        point(48.0, 90.0, Shape::Curve([0.1, 0.7, 0.4, 0.95])),
        LegacyPoint {
            arrival: 80.0,
            ..point(64.0, 110.0, Shape::Step)
        },
        point(80.0, 130.0, Shape::Linear),
        point(96.0, 75.0, Shape::Step),
    ];
    let document = migrate("normal", &legacy, 120.0);
    let tempo = TempoMap::from_manifest(document.manifest()).unwrap();
    let mut worst: f64 = 0.0;
    for bar in 0..=200 {
        let beat = f64::from(4 * bar);
        worst = worst.max((tempo.seconds_at(beat) - legacy_seconds(&legacy, beat)).abs());
    }
    assert!(worst < 0.001, "maximum bar start error: {worst} s");
    println!("v33 normal curve maximum bar start error: {worst:.9} s");
}

#[test]
fn migrated_v33_dense_curves_fit_timing_and_capacity_limits() {
    let legacy: Vec<_> = (0..=600)
        .map(|index| {
            point(
                f64::from(index * 2),
                if index % 2 == 0 { 40.0 } else { 280.0 },
                if index == 600 {
                    Shape::Step
                } else {
                    Shape::Curve([0.95, 0.0, 1.0, 0.05])
                },
            )
        })
        .collect();
    let document = migrate("dense", &legacy, 120.0);
    let points = document.manifest()["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    let distinct = 1 + points
        .windows(2)
        .filter(|pair| pair[0]["beat"] != pair[1]["beat"])
        .count();
    assert!((1202..=TempoMap::MAX_POINTS).contains(&distinct));
    let tempo = TempoMap::from_manifest(document.manifest()).unwrap();
    let worst = [2.0, 301.0, 600.0, 899.0, 1200.0]
        .into_iter()
        .map(|beat| (tempo.seconds_at(beat) - legacy_seconds(&legacy, beat)).abs())
        .fold(0.0, f64::max);
    assert!(
        worst < 0.05,
        "{distinct} distinct beats, maximum dense curve error: {worst} s"
    );
    println!("v33 dense curve: {distinct} distinct beats, maximum error {worst:.9} s");
}

#[test]
fn migrated_v33_steps_allow_more_lane_entries_than_distinct_beats() {
    let legacy: Vec<_> = (0..2049)
        .map(|index| {
            point(
                f64::from(index * 2),
                if index % 2 == 0 { 120.0 } else { 90.0 },
                Shape::Step,
            )
        })
        .collect();
    let document = migrate("steps", &legacy, 100.0);
    let points = document.manifest()["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.len(), 4097);
    let tempo = TempoMap::from_manifest(document.manifest()).unwrap();
    assert_eq!(tempo.bpm_at(4095.0), 90.0);
    assert_eq!(tempo.bpm_at(4096.5), 120.0);
}

#[test]
fn migrated_v33_flat_tempo_and_malformed_or_clamped_automation() {
    let broken = [
        point(4.0, 120.0, Shape::Step),
        point(2.0, 90.0, Shape::Step),
    ];
    let document = migrate("broken", &broken, 97.0);
    assert_eq!(
        TempoMap::from_manifest(document.manifest())
            .unwrap()
            .bpm_at(10.0),
        97.0
    );

    let wild = [
        point(0.0, 400.0, Shape::Linear),
        point(8.0, 10.0, Shape::Step),
        point(16.0, 120.0, Shape::Step),
    ];
    let document = migrate("clamped", &wild, 120.0);
    let tempo = TempoMap::from_manifest(document.manifest()).unwrap();
    assert_eq!(document.manifest()["tempoClamped"], true);
    assert_eq!(tempo.bpm_at(0.0), 300.0);
    assert_eq!(tempo.bpm_at(10.0), 20.0);

    let document = migrate("plain", &[], 97.0);
    assert_eq!(
        TempoMap::from_manifest(document.manifest())
            .unwrap()
            .bpm_at(10.0),
        97.0
    );
}
