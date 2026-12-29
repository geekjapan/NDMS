// SPDX-License-Identifier: AGPL-3.0-only

use ndms_transport::{TempoMap, TempoPoint};

fn point(beat: f64, bpm: f64, curve: f64) -> TempoPoint {
    TempoPoint { beat, bpm, curve }
}

// Reference values from TempoMap::fromLane at Nota ea4778c2.
#[test]
fn prepared_clock_matches_nota_without_changing_the_edit_clock() {
    let exact = TempoMap::from_points(&[point(0., 120., -0.5), point(0.16, 165., 0.)]).unwrap();
    assert!(!exact.has_playback_table());
    let mut tempo = exact.clone();
    tempo.prepare_playback();
    assert!(tempo.has_playback_table());
    assert_eq!(tempo, exact);
    for (sample, beat) in [
        (-0.375, -0.000015625),
        (0., 0.),
        (64., 0.002667882703052351),
        (874., 0.03657852301087807),
        (3548., 0.15936187531350673),
        (8192., 0.42542161816458357),
    ] {
        let got = tempo.playback_beat_at_sample(sample, 48000.);
        assert!((got - beat).abs() < 1e-13, "{sample}: {got}");
        assert!((tempo.playback_sample_at(beat, 48000.) - sample).abs() < 1e-9);
        assert_eq!(tempo.sample_at(beat, 48000.), exact.sample_at(beat, 48000.));
        assert_eq!(
            tempo.beat_at_sample(sample, 48000.),
            exact.beat_at_sample(sample, 48000.)
        );
    }
    assert!((tempo.frame_to_beat(3548, 48000) - 0.15936187531350673).abs() > 1e-6);
    for (phase, beat) in [(-0.375, 0.15933837531641182), (0.375, 0.159381158764142)] {
        tempo.set_sample_phase(phase);
        assert!((tempo.playback_beat_at_sample(3548., 48000.5) - beat).abs() < 1e-13);
        assert!((tempo.playback_sample_at(beat, 48000.5) - 3548.).abs() < 1e-9);
    }
    for rate in [0., -1., f64::NAN, f64::INFINITY] {
        assert_eq!(tempo.playback_beat_at_sample(3548., rate), 0.);
    }
    assert!(tempo.playback_beat_at_sample(f64::NAN, 48000.).is_nan());
    assert!(tempo.playback_sample_at(f64::NAN, 48000.).is_nan());
}

#[test]
fn curved_linear_and_stepped_segments_share_continuous_inverse_times() {
    let mut tempo = TempoMap::from_points(&[
        point(0.125, 75.14, -0.7),
        point(0.375, 20., 0.),
        point(0.375, 300., 0.9),
        point(1.125, 78.23, 0.),
        point(2.875, 112.567, 0.),
    ])
    .unwrap();
    tempo.prepare_playback();
    for (sample, beat) in [
        (64., 0.00166977776421441),
        (12345.25, 0.31358422443113276),
        (23456., 0.6870695342993994),
        (45321.25, 1.2973425770203624),
        (105600., 3.3861410424754546),
    ] {
        assert!((tempo.playback_beat_at_sample(sample, 48000.) - beat).abs() < 1e-13);
        assert!((tempo.playback_sample_at(beat, 48000.) - sample).abs() < 1e-8);
    }
    let step = 0.34595473149809286;
    assert!((tempo.playback_sample_at(0.375, 1.) - step).abs() < 1e-13);
    assert!(tempo.playback_beat_at_sample(step - 1e-9, 1.) < 0.375);
    assert!(tempo.playback_beat_at_sample(step + 1e-9, 1.) > 0.375);
    let mut previous = -1.;
    for sample in 0..110_000 {
        let sample = f64::from(sample);
        let beat = tempo.playback_beat_at_sample(sample, 48000.5);
        assert!(beat > previous);
        assert!((tempo.playback_sample_at(beat, 48000.5) - sample).abs() < 1e-8);
        previous = beat;
    }
}

#[test]
fn flat_and_over_budget_maps_keep_the_exact_clock_for_the_whole_song() {
    let dense: Vec<_> = (0..TempoMap::MAX_POINTS)
        .map(|i| point(i as f64 * 8., if i % 2 == 0 { 20. } else { 300. }, 1.))
        .collect();
    for mut tempo in [
        TempoMap::constant(999.).unwrap(),
        TempoMap::from_points(&[point(0., 95.1, 0.), point(8., 95.1, 1.)]).unwrap(),
        TempoMap::from_points(&[point(0., 20., -1.), point(1e8, 300., 0.)]).unwrap(),
        TempoMap::from_points(&dense).unwrap(),
    ] {
        tempo.prepare_playback();
        assert!(!tempo.has_playback_table());
        tempo.set_sample_phase(-0.25);
        for beat in [-0.5, 0., 0.5, 4095., 1e8] {
            let sample = tempo.sample_at(beat, 48000.5);
            assert_eq!(tempo.playback_sample_at(beat, 48000.5), sample);
            assert_eq!(
                tempo.playback_beat_at_sample(sample, 48000.5),
                tempo.beat_at_sample(sample, 48000.5)
            );
        }
    }
}
