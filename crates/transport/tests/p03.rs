// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Reuses the P03 acceptance inputs and the Nota meter and tap tempo cases.

use ndms_transport::{
    BeatEvent, ClickAccent, EventSchedule, MeterMap, MeterMarker, PlaybackState, TapTempo,
    TempoMap, TempoPoint, TimeError, Transport,
};
use serde_json::json;

fn mixed_meter() -> MeterMap {
    MeterMap::new(&[MeterMarker::new(0, 4, 4), MeterMarker::new(2, 7, 8)]).unwrap()
}

#[test]
fn changes_meter_at_the_bar_boundary_and_snaps() {
    let meter = mixed_meter();
    assert_eq!(meter.beat_at_bar(2), 8.0);
    assert_eq!(meter.beat_at_bar(4), 15.0);
    assert_eq!(meter.at_beat(7.999).marker.numerator, 4);
    assert_eq!(meter.at_beat(8.0).marker.numerator, 7);
    assert_eq!(meter.bar_at_beat(7.999), 1);
    assert_eq!(meter.bar_at_beat(8.0), 2);
    assert_eq!(meter.snap_beat_to_bar(11.0), 11.5);
    assert_eq!(
        meter
            .grid_lines(2)
            .map(|line| line.beat)
            .collect::<Vec<_>>(),
        [8.0, 8.5, 9.0, 9.5, 10.0, 10.5, 11.0]
    );
}

#[test]
fn invalid_meter_edit_keeps_the_previous_map() {
    let mut transport =
        Transport::new(48_000, TempoMap::constant(120.0).unwrap(), mixed_meter()).unwrap();
    for invalid in [
        vec![],
        vec![MeterMarker::new(1, 4, 4)],
        vec![MeterMarker::new(0, 4, 0)],
        vec![MeterMarker::new(0, 4, 4), MeterMarker::new(0, 7, 8)],
        vec![MeterMarker {
            click_count: 3,
            click_accents: 3,
            ..MeterMarker::new(0, 7, 8)
        }],
        vec![MeterMarker {
            grid_count: 2,
            grid_accents: 1 << 2,
            ..MeterMarker::new(0, 7, 8)
        }],
    ] {
        assert_eq!(transport.set_meter_markers(&invalid), Err(TimeError::Meter));
        assert_eq!(transport.meter().beat_at_bar(4), 15.0);
    }
}

#[test]
fn stopped_tempo_change_keeps_insert_marker_but_rebases_samples() {
    let mut transport =
        Transport::new(48_000, TempoMap::constant(120.0).unwrap(), mixed_meter()).unwrap();
    transport.seek(11.125).unwrap();
    let frame_before = transport.song_frame();
    transport
        .set_tempo(TempoMap::constant(90.0).unwrap())
        .unwrap();
    assert_eq!(transport.state(), PlaybackState::Stopped);
    assert_eq!(transport.position_beats(), 11.125);
    assert_ne!(transport.song_frame(), frame_before);
    assert_eq!(transport.song_frame(), 356_000);
    transport.play(false);
    transport.process_block(512, |_| {});
    transport.stop();
    assert_eq!(
        (transport.song_frame(), transport.position_beats()),
        (356_000, 11.125)
    );
}

#[test]
fn same_beat_keeps_arriving_and_departing_values() {
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm": 100},
        "master": {"automation": [
            {"target": 0, "points": [{"beat": 0, "value": 0.5}]},
            {"target": 6, "points": [
                {"beat": 4, "value": 100},
                {"beat": 0, "value": 100},
                {"beat": 4, "value": 140}
            ]}
        ]}
    });
    let tempo = TempoMap::from_manifest(&manifest).unwrap();
    assert!(tempo.has_tempo_lane());
    assert_eq!(tempo.change_beats().collect::<Vec<_>>(), [0.0, 4.0]);
    assert_eq!(tempo.bpm_at(4.0 - 1e-8), 100.0);
    assert_eq!(tempo.bpm_before(4.0), 100.0);
    assert_eq!(tempo.bpm_at(4.0), 140.0);
    assert_eq!(tempo.bpm_at(4.1), 140.0);
    assert_eq!(tempo.beat_to_frame(4.0, 48_000), 115_200);
    assert_eq!(tempo.beat_to_frame(5.0, 48_000), 135_771);
}

