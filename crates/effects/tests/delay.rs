// SPDX-License-Identifier: AGPL-3.0-only

#[path = "delay/chamber_latency.rs"]
mod chamber_latency;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_effects::{Effect, ProcessContext};
use serde_json::{Value, json};

thread_local! {
    static ALLOCATION_EVENTS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count_allocation_event() {
    let _ = ALLOCATION_EVENTS.try_with(|events| {
        if let Some(count) = events.get() {
            events.set(Some(count + 1));
        }
    });
}

struct AllocationCounter;

unsafe impl GlobalAlloc for AllocationCounter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocation_event();
        // SAFETY: the allocator forwards the caller's valid layout to System.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count_allocation_event();
        // SAFETY: System allocated this pointer with the caller's layout.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: AllocationCounter = AllocationCounter;

type Overrides<'a> = &'a [(usize, f32)];

fn context(start: usize, bpm: f64) -> ProcessContext<'static> {
    ProcessContext {
        start_frame: start as u64,
        beat: 0.0,
        bpm,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

fn effect(kind: u32, rate: u32, changes: &[(usize, f32)]) -> Effect {
    effect_with_state(kind, rate, changes, None)
}

fn effect_with_state(
    kind: u32,
    rate: u32,
    changes: &[(usize, f32)],
    state: Option<&[u8]>,
) -> Effect {
    let params = ndms_effects::builtin_parameters(kind).unwrap();
    let mut values: Vec<Value> = params.iter().map(|param| json!(param.default)).collect();
    for &(index, value) in changes {
        values[index] = json!(value);
    }
    Effect::prepare_with_state(
        &json!({"builtinKind":kind, "params":values}),
        state,
        rate,
        128,
    )
    .unwrap()
}

fn render(effect: &mut Effect, count: usize, scenario: u8) -> Vec<[f32; 2]> {
    let mut frames = vec![[0.0; 2]; count];
    for (offset, frame) in frames.iter_mut().enumerate() {
        if offset == 0 || scenario >= 1 && offset == 65_536 {
            *frame = [0.5, -0.125];
        }
        if scenario == 2 && (4096..8192).contains(&offset) {
            let state = (offset as u32)
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            frame[0] += (((state >> 16) & 255) as f32 - 127.5) / 256.0;
            frame[1] += (((state >> 24) & 255) as f32 - 127.5) / 256.0;
        }
    }
    for (block, frames) in frames.chunks_mut(128).enumerate() {
        let start = block * 128;
        let bpm = if scenario == 2 && start >= 4096 {
            87.0
        } else {
            120.0
        };
        effect.process(frames, context(start, bpm));
    }
    frames
}

fn peak(frames: &[[f32; 2]]) -> f32 {
    frames
        .iter()
        .flatten()
        .fold(0.0_f32, |value, &x| value.max(x.abs()))
}

#[test]
fn delay_tempo_sync_feedback_and_reset() {
    let changes = [(4, 2.0 / 7.0), (6, 0.5), (10, 0.0), (12, 1.0), (23, 1.0)];
    for rate in [16_000, 48_000, 96_000] {
        let mut delay = effect(3, rate, &changes);
        let mut impulse = vec![[0.0; 2]; (rate / 2 + rate / 20) as usize];
        impulse[0] = [1.0, 0.0];
        for (block, frames) in impulse.chunks_mut(128).enumerate() {
            delay.process(frames, context(block * 128, 120.0));
        }
        let first = (rate / 4) as usize;
        assert_eq!(peak(&impulse[..first]), 0.0);
        assert_eq!(impulse[first], [1.0, 0.0]);
        assert_eq!(impulse[first * 2], [0.5, 0.0]);
        assert!(delay.tail_frames() > (2 * first) as u64);
        delay.reset();
        let mut faster = vec![[0.0; 2]; first];
        faster[0] = [1.0, 0.0];
        for (block, frames) in faster.chunks_mut(128).enumerate() {
            delay.process(frames, context(block * 128, 240.0));
        }
        assert_eq!(faster[first / 2], [1.0, 0.0]);
        assert_eq!(peak(&faster[..first / 2]), 0.0);
        delay.set_parameter(11, 1.0);
        assert_eq!(delay.tail_frames(), u64::MAX);
    }
}

#[test]
fn tails_reproducible_at_reset_and_resume_after_silence() {
    let cases: [(u32, Overrides<'_>); 3] = [
        (3, &[(0, 0.0), (1, 0.02), (2, 0.02), (10, 0.0), (12, 1.0)]),
        (2, &[(0, 0.25), (9, 0.0), (12, 1.0)]),
        (20, &[(1, 1.0), (16, 0.15), (28, 0.0)]),
    ];
    for (kind, changes) in cases {
        let mut device = effect(kind, 16_000, changes);
        let initial = render(&mut device, 100_000, 1);
        let startup_peak = peak(&initial[512..16_384]);
        assert!(startup_peak > 1.0e-5, "kind {kind}");
        assert!(
            peak(&initial[40_000..65_536]) < startup_peak * 0.01,
            "kind {kind}"
        );
        assert!(
            peak(&initial[66_048..80_000]) > startup_peak * 0.5,
            "kind {kind}"
        );
        device.reset();
        assert_eq!(initial, render(&mut device, 100_000, 1), "kind {kind}");
    }
}

const TAIL_DELAY: Overrides<'static> =
    &[(4, 2.0 / 7.0), (6, 0.75), (10, 0.0), (12, 1.0), (23, 1.0)];
const TAIL_REVERB: Overrides<'static> = &[(0, 0.63), (2, 1.0), (9, 0.0), (12, 1.0), (17, 0.0)];
const TAIL_CAPTURE_FRAMES: usize = 196_608;

#[test]
fn short_impulse_keeps_delay_and_reverb_tails_until_native_silence() {
    const WINDOW: usize = 8_000;
    // Nota ea4778c2, delay/native_oracle.cpp, 16 kHz, 196608 frames, scenario 0.
    let cases: [(u32, Overrides<'_>, &[f64], usize); 2] = [
        (
            3,
            TAIL_DELAY,
            &[
                4.0745015e-3,
                3.8198452e-3,
                2.1486629e-3,
                1.2086229e-3,
                6.7985037e-4,
                3.8241583e-4,
                2.1510891e-4,
                1.2099876e-4,
                6.8061802e-5,
                3.8284763e-5,
                2.1535180e-5,
                1.2113539e-5,
                6.8138659e-6,
                3.8327995e-6,
                2.1559498e-6,
                1.2127218e-6,
                6.8215602e-7,
                3.8371274e-7,
                2.1583842e-7,
                1.2140910e-7,
                6.8292619e-8,
                3.8414596e-8,
            ],
            172_473,
        ),
        (
            2,
            TAIL_REVERB,
            &[
                1.7453308e-3,
                5.7702403e-4,
                1.2166447e-4,
                2.8757547e-5,
                7.0517961e-6,
                1.8876601e-6,
                4.7793350e-7,
                1.3144688e-7,
                1.2215683e-8,
            ],
            64_383,
        ),
    ];
    for (kind, changes, native_rms, last_nonzero) in cases {
        let output = render(&mut effect(kind, 16_000, changes), TAIL_CAPTURE_FRAMES, 0);
        for (window, &expected) in native_rms.iter().enumerate() {
            let start = window * WINDOW;
            let energy = output[start..start + WINDOW]
                .iter()
                .flatten()
                .map(|&sample| f64::from(sample).powi(2))
                .sum::<f64>();
            let actual = (energy / (2 * WINDOW) as f64).sqrt();
            assert!(
                (actual / expected - 1.0).abs() < 0.0002,
                "kind {kind}, tail window {start}: RMS {actual:e} vs {expected:e}"
            );
        }
        assert_eq!(
            output.iter().rposition(|&frame| frame != [0.0; 2]),
            Some(last_nonzero),
            "kind {kind}, last nonzero decay frame"
        );
    }
}

#[test]
fn legacy_short_parameter_states_keep_appended_defaults() {
    for kind in [2, 3] {
        let defaults = ndms_effects::builtin_parameters(kind).unwrap();
        let mut params = defaults[..14]
            .iter()
            .map(|param| param.default)
            .collect::<Vec<_>>();
        params[12] = 0.85;
        let mut legacy =
            Effect::prepare(&json!({"builtinKind":kind, "params":params}), 48_000, 128).unwrap();
        let mut current = effect(kind, 48_000, &[(12, 0.85)]);
        assert_eq!(
            render(&mut legacy, 32768, 0),
            render(&mut current, 32768, 0)
        );
    }
}

fn user_ir() -> Vec<u8> {
    let mut state = b"CHMB".to_vec();
    for word in [1, 1, 0, 48_000_f32.to_bits(), 1, 4096] {
        state.extend(word.to_le_bytes());
    }
    for position in 0..4096 {
        let sample: f32 = match position {
            0 => 1.0,
            3000 => -0.35,
            _ => 0.0,
        };
        state.extend(sample.to_le_bytes());
    }
    state
}

fn chamber_block(
    effect: &mut Effect,
    observer: &ndms_effects::EffectObserver,
    frames: &mut [[f32; 2]],
) -> [f32; 22] {
    ALLOCATION_EVENTS.set(Some(0));
    effect.process(frames, context(0, 120.0));
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    let mut scope = [0.0; 22];
    assert_eq!(observer.read_scope(&mut scope), 22);
    assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
    scope
}

fn wait_for_ir(effect: &mut Effect, observer: &ndms_effects::EffectObserver) -> ([f32; 22], usize) {
    for frames in 1..=2000 {
        let scope = chamber_block(effect, observer, &mut [[0.0; 2]]);
        if scope[8] == 0.0 {
            return (scope, frames);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("Chamber did not finish rebuilding its impulse response");
}

#[test]
fn chamber_waits_out_the_native_flight_after_freeze_and_wakes_on_input() {
    let mut chamber = effect(20, 48_000, &[(11, 0.0), (20, 0.0), (24, 1.0)]);
    let observer = chamber.enable_observation().unwrap();
    // With zero predelay, Nota waits one large hop, half a second of FDN
    // flight and another 16384 quiet frames. Only the next sample may sleep.
    let mut silence = vec![[0.0; 2]; 1024 + 24_000 + 16_384];
    for _ in 0..2 {
        for block in silence.chunks_mut(128) {
            chamber_block(&mut chamber, &observer, block);
            assert!(!chamber.is_idle(), "a frozen tank went to sleep");
        }
    }
    chamber.set_parameter(24, 0.0);
    for block in silence.chunks_mut(128) {
        chamber_block(&mut chamber, &observer, block);
        assert!(!chamber.is_idle(), "slept before the quiet interval ended");
    }
    chamber_block(&mut chamber, &observer, &mut [[0.0; 2]]);
    assert!(chamber.is_idle());
    chamber_block(&mut chamber, &observer, &mut [[1.0, 0.0]]);
    assert!(!chamber.is_idle());
}

#[test]
fn chamber_live_ir_preserves_the_tail_and_retires_without_callback_heap_activity() {
    let state = user_ir();
    let changes = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)];
    for (parameter, value) in [(44, 0.0), (9, 0.1)] {
        let mut chamber = effect_with_state(20, 48_000, &changes, Some(&state));
        let observer = chamber.enable_observation().unwrap();
        let initial = chamber_block(&mut chamber, &observer, &mut [[1.0, 0.0]]);
        chamber.set_parameter(10, 0.5001);
        assert!(!chamber.needs_stopped_idle_render());
        chamber.set_parameter(parameter, value);
        assert!(chamber.needs_stopped_idle_render());
        let (scope, elapsed) = wait_for_ir(&mut chamber, &observer);
        assert_eq!(scope[18], 2.0);
        assert_eq!(scope[21], initial[21] + 1.0);
        let mut tail = [[0.0; 2]; 8192];
        let mut last = scope;
        for block in tail.chunks_mut(128) {
            last = chamber_block(&mut chamber, &observer, block);
        }
        assert!(tail[3000 - 1 - elapsed][0] < -0.03);
        assert_eq!(last[18], 1.0);
        assert!(!chamber.needs_stopped_idle_render());
        assert_eq!(chamber.save_state(), Some(state.clone()));
    }
}

#[test]
fn chamber_user_replacement_preserves_the_impulse_and_uses_the_new_state_on_rebuild() {
    let state = user_ir();
    let mut replacement = state.clone();
    replacement[28 + 3000 * 4..32 + 3000 * 4].copy_from_slice(&0.8_f32.to_le_bytes());
    let changes = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)];
    let prepare = |bytes: &[u8]| effect_with_state(20, 48_000, &changes, Some(bytes));
    let mut live = prepare(&state);
    let mut next = prepare(&replacement);
    let observer = next.enable_observation().unwrap();
    live.process(&mut [[1.0, 0.0]], context(0, 120.0));
    ALLOCATION_EVENTS.set(Some(0));
    let continued = next.continue_morph_from(&mut live);
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    assert!(continued);
    let mut tail = [[0.0; 2]; 4096];
    for chunk in tail.chunks_mut(128) {
        chamber_block(&mut next, &observer, chunk);
    }
    // Both responses contain a tap at 3000. The new positive tap must see
    // the pre-edit impulse even though all post-edit samples were silent.
    assert!(tail[2999][0] > 0.1, "{:?}", tail[2999]);
    assert_eq!(next.save_state().unwrap(), replacement);
    assert!(!next.has_pending_update());
    next.set_parameter(9, 0.125);
    wait_for_ir(&mut next, &observer);
    next.reset();
    assert!(render(&mut next, 4096, 0)[3000][0] > 0.03);
}

#[test]
fn chamber_user_edits_during_a_morph_keep_only_the_latest_destination() {
    let prepare = |tap: f32| {
        let mut state = user_ir();
        state[28 + 3000 * 4..32 + 3000 * 4].copy_from_slice(&tap.to_le_bytes());
        effect_with_state(
            20,
            48_000,
            &[(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)],
            Some(&state),
        )
    };
    for reset in [true, false] {
        let mut live = prepare(-0.3);
        live.process(&mut [[1.0, 0.0]], context(0, 120.0));
        for tap in [0.8, -0.2, -0.5, 0.8, -0.7] {
            let mut next = prepare(tap);
            ALLOCATION_EVENTS.set(Some(0));
            assert!(next.continue_morph_from(&mut live));
            next.process(&mut [[0.0; 2]; 37], context(0, 120.0));
            assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
            live = next;
        }
        assert!(live.has_pending_update());
        if reset {
            ALLOCATION_EVENTS.set(Some(0));
            live.reset();
            assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
        } else {
            let mut tail = [[0.0; 2]; 8192];
            let observer = live.enable_observation().unwrap();
            for chunk in tail.chunks_mut(113) {
                chamber_block(&mut live, &observer, chunk);
            }
            assert!(tail[3000 - 1 - 37 * 5][0] > 0.1);
        }
        assert!(!live.has_pending_update());
        let mut fresh = prepare(-0.7);
        assert_eq!(live.save_state(), fresh.save_state());
        if !reset {
            // Advance the independent mix ramps by the same number of samples.
            render(&mut fresh, 1 + 37 * 5 + 8192, 0);
        }
        let expected = render(&mut fresh, 4096, 0);
        assert!(expected[3000][0] < -0.03);
        for (i, (a, b)) in render(&mut live, 4096, 0).iter().zip(expected).enumerate() {
            // Without a reset the tail can stop at a different FFT phase.
            let tolerance = if reset { 0.0 } else { 1e-6 };
            for (left, right) in a.iter().zip(b) {
                assert!(
                    (left - right).abs() <= tolerance,
                    "frame {i}, reset {reset}"
                );
            }
        }
    }
}

#[test]
fn chamber_longer_queued_user_ir_keeps_the_stopped_tail_budget() {
    let prepare = |state: &[u8]| {
        effect_with_state(
            20,
            48_000,
            &[(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)],
            Some(state),
        )
    };
    let mut state = user_ir();
    let mut first = prepare(&state);
    first.process(&mut [[1.0, 0.0]], context(0, 120.0));
    state[28 + 3000 * 4..32 + 3000 * 4].copy_from_slice(&0.8_f32.to_le_bytes());
    let mut second = prepare(&state);
    assert!(second.continue_morph_from(&mut first));
    second.process(&mut [[0.0; 2]; 37], context(1, 120.0));
    state[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
    state.resize(28 + 16_000 * 4, 0);
    state[28 + 14_000 * 4..32 + 14_000 * 4].copy_from_slice(&(-0.4_f32).to_le_bytes());
    let mut third = prepare(&state);
    let observer = third.enable_observation().unwrap();
    assert!(third.continue_morph_from(&mut second));
    assert!(
        third.tail_frames() >= 14_000 - 38,
        "tail {}",
        third.tail_frames()
    );
    let mut tail = vec![[0.0; 2]; 17_000];
    for chunk in tail.chunks_mut(128) {
        chamber_block(&mut third, &observer, chunk);
    }
    assert!(tail[14_000 - 38][0] < -0.03);
    assert!(!third.has_pending_update());
}

#[test]
fn chamber_structural_user_ir_edit_rings_out_old_input_and_feeds_only_the_new_layout() {
    let params = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0), (14, 1.0)];
    let mut prior = effect_with_state(20, 48_000, &params, Some(&user_ir()));
    let mut stereo = b"CHMB".to_vec();
    for word in [1, 1, 0, 48_000_f32.to_bits(), 2, 4096] {
        stereo.extend(word.to_le_bytes());
    }
    stereo.extend(1.0_f32.to_le_bytes());
    stereo.extend((-1.0_f32).to_le_bytes());
    stereo.resize(28 + 4096 * 8, 0);
    let mut next = effect_with_state(20, 48_000, &params, Some(&stereo));
    let observer = next.enable_observation().unwrap();
    // Let the initial dry and wet gain ramps settle before measuring polarity.
    for i in 0..64 {
        prior.process(&mut [[0.0; 2]; 128], context(i * 128, 120.0));
    }
    prior.process(&mut [[1.0, 0.0]], context(0, 120.0));
    ALLOCATION_EVENTS.set(Some(0));
    assert!(next.continue_morph_from(&mut prior));
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    let mut tail = vec![[0.0; 2]; next.tail_frames() as usize];
    tail[127] = [0.5, 0.5];
    for chunk in tail.chunks_mut(128) {
        chamber_block(&mut next, &observer, chunk);
    }
    assert!(tail[127][0] > 0.1 && tail[127][1] < -0.1, "{:?}", tail[127]);
    assert!(tail[2999][0] < -0.03);
    assert!(tail[3127].iter().all(|s| s.abs() < 1e-5));
    assert!(!next.has_pending_update());
    assert_eq!(next.save_state(), Some(stereo));
}

#[test]
fn chamber_renaming_identical_audio_does_not_double_the_response() {
    let mut state = user_ir();
    let params = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)];
    let prepare = |state: &[u8]| effect_with_state(20, 48_000, &params, Some(state));
    let mut old = prepare(&state);
    let mut reference = prepare(&state);
    for effect in [&mut old, &mut reference] {
        effect.process(&mut [[1.0, -0.25]], context(0, 120.0));
    }
    state[12..16].copy_from_slice(&4_u32.to_le_bytes());
    state.splice(16..16, *b"Hall");
    let mut new = prepare(&state);
    assert!(new.continue_morph_from(&mut old));
    assert_eq!(new.device_text(0).as_deref(), Some("Hall"));
    assert_eq!(new.save_state(), Some(state));
    assert!(!new.has_pending_update());
    assert_eq!(render(&mut new, 4096, 0), render(&mut reference, 4096, 0));
}

