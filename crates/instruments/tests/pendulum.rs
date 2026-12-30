// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
mod support;

use ndms_instruments::{InstrumentError, REGISTRATIONS};
use ndms_midi::MidiEventKind;
use support::{RATE, compare, data, event, no_allocations, note, pedal, prepare};

const DEFAULT: &[u8] = include_bytes!("pendulum/default.bin");
const CLUSTER: &[u8] = include_bytes!("pendulum/cluster.bin");

#[test]
fn pendulum_sleeps_after_silence_and_wakes_for_reset_parameter_and_midi() {
    use ndms_instruments::{PENDULUM_RESET_PHASE, PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
    let observer = synth.observe_synth_scope().unwrap();
    let actions = synth.enable_actions().unwrap();
    let phase = || {
        let mut scope = [0.0; PENDULUM_SCOPE_VALUES];
        observer.read(&mut scope);
        PendulumSnapshot::read(&scope).unwrap().balls[0].phase
    };
    let mut frames = [[0.0; 2]; 256];
    no_allocations(|| {
        for _ in 0..64 {
            synth.process(&mut frames, &[]);
        }
        assert!(synth.needs_stopped_idle_render());
        synth.process(&mut frames, &[]);
        assert!(!synth.needs_stopped_idle_render());
        let asleep = phase();
        synth.process(&mut frames, &[]);
        assert_eq!(phase(), asleep);
        synth.set_automated_parameter(1, 0.75);
        assert!(synth.needs_stopped_idle_render());
        synth.process(&mut frames, &[]);
        assert_ne!(phase(), asleep);
        synth.set_automated_parameter(25, 1.0);
        synth.process(&mut frames, &[]);
        let reset = phase();
        synth.process(&mut frames, &[]);
        assert_ne!(phase(), reset);
        synth.set_automated_parameter(25, 1.0);
        synth.process(&mut frames, &[]);
        assert_eq!(phase(), reset);
        for _ in 0..65 {
            synth.process(&mut frames, &[]);
        }
        assert!(!synth.needs_stopped_idle_render());
    });
    assert!(actions.enqueue(PENDULUM_RESET_PHASE, 0, 1.0));
    no_allocations(|| {
        synth.process(&mut frames, &[]);
        assert!(synth.needs_stopped_idle_render());
        assert!((phase() - 256.0 / 44100.0).abs() < 1e-6);
        for _ in 0..65 {
            synth.process(&mut frames, &[]);
        }
        assert!(!synth.needs_stopped_idle_render());
        synth.process(&mut frames, &[note(0, 61, 100)]);
        for _ in 0..48 {
            synth.process(&mut frames, &[]);
        }
        assert!(synth.needs_stopped_idle_render());
        assert!(frames.iter().flatten().any(|x| x.abs() > 1e-5));
    });
}

#[test]
fn pendulum_latched_notes_keep_the_clock_awake_through_a_silent_gap() {
    let mut synth = prepare(8, DEFAULT, 39, 8_000).unwrap();
    synth.set_automated_parameter(6, 0.0);
    synth.set_automated_parameter(9, 0.0);
    synth.set_automated_parameter(12, 0.0);
    synth.set_automated_parameter(21, 1.0);
    synth.set_transport(0.0, 4_000.0, false);
    let mut frames = [[0.0; 2]; 512];
    no_allocations(|| {
        synth.process(&mut frames, &[note(0, 65, 100), note(2, 65, 0)]);
        for _ in 0..48 {
            frames.fill([0.0; 2]);
            synth.process(&mut frames, &[]);
        }
        assert_eq!(synth.active_voices(), Some(0));
        assert_eq!(frames, [[0.0; 2]; 512]);
        assert!(synth.needs_stopped_idle_render());
        synth.set_automated_parameter(25, 1.0);
        synth.process(&mut frames, &[]);
        assert!(frames.iter().flatten().any(|x| x.abs() > 1e-5));
        synth.process(&mut frames, &[event(0, MidiEventKind::AllNotesOff)]);
        for _ in 0..33 {
            synth.process(&mut frames, &[]);
        }
        assert!(!synth.needs_stopped_idle_render());
    });
}

#[test]
fn matches_pinned_default_and_old_state() {
    for (format, state) in [(39, DEFAULT), (23, &DEFAULT[..18 * 4])] {
        let mut instrument = prepare(8, state, format, RATE).unwrap();
        instrument.set_transport(0.0, 12000.0, true);
        let mut frames = [[0.0; 2]; 4096];
        instrument.process(&mut frames, &[note(17, 69, 91), note(3424, 69, 0)]);
        assert!(frames[..2999].iter().all(|frame| *frame == [0.0; 2]));
        assert_ne!(frames[2999], [0.0; 2]);
        compare(&frames, include_bytes!("pendulum/default.f32le"));
    }
}

#[test]
fn matches_reverse_bounce_quantize_scale_fm_and_tempo_change() {
    let mut instrument = prepare(8, CLUSTER, 39, RATE).unwrap();
    instrument.set_transport(0.0, 512.0, true);
    let mut frames = [[0.0; 2]; 4096];
    no_allocations(|| {
        instrument.process(
            &mut frames[..1024],
            &[
                note(17, 69, 91),
                note(17, 61, 127),
                note(17, 62, 127),
                note(17, 63, 127),
                note(17, 67, 127),
            ],
        );
        instrument.set_transport(2.0, 241.0, true);
        instrument.process(
            &mut frames[1024..],
            &[69, 61, 62, 63, 67].map(|pitch| note(2400, pitch, 0)),
        );
    });
    compare(&frames, include_bytes!("pendulum/cluster.f32le"));
}

#[test]
fn accepts_bounds_holds_pedal_and_resets_repeatably() {
    let parameters = REGISTRATIONS
        .iter()
        .find(|part| part.kind == 8)
        .unwrap()
        .parameters;
    assert_eq!(parameters.len() * 4, DEFAULT.len());
    for (value, expected) in parameters.iter().zip(DEFAULT.chunks_exact(4)) {
        assert_eq!(value.default.to_le_bytes(), expected);
    }
    for state in [data([f32::NAN]), vec![0; 3], vec![0; DEFAULT.len() + 4]] {
        // Nota plays the readable part of a song's state (PendulumSynth.cpp 121-130).
        assert!(prepare(8, &state, 39, RATE).unwrap().state_was_damaged());
        assert!(matches!(
            ndms_instruments::parameter_values(8, Some(&state)),
            Err(InstrumentError::Invalid(_))
        ));
    }

    for sample_rate in [8_000, 96_000] {
        let mut params = [2.0; 26];
        params[21] = -1.0;
        let mut instrument = prepare(8, &data(params), 39, sample_rate).unwrap();
        instrument.set_samples_per_beat(64.0);
        let mut first = [[0.0; 2]; 512];
        let mut restored = first;
        no_allocations(|| {
            instrument.process(
                &mut first,
                &[note(0, 60, 111), pedal(1, 127), note(2, 60, 0)],
            );
            assert!(first.iter().flatten().all(|sample| sample.is_finite()));
            assert!(first[..31].iter().all(|frame| *frame == [0.0; 2]));
            assert_ne!(first[31], [0.0; 2]);
            instrument.process(&mut restored, &[event(0, MidiEventKind::AllNotesOff)]);
            assert_eq!(restored, [[0.0; 2]; 512]);
            instrument.reset();
            instrument.process(
                &mut restored,
                &[note(0, 60, 111), pedal(1, 127), note(2, 60, 0)],
            );
            assert_eq!(first, restored);
        });
    }
}

#[test]
fn pendulum_observer_follows_reverse_and_stopped_rate_without_allocating() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot, PendulumWall};

    let mut instrument = prepare(8, DEFAULT, 39, RATE).unwrap();
    let readback = instrument.observe_synth_scope().unwrap();
    instrument.set_transport(0.0, 12000.0, true);
    instrument.set_automated_parameter(1, 0.25);

    let mut frames = [[0.0; 2]; 4096];
    let mut values = [0.0; PENDULUM_SCOPE_VALUES];
    no_allocations(|| {
        instrument.process(&mut frames, &[note(0, 60, 111), note(0, 67, 111)]);
        let count = readback.read(&mut values);
        let reverse = PendulumSnapshot::read(&values[..count]).unwrap();
        assert_eq!(&reverse.held[..reverse.held_count], &[60, 67]);
        let reverse_ball = reverse.balls[0];
        assert_eq!(reverse_ball.signed_rate, -0.5);
        assert!((0.82..0.84).contains(&reverse_ball.phase));
        assert_eq!(reverse_ball.next_wall.unwrap().0, PendulumWall::High);
        assert!(reverse.generated_at(0.25).is_some());

        instrument.set_automated_parameter(1, 0.5);
        instrument.process(&mut frames[..64], &[]);
        let count = readback.read(&mut values);
        let stopped = PendulumSnapshot::read(&values[..count]).unwrap();
        assert_eq!(stopped.balls[0].phase, reverse_ball.phase);
        assert_eq!(stopped.balls[0].next_wall, None);
        assert_eq!(&stopped.held[..stopped.held_count], &[60, 67]);
    });
}

