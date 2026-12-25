// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

use ndms_mixer::modulation::{
    CONTROL_FRAMES, Kind, Link, Mode, ModulationError, Modulator, Parameter, Program,
    SCOPE_CAPACITY, SCOPE_READABLE, ScopeSample, ScopeTrace, Signals, Source, Timing, scope_trace,
};

fn near(value: f32, expected: f32) {
    assert!((value - expected).abs() <= 2e-6, "{value} != {expected}");
}

#[test]
fn applies_ordered_links_and_reads_live_parameter_ranges() {
    let settings = Modulator {
        waveform: 2,
        rate_beats: 1.0,
        ..Modulator::default()
    };
    let range = Parameter {
        min: -1.0,
        max: 1.0,
    };
    let mut values = [0.0, 0.0, 0.0, 0.0, 8.0];
    let program = Program::new(
        vec![settings],
        vec![
            Link {
                source: Source::Modulator(0),
                target: 0,
                base: 0.25,
                depth: 1.0,
                mode: Mode::Add,
            },
            Link {
                source: Source::Parameter(0),
                target: 1,
                base: 0.25,
                depth: -0.5,
                mode: Mode::Override,
            },
            Link {
                source: Source::Parameter(0),
                target: 2,
                base: 0.5,
                depth: -1.0,
                mode: Mode::Multiply,
            },
            Link {
                source: Source::Parameter(4),
                target: 3,
                base: 0.5,
                depth: 1.0,
                mode: Mode::Add,
            },
        ],
        vec![range, range, range, range, Parameter { min: 8.0, max: 8.0 }],
    )
    .unwrap();
    assert!(program.has_links());
    program.apply(&mut values, 0.10, 0.0).unwrap();
    assert_eq!(values, [-1.0, 0.375, 0.5, 0.5, 8.0]);
    program.apply(&mut values, 0.90, 0.0).unwrap();
    assert_eq!(values, [1.0, -0.125, 0.0, 0.5, 8.0]);
    assert!(matches!(
        program.apply(&mut values[..4], 0.5, 0.0),
        Err(ModulationError::ParameterCount)
    ));
}

#[test]
fn tempo_holds_across_callback_splits_and_chase_restarts_control_tick() {
    let mut clock = Timing::default();
    let dt = CONTROL_FRAMES as f64 / 48000.0;
    let mut program = Program::new(
        vec![Modulator {
            kind: Kind::MidiToCv,
            waveform: 1,
            attack_ms: 1.0,
            depth: 0.5,
            ..Modulator::default()
        }],
        vec![Link {
            source: Source::Modulator(0),
            target: 0,
            base: 0.0,
            depth: 1.0,
            mode: Mode::Add,
        }],
        vec![Parameter { min: 0.0, max: 1.0 }],
    )
    .unwrap();
    let mut render = |limit, chase, beat, seconds, gate| {
        let segment = clock.segment(limit, chase, beat, seconds);
        if segment.tick {
            program.update(segment.beat, segment.seconds, dt, |_| Signals {
                midi_gate: gate,
                ..Signals::default()
            });
        }
        let mut value = [0.0];
        program
            .apply(&mut value, segment.beat, segment.seconds)
            .unwrap();
        (segment, value[0])
    };
    let rising = ((1.0 - (-dt / f64::from(0.001_f32)).exp()) * 0.5) as f32;
    let (first, value) = render(27, false, 1.0, 0.5, true);
    assert_eq!(
        (first.tick, first.frames, first.beat, first.seconds),
        (true, 27, 1.0, 0.5)
    );
    near(value, rising);
    let (rest, value) = render(64, false, 1.01, 0.505, false);
    assert_eq!(
        (rest.tick, rest.frames, rest.beat, rest.seconds),
        (false, 37, 1.0, 0.5)
    );
    near(value, rising);
    let (second, value) = render(16, false, 1.02, 0.51, false);
    assert_eq!(
        (second.tick, second.frames, second.beat, second.seconds),
        (true, 16, 1.02, 0.51)
    );
    assert!(value < rising);
    let (seek, value_after_seek) = render(99, true, 9.0, 4.5, true);
    assert_eq!(
        (seek.tick, seek.frames, seek.beat, seek.seconds),
        (true, 64, 9.0, 4.5)
    );
    assert!(value_after_seek > rising);
}

