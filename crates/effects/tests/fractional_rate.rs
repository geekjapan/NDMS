// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{Effect, EffectError, ProcessContext, builtin_id, builtin_is_supported};
use serde_json::json;

fn context(start_frame: u64) -> ProcessContext<'static> {
    ProcessContext {
        start_frame,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

#[test]
fn orbit_pcm_and_observer_use_the_fractional_clock() {
    let config = json!({
        "builtinKind": 9,
        "params": [0.0, 1.0, 0.75, 0.0, 0.0, 1.0, 0.0]
    });
    // A 0.01 Hz square wave changes sign at sample 2,400,025 at 48,000.5 Hz.
    // Rounding down changes the first sample and rounding up changes the second.
    for (start, gain) in [(2_400_001, 1.0), (2_400_026, 0.0)] {
        let mut orbit = Effect::prepare(&config, 48_000.5, 1).unwrap();
        let observer = orbit.enable_observation().unwrap();
        let mut audio = [[0.5, -0.25]];
        // The LFO follows the song's beat (AutoPan.cpp:43, 77).
        let beat = start as f64 / (48_000.5 * 0.5);
        let context = ProcessContext {
            beat,
            ..context(start)
        };
        orbit.process(&mut audio, context);
        assert_eq!(audio[0], [0.5 * gain, -0.25 * gain]);
        let phase = observer.lfo_readback().unwrap().phase;
        let expected = ((start + 1) as f64 / (48_000.5 * 100.0)) as f32;
        assert!((phase - expected).abs() <= f32::EPSILON);
    }
    // At 0.5 Hz one sample advances 0.02 cycles, so sample 26 is past the edge.
    let mut orbit = Effect::prepare_with_state(&config, None, 0.5, 27).unwrap();
    let os = orbit.enable_observation().unwrap();
    let mut audio = [[0.5, -0.25]; 27];
    orbit.process(&mut audio, context(0));
    assert_eq!(audio[24], [0.5, -0.25]);
    assert_eq!(audio[26], [0.0, 0.0]);
    assert!((os.lfo_readback().unwrap().phase - 0.54).abs() <= f32::EPSILON);
}

#[test]
fn invalid_rates_are_rejected_before_preparation() {
    let delay = json!({"builtinKind": 3});
    for rate in [
        f64::NAN,
        f64::INFINITY,
        -0.5,
        -0.0,
        f64::MIN_POSITIVE,
        f64::MAX,
    ] {
        assert!(matches!(
            Effect::prepare_with_state(&delay, None, rate, 64),
            Err(EffectError::Invalid(_))
        ));
    }
    assert!(matches!(
        Effect::prepare(&delay, 384_000.5, 64),
        Err(EffectError::Device { source, .. }) if matches!(*source, EffectError::Unsupported(_))
    ));
    assert!(matches!(
        Effect::prepare(&delay, 48_000.5, 0),
        Err(EffectError::Invalid(_))
    ));
}

#[test]
fn sub_hz_processors_render_finite_output_with_observers() {
    for kind in (0..)
        .take_while(|&kind| builtin_id(kind).is_some())
        .filter(|&kind| builtin_is_supported(kind))
    {
        let id = builtin_id(kind).unwrap();
        let device = json!({"builtinKind": kind});
        for rate in [0.5, f64::from(f32::MIN_POSITIVE)] {
            let mut effect = match Effect::prepare(&device, rate, 256) {
                Ok(effect) => effect,
                Err(EffectError::Device { source, .. })
                    if matches!(*source, EffectError::Invalid(_))
                        && matches!(id, "eq" | "dynamic-eq") =>
                {
                    continue;
                }
                Err(EffectError::Device { source, .. })
                    if id == "strata"
                        && rate < 0.5
                        && matches!(*source, EffectError::Unsupported(_)) =>
                {
                    continue;
                }
                Err(err) => panic!("{id} at {rate}: {err}"),
            };
            let _observer = effect.enable_observation();
            let mut audio = [[0.25, -0.125]; 256];
            effect.process(&mut audio, context(0));
            assert!(
                audio.iter().flatten().all(|sample| sample.is_finite()),
                "{id} at {rate}"
            );
        }
    }
}

#[test]
fn strata_count_in_and_state_use_the_actual_fractional_rate() {
    let config = json!({"builtinKind": 15, "params": [100.0, 0.0, 1.0, 0.0, 1.0]});
    for (rate, count_in, state_rate) in [(0.5, 1, 1_i32), (48_000.5, 96_001, 48_001)] {
        let mut strata = Effect::prepare(&config, rate, 257).unwrap();
        assert!(strata.device_action(0, 0, 0.0));
        let mut lead = vec![[0.875, 0.875]; count_in];
        for (block, span) in lead.chunks_mut(257).enumerate() {
            strata.process(span, context((block * 257) as u64));
        }
        let recorded = [0.25, -0.5];
        strata.process(&mut [recorded], context(count_in as u64));
        let state = strata.save_state().unwrap();
        assert_eq!(state[4..8], state_rate.to_le_bytes());
        assert_eq!(state[8..12], 1_i32.to_le_bytes());
        let mut reloaded = Effect::prepare_with_state(&config, Some(&state), rate, 1).unwrap();
        assert!(reloaded.device_action(2, 0, 0.0));
        let mut playback = [[0.0; 2]];
        reloaded.process(&mut playback, context(0));
        assert_eq!(playback, [recorded]);
    }
}

#[test]
fn strata_first_loop_tempo_uses_fractional_rate_and_meter_at_close() {
    let config = json!({"builtinKind": 15, "params": [100.0, 0.0, 1.0, 0.0, 0.0, 1.0]});
    let mut strata = Effect::prepare(&config, 32_000.5, 257).unwrap();
    let observer = strata.enable_observation().unwrap();
    assert!(strata.device_action(0, 0, 0.0));
    let mut take = vec![[0.25, -0.5]; 23_999];
    for (block, frames) in take.chunks_mut(257).enumerate() {
        strata.process(
            frames,
            ProcessContext {
                beats_per_bar: 3.0,
                ..context((block * 257) as u64)
            },
        );
    }
    assert_eq!(observer.strata_status().unwrap().first_loop_bpm(), None);
    assert!(strata.device_action(1, 0, 0.0));
    strata.process(
        &mut [[0.0; 2]],
        ProcessContext {
            beats_per_bar: 3.0,
            ..context(23_999)
        },
    );
    let closing = observer.strata_status().unwrap();
    assert!(closing.recording);
    assert_eq!(closing.layers, 2);
    assert_eq!(closing.first_loop_bpm(), Some(240.01));

    assert!(strata.device_action(2, 0, 0.0));
    strata.process(&mut [[0.0; 2]], context(24_000));
    let closed = observer.strata_status().unwrap();
    assert!(!closed.recording);
    assert_eq!(closed.first_loop_bpm(), Some(240.01));

    assert!(strata.device_action(5, 0, 0.0));
    strata.process(&mut [[0.0; 2]], context(24_001));
    assert_eq!(observer.strata_status().unwrap().first_loop_bpm(), None);
    assert!(strata.device_action(0, 0, 0.0));
    strata.process(&mut [[0.0; 2]], context(24_002));
    assert!(strata.device_action(2, 0, 0.0));
    strata.process(&mut [[0.0; 2]], context(24_003));
    assert_eq!(observer.strata_status().unwrap().first_loop_bpm(), None);
}

#[test]
fn shifter_synced_echo_uses_the_output_clock_at_sub_hz_rates() {
    let config = json!({
        "builtinKind": 30,
        "params": [0.0, 0.5, 0.5, 0.5, 0.5, 0.0, 0.4, 1.0, 1.0, 0.0, 1.0, 0.0]
    });
    let mut shifter = Effect::prepare(&config, 0.5, 4).unwrap();
    let impulse = [0.5, -0.25];
    let mut audio = [impulse, [0.0; 2], [0.0; 2], [0.0; 2]];
    shifter.process(&mut audio, context(0));
    // Four beats at 120 BPM last exactly one output frame at 0.5 Hz.
    assert_eq!(audio, [[0.0; 2], impulse, [0.0; 2], [0.0; 2]]);
}