#[test]
fn incoming_bpm_reads_exact_curve_endpoints_and_the_first_value_at_zero() {
    let tempo = TempoMap::from_points(&[
        TempoPoint {
            beat: 0.0,
            bpm: 93.125,
            curve: 0.0,
        },
        TempoPoint {
            beat: 0.0,
            bpm: 104.0,
            curve: -0.83125,
        },
        TempoPoint {
            beat: 4.0,
            bpm: 172.625,
            curve: 0.0,
        },
        TempoPoint {
            beat: 4.0,
            bpm: 134.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 4.0,
            bpm: 118.0,
            curve: 0.0,
        },
    ])
    .unwrap();
    assert_eq!(tempo.bpm_before(0.0), 93.125);
    assert_eq!(tempo.bpm_at(0.0), 104.0);
    assert_eq!(tempo.bpm_before(2.5), tempo.bpm_at(2.5));
    assert_eq!(tempo.bpm_before(4.0), 172.625);
    assert_eq!(tempo.bpm_at(4.0), 118.0);
    assert_eq!(tempo.bpm_before(8.0), 118.0);
}

#[test]
fn a_flat_tempo_lane_still_has_an_automation_origin() {
    let fixed = TempoMap::constant(120.0).unwrap();
    let automated = TempoMap::from_points(&[TempoPoint {
        beat: 0.0,
        bpm: 120.0,
        curve: 0.0,
    }])
    .unwrap();
    assert_eq!(fixed.change_beats().collect::<Vec<_>>(), [0.0]);
    assert_eq!(automated.change_beats().collect::<Vec<_>>(), [0.0]);
    assert!(!fixed.has_tempo_lane());
    assert!(automated.has_tempo_lane());
}

/// `secondsAt(0.08)` printed by Nota's TempoMap.h (111) at ea4778c2 for each curve below. Beat
/// 0.08 falls between two table nodes, where Nota plays the straight line and not the integral.
const BETWEEN_NODES: [[f64; 6]; 4] = [
    [
        0.039999064388107554,
        0.0398255392079492,
        0.03970279336318735,
        0.039702793211186846,
        0.03953404048280269,
        0.037828536765903524,
    ],
    [
        0.0160003266809128,
        0.016043937604075395,
        0.01607526691977789,
        0.016075266958899107,
        0.01611910468866517,
        0.016611935768072697,
    ],
    [
        0.23995348611513195,
        0.23069427368435308,
        0.2246197365175366,
        0.22461972923661486,
        0.2168578968857144,
        0.1621082177557815,
    ],
    [
        0.03428600893672623,
        0.034325260231154772,
        0.03435335622249292,
        0.034353356257523386,
        0.034392527282758975,
        0.03482178733824331,
    ],
];

#[test]
fn curved_segments_match_independent_quadrature_and_inverse() {
    let ramps = [(120.0, 300.0), (300.0, 20.0), (20.0, 300.0), (140.0, 85.0)];
    let curves = [-1.0, -0.125, 0.0, 0.000_000_13, 0.125, 1.0];
    for ((from, to), between_nodes) in ramps.into_iter().zip(BETWEEN_NODES) {
        for (curve, between_nodes) in curves.into_iter().zip(between_nodes) {
            let tempo = TempoMap::from_points(&[
                TempoPoint {
                    beat: 0.0,
                    bpm: from,
                    curve,
                },
                TempoPoint {
                    beat: 8.0,
                    bpm: to,
                    curve: 0.0,
                },
            ])
            .unwrap();
            for fraction in [0.0, 0.01, 0.125, 0.25, 0.5, 0.875, 1.0] {
                let beat = 8.0 * fraction;
                let slices = 16_384;
                let h = beat / f64::from(slices);
                let rate = |beat: f64| {
                    let k: f64 = -8.0 * curve;
                    let progress = if k.abs() < 1e-6 {
                        beat / 8.0
                    } else {
                        (k * beat / 8.0).exp_m1() / k.exp_m1()
                    };
                    60.0 / (from + (to - from) * progress)
                };
                let mut integral = rate(0.0) + rate(beat);
                for step in 1..slices {
                    integral += if step % 2 == 0 { 2.0 } else { 4.0 } * rate(f64::from(step) * h);
                }
                let seconds = tempo.seconds_at(beat);
                let expected = if fraction == 0.01 {
                    between_nodes
                } else {
                    integral * h / 3.0
                };
                assert!(
                    (seconds - expected).abs() < 1e-8,
                    "{from} {to} {curve} {beat}: {seconds}"
                );
                assert!((tempo.beat_at_seconds(seconds) - beat).abs() < 1e-10);
                for sample_rate in [44_100, 48_000, 96_000] {
                    let frame = tempo.beat_to_frame(beat, sample_rate);
                    let back = tempo.frame_to_beat(frame, sample_rate);
                    assert!(
                        (tempo.sample_at(back, sample_rate) - tempo.sample_at(beat, sample_rate))
                            .abs()
                            <= 0.500_001
                    );
                }
            }
        }
    }
}