#[test]
fn chamber_shorter_ir_does_not_truncate_the_old_tail_budget() {
    let mut state = user_ir();
    state[24..28].copy_from_slice(&16_000_u32.to_le_bytes());
    state.resize(28 + 16_000 * 4, 0);
    state[28 + 14_000 * 4..28 + 14_001 * 4].copy_from_slice(&(-0.4_f32).to_le_bytes());
    let changes = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)];
    let mut chamber = effect_with_state(20, 48_000, &changes, Some(&state));
    let observer = chamber.enable_observation().unwrap();
    chamber_block(&mut chamber, &observer, &mut [[1.0, 0.0]]);
    chamber.set_parameter(8, 0.1);
    chamber.set_parameter(44, 0.0);
    let (scope, elapsed) = wait_for_ir(&mut chamber, &observer);
    assert_eq!(scope[18], 2.0);
    assert!(chamber.tail_frames() >= 14_000 - elapsed as u64);
    let mut tail = vec![[0.0; 2]; 18_000];
    for block in tail.chunks_mut(128) {
        chamber_block(&mut chamber, &observer, block);
    }
    assert!(tail[14_000 - 1 - elapsed][0] < -0.03);
    assert!(chamber.tail_frames() < 14_000);
}

#[test]
fn chamber_reset_during_a_shorter_ir_warmup_matches_fresh_playback() {
    let state = user_ir();
    for zero in [0.0, 1.0] {
        let params = [(3, 0.0), (6, 1.0), (11, 0.0), (44, zero)];
        let mut live = effect_with_state(20, 48_000, &params, Some(&state));
        let observer = live.enable_observation().unwrap();
        chamber_block(&mut live, &observer, &mut [[0.25, -0.5]; 1023]);
        live.set_parameter(8, 0.5);
        let mut span = 257;
        live.prepare_offline_span(&mut span);
        let scope = chamber_block(&mut live, &observer, &mut [[-0.5, 0.25]; 257]);
        assert_eq!(scope[18], 2.0);
        ALLOCATION_EVENTS.set(Some(0));
        live.reset();
        assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
        assert!(!live.has_pending_update());
        let mut fresh_params = params.to_vec();
        fresh_params.push((8, 0.5));
        let mut fresh = effect_with_state(20, 48_000, &fresh_params, Some(&state));
        let expected = render(&mut fresh, 8192, 2);
        assert!(peak(&expected) > 0.0);
        assert_eq!(render(&mut live, 8192, 2), expected);
        assert_eq!(live.save_state().as_ref(), Some(&state));
    }
}

