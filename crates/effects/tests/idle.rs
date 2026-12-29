// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{Effect, Frame, ProcessContext};
use serde_json::json;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const STOPPED: ProcessContext<'static> = ProcessContext {
    start_frame: 0,
    beat: f64::NAN,
    bpm: 120.0,
    playing: false,
    beats_per_bar: 4.0,
    sidechain: None,
};

fn effect(kind: u32) -> Effect {
    Effect::prepare(&json!({"builtinKind":kind}), RATE, BLOCK).unwrap()
}

fn silence(fx: &mut Effect, count: usize) {
    let mut frames = [[0.; 2]; BLOCK];
    for start in (0..count).step_by(BLOCK) {
        let block = &mut frames[..BLOCK.min(count - start)];
        block.fill([0.; 2]);
        fx.process(
            block,
            ProcessContext {
                start_frame: start as u64,
                ..STOPPED
            },
        );
        assert!(block.iter().flatten().all(|s| s.is_finite()));
    }
}

fn hit(fx: &mut Effect) {
    let mut frames: [Frame; BLOCK] = [[0.; 2]; BLOCK];
    frames[0] = [0.8, -0.4];
    fx.process(&mut frames, STOPPED);
    assert!(!fx.is_idle(), "{:?} did not wake", fx.id());
}

#[test]
fn silent_inserts_wait_through_their_own_delay_before_reporting_idle() {
    for (kind, wait) in [
        (0, 16_384),
        (1, 16_384),
        (6, 16_384 + 512),
        (7, 16_384),
        (10, 16_384 + 8192 + 4096),
        (11, 16_384),
        (13, 16_384),
        (14, 16_384),
        (15, 16_384),
        (16, 16_384),
        (17, 16_384 + 1024),
        (18, 16_384),
        (19, 16_384 + 290),
        (21, 16_384),
        (25, 17_247),
        (30, 8356),
    ] {
        let mut fx = effect(kind);
        silence(&mut fx, wait);
        assert!(!fx.is_idle(), "{:?} stopped early", fx.id());
        silence(&mut fx, 1);
        assert!(fx.is_idle(), "{:?} did not sleep", fx.id());
        hit(&mut fx);
        fx.reset();
        assert!(!fx.is_idle(), "{:?} kept a previous idle state", fx.id());
    }
}

#[test]
fn vintage_and_crush_require_inactive_noise_generators() {
    for (kind, controls, flight) in [(8, [5, 6, 7], 2048), (12, [3, 4, 5], 4096)] {
        let mut fx = effect(kind);
        for index in controls {
            fx.set_parameter(index, 0.);
        }
        silence(&mut fx, 16_384 + flight);
        assert!(!fx.is_idle());
        silence(&mut fx, 1);
        assert!(fx.is_idle(), "{:?}", fx.id());
        for index in controls {
            fx.set_parameter(index, 0.5);
            assert!(!fx.is_idle());
            silence(&mut fx, 64_000);
            assert!(!fx.is_idle(), "{:?} control {index}", fx.id());
            fx.set_parameter(index, 0.);
        }
        silence(&mut fx, 128_000);
        assert!(fx.is_idle());
        hit(&mut fx);
    }
}

#[test]
fn spectral_processors_sleep_after_a_hit_and_can_be_reused() {
    for kind in [27, 29] {
        let mut fx = effect(kind);
        hit(&mut fx);
        silence(&mut fx, 8_192);
        assert!(!fx.is_idle());
        silence(&mut fx, 48_000);
        assert!(fx.is_idle(), "{:?}", fx.id());
        hit(&mut fx);
    }
}