#[test]
fn f2204_pendulum_scope_appends_cycle_and_strike_ages_without_moving_existing_fields() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};

    let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
    let observer = synth.observe_synth_scope().unwrap();
    synth.set_transport(0., 12_000., true);
    synth.set_automated_parameter(1, 0.25);
    synth.set_automated_parameter(6, 0.);
    let mut frames = [[0.; 2]; 4800];
    let mut data = [0.; PENDULUM_SCOPE_VALUES];
    no_allocations(|| {
        synth.process(&mut frames, &[note(0, 61, 97)]);
        let count = observer.read(&mut data);
        assert_eq!(count, PENDULUM_SCOPE_VALUES);
        let full = PendulumSnapshot::read(&data).unwrap();
        assert_eq!(full.swing_seconds, 0.5);
        assert_eq!(full.since_note[0], 4799. / 48000.);
        let mut legacy = [0.; 145];
        assert_eq!(observer.read(&mut legacy), 145);
        assert_eq!(legacy, data[..145]);
        let old = PendulumSnapshot::read(&legacy).unwrap();
        assert_eq!(old.beat, full.beat);
        assert_eq!(old.held[0], 61);
        assert_eq!(old.last_pitch, Some(61));
        assert_eq!(old.balls[0].phase, full.balls[0].phase);
        assert_eq!(old.levels, full.levels);
        assert_eq!(old.generated_at(0.), Some(61));
        assert!(old.since_note[0] > 0.16);
        synth.set_automated_parameter(1, 0.5);
        synth.process(&mut frames, &[]);
        observer.read(&mut data);
        let stopped = PendulumSnapshot::read(&data).unwrap();
        assert_eq!(stopped.swing_seconds, 0.);
        assert_eq!(stopped.since_note[0], 9599. / 48000.);
    });
}

