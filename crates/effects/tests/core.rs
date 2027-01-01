// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{
    Effect, EqAnnotations, Frame, ParameterInfo, ProcessContext, Sidechain,
    builtin_accepts_sidechain, builtin_id, builtin_is_supported, builtin_parameter_mappable,
    builtin_parameters,
};
use serde_json::{Value, json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static HEAP_OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct TrackedAllocator;

fn track_heap_operation() {
    let _ = HEAP_OPERATIONS.try_with(|operations| {
        if let Some(count) = operations.get() {
            operations.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for TrackedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        track_heap_operation();
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        track_heap_operation();
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: TrackedAllocator = TrackedAllocator;

fn config(kind: u32, changes: &[(usize, f32)]) -> Value {
    let mut params: Vec<_> = builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    for &(index, value) in changes {
        params[index] = value;
    }
    json!({ "builtinKind": kind, "params": params })
}

fn process(effect: &mut Effect, frames: &mut [Frame], block: usize, rate: u32, bpm: f64) {
    for (index, frames) in frames.chunks_mut(block).enumerate() {
        let start = (index * block) as u64;
        effect.process(
            frames,
            ProcessContext {
                start_frame: start,
                beat: start as f64 * bpm / (f64::from(rate) * 60.0),
                bpm,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
}

fn assert_close(a: Frame, b: Frame, tolerance: f32) {
    assert!(
        a.into_iter()
            .zip(b)
            .all(|(a, b)| (a - b).abs() <= tolerance),
        "{a:?} != {b:?}"
    );
}

#[test]
fn authored_mappable_controls_match_prepared_builtin_modes() {
    for kind in (0..31).filter(|&kind| builtin_is_supported(kind)) {
        let mut configs = vec![json!({"builtinKind":kind})];
        match kind {
            0 => configs
                .extend([-1.0, 1.0, 1.49, 1.5, 2.0, 4.0].map(|mode| config(kind, &[(64, mode)]))),
            19 => configs.extend([-2.0, 0.499, 0.5, 2.0].map(|mode| config(kind, &[(24, mode)]))),
            _ => {}
        }
        for device in configs {
            let effect = Effect::prepare(&device, 48_000, 128).unwrap();
            for (index, parameter) in builtin_parameters(kind).unwrap().iter().enumerate() {
                assert_eq!(
                    builtin_parameter_mappable(&device, index),
                    parameter.flags & ParameterInfo::CONFIG == 0
                        && effect.automates_parameter(index as u32),
                    "built-in {kind}, parameter {index} ({})",
                    parameter.name
                );
            }
        }
    }
}

#[test]
fn authored_mappable_controls_reject_invalid_saved_parameters() {
    for params in [
        json!(null),
        json!({}),
        json!([null]),
        json!([1e100]),
        json!(vec![0; 76]),
    ] {
        let device = json!({"builtinKind":0,"params":params});
        assert!(!builtin_parameter_mappable(&device, 57), "{device}");
        assert!(Effect::prepare(&device, 48_000, 128).is_err());
    }
}

#[test]
fn native_metadata_and_manifest_errors() {
    assert_eq!(builtin_id(4), Some("utility"));
    assert!(builtin_is_supported(4));
    assert!(!builtin_is_supported(5));
    assert_eq!(builtin_accepts_sidechain(4), Some(false));
    let utility = builtin_parameters(4).unwrap();
    assert_eq!(
        utility[2],
        ParameterInfo {
            name: "Width",
            minimum: 0.0,
            maximum: 400.0,
            default: 100.0,
            flags: 0
        }
    );
    assert_eq!(
        builtin_parameters(0).unwrap()[64].flags,
        ParameterInfo::CONFIG
    );
    assert_eq!(builtin_parameters(16).unwrap()[10].default, 1.0);
    assert!(builtin_parameters(31).is_none());
    for kind in 0..31 {
        for parameter in builtin_parameters(kind).unwrap() {
            assert!(
                parameter.default.is_finite()
                    && parameter.minimum.is_finite()
                    && parameter.maximum.is_finite()
            );
            assert!(parameter.minimum <= parameter.maximum);
        }
    }
    for invalid in [
        json!({"builtinKind": "utility"}),
        json!({"builtinKind": 4, "params": [1e90]}),
        json!({"builtinKind": 4, "bypassed": 1}),
        json!({"builtinKind": 999}),
    ] {
        assert!(Effect::prepare(&invalid, 48_000, 128).is_err());
    }
    // Utility reads no state. Nota drops it without a check (Device.h:92-93).
    let stated = json!({"builtinKind": 4, "state": "plugin-states/utility.bin"});
    assert!(Effect::prepare(&stated, 48_000, 128).is_ok());
    let mut effect =
        Effect::prepare(&json!({"builtinKind": -1, "bypassed": true}), 48_000, 128).unwrap();
    let mut audio = [[0.13, -0.27]; 16];
    process(&mut effect, &mut audio, 16, 48_000, 120.0);
    assert_eq!(audio, [[0.13, -0.27]; 16]);
}

#[test]
fn utility_polarity_and_true_peak_follow_pinned_reference() {
    let mut effect = Effect::prepare(&config(4, &[(7, 1.0)]), 48_000, 128).unwrap();
    let mut audio = [[1.75, -0.6], [-0.5, 0.3]];
    process(&mut effect, &mut audio, 2, 48_000, 120.0);
    assert_close(audio[0], [-1.75, -0.6], 1e-7);
    assert_close(audio[1], [0.5, 0.3], 1e-7);
    let mut effect = Effect::prepare(&config(4, &[(15, 1.0), (16, -4.0)]), 48_000, 128).unwrap();
    let mut audio = [[0.0; 2]; 768];
    audio[256] = [1.75, -0.6];
    audio[592] = [-0.5, 0.3];
    let input = audio;
    process(&mut effect, &mut audio, 128, 48_000, 120.0);
    assert_eq!(effect.latency_frames(), 16);
    assert!(!effect.supports_parameter(15));
    assert!(audio[..272].iter().all(|frame| *frame == [0.0; 2]));
    assert_close(audio[272], [0.630_957_37, -0.216_328_23], 1e-6);
    assert_close(audio[608], [-0.195_377_71, 0.117_226_63], 1e-6);
    effect.reset();
    let mut other = input;
    process(&mut effect, &mut other, 17, 48_000, 120.0);
    assert_eq!(audio, other);
}

#[test]
fn utility_gain_smoothing_preserves_signed_zero_and_ramps_when_gain_changes() {
    let mut effect = Effect::prepare(&config(4, &[(2, -0.0)]), 48_000, 128).unwrap();
    let mut signed_zero = [[-0.0; 2]; 5];
    process(&mut effect, &mut signed_zero, 2, 48_000, 120.0);
    for frame in signed_zero {
        assert_eq!(
            frame.map(f32::to_bits),
            [0.0_f32.to_bits(), (-0.0_f32).to_bits()]
        );
    }

    let mut effect = Effect::prepare(&config(4, &[]), 48_000, 128).unwrap();
    let mut steady = [[0.25; 2]; 128];
    process(&mut effect, &mut steady, 128, 48_000, 120.0);
    assert_eq!(steady, [[0.25; 2]; 128]);

    effect.set_parameter(0, 6.0);
    let mut ramp = [[0.25; 2]; 128];
    process(&mut effect, &mut ramp, 17, 48_000, 120.0);
    let target = 10.0_f32.powf(6.0 * 0.05);
    let coefficient = (1.0 - (-1.0 / (0.005 * 48_000.0_f64)).exp()) as f32;
    let mut gain = 1.0;
    for frame in ramp {
        gain += (target - gain) * coefficient;
        assert_eq!(frame, [0.25 * gain; 2]);
    }
}

#[test]
fn utility_mute_reaches_exact_zero_across_block_sizes() {
    let rate = 48_000;
    let input = [0.05; 2];
    let tiny = [4.0 * f32::MIN_POSITIVE; 2];
    let config = config(4, &[]);
    let mut whole = Vec::new();
    for block in [128, 17] {
        let mut effect = Effect::prepare(&config, rate, block).unwrap();
        let mut quiet = [tiny; 32];
        process(&mut effect, &mut quiet, block, rate, 120.0);
        assert_eq!(quiet, [tiny; 32]);

        effect.set_parameter(6, 1.0);
        let mut muted = vec![input; 25_000];
        muted[..16].fill(tiny);
        process(&mut effect, &mut muted, block, rate, 120.0);
        let coefficient = (1.0 - (-1.0 / (0.005 * f64::from(rate))).exp()) as f32;
        let mut gain = 1.0;
        for (index, &frame) in muted.iter().enumerate() {
            gain += -gain * coefficient;
            if gain.is_subnormal() {
                break;
            }
            let sample = if index < 16 { tiny[0] } else { input[0] };
            assert_eq!(frame, [sample * gain; 2], "frame {index}");
        }
        assert_eq!(muted[24_999], [0.0; 2], "block size {block}");

        effect.set_parameter(6, 0.0);
        let mut restored = [input; 1024];
        process(&mut effect, &mut restored, block, rate, 120.0);
        assert_eq!(restored[0], [input[0] * coefficient; 2]);
        assert!(restored[1023][0] > 0.98 * input[0]);

        muted.extend(restored);
        if whole.is_empty() {
            whole = muted;
        } else {
            assert_eq!(whole, muted);
        }
    }
}

#[test]
fn utility_gain_match_rejects_silence_and_clamps_both_directions() {
    use ndms_effects::UtilityGain;
    for db in [-70.0, -120.0, f32::NAN, f32::INFINITY] {
        assert_eq!(UtilityGain::measured(db, -10.0), None);
        assert_eq!(UtilityGain::measured(-10.0, db), None);
    }
    assert_eq!(UtilityGain::measured(-69.9, 0.0).unwrap().db(), -24.0);
    assert_eq!(UtilityGain::measured(0.0, -69.9).unwrap().db(), 24.0);
}

#[test]
fn utility_gain_match_uses_the_last_measurement_window() {
    let device = config(4, &[(12, 1.0), (13, -6.0206), (14, 2.0)]);
    let mut effect = Effect::prepare(&device, 48_000, 128).unwrap();
    let mut survey = vec![[0.25; 2]; 9_600];
    process(&mut effect, &mut survey, 128, 48_000, 120.0);
    assert!(effect.device_action(0, 0, 0.0));
    survey.fill([0.25; 2]);
    process(&mut effect, &mut survey, 128, 48_000, 120.0);
    assert_close(survey[9_599], [0.5; 2], 1e-5);
}

#[test]
fn eq_phase_and_quality_match_pinned_impulses_across_partitions() {
    for (mode, quality, latency, verify_frame, expected) in [
        (0.0, 1.0, 0, 256, [1.862_407_1, -0.638_539_6]),
        (1.0, 1.0, 0, 262, [1.150_624_4, -0.394_499_84]),
        (2.0, 0.0, 512, 768, [1.258_076, 0.005_108_523]),
        (2.0, 1.0, 1024, 1280, [1.258_083_1, 0.005_115_719_5]),
        (2.0, 2.0, 2048, 2304, [1.258_086_8, 0.005_119_44]),
        (2.0, 3.0, 4096, 4352, [1.258_087_9, 0.005_120_348]),
    ] {
        let mut changes = vec![
            (13, 14.0),
            (12, 512.0),
            (14, 2.1),
            (64, mode),
            (65, quality),
        ];
        if mode == 2.0 {
            changes.extend([(50, 1.0), (33, -10.0), (54, 2.0)]);
        }
        let mut effect = Effect::prepare(&config(0, &changes), 48_000, 512).unwrap();
        let mut input = vec![[0.0; 2]; 8192];
        input[256] = [1.75, -0.6];
        input[592] = [-0.5, 0.3];
        let mut baseline = input.clone();
        process(&mut effect, &mut baseline, 128, 48_000, 120.0);
        assert_eq!(effect.latency_frames(), latency);
        assert_close(baseline[verify_frame], expected, 3e-6);
        assert!(!effect.supports_parameter(64));
        // Eq.h:113 keeps only Phase Mode and Linear Quality out of live control.
        assert!(effect.supports_parameter(13));
        for size in [17, 512] {
            effect.reset();
            let mut partitioned = input.clone();
            process(&mut effect, &mut partitioned, size, 48_000, 120.0);
            assert_eq!(baseline, partitioned);
        }
    }
}

#[test]
fn flat_eq_keeps_audio_and_observers_exact_across_partitions() {
    let device = json!({"builtinKind": 0});
    let mut reference = Effect::prepare(&device, 48_000, 512).unwrap();
    let mut optimized = Effect::prepare(&device, 48_000, 512).unwrap();
    let key = [[0.0; 2]; 512];
    let mut start = 0;
    for index in 0..35 {
        for effect in [&mut reference, &mut optimized] {
            match index {
                1 => {
                    effect.enable_observation().unwrap();
                }
                30 => effect.set_parameter(13, 7.0),
                32 => effect.set_parameter(57, -2.5),
                _ => {}
            }
        }
        let mut expected: Vec<_> = (0..[512, 137, 11, 79][index % 4])
            .map(|i| {
                let x = (i as f32 * 0.085).sin();
                [x, 0.6 * x]
            })
            .collect();
        if index == 28 {
            expected[3] = [-0.0, f32::from_bits(1)];
        }
        let mut actual = expected.clone();
        let context = ProcessContext {
            start_frame: start,
            beat: start as f64 / 24_000.0,
            bpm: 120.,
            playing: true,
            beats_per_bar: 4.,
            sidechain: None,
        };
        optimized.process(&mut actual, context);
        // A silent external key takes the full filter path without changing the program.
        reference.process(
            &mut expected,
            ProcessContext {
                sidechain: Some(Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
                ..context
            },
        );
        let bits = |frame: &Frame| frame.map(f32::to_bits);
        assert!(actual.iter().map(bits).eq(expected.iter().map(bits)));
        start += actual.len() as u64;
        if matches!(index, 27 | 29 | 34) {
            let mut a = [0.; 4096];
            let mut b = [0.; 4096];
            let n = reference.observer().unwrap().read_scope(&mut a);
            assert!(n > 16);
            assert_eq!(optimized.observer().unwrap().read_scope(&mut b), n);
            for header in [&mut a, &mut b] {
                header[4] = 0.;
                header[9] = 0.;
            }
            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
        }
    }
}

#[test]
fn zero_eq_blocks_keep_meter_time_and_resume_through_band_and_gain_changes() {
    let device = json!({"builtinKind": 0});
    let mut reference = Effect::prepare(&device, 48_000, 512).unwrap();
    let mut optimized = Effect::prepare(&device, 48_000, 512).unwrap();
    for effect in [&mut reference, &mut optimized] {
        effect.enable_observation().unwrap();
    }
    let mut start = 0;
    for index in 0..50 {
        for effect in [&mut reference, &mut optimized] {
            if index == 43 {
                effect.set_parameter(13, 8.0);
                effect.set_parameter(57, -3.0);
            }
            if index == 45 {
                effect.set_parameter(13, -5.0);
            }
        }
        let mut expected = vec![[0.0; 2]; 512 - (index * 19) % 89];
        if index == 42 {
            assert!(start > 16_384);
        }
        if matches!(index, 42 | 43 | 46) {
            expected[0] = [0.75, -0.25];
        }
        let mut actual = expected.clone();
        let key = vec![[0.0; 2]; actual.len()];
        let context = ProcessContext {
            start_frame: start,
            beat: start as f64 / 24_000.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        optimized.process(&mut actual, context);
        reference.process(
            &mut expected,
            ProcessContext {
                sidechain: (index < 42).then_some(Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
                ..context
            },
        );
        let bits = |frame: &Frame| frame.map(f32::to_bits);
        assert!(actual.iter().map(bits).eq(expected.iter().map(bits)));
        if index < 42 {
            let mut expected_header = [0.0; 16];
            let mut actual_header = [0.0; 16];
            assert_eq!(
                reference
                    .observer()
                    .unwrap()
                    .read_scope(&mut expected_header),
                16
            );
            assert_eq!(
                optimized.observer().unwrap().read_scope(&mut actual_header),
                16
            );
            assert_eq!(actual_header[9], 0.0);
            assert_eq!(expected_header[9], 1.0);
            for header in [&mut actual_header, &mut expected_header] {
                // CPU depends on runtime cost. Only the reference has the zero external key.
                header[4] = 0.0;
                header[9] = 0.0;
            }
            assert_eq!(
                actual_header.map(f32::to_bits),
                expected_header.map(f32::to_bits)
            );
        }
        start += actual.len() as u64;
    }
    let mut expected = [0.0; 4096];
    let mut actual = [0.0; 4096];
    let count = reference.observer().unwrap().read_scope(&mut expected);
    assert!(count > 16);
    assert_eq!(optimized.observer().unwrap().read_scope(&mut actual), count);
    actual[4] = 0.0;
    expected[4] = 0.0;
    assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
}

#[test]
fn eq_automation_starts_at_its_first_value_and_glides_from_the_edit() {
    let noise = |frames| -> Vec<Frame> {
        (0..frames)
            .map(|i| {
                [
                    (i * 17 % 113) as f32 / 256.0 - 0.2,
                    (i * 13 % 97) as f32 / 256.0 - 0.2,
                ]
            })
            .collect()
    };
    let play = |eq: &mut Effect, frames| {
        let mut pcm = noise(frames);
        process(eq, &mut pcm, frames, 48_000, 120.0);
        pcm
    };
    // Band 3 gain of EQ-8 and Dynamic EQ-8.
    const GAIN: usize = 13;
    for kind in [0, 13] {
        let mut automated = Effect::prepare(&config(kind, &[]), 48_000, 512).unwrap();
        let mut authored = Effect::prepare(&config(kind, &[(GAIN, -12.0)]), 48_000, 512).unwrap();
        for _ in 0..2 {
            automated.set_parameter(GAIN as u32, -12.0);
            assert_eq!(
                play(&mut automated, 512),
                play(&mut authored, 512),
                "{kind}"
            );
            automated.set_parameter(GAIN as u32, 6.0);
            automated.reset();
            authored.reset();
        }
    }

    // A settled EQ-8 does not run its 16-frame control interval.
    let after = |frames| {
        let mut eq = Effect::prepare(&config(0, &[]), 48_000, 743).unwrap();
        play(&mut eq, frames);
        eq.set_parameter(GAIN as u32, 12.0);
        play(&mut eq, 512)
    };
    assert_eq!(after(743), after(736));
}

#[test]
fn chamber_holds_its_output_gain_for_each_chunk_of_the_native_call() {
    // Dry only, so the input level shows the output gain.
    let mut chamber = Effect::prepare(&config(20, &[(1, 0.0)]), 48_000, 4096).unwrap();
    let mut render = |calls: &[usize]| {
        chamber.reset();
        chamber.set_parameter(39, 0.3);
        let mut pcm = vec![[0.5; 2]; calls.iter().sum()];
        let mut left = pcm.len();
        let mut rest = &mut pcm[..];
        for &call in calls {
            let (now, after) = std::mem::take(&mut rest).split_at_mut(call);
            chamber.set_ramp_frames(left);
            process(&mut chamber, now, call, 48_000, 120.0);
            left -= call;
            rest = after;
        }
        pcm
    };
    let whole = render(&[1000]);
    for (chunk, frames) in whole.chunks(64).enumerate() {
        assert!(
            frames.iter().all(|frame| *frame == frames[0]),
            "chunk {chunk}"
        );
        assert!(
            chunk == 0 || frames[0][0] < whole[chunk * 64 - 1][0],
            "chunk {chunk}"
        );
    }
    assert_eq!(render(&[25, 256, 63, 1, 400, 255]), whole);
}

#[test]
fn legacy_eq3_and_panner_resume_after_silence() {
    let old = config(
        16,
        &[
            (0, 0.12),
            (2, 0.73),
            (4, 1.0),
            (6, 0.37),
            (7, 0.61),
            (9, 0.61),
        ],
    );
    let mut old = old;
    old["params"].as_array_mut().unwrap().truncate(10);
    let mut effect = Effect::prepare(&old, 48_000, 128).unwrap();
    let mut impulse = [[0.0; 2]; 128];
    impulse[0] = [1.75, -0.6];
    process(&mut effect, &mut impulse, 128, 48_000, 120.0);
    assert_close(impulse[0], [2.993_588, -1.026_373], 3e-5);

    let device = config(
        9,
        &[(1, 1.0), (2, 0.75), (4, 0.0), (6, 1.0), (7, 7.0 / 15.0)],
    );
    let mut effect = Effect::prepare(&device, 96_000, 128).unwrap();
    let mut silence = [[0.0; 2]; 128];
    let mut context = ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    };
    effect.process(&mut silence, context);
    assert!(silence.iter().all(|frame| *frame == [0.0; 2]));
    context.start_frame = 128;
    context.beat = 0.25;
    context.bpm = 60.0;
    let mut output = [[0.25, 0.5]; 128];
    effect.process(&mut output, context);
    assert_eq!(output, [[0.25, 0.5]; 128]);
    effect.process(&mut silence, context);
    context.start_frame += 128;
    context.beat = 0.75;
    effect.process(&mut output, context);
    assert_eq!(output, [[0.0; 2]; 128]);
}

#[test]
fn eq_resolves_only_valid_annotation_data() {
    let device = json!({"builtinKind": 0, "state": "plugin-states/eq.bin"});
    let mut bytes = b"NEQ1\x03\x00abc".to_vec();
    bytes.extend([0; 30]);
    let effect = Effect::prepare_with_state(&device, Some(&bytes), 48_000, 128).unwrap();
    assert_eq!(effect.save_state().as_deref(), Some(bytes.as_slice()));
    bytes.pop();
    // Nota keeps the bands before the damage and plays (SlotAnnotationState.h:89-111).
    let damaged = Effect::prepare_with_state(&device, Some(&bytes), 48_000, 128).unwrap();
    assert_eq!(damaged.save_state().as_deref(), Some(bytes.as_slice()));
    assert!(EqAnnotations::parse(Some(&bytes)).is_err());
    assert_eq!(EqAnnotations::readable(Some(&bytes)).labels()[0], "abc");
    assert_eq!(EqAnnotations::readable(Some(b"EQ")).labels(), [""; 8]);
}

#[test]
fn callback_memory_remains_prepared_across_tempo_and_parameter_changes() {
    for (kind, config_params, automated) in [
        (0, &[(13, 14.0), (64, 2.0), (65, 3.0)][..], 57),
        (4, &[(15, 1.0)][..], 0),
        (9, &[(6, 1.0)][..], 1),
        (16, &[(8, 1.0)][..], 0),
    ] {
        let mut effect = Effect::prepare(&config(kind, config_params), 96_000, 128).unwrap();
        let mut audio = [[0.25, -0.5]; 128];
        let mut context = ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        HEAP_OPERATIONS.set(Some(0));
        for block in 0..64 {
            effect.set_parameter(automated, (block % 32) as f32 / 32.0);
            effect.process(&mut audio, context);
            context.start_frame += 128;
            context.beat += context.bpm / 60.0 * 128.0 / 96_000.0;
            if block == 32 {
                effect.reset();
                context.bpm = 145.0;
            }
            audio.fill([0.25, -0.5]);
        }
        assert_eq!(HEAP_OPERATIONS.replace(None), Some(0));
    }
}

#[test]
fn waking_inside_a_call_does_not_allocate() {
    for kind in [1, 7, 9, 13, 18, 20, 21, 23, 24, 25] {
        let mut effect = Effect::prepare(&config(kind, &[]), 48_000, 256).unwrap();
        let mut frame = 0;
        let mut run = |audio: &mut [Frame], left: usize| {
            effect.set_ramp_frames(left);
            effect.process(
                audio,
                ProcessContext {
                    start_frame: frame,
                    beat: frame as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
            frame += audio.len() as u64;
            effect.is_idle()
        };
        HEAP_OPERATIONS.set(Some(0));
        let asleep = (0..400).any(|_| run(&mut [[0.0; 2]; 256], 256));
        for left in [1024, 768, 512] {
            run(&mut [[0.0; 2]; 256], left);
        }
        let mut sound = [[0.25, -0.5]; 256];
        run(&mut sound, 256);
        assert_eq!(HEAP_OPERATIONS.replace(None), Some(0), "kind {kind}");
        // Auto Pan has no tail to wait for.
        assert_eq!(asleep, kind != 9, "kind {kind}");
    }
}
