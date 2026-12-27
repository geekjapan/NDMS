// SPDX-License-Identifier: AGPL-3.0-only

use ndms_transport::{
    BeatEvent, EventSchedule, MeterMap, PlaybackState, TempoMap, TimeError, Transport,
};

#[test]
fn tempo_conversions_keep_the_processing_rate_and_fractional_origin() {
    let tempo = TempoMap::constant(120.0).unwrap();
    assert_eq!(tempo.sample_at(1., 48_000.5), 24_000.25);
    assert_eq!(tempo.beat_at_sample(24_000.25, 48_000.5), 1.);
    assert_eq!(tempo.beat_to_frame(4., 48_000.5), 96_001);
    assert_eq!(tempo.frame_to_beat(96_001, 48_000.5), 4.);
    assert_eq!(tempo.beat_to_frame(4., 48_000_u32), 96_000);
    assert_eq!(tempo.frame_to_beat(96_000, 48_000_u32), 4.);
    assert_eq!(tempo.frame_to_beat(1, 0_u32), 0.);
}

#[test]
fn fractional_transport_count_in_and_event_timing_use_the_exact_rate() {
    let mut transport = Transport::new(
        48_000.5,
        TempoMap::constant(120.0).unwrap(),
        MeterMap::default(),
    )
    .unwrap();
    let events = EventSchedule::new(vec![BeatEvent {
        beat: 4.,
        value: "entry",
    }])
    .unwrap();
    transport.play_with_count_in(1, false).unwrap();
    let mut count_in_frames = 0;
    let mut arrivals = Vec::new();
    transport.process_block(192_003, |segment| {
        if segment.state() == PlaybackState::CountIn {
            count_in_frames += segment.frames;
        }
        arrivals.extend(
            segment
                .events(&events)
                .map(|(offset, event)| (offset, event.value)),
        );
    });
    assert_eq!(count_in_frames, 96_001);
    assert_eq!(arrivals, [(192_002, "entry")]);
    assert_eq!(transport.song_frame(), 96_002);
}

#[test]
fn half_hertz_loop_resumes_at_its_fractional_song_coordinate() {
    let mut transport =
        Transport::new(0.5, TempoMap::constant(120.0).unwrap(), MeterMap::default()).unwrap();
    transport.seek(4.5).unwrap();
    transport.set_loop(Some(4.5..12.0)).unwrap();
    transport.play(false);

    let mut spans = Vec::new();
    transport.process_block(1, |_| {});
    transport.process_block(2, |segment| {
        spans.push((segment.block_offset, segment.frames, segment.song_sample));
    });
    assert_eq!(spans, [(0, 1, 2.125), (1, 1, 1.125)]);
    assert_eq!(transport.position_beats(), 8.5);
}

#[test]
fn transport_rejects_rates_outside_the_processing_range() {
    for rate in [
        0.0,
        -1.,
        f64::NAN,
        f64::INFINITY,
        f64::MIN_POSITIVE,
        f64::from(u32::MAX) + 1.,
    ] {
        assert!(matches!(
            Transport::new(
                rate,
                TempoMap::constant(120.0).unwrap(),
                MeterMap::default()
            ),
            Err(TimeError::SampleRate)
        ));
    }
}