#[test]
fn follows_previous_rms_and_native_adsr_edges() {
    let common = Modulator {
        attack_ms: 5.0,
        decay_ms: 5.0,
        sustain: 0.5,
        ..Modulator::default()
    };
    let mut program = Program::new(
        vec![
            Modulator {
                kind: Kind::Envelope,
                depth: 0.5,
                ..common
            },
            Modulator {
                kind: Kind::Adsr,
                ..common
            },
            Modulator {
                kind: Kind::MidiToCv,
                waveform: 0,
                ..common
            },
            Modulator {
                kind: Kind::MidiToCv,
                waveform: 2,
                ..common
            },
        ],
        vec![],
        vec![],
    )
    .unwrap();
    let signals = Signals {
        level: 0.8,
        midi_gate: true,
        midi_velocity: 0.25,
        midi_note: 0.75,
    };
    assert_eq!(program.value(1, 0.0, 0.0), Some(0.0));
    program.update(0.0, 0.0, 0.01, |_| signals);
    assert!(program.value(1, 0.0, 0.0).unwrap() > 0.8);
    for _ in 1..100 {
        program.update(0.0, 0.0, 0.01, |_| signals);
    }
    for (index, expected) in [0.4, 0.5, 0.25, 0.75].into_iter().enumerate() {
        near(program.value(index, 0.0, 0.0).unwrap(), expected);
    }
    for _ in 0..300 {
        program.update(0.0, 0.0, 0.01, |_| Signals::default());
    }
    assert_eq!(program.value(1, 0.0, 0.0), Some(0.0));
    program.reset();
    assert_eq!(program.value(0, 0.0, 0.0), Some(0.0));
}

#[test]
fn math_scope_forward_sources_use_preceding_tick_and_scope_keeps_recent_history() {
    let mut program = Program::new(
        vec![
            Modulator {
                kind: Kind::Scope,
                input_a: Some(1),
                ..Modulator::default()
            },
            Modulator {
                kind: Kind::Math,
                waveform: 4,
                input_a: Some(2),
                depth: 1.5,
                offset: 0.125,
                ..Modulator::default()
            },
            Modulator {
                kind: Kind::Macro,
                depth: 0.5,
                ..Modulator::default()
            },
        ],
        vec![],
        vec![],
    )
    .unwrap();
    program.update(0.0, 0.0, 0.01, |_| Signals::default());
    near(program.value(0, 0.0, 0.0).unwrap(), 0.0);
    near(program.value(1, 0.0, 0.0).unwrap(), 0.875);
    program.update(0.0, 0.0, 0.02, |_| Signals::default());
    near(program.value(0, 0.0, 0.0).unwrap(), 0.875);
    let mut samples = [ScopeSample::default(); 2];
    assert_eq!(program.read_scope(0, &mut samples), 2);
    assert_eq!(
        samples,
        [
            ScopeSample {
                value: 0.0,
                delta_seconds: 0.01
            },
            ScopeSample {
                value: 0.875,
                delta_seconds: 0.02
            },
        ]
    );
    for _ in 0..SCOPE_CAPACITY {
        program.update(0.0, 0.0, 0.03, |_| Signals::default());
    }
    let mut samples = vec![ScopeSample::default(); SCOPE_CAPACITY + 1];
    assert_eq!(program.read_scope(0, &mut samples), SCOPE_READABLE);
    assert!(
        samples[..SCOPE_READABLE]
            .iter()
            .all(|sample| sample.delta_seconds == 0.03)
    );
    program.reset();
    assert_eq!(program.read_scope(0, &mut samples), 0);
}

#[test]
fn rejects_invalid_endpoints_and_nonfinite_configuration_at_prepare() {
    let scope = Modulator {
        kind: Kind::Scope,
        input_a: Some(1),
        ..Modulator::default()
    };
    let other_track = Modulator {
        strip: 1,
        ..Modulator::default()
    };
    assert!(matches!(
        Program::new(vec![scope, other_track], vec![], vec![]),
        Err(ModulationError::InvalidEndpoint)
    ));
    assert!(matches!(
        Program::new(vec![], vec![], vec![Parameter { min: 2.0, max: 1.0 }]),
        Err(ModulationError::InvalidRange)
    ));
    let bad = Modulator {
        depth: f32::NAN,
        ..Modulator::default()
    };
    assert!(matches!(
        Program::new(vec![bad], vec![], vec![]),
        Err(ModulationError::InvalidModulator)
    ));
}