fn clock_tempo() -> TempoMap {
    TempoMap::from_points(&[
        TempoPoint {
            beat: 0.0,
            bpm: 123.0,
            curve: -0.2,
        },
        TempoPoint {
            beat: 0.05,
            bpm: 90.0,
            curve: 0.0,
        },
        TempoPoint {
            beat: 0.05,
            bpm: 162.0,
            curve: 0.4,
        },
        TempoPoint {
            beat: 0.12,
            bpm: 180.0,
            curve: 0.0,
        },
    ])
    .unwrap()
}

#[test]
fn loop_passes_are_sample_stable_and_emit_each_boundary_once() {
    let events = EventSchedule::new(vec![
        BeatEvent {
            beat: 0.09,
            value: "end",
        },
        BeatEvent {
            beat: 0.0501,
            value: "inside",
        },
        BeatEvent {
            beat: 0.03,
            value: "start",
        },
        BeatEvent {
            beat: 0.089_999_999,
            value: "last sample",
        },
        BeatEvent {
            beat: 0.029_999_999,
            value: "before",
        },
    ])
    .unwrap();
    for sample_rate in [44_100, 48_000, 96_000] {
        let tempo = clock_tempo();
        let start = tempo.sample_at(0.03, sample_rate);
        let loop_frames = (tempo.sample_at(0.09, sample_rate) - start).round() as u32;
        let inside_frame = (tempo.sample_at(0.0501, sample_rate) - start).round() as u64;
        let run = |block_frames| {
            let mut transport = Transport::new(sample_rate, tempo.clone(), mixed_meter()).unwrap();
            transport.seek(0.03).unwrap();
            transport.set_loop(Some(0.03..0.09)).unwrap();
            transport.play(false);
            let mut timeline = Vec::new();
            let mut left = 100 * loop_frames;
            while left > 0 {
                let size = left.min(block_frames);
                let block_frame = transport.stream_frame();
                transport.process_block(size, |segment| {
                    timeline.extend(
                        segment
                            .events(&events)
                            .map(|(offset, event)| (block_frame + u64::from(offset), event.value)),
                    );
                });
                left -= size;
            }
            assert_eq!(
                transport.song_frame(),
                tempo.beat_to_frame(0.03, sample_rate)
            );
            timeline
        };
        let expected: Vec<_> = (0..100)
            .flat_map(|pass| {
                let start = pass * u64::from(loop_frames);
                [
                    (start, "start"),
                    (start + inside_frame, "inside"),
                    (start + u64::from(loop_frames) - 1, "last sample"),
                ]
            })
            .collect();
        assert_eq!(run(64), expected);
        assert_eq!(run(512), expected);
    }
}

#[test]
fn launching_after_a_loop_end_plays_on() {
    let mut transport = Transport::new(48_000, clock_tempo(), mixed_meter()).unwrap();
    transport.seek(0.09).unwrap();
    transport.set_loop(Some(0.03..0.09)).unwrap();
    transport.play(false);
    transport.process_block(8192, |_| {});
    assert!(transport.position_beats() > 0.09);
}