#[test]
fn ceiling_and_level_keep_processing_an_external_key() {
    let key = [[0.2, -0.1]; BLOCK];
    for kind in [14, 18] {
        let mut fx = effect(kind);
        silence(&mut fx, 16_385);
        assert!(fx.is_idle());
        fx.process(
            &mut [[0.0; 2]; BLOCK],
            ProcessContext {
                sidechain: Some(ndms_effects::Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
                ..STOPPED
            },
        );
        assert!(!fx.is_idle());
        silence(&mut fx, 16_384);
        assert!(!fx.is_idle());
        silence(&mut fx, 1);
        assert!(fx.is_idle());
    }
}

#[test]
fn level_waits_for_momentary_loudness_to_decay() {
    let mut fx = effect(18);
    hit(&mut fx);
    silence(&mut fx, 32_768);
    assert!(!fx.is_idle());
    silence(&mut fx, 5 * RATE as usize);
    assert!(fx.is_idle());
}

#[test]
fn beat_repeat_stays_awake_for_clock_hold_and_manual_trigger() {
    let mut fx = effect(11);
    for i in 0..256 {
        fx.process(
            &mut [[0.0; 2]; BLOCK],
            ProcessContext {
                start_frame: i * BLOCK as u64,
                beat: i as f64 * BLOCK as f64 / 24_000.0,
                playing: true,
                ..STOPPED
            },
        );
    }
    assert!(!fx.is_idle());
    silence(&mut fx, 16_385);
    assert!(fx.is_idle());
    fx.set_parameter(15, 1.0);
    assert!(!fx.is_idle());
    silence(&mut fx, 48_000);
    assert!(!fx.is_idle());
    fx.set_parameter(15, 0.0);
    silence(&mut fx, 16_385);
    assert!(fx.is_idle());
    assert!(fx.device_action(1, 0, 0.0));
    assert!(!fx.is_idle());
    silence(&mut fx, BLOCK);
    assert!(!fx.is_idle());
}

#[test]
fn strata_waits_for_pending_commands_recording_and_silent_playback() {
    let mut fx = effect(15);
    let observer = fx.enable_observation().unwrap();
    fx.set_parameter(3, 0.0);
    silence(&mut fx, 16_385);
    assert!(fx.is_idle());
    assert!(fx.device_action(0, 0, 0.0));
    assert!(!fx.is_idle());
    silence(&mut fx, 32_768);
    assert!(observer.strata_status().unwrap().recording);
    assert!(observer.read_strata_loop(usize::MAX).is_none());
    assert!(!fx.is_idle());
    assert!(fx.device_action(2, 0, 0.0));
    silence(&mut fx, 32_768);
    let take = fx.save_state().unwrap();
    assert_eq!(fx.tail_frames(), u64::MAX);
    assert!(!fx.is_idle());
    assert!(fx.device_action(3, 0, 0.0));
    silence(&mut fx, 16_385);
    assert!(fx.is_idle());
    assert_eq!(fx.save_state().unwrap(), take);
}

#[test]
fn auto_shift_waits_for_the_grains_even_at_zero_wet_mix() {
    let mut fx = effect(10);
    fx.set_parameter(5, 0.);
    hit(&mut fx);
    silence(&mut fx, 32_768);
    assert!(!fx.is_idle());
    silence(&mut fx, 48_000);
    assert!(fx.is_idle());
}

#[test]
fn shifter_tracks_delayed_wet_audio_even_when_mixed_out() {
    let mut fx = effect(30);
    fx.set_parameter(7, 1.0);
    fx.set_parameter(9, 1.0);
    fx.set_parameter(11, 0.0);
    fx.set_parameter(32, 0.0);
    hit(&mut fx);
    silence(&mut fx, 96_000 + 8_356);
    assert!(!fx.is_idle());
    silence(&mut fx, 96_000);
    assert!(fx.is_idle());
    hit(&mut fx);
}

#[test]
fn utility_accumulates_quiet_seconds_at_callback_boundaries() {
    for (block, first_idle) in [
        (64, 192_064),
        (100, 192_100),
        (128, 192_000),
        (192, 192_000),
        (256, 192_256),
    ] {
        let mut fx = Effect::prepare(&json!({"builtinKind":4}), RATE, block).unwrap();
        let mut frames = vec![[0.; 2]; block];
        for _ in (0..first_idle).step_by(block) {
            assert!(!fx.is_idle(), "{block}");
            fx.process(&mut frames, STOPPED);
        }
        assert!(fx.is_idle(), "{block}");
        fx.process(&mut [[1., -1.]], STOPPED);
        assert!(!fx.is_idle());
    }
}

#[test]
fn modulated_shifter_rings_out_and_wakes_with_a_stopped_transport() {
    for sync in [0., 1.] {
        let mut fx = effect(30);
        fx.set_parameter(0, 0.5);
        fx.set_parameter(14, sync);
        fx.set_parameter(18, 0.4);
        for _ in 0..2 {
            let mut frames = [[0.; 2]; BLOCK];
            frames[0] = [0.5, -0.3];
            fx.process(&mut frames, STOPPED);
            assert!(frames.iter().flatten().all(|s| s.is_finite()));
            assert!(frames.iter().flatten().any(|s| s.abs() > 1e-5));
            assert!(!fx.is_idle());
            silence(&mut fx, RATE as usize * 2);
            assert!(fx.is_idle());
        }
    }
}