#[test]
fn chamber_repeated_structural_switches_keep_two_tails_until_reset() {
    let state = user_ir();
    let mut chamber = effect_with_state(20, 48_000, &[(3, 0.0), (6, 1.0), (11, 0.0)], Some(&state));
    let observer = chamber.enable_observation().unwrap();
    for i in 0..8 {
        chamber_block(&mut chamber, &observer, &mut [[0.4, 0.0]]);
        chamber.set_parameter(44, (i % 2) as f32);
        let (scope, _) = wait_for_ir(&mut chamber, &observer);
        assert_eq!(scope[18], if i == 0 { 2.0 } else { 3.0 });
    }
    ALLOCATION_EVENTS.set(Some(0));
    chamber.reset();
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    let mut tail = [[0.0; 2]; 128];
    assert_eq!(chamber_block(&mut chamber, &observer, &mut tail)[18], 1.0);
    assert_eq!(peak(&tail), 0.0);
    assert!(!chamber.needs_stopped_idle_render());
}

#[test]
fn chamber_follows_a_moving_decay_before_the_drag_stops() {
    let mut chamber = effect_with_state(20, 48_000, &[(6, 1.0), (3, 0.0)], Some(&user_ir()));
    let observer = chamber.enable_observation().unwrap();
    let initial = chamber_block(&mut chamber, &observer, &mut [[0.1; 2]; 128]);
    let mut last = initial;
    for step in 1..=2000 {
        chamber.set_parameter(8, 1.0 - step as f32 / 4000.0);
        let scope = chamber_block(&mut chamber, &observer, &mut [[0.1; 2]; 128]);
        assert!(scope[12] <= last[12]);
        last = scope;
        if scope[21] >= initial[21] + 3.0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(last[21] >= initial[21] + 3.0, "no progress during the drag");
    assert!(last[12] < initial[12]);
    chamber.set_parameter(8, 0.25);
    for _ in 0..2000 {
        let scope = chamber_block(&mut chamber, &observer, &mut [[0.0; 2]; 128]);
        if scope[8] == 0.0 {
            assert_eq!(scope[12], 1024.0 / 48_000.0);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the final IR never arrived");
}

#[test]
fn chamber_drag_coalesces_and_newest_ir_reaches_the_existing_observer() {
    let state = user_ir();
    let mut chamber = effect_with_state(20, 48_000, &[(6, 1.0)], Some(&state));
    let observer = chamber.enable_observation().unwrap();
    let mut before = [0.0; 512];
    assert_eq!(observer.read_layer_wave(2, &mut before), 512);
    ALLOCATION_EVENTS.set(Some(0));
    for i in 0..4096 {
        for parameter in [6, 7, 8, 9, 10, 13, 14, 42, 44] {
            chamber.set_parameter(parameter, (i % 73) as f32 / 72.0);
        }
    }
    for (index, value) in [
        (6, 1.0),
        (7, 0.0),
        (8, 1.0),
        (9, 0.0),
        (10, 0.5),
        (13, 1.0),
        (44, 1.0),
    ] {
        chamber.set_parameter(index, value);
    }
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    let (scope, _) = wait_for_ir(&mut chamber, &observer);
    assert_eq!(scope[12], 4096.0 / 48000.0);
    let mut after = [0.0; 512];
    assert_eq!(observer.read_layer_wave(2, &mut after), 512);
    assert_ne!(before, after);
    ALLOCATION_EVENTS.set(Some(0));
    chamber.reset();
    assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
    assert_eq!(
        chamber_block(&mut chamber, &observer, &mut [[0.0; 2]])[18],
        1.0
    );
    chamber.set_parameter(6, 0.0);
    let (builtin, _) = wait_for_ir(&mut chamber, &observer);
    assert_ne!(builtin[9], scope[9]);
    assert_eq!(builtin[16], 1.0);
    assert_eq!(chamber.save_state(), Some(state));
}

#[test]
fn chamber_invalid_user_ir_keeps_previous_audio_and_allows_a_new_selection() {
    let mut malformed = user_ir();
    malformed[24..28].copy_from_slice(&1_u32.to_le_bytes());
    malformed.truncate(32);
    let mut chamber = effect_with_state(20, 48_000, &[], Some(&malformed));
    let observer = chamber.enable_observation().unwrap();
    let before = chamber_block(&mut chamber, &observer, &mut [[0.0; 2]]);
    chamber.set_parameter(6, 1.0);
    let (failed, _) = wait_for_ir(&mut chamber, &observer);
    assert_eq!(failed[21], before[21]);
    assert_eq!(failed[12], before[12]);
    chamber.set_parameter(6, 0.125);
    let (after, _) = wait_for_ir(&mut chamber, &observer);
    assert_eq!(after[21], before[21] + 1.0);
    assert_eq!(chamber.save_state(), Some(malformed));
}

#[test]
fn restores_user_ir_and_reports_wet_only_kernel_delay() {
    let state = user_ir();
    let changes = [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)];
    let mut changes = changes.to_vec();
    let mut zero = effect_with_state(20, 48_000, &changes, Some(&state));
    changes.push((44, 0.0));
    let mut partitioned = effect_with_state(20, 48_000, &changes, Some(&state));
    assert_eq!(zero.save_state().as_deref(), Some(state.as_slice()));
    assert_eq!(zero.latency_frames(), 0);
    assert_eq!(partitioned.latency_frames(), 0);
    assert!(partitioned.supports_parameter(6));
    assert!(partitioned.supports_parameter(11));
    let zero = render(&mut zero, 8192, 0);
    let partitioned = render(&mut partitioned, 8192, 0);
    assert_eq!(peak(&zero[1..64]), 0.0);
    assert!(zero[0][0] > 0.49);
    assert_eq!(peak(&partitioned[1..1024]), 0.0);
    assert!(partitioned[1024][0] > 0.02);
    assert!(zero[3000][0] < -0.03);
    assert!(partitioned[4024][0] < -0.03);
    assert!(
        Effect::prepare_with_state(&json!({"builtinKind":20}), Some(&state[..17]), 48_000, 128)
            .is_err()
    );
    let empty_state = b"CHMB\x01\x00\x00\x00\x00\x00\x00\x00";
    assert!(
        Effect::prepare_with_state(&json!({"builtinKind":20}), Some(empty_state), 48_000, 128)
            .is_ok()
    );
}

#[test]
fn audio_blocks_keep_memory_prepared_during_automation_and_reset() {
    let controls = [(3, 6, 11), (2, 0, 11), (20, 16, 24)];
    for (kind, decay, freeze) in controls {
        let mut device = effect(kind, 48_000, &[]);
        let mut worst = 0.0_f32;
        let mut escapes = 0;
        ALLOCATION_EVENTS.with(|events| events.set(Some(0)));
        for block in 0..128 {
            let mut frames = [[0.0; 2]; 128];
            if !(50..=110).contains(&block) {
                frames[0] = [0.9, -1.2];
                frames[16] = [-0.6, 0.3];
            }
            device.set_parameter(decay, (block % 19) as f32 / 18.0);
            device.set_parameter(freeze, if (50..90).contains(&block) { 1.0 } else { 0.0 });
            device.process(
                &mut frames,
                context(block * 128, if block < 71 { 36.0 } else { 333.0 }),
            );
            escapes += frames
                .iter()
                .flatten()
                .filter(|sample| !sample.is_finite())
                .count();
            worst = worst.max(peak(&frames));
            if block == 106 {
                device.reset();
            }
        }
        let events = ALLOCATION_EVENTS.with(|events| events.take().unwrap());
        assert_eq!(events, 0, "kind {kind}");
        assert_eq!(escapes, 0, "kind {kind}");
        assert!(worst > 0.1 && worst < 10.0, "kind {kind}: {worst}");
    }
}

#[test]
fn delay_and_reverb_actions_clear_pending_tails() {
    for kind in [2, 3] {
        let mut device = effect(kind, 48_000, &[]);
        for action in [0, 1] {
            device.process(&mut [[0.75, 0.0]; 128], context(0, 120.0));
            assert!(device.device_action(action, 0, 0.0));
            let mut dry = [[0.0; 2]; 128];
            for block in 1..256 {
                device.process(&mut dry, context(block * 128, 120.0));
                assert_eq!(peak(&dry), 0.0, "kind {kind} action {action}");
            }
        }
        assert!(!device.device_action(2, 0, 0.0));
    }
}

#[test]
#[ignore = "requires freshly built Nota ea4778c and its device oracle executable"]
fn compares_to_pinned_native_device() {
    let reference =
        std::env::var_os("NDMS_DELAY_ORACLE").expect("set path to the native Nota oracle");
    type OracleCase<'a> = (u32, u32, usize, u8, Overrides<'a>);
    let cases: &[OracleCase<'_>] = &[
        (3, 16_000, TAIL_CAPTURE_FRAMES, 0, TAIL_DELAY),
        (2, 16_000, TAIL_CAPTURE_FRAMES, 0, TAIL_REVERB),
        (3, 48_000, 131_072, 2, &[]),
        (
            3,
            96_000,
            131_072,
            2,
            &[
                (8, 1.0),
                (15, 0.8),
                (16, 0.4),
                (17, 0.7),
                (18, 1.0),
                (21, 0.5),
            ],
        ),
        (2, 48_000, 131_072, 2, &[]),
        (
            2,
            16_000,
            131_072,
            2,
            &[(0, 0.25), (10, 0.67), (12, 0.9), (16, 0.0), (17, 1.0)],
        ),
        (20, 48_000, 131_072, 2, &[]),
        (
            20,
            48_000,
            131_072,
            2,
            &[
                (0, 1.0),
                (2, 0.0),
                (15, 1.0),
                (20, 0.1),
                (21, 1.0),
                (42, 1.0),
            ],
        ),
        (
            20,
            96_000,
            131_072,
            2,
            &[
                (0, 0.0),
                (3, 0.0),
                (6, 0.5625),
                (13, 1.0),
                (14, 0.0),
                (44, 0.0),
            ],
        ),
    ];
    let impulse_cases = [7, 10, 13, 14, 15].map(|index| {
        [
            (0, 0.0),
            (1, 1.0),
            (3, 0.0),
            (6, index as f32 / 16.0),
            (11, 0.0),
        ]
    });
    let impulse_cases = impulse_cases
        .iter()
        .map(|changes| (20, 48_000, 131_072, 2, changes.as_slice()));
    for (kind, rate, count, scenario, changes) in cases.iter().copied().chain(impulse_cases) {
        let mut command = std::process::Command::new(&reference);
        command.args([
            kind.to_string(),
            rate.to_string(),
            count.to_string(),
            scenario.to_string(),
        ]);
        for (index, value) in changes {
            command.args([index.to_string(), value.to_string()]);
        }
        let native = command.output().unwrap();
        assert!(native.status.success());
        assert_eq!(native.stdout.len(), 8 * count);
        let rust = render(&mut effect(kind, rate, changes), count, scenario);
        let mut squared = 0.0_f64;
        let mut energy = 0.0_f64;
        let mut maximum = 0.0_f64;
        for (&actual, bytes) in rust.iter().flatten().zip(native.stdout.chunks_exact(4)) {
            let expected = f32::from_le_bytes(bytes.try_into().unwrap());
            let difference = f64::from(actual) - f64::from(expected);
            squared += difference.powi(2);
            energy += f64::from(expected).powi(2);
            maximum = maximum.max(difference.abs());
        }
        let relative = (squared / energy).sqrt();
        eprintln!(
            "kind {kind}, rate {rate}, overrides {changes:?}: relative RMS {relative:.8e}, max {maximum:.8e}"
        );
        assert!(
            relative < 0.0002 && maximum < 0.0006,
            "kind {kind}, rate {rate}: relative RMS {relative}, max {maximum}"
        );
    }
}

#[test]
fn chamber_ducking_uses_the_detector_at_the_end_of_each_native_chunk() {
    // Chamber.cpp at ea4778c2, scopeRead(S_DuckDb), 48 kHz. The burst arrives
    // late in each block, distinguishing a chunk-level target from sample-by-sample detection.
    for (amount, expected) in [
        (0.0004, [0.0; 3]),
        (0.5, [0.4837095, 0.75303936, 1.5268327]),
        (1.0, [0.6662171, 1.0185096, 2.0412347]),
    ] {
        let mut chamber = effect(20, 48_000, &[(37, amount)]);
        let observer = chamber.enable_observation().unwrap();
        let mut start = 0;
        for (n, reference) in [64, 32, 93].into_iter().zip(expected) {
            let mut block = [[0.0; 2]; 128];
            for frame in &mut block[n - 16..n] {
                frame[0] = 0.95;
            }
            ALLOCATION_EVENTS.with(|events| events.set(Some(0)));
            chamber.process(&mut block[..n], context(start, 120.0));
            assert_eq!(
                ALLOCATION_EVENTS.with(|events| events.replace(None)),
                Some(0)
            );
            let mut scope = [0.0; 22];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            assert!(
                (scope[4] - reference).abs() < 0.0001,
                "amount {amount}, {n} frames, expected {reference} dB, got {} dB",
                scope[4]
            );
            start += n;
        }
    }
}

// Native Chamber.cpp:564–608 measures all source channels, then stores 1, 2, or 4.
#[test]
fn chamber_channel_projection_uses_discarded_inputs_for_the_peak_and_onset() {
    let mut frames = [[0.0; 8]; 64];
    frames[1][0] = 0.00075;
    frames[16][7] = -1.0;
    frames[40][0] = 0.25;
    for n in 1u16..=8 {
        let state = ndms_effects::encode_chamber_ir("IR", &frames, 48_000, n).unwrap();
        let width = match n {
            1 => 1,
            2 | 3 => 2,
            _ => 4,
        };
        let offset = if n == 8 { 8 } else { 0 };
        assert_eq!(&state[22..26], &(width as u32).to_le_bytes());
        assert_eq!(&state[26..30], &((64 - offset) as u32).to_le_bytes());
        assert!(
            state[30..]
                .chunks_exact(4)
                .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
                .eq(frames[offset..]
                    .iter()
                    .flat_map(|f| f[..width].iter().copied()))
        );
    }
    // A discarded-only signal still loads, leaving a silent stereo kernel.
    let state = ndms_effects::encode_chamber_ir("IR", &[[0., 0., 1.]; 8], 48_000, 3).unwrap();
    assert_eq!(&state[30..], &[0; 8 * 2 * 4]);
    assert!(ndms_effects::encode_chamber_ir("IR", &[[0., 0., f32::NAN]; 8], 48_000, 3).is_err());
}