#[test]
fn quantizing_a_near_tie_from_a_fractional_seek_is_block_invariant() {
    let events = EventSchedule::new(vec![BeatEvent {
        beat: 0.044_366_512_233_333_33,
        value: (),
    }])
    .unwrap();
    for size in [64, 512] {
        let mut transport =
            Transport::new(48_000, TempoMap::constant(120.0).unwrap(), mixed_meter()).unwrap();
        transport.seek(0.012_345_678_9).unwrap();
        transport.play(false);
        let mut fired = Vec::new();
        for block in 0..1024 / size {
            transport.process_block(size, |segment| {
                fired.extend(
                    segment
                        .events(&events)
                        .map(|(offset, _)| block * size + offset),
                );
            });
        }
        assert_eq!(fired, [768]);
    }
}

#[test]
fn render_splits_at_each_tempo_point() {
    for sample_rate in [44_100, 48_000, 96_000] {
        let tempo = clock_tempo();
        let mut transport = Transport::new(sample_rate, tempo.clone(), mixed_meter()).unwrap();
        transport.play(false);
        let mut splits = Vec::new();
        transport.process_block(16_384, |segment| {
            splits.push((segment.block_offset, segment.bpm()))
        });
        assert_eq!(splits.len(), 3);
        assert_eq!(
            splits[1].0,
            tempo.sample_at(0.05, sample_rate).ceil() as u32
        );
        assert_eq!(
            splits[2].0,
            tempo.sample_at(0.12, sample_rate).ceil() as u32
        );
        // clockBpm, the average of a table interval (TempoMap.h:195, Transport.cpp:79).
        assert!((splits[0].1 - 122.787_652_873_887_25).abs() < 1e-9);
        assert!((splits[1].1 - 162.460_970_913_196_58).abs() < 1e-9);
        assert_eq!(splits[2].1, 180.0);
    }
}

#[test]
fn stopping_count_in_cancels_playback_and_recording() {
    let mut transport =
        Transport::new(48_000, TempoMap::constant(120.0).unwrap(), mixed_meter()).unwrap();
    transport.seek(8.0).unwrap();
    transport.play_with_count_in(1, true).unwrap();
    transport.process_block(50_000, |segment| {
        assert_eq!(segment.state(), PlaybackState::CountIn);
        assert_eq!(
            segment.clicks().collect::<Vec<_>>(),
            [
                (0, ClickAccent::Strong),
                (12_000, ClickAccent::Normal),
                (24_000, ClickAccent::Normal),
                (36_000, ClickAccent::Normal),
                (48_000, ClickAccent::Normal),
            ]
        );
    });
    transport.stop();
    transport.process_block(100_000, |segment| {
        assert_eq!(segment.state(), PlaybackState::Stopped);
        assert!(segment.clicks().next().is_none());
    });
    assert_eq!(transport.position_beats(), 8.0);

    transport.play_with_count_in(1, true).unwrap();
    let mut splits = Vec::new();
    transport.process_block(84_512, |segment| {
        splits.push((segment.block_offset, segment.frames, segment.state()))
    });
    assert_eq!(
        splits,
        [
            (0, 84_000, PlaybackState::CountIn),
            (84_000, 512, PlaybackState::Playing { recording: true }),
        ]
    );
    assert_eq!(transport.song_frame(), 192_512);
}

#[test]
fn click_and_grid_patterns_use_the_same_meter_markers() {
    let manifest = json!({"transport": {"bpm": 120, "metronomeOn": true, "meterMarkers": [
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 7, "denominator": 8, "clickCount": 3, "clickAccents": 18,
          "gridCount": 2, "gridAccents": 2}
    ]}});
    let mut transport = Transport::from_manifest(&manifest, 48_000).unwrap();
    let grid = transport.meter().grid_lines(2).collect::<Vec<_>>();
    assert!(grid[0].downbeat);
    assert_eq!((grid[1].beat, grid[1].accent), (9.75, true));
    transport.seek(8.0).unwrap();
    transport.play(false);
    transport.process_block(84_001, |segment| {
        assert_eq!(
            segment.clicks().collect::<Vec<_>>(),
            [
                (0, ClickAccent::Strong),
                (28_000, ClickAccent::Muted),
                (56_000, ClickAccent::Normal),
                (84_000, ClickAccent::Strong),
            ]
        );
    });
}