#[test]
fn f2204_quantized_notes_stay_in_the_sixteenth_that_fires_them() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    const SPB: f64 = 20_000.;
    for start in [2.5, 7.25, 16., 100.] {
        let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
        let observer = synth.observe_synth_scope().unwrap();
        synth.set_automated_parameter(6, 0.5);
        let mut frames = [[0.; 2]; 512];
        let mut scope = [0.; PENDULUM_SCOPE_VALUES];
        let mut fired = 0;
        for block in 0..1500 {
            let beat = start + f64::from(block * 512) / SPB;
            synth.set_transport(beat, SPB, true);
            let chord = [note(0, 60, 97), note(0, 67, 97)];
            synth.process(&mut frames, if block == 0 { &chord } else { &[] });
            observer.read(&mut scope);
            let snapshot = PendulumSnapshot::read(&scope).unwrap();
            // The last ball on a grid line owns its cell.
            let since = |i: usize| (snapshot.since_note[i] * RATE as f32).round() as usize;
            let latest = (0..snapshot.ball_count).min_by_key(|&i| (since(i), usize::MAX - i));
            let ball = latest.unwrap();
            if since(ball) < 512 {
                let line = (beat + (512 - since(ball)) as f64 / SPB) * 4.;
                assert!((line - line.round()).abs() < 1e-3);
                assert_eq!(
                    snapshot.generated_at(line.round() / 4.),
                    snapshot.balls[ball].pitch,
                    "start {start}, sixteenth {line}"
                );
                fired += 1;
            }
        }
        assert!(fired > 30, "{fired}");
    }
}

#[test]
fn f2204_balls_drop_a_released_degree_until_the_grid_plays_them_again() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
    let observer = synth.observe_synth_scope().unwrap();
    for (index, value) in [(1, 0.5), (5, 0.), (6, 0.5)] {
        synth.set_automated_parameter(index, value);
    }
    synth.set_transport(0., 48_000., true);
    let pitches = || {
        let mut scope = [0.; PENDULUM_SCOPE_VALUES];
        observer.read(&mut scope);
        PendulumSnapshot::read(&scope)
            .unwrap()
            .balls
            .map(|ball| ball.pitch)
    };
    let mut frames = vec![[0.; 2]; 12_000];
    synth.process(&mut frames, &[note(0, 60, 97), note(0, 67, 97)]);
    let [low, high] = [Some(60), Some(67)];
    assert_eq!(pitches()[..4], [low, low, high, high]);
    synth.process(&mut frames[..100], &[note(0, 67, 0)]);
    assert_eq!(pitches()[..4], [low, low, None, None]);
    synth.process(&mut frames, &[]);
    assert_eq!(pitches()[..4], [low; 4]);
}

