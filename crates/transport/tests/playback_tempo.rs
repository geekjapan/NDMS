// SPDX-License-Identifier: AGPL-3.0-only

use ndms_transport::{MeterMap, PlaybackState, TempoMap, TempoPoint, Transport};

fn point(beat: f64, bpm: f64, curve: f64) -> TempoPoint {
    TempoPoint { beat, bpm, curve }
}

fn close(got: f64, expected: f64, tolerance: f64) {
    assert!((got - expected).abs() <= tolerance, "{got} != {expected}");
}

// Reference values from TempoMap::fromLane at Nota ea4778c2.
#[test]
fn every_conversion_reads_the_table_that_nota_plays() {
    let mut tempo = TempoMap::from_points(&[point(0., 120., -0.5), point(0.16, 165., 0.)]).unwrap();
    for (sample, beat) in [
        (-0.375, -0.000015625),
        (0., 0.),
        (64., 0.002667882703052351),
        (874., 0.03657852301087807),
        (3548., 0.15936187531350673),
        (8192., 0.42542161816458357),
    ] {
        close(tempo.beat_at_sample(sample, 48000.), beat, 1e-13);
        close(tempo.sample_at(beat, 48000.), sample, 1e-9);
        close(tempo.beat_at_seconds(sample / 48000.), beat, 1e-13);
        close(tempo.seconds_at(beat), sample / 48000., 1e-13);
    }
    close(tempo.frame_to_beat(3548, 48000), 0.15936187531350673, 1e-13);
    assert_eq!(tempo.beat_to_frame(0.15936187531350673, 48000), 3548);
    for (phase, beat) in [(-0.375, 0.15933837531641182), (0.375, 0.159381158764142)] {
        tempo.set_sample_phase(phase);
        close(tempo.beat_at_sample(3548., 48000.5), beat, 1e-13);
        close(tempo.sample_at(beat, 48000.5), 3548., 1e-9);
    }
    for rate in [0., -1., f64::NAN, f64::INFINITY] {
        assert_eq!(tempo.beat_at_sample(3548., rate), 0.);
    }
    assert!(tempo.beat_at_sample(f64::NAN, 48000.).is_nan());
    assert!(tempo.sample_at(f64::NAN, 48000.).is_nan());
}

/// (beat, secondsAt, clockBpm, bpmAt) printed by TempoMap.h (90, 111, 195) at ea4778c2.
#[test]
fn the_playing_bpm_is_the_average_of_a_table_interval() {
    type Row = (f64, f64, f64, f64);
    let check = |points: &[TempoPoint], rows: &[Row]| {
        let tempo = TempoMap::from_points(points).unwrap();
        for &(beat, seconds, clock, curve) in rows {
            close(tempo.seconds_at(beat), seconds, 1e-13);
            close(tempo.clock_bpm(beat), clock, 1e-9);
            close(tempo.bpm_at(beat), curve, 1e-11);
        }
    };
    check(
        &[point(0., 120., -0.5), point(0.16, 165., 0.)],
        &[
            (-0.5, -0.25, 120., 120.),
            (0., 0., 120.0547216373558, 120.),
            (
                0.05,
                0.024828237869599267,
                122.18433465069742,
                122.09084516940386,
            ),
            (
                0.1599,
                0.07411319385388622,
                164.29015062188677,
                164.885544176351,
            ),
            (0.16, 0.07414971460681809, 165., 165.),
            (0.4, 0.16142244187954535, 165., 165.),
        ],
    );
    check(
        &[
            point(0.125, 75.14, -0.7),
            point(0.375, 20., 0.),
            point(0.375, 300., 0.9),
            point(1.125, 78.23, 0.),
            point(2.875, 112.567, 0.),
        ],
        &[
            (0., 0., 75.13999938964845, 75.13999938964844),
            (
                0.125,
                0.09981368193933239,
                75.12099824544713,
                75.13999938964844,
            ),
            (0.375, 0.34595473149809286, 298.4441220467313, 300.),
            (
                0.5,
                0.38377100618747867,
                144.7536137904512,
                144.91005687235042,
            ),
            (
                1.2,
                0.8717768892344764,
                79.67188431020509,
                79.70158898489815,
            ),
            (
                2.5,
                1.7208406273413888,
                105.22344059437535,
                105.20907320295061,
            ),
            (
                4.,
                2.5271965763689348,
                112.56700134277344,
                112.56700134277344,
            ),
        ],
    );
    check(
        &[
            point(0., 90., 0.),
            point(1., 90., -0.4),
            point(5., 163., 0.),
        ],
        &[
            (0.5, 0.3333333333333333, 90., 90.),
            (1., 0.6666666666666666, 90.00971390466941, 90.),
            (
                2.3,
                1.5115016341965661,
                95.67989228013906,
                95.67439359439686,
            ),
            (
                4.99,
                2.9122208885460843,
                162.40777099271878,
                162.39361206703768,
            ),
            (7., 3.6521053206140515, 163., 163.),
        ],
    );
}