#[test]
fn scope_trace_uses_newest_complete_rising_crossing_and_preserves_edge_samples() {
    let history = [-1.0, 0.5, 1.0, -0.5, 0.5, -1.0, 1.0].map(|value| ScopeSample {
        value,
        delta_seconds: 0.125,
    });
    let mut x = [0.0; 8];
    let mut y = [0.0; 8];
    assert_eq!(
        scope_trace(&history, 0.25, true, &mut x, &mut y),
        ScopeTrace {
            count: 4,
            triggered: true
        },
    );
    assert_eq!(x[..4], [-0.25, 0.25, 0.75, 1.25]);
    assert_eq!(y[..4], [-0.5, 0.5, -1.0, 1.0]);
    assert_eq!(
        scope_trace(&history, 0.25, false, &mut x, &mut y),
        ScopeTrace {
            count: 3,
            triggered: false
        },
    );
    assert_eq!(x[..3], [0.0, 0.5, 1.0]);
    assert_eq!(y[..3], [0.5, -1.0, 1.0]);
}

#[test]
fn observers_publish_consistent_pairs_across_ring_wrap_and_clear_on_reset() {
    let mut program = Program::new(
        vec![
            Modulator {
                kind: Kind::Envelope,
                attack_ms: 0.0,
                ..Modulator::default()
            },
            Modulator {
                kind: Kind::Scope,
                input_a: Some(0),
                ..Modulator::default()
            },
        ],
        vec![],
        vec![],
    )
    .unwrap();
    let scope = program.scope_observer(1).unwrap();
    let value = program.value_observer(1).unwrap();
    let mut samples = [ScopeSample::default(); 128];
    let done = AtomicBool::new(false);
    let increment = 1.0 / 65536.0;
    let verify = |samples: &[ScopeSample]| {
        assert!(
            samples
                .iter()
                .all(|sample| sample.value == sample.delta_seconds)
        );
        assert!(
            samples
                .windows(2)
                .all(|pair| pair[1].value - pair[0].value == increment)
        );
    };
    thread::scope(|threads| {
        let writer = threads.spawn(|| {
            for step in 1..=4 * SCOPE_CAPACITY {
                let level = step as f32 * increment;
                program.update(0.0, 0.0, f64::from(level), |_| Signals {
                    level,
                    ..Signals::default()
                });
            }
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            let count = scope.read(&mut samples);
            verify(&samples[..count]);
        }
        writer.join().unwrap();
    });
    assert_eq!(scope.read(&mut samples), samples.len());
    verify(&samples);
    assert_eq!(samples.last().unwrap().value, 0.5);
    assert_eq!(value.get(), 0.5);
    program.reset();
    assert_eq!(scope.read(&mut samples), 0);
    assert_eq!(value.get(), 0.0);
}

#[test]
fn dependent_links_observe_parameters_changed_by_a_target_write() {
    let range = Parameter { min: 0.0, max: 1.0 };
    let program = Program::new(
        vec![Modulator {
            kind: Kind::Macro,
            depth: 0.75,
            ..Modulator::default()
        }],
        vec![
            Link {
                source: Source::Modulator(0),
                target: 0,
                base: 0.0,
                depth: 1.0,
                mode: Mode::Add,
            },
            Link {
                source: Source::Parameter(1),
                target: 2,
                base: 0.0,
                depth: 1.0,
                mode: Mode::Add,
            },
        ],
        vec![range; 3],
    )
    .unwrap();
    let mut values = [0.0; 3];
    program
        .apply_with(&mut values, 0.0, 0.0, |target, value, values| {
            if target == 0 {
                values[1] = value * 0.5;
            }
        })
        .unwrap();
    assert_eq!(values, [0.75, 0.375, 0.375]);
}