#[test]
fn balls_beyond_the_count_are_published_at_rest_for_a_reader_that_adds_them() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot};
    let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
    synth.set_automated_parameter(0, 0.);
    let scope = synth.observe_synth_scope().unwrap();
    synth.process(&mut [[0.; 2]; 4096], &[note(0, 60, 95)]);
    let mut values = [0.; PENDULUM_SCOPE_VALUES];
    assert_eq!(scope.read(&mut values), values.len());
    let snapshot = PendulumSnapshot::read(&values).unwrap();
    assert_eq!(snapshot.ball_count, 2);
    assert!(snapshot.balls[0].phase > 0.);
    // PendulumSynth.cpp:454-476 publishes all six and leaves the unused ones where they start.
    for index in 2..6 {
        let ball = &snapshot.balls[index];
        assert_eq!(ball.phase, (index as f64 / 6.) as f32);
        assert_eq!(ball.pitch, None);
        assert!(ball.next_wall.is_some());
    }
}

/// A card swings the balls itself while nobody renders the instrument
/// (PendulumInstrumentCard.cs:118-142 at ea4778c2). Its curves are the engine's.
#[test]
fn the_swing_from_the_parameters_follows_the_engine() {
    use ndms_instruments::{PENDULUM_SCOPE_VALUES, PendulumSnapshot, PendulumSwing};
    let registration = REGISTRATIONS.iter().find(|r| r.kind == 8).unwrap();
    // Free forwards, synced backwards, eased and still.
    for edits in [
        [(1, 0.8), (2, 0.0), (4, 0.3), (5, 0.0), (8, 0.0)],
        [(1, 0.2), (2, 1.0), (3, 0.75), (5, 1.0), (8, 0.6)],
        [(1, 0.7), (2, 1.0), (3, 0.5), (5, 2.0 / 3.0), (8, 1.0)],
        [(1, 0.5), (2, 0.0), (4, 0.5), (5, 1.0 / 3.0), (8, 0.5)],
    ] {
        let mut values: Vec<f32> = registration.parameters.iter().map(|p| p.default).collect();
        let mut synth = prepare(8, DEFAULT, 39, RATE).unwrap();
        for (index, value) in values.iter().enumerate() {
            synth.set_automated_parameter(index, *value);
        }
        synth.set_automated_parameter(25, 1.0);
        for (index, value) in edits {
            values[index] = value;
            synth.set_automated_parameter(index, value);
        }
        synth.set_samples_per_beat(f64::from(RATE) * 60.0 / 90.0);
        let observer = synth.observe_synth_scope().unwrap();
        let mut swing = PendulumSwing::default();
        let mut frames = [[0.0; 2]; 441];
        for _ in 0..30 {
            synth.process(&mut frames, &[]);
            let mut scope = [0.0; PENDULUM_SCOPE_VALUES];
            observer.read(&mut scope);
            let engine = PendulumSnapshot::read(&scope).unwrap();
            let card = swing.advance(|index| values[index], 90.0, 441.0 / f64::from(RATE));
            assert_eq!(card.ball_count, engine.ball_count);
            assert!((card.swing_seconds - engine.swing_seconds).abs() < 1e-4);
            for (card, engine) in card.balls.iter().zip(&engine.balls).take(card.ball_count) {
                assert!(
                    (card.phase - engine.phase).abs() < 1e-5,
                    "{card:?} {engine:?}"
                );
                assert!((card.position - engine.position).abs() < 1e-4);
                assert!((card.signed_rate - engine.signed_rate).abs() < 1e-6);
                assert_eq!(card.pitch, None);
                match (card.next_wall, engine.next_wall) {
                    (None, None) => {}
                    (Some(card), Some(engine)) => {
                        assert_eq!(card.0, engine.0);
                        assert!((card.1 - engine.1).abs() < 1e-4);
                    }
                    walls => panic!("{walls:?}"),
                }
            }
        }
    }
}