#[test]
fn a_count_in_and_a_rendered_block_run_at_the_playing_bpm() {
    // The count-in counts samplesPerBeat() (RenderSessionAndMonitor.cpp:641), and a block reads
    // its tempo where it starts (Transport.cpp:17, 79). Both are clockBpm.
    let tempo = TempoMap::from_points(&[point(0., 120., -0.5), point(0.16, 165., 0.)]).unwrap();
    let mut transport = Transport::new(48_000., tempo, MeterMap::default()).unwrap();
    transport.play_with_count_in(1, false).unwrap();
    let mut counted = 0;
    let mut bpm = Vec::new();
    transport.process_block(96_100, |segment| {
        if segment.state() == PlaybackState::CountIn {
            counted += segment.frames;
        } else {
            bpm.push(segment.bpm());
        }
    });
    assert_eq!(
        counted,
        (4_f64 * 60. * 48_000. / 120.0547216373558).round() as u32
    );
    close(bpm[0], 120.0547216373558, 1e-9);
}

#[test]
fn curved_linear_and_stepped_segments_share_continuous_inverse_times() {
    let tempo = TempoMap::from_points(&[
        point(0.125, 75.14, -0.7),
        point(0.375, 20., 0.),
        point(0.375, 300., 0.9),
        point(1.125, 78.23, 0.),
        point(2.875, 112.567, 0.),
    ])
    .unwrap();
    for (sample, beat) in [
        (64., 0.00166977776421441),
        (12345.25, 0.31358422443113276),
        (23456., 0.6870695342993994),
        (45321.25, 1.2973425770203624),
        (105600., 3.3861410424754546),
    ] {
        close(tempo.beat_at_sample(sample, 48000.), beat, 1e-13);
        close(tempo.sample_at(beat, 48000.), sample, 1e-8);
    }
    let step = 0.34595473149809286;
    close(tempo.seconds_at(0.375), step, 1e-13);
    assert!(tempo.beat_at_seconds(step - 1e-9) < 0.375);
    assert!(tempo.beat_at_seconds(step + 1e-9) > 0.375);
    let mut previous = -1.;
    for sample in 0..110_000 {
        let sample = f64::from(sample);
        let beat = tempo.beat_at_sample(sample, 48000.5);
        assert!(beat > previous);
        close(tempo.sample_at(beat, 48000.5), sample, 1e-8);
        previous = beat;
    }
}

#[test]
fn flat_and_over_budget_maps_play_the_curve_itself_for_the_whole_song() {
    let dense: Vec<_> = (0..TempoMap::MAX_POINTS)
        .map(|i| point(i as f64 * 8., if i % 2 == 0 { 20. } else { 300. }, 1.))
        .collect();
    for mut tempo in [
        TempoMap::constant(999.).unwrap(),
        TempoMap::from_points(&[point(0., 95.1, 0.), point(8., 95.1, 1.)]).unwrap(),
        TempoMap::from_points(&[point(0., 20., -1.), point(1e8, 300., 0.)]).unwrap(),
        TempoMap::from_points(&dense).unwrap(),
    ] {
        tempo.set_sample_phase(-0.25);
        for beat in [-0.5, 0., 0.5, 4095., 1e8] {
            assert_eq!(tempo.clock_bpm(beat), tempo.bpm_at(beat));
            let sample = tempo.sample_at(beat, 48000.5);
            close(
                tempo.beat_at_sample(sample, 48000.5),
                beat,
                1e-9 * beat.abs().max(1.),
            );
        }
    }
}