/// Nota drops a marker list it cannot load and keeps the base signature
/// (ProjectService.cs 855-860, MeterMap.h build).
#[test]
fn unreadable_meter_markers_fall_back_to_the_base_signature() {
    for markers in [
        json!([{"bar":2,"numerator":3,"denominator":4}]),
        json!([{"bar":0,"numerator":3,"denominator":4},{"bar":0,"numerator":5,"denominator":4}]),
        json!([{"bar":0,"numerator":0,"denominator":4}]),
        json!([{"bar":0,"numerator":"3","denominator":4}]),
        json!({"bar":0}),
    ] {
        let manifest = json!({"transport": {"bpm": 120, "metronomeOn": true,
            "timeSigNumerator": 7, "timeSigDenominator": 8, "meterMarkers": markers}});
        let transport = Transport::from_manifest(&manifest, 48_000).unwrap();
        let marker = transport.meter().at_beat(40.0).marker;
        assert_eq!((marker.numerator, marker.denominator), (7, 8), "{markers}");
        assert_eq!(transport.meter().beat_at_bar(2), 7.0, "{markers}");
    }
}

/// Nota.App/Meter.cs counts the numerator in quarter beats when a song has no markers.
#[test]
fn screens_change_only_unmarked_bars_with_other_denominators() {
    let map = |transport| MeterMap::from_manifest(&json!({"transport": transport})).unwrap();
    for (numerator, denominator) in [(3, 4), (4, 4), (5, 4), (6, 8), (7, 8), (3, 2)] {
        let map = map(json!({"timeSigNumerator":numerator,"timeSigDenominator":denominator}));
        let bars = map.screen_bars();
        assert!(!bars.has_markers());
        assert_eq!(bars.beat_at_bar(3), 3.0 * f64::from(numerator));
        assert_eq!(bars.regions() == map.regions(), denominator == 4);
    }
    let marked = map(
        json!({"timeSigNumerator":6,"timeSigDenominator":8,"meterMarkers":[
            {"bar":0,"numerator":7,"denominator":8,"gridCount":2,"gridAccents":2},
            {"bar":2,"numerator":3,"denominator":4}
        ]}),
    );
    assert!(marked.screen_bars().has_markers());
    assert_eq!(marked.screen_bars().regions(), marked.regions());
}

/// Transport.h 146-158: an unmarked song accents every 4n/d quarter beats, although Nota's
/// screens count n (Meter.cs). The two agree only in x/4.
#[test]
fn unmarked_clicks_accent_the_written_bar() {
    for (numerator, denominator, strong) in [
        (6, 8, [0, 72_000, 144_000]),
        (7, 8, [0, 84_000, 168_000]),
        (3, 4, [0, 72_000, 144_000]),
        (4, 4, [0, 96_000, 192_000]),
    ] {
        let manifest = json!({"transport": {"bpm": 120, "metronomeOn": true,
            "timeSigNumerator": numerator, "timeSigDenominator": denominator}});
        let mut transport = Transport::from_manifest(&manifest, 48_000).unwrap();
        transport.play(false);
        transport.process_block(192_001, |segment| {
            let accents = segment
                .clicks()
                .filter(|(_, accent)| *accent == ClickAccent::Strong)
                .map(|(frame, _)| frame)
                .take(3)
                .collect::<Vec<_>>();
            assert_eq!(accents, strong, "{numerator}/{denominator}");
        });
    }
}

#[test]
fn tap_tempo_ignores_bounce_and_recovers_after_tempo_change() {
    let mut tap = TapTempo::default();
    assert_eq!(tap.tap(0.0), None);
    assert_eq!(tap.tap(500.0), Some(120.0));
    assert_eq!(tap.tap(530.0), Some(120.0));
    assert_eq!(tap.tap(1000.0), Some(120.0));
    assert_eq!(tap.tap(1750.0), Some(80.0));
    assert_eq!(tap.tap(5000.0), None);
    assert_eq!(tap.tap(5500.0), Some(120.0));
}
