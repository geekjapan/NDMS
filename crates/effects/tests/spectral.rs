// SPDX-License-Identifier: AGPL-3.0-only
// Shifter transition fixtures adapted from Nota. Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{Effect, ProcessContext, Sidechain};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

#[path = "spectral/fusion_switch.rs"]
mod fusion_switch;

struct AudioAllocator;

thread_local! {
    static PROCESSING: Cell<bool> = const { Cell::new(false) };
    static HEAP_OPS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: AudioAllocator = AudioAllocator;

unsafe impl GlobalAlloc for AudioAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn count_heap_op() {
    if PROCESSING.try_with(Cell::get).unwrap_or(false) {
        let _ = HEAP_OPS.try_with(|count| count.set(count.get() + 1));
    }
}

fn context() -> ProcessContext<'static> {
    ProcessContext {
        start_frame: 0,
        beat: 0.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

fn processor(kind: u32, rate: u32) -> Effect {
    Effect::prepare(&json!({"builtinKind":kind}), rate, 4096).unwrap()
}

// Exact binary fractions shared with the native oracle's synthetic input.
fn signal(len: usize) -> Vec<[f32; 2]> {
    (0..len)
        .map(|i| {
            [
                ((i * 17 % 73) as f32 - 36.0) / 128.0,
                ((i * 13 % 51) as f32 - 25.0) / 128.0,
            ]
        })
        .collect()
}

fn render(effect: &mut Effect, frames: &mut [[f32; 2]], block: usize, rate: u32) {
    HEAP_OPS.set(0);
    PROCESSING.set(true);
    for (index, chunk) in frames.chunks_mut(block).enumerate() {
        let start_frame = (index * block) as u64;
        effect.process(
            chunk,
            ProcessContext {
                start_frame,
                beat: 2.0 * start_frame as f64 / f64::from(rate),
                ..context()
            },
        );
    }
    PROCESSING.set(false);
    assert_eq!(HEAP_OPS.get(), 0);
}

fn compare(a: &[[f32; 2]], b: &[[f32; 2]], tolerance: f32) {
    assert_eq!(a.len(), b.len());
    let error = a
        .iter()
        .flatten()
        .zip(b.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    assert!(a.iter().flatten().all(|v| v.is_finite()));
    assert!(b.iter().flatten().all(|v| v.is_finite()));
    assert!(
        error <= tolerance,
        "peak sample error {error}, tolerance {tolerance}"
    );
}

#[test]
fn lens_is_transparent_with_legacy_settings_and_key() {
    let mut effect = Effect::prepare(
        &json!({"builtinKind":22,"params":[1.0,0.0,0.5]}),
        48_000,
        64,
    )
    .unwrap();
    assert_eq!(effect.parameter_index("Graph"), Some(0));
    assert_eq!(effect.parameter_index("View"), Some(42));
    let original = signal(64);
    let mut audio = original.clone();
    effect.set_parameter(42, 2.0);
    effect.process(
        &mut audio,
        ProcessContext {
            sidechain: Some(Sidechain {
                frames: &original,
                gain_db: 7.0,
                mix: 1.0,
            }),
            ..context()
        },
    );
    assert_eq!(audio, original);
    assert_eq!(effect.latency_frames(), 0);
}

#[test]
fn strata_plays_native_layers_and_records_overdub_without_heap_ops() {
    let mut state = Vec::new();
    for word in [1_i32, 48_000, 4, 1, 1, 0, 0, 0] {
        state.extend_from_slice(&word.to_le_bytes());
    }
    let saved = [[0.0_f32, 0.0], [0.25, -0.25], [0.5, -0.5], [0.75, -0.75]];
    for value in saved.into_iter().flatten() {
        state.extend_from_slice(&value.to_le_bytes());
    }
    let effect =
        |state| Effect::prepare_with_state(&json!({"builtinKind":15}), Some(state), 48_000, 64);
    assert!(effect(&state[..state.len() - 1]).is_err());
    let mut effect = effect(&state).unwrap();
    let observer = effect.enable_observation().unwrap();
    assert_eq!(
        observer.read_strata_layer(0),
        Some((48_000, saved.to_vec()))
    );
    assert!(observer.read_strata_loop(state.len() - 1).is_none());
    assert_eq!(
        observer.read_strata_loop(state.len()).as_ref(),
        Some(&state)
    );
    let mut audio = [[0.0; 2]; 4];
    render(&mut effect, &mut audio, 2, 48_000);
    assert_eq!(audio, [[0.0; 2]; 4]);
    assert!(effect.device_action(2, 0, 0.0));
    render(&mut effect, &mut audio, 3, 48_000);
    assert_eq!(audio, saved);
    effect.set_parameter(3, 0.0);
    assert!(effect.device_action(1, 0, 0.0));
    let mut overdub = [[0.0625; 2]; 4];
    render(&mut effect, &mut overdub, 2, 48_000);
    assert_eq!(
        overdub,
        saved.map(|frame| frame.map(|sample| sample + 0.0625))
    );
    let mut looped = [[0.0; 2]; 4];
    render(&mut effect, &mut looped, 2, 48_000);
    assert_eq!(looped, overdub);
    let blob = effect.save_state().unwrap();
    assert_eq!(observer.read_strata_loop(usize::MAX).as_ref(), Some(&blob));
    assert_eq!(
        observer.read_strata_layer(1),
        Some((48_000, vec![[0.0625; 2]; 4]))
    );
    let mut restored =
        Effect::prepare_with_state(&json!({"builtinKind":15}), Some(&blob), 48_000, 64).unwrap();
    assert_eq!(restored.save_state().unwrap(), blob);
    assert!(restored.device_action(2, 0, 0.0));
    let mut restored_audio = [[0.0; 2]; 4];
    render(&mut restored, &mut restored_audio, 3, 48_000);
    assert_eq!(restored_audio, overdub);
    effect.reset();
    render(&mut effect, &mut looped, 4, 48_000);
    assert_eq!(looped, overdub);
}

#[test]
fn prism_declares_and_applies_lookahead() {
    for rate in [8_000, 48_000, 192_000] {
        let mut effect = processor(21, rate);
        effect.set_parameter(0, 0.0); // disable dynamics
        effect.set_parameter(2, 1.0); // full-range band
        effect.set_parameter(6, 1.0);
        let latency = effect.latency_frames();
        assert_eq!(latency, rate as usize / 100);
        let mut audio = vec![[0.0; 2]; latency + 1];
        audio[0] = [0.25, -0.5];
        render(&mut effect, &mut audio, 17, rate);
        assert!(audio[..latency].iter().all(|x| *x == [0.0; 2]));
        assert_eq!(audio[latency], [0.25, -0.5]);
    }
}

#[test]
fn prism_and_vocoder_keep_state_across_uneven_blocks() {
    for kind in [21, 26] {
        for rate in [8_000, 48_000, 192_000] {
            let mut effect = processor(kind, rate);
            let input = signal(4_096);
            let mut a = input.clone();
            let mut b = input.clone();
            render(&mut effect, &mut a, 128, rate);
            effect.reset();
            render(&mut effect, &mut b, 199, rate);
            compare(&a, &b, 1.0e-6);
            assert_ne!(a, input);
        }
    }
}

#[test]
fn vocoder_track_carrier_without_a_source_is_transparent() {
    let mut effect = processor(26, 48_000);
    effect.set_parameter(8, 1.0);
    let original = signal(256);
    let mut a = original.clone();
    render(&mut effect, &mut a, 71, 48_000);
    assert_eq!(a, original);
    let mut b = original.clone();
    effect.reset();
    effect.process(
        &mut b,
        ProcessContext {
            sidechain: Some(Sidechain {
                frames: &original,
                gain_db: -3.0,
                mix: 1.0,
            }),
            ..context()
        },
    );
    assert_ne!(b, original);
    assert!(b.iter().flatten().all(|value| value.is_finite()));
}

#[test]
fn vocoder_32_band_track_carrier_preserves_stereo_and_metering_without_heap_ops() {
    let input = signal(4_096);
    let left_key: Vec<_> = input.iter().map(|frame| [frame[0], 0.0]).collect();
    let right_key: Vec<_> = input.iter().map(|frame| [0.0, frame[0]]).collect();

    let mut effect = processor(26, 48_000);
    for (index, value) in [(0, 1.0), (2, 1.0), (4, 1.0), (8, 1.0), (11, 0.0)] {
        effect.set_parameter(index, value);
    }
    let observer = effect.enable_observation().unwrap();
    let mut left = input.clone();
    let mut right = input.clone();
    for (output, key, block, expect_carrier_meter) in [
        (&mut left, &left_key, 128, true),
        (&mut right, &right_key, 199, false),
    ] {
        effect.reset();
        HEAP_OPS.set(0);
        PROCESSING.set(true);
        for (frames, key) in output.chunks_mut(block).zip(key.chunks(block)) {
            effect.process(
                frames,
                ProcessContext {
                    sidechain: Some(Sidechain {
                        frames: key,
                        gain_db: -3.0,
                        mix: 1.0,
                    }),
                    ..context()
                },
            );
        }
        PROCESSING.set(false);
        assert_eq!(HEAP_OPS.get(), 0);

        let mut scope = [0.0; 100];
        assert_eq!(observer.read_scope(&mut scope), 100);
        assert_eq!(scope[3], 32.0);
        assert!(scope[4..36].iter().any(|value| *value > 0.0));
        assert_eq!(
            scope[36..68].iter().any(|value| *value > 0.0),
            expect_carrier_meter
        );
        assert_eq!(scope[67], 0.0); // The highest shifted band exceeds Nyquist.
    }
    assert!(left.iter().any(|frame| frame[0].abs() > 1.0e-3));
    assert!(left.iter().all(|frame| frame[1].abs() < 1.0e-7));
    right.iter_mut().for_each(|frame| frame.swap(0, 1));
    compare(&left, &right, 1.0e-6);
}

#[test]
#[ignore = "requires synthetic PCM captured by the pinned Nota native oracle"]
fn matches_pinned_native_waveforms() {
    let reference = std::path::PathBuf::from(std::env::var_os("NDMS_SPECTRAL_NATIVE_PCM").unwrap());
    for (kind, label, tolerance) in [
        (15, "strata", 0.0),
        (21, "prism", 2.0e-5),
        (22, "lens", 0.0),
        (26, "vocoder", 1.0e-6),
        (30, "shifter-0", 2.0e-4),
        (30, "shifter-1", 1.0e-5),
        (30, "shifter-2", 1.0e-5),
        (30, "shifter-3", 1.0e-5),
    ] {
        let bytes = std::fs::read(reference.join(format!("{label}.pcm"))).unwrap();
        let expected: Vec<[f32; 2]> = bytes
            .chunks_exact(8)
            .map(|bytes| {
                [
                    f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    f32::from_le_bytes(bytes[4..].try_into().unwrap()),
                ]
            })
            .collect();
        let mut effect = processor(kind, 48_000);
        if kind == 21 {
            effect.set_parameter(6, 0.6);
        }
        for &(index, value) in shifter_params(label) {
            effect.set_parameter(index, value);
        }
        if kind == 15 {
            effect.set_parameter(3, 0.0);
            assert!(effect.device_action(0, 0, 0.0));
        }
        let mut actual = signal(expected.len());
        if kind == 15 {
            render(&mut effect, &mut actual[..1_024], 128, 48_000);
            assert!(effect.device_action(2, 0, 0.0));
            render(&mut effect, &mut actual[1_024..], 128, 48_000);
        } else {
            render(&mut effect, &mut actual, 128, 48_000);
        }
        compare(&actual, &expected, tolerance);
    }
    compare_fusion(&reference);
}

fn shifter_params(case: &str) -> &'static [(u32, f32)] {
    match case {
        "shifter-0" => &[(1, 0.75), (6, 0.1)],
        "shifter-1" => &[(0, 0.5), (3, 0.65)],
        "shifter-2" => &[(0, 1.0), (3, 0.65), (30, 1.0)],
        "shifter-3" => &[
            (0, 1.0),
            (3, 0.65),
            (7, 1.0),
            (9, 0.1),
            (12, 0.45),
            (18, 0.4),
            (14, 1.0),
            (25, 1.0),
            (29, 0.25),
        ],
        _ => &[],
    }
}

#[test]
fn shifter_pitch_frequency_ring_and_feedback_delay_reset_and_keep_block_state() {
    for case in ["shifter-0", "shifter-1", "shifter-2", "shifter-3"] {
        let mut effect = processor(30, 48000);
        for &(index, value) in shifter_params(case) {
            effect.set_parameter(index, value);
        }
        assert!(effect.supports_parameter(33));
        assert_eq!(effect.latency_frames(), 0);
        let input = signal(4_096);
        let mut a = input.clone();
        let mut b = input.clone();
        render(&mut effect, &mut a, 128, 48000);
        effect.reset();
        render(&mut effect, &mut b, 161, 48000);
        compare(&a, &b, 1.0e-6);
        assert_ne!(a, input);
    }
}

#[test]
fn shifter_wide_envelope_and_drive_transitions_use_current_state() {
    const RATE: u32 = 48_000;
    let tone = |amplitude: f32, frame: usize| {
        [amplitude * (std::f32::consts::TAU * 440.0 * frame as f32 / RATE as f32).sin(); 2]
    };

    let mut wide = processor(30, RATE);
    wide.set_parameter(2, 1.0);
    wide.set_parameter(5, 1.0);
    let mut frames: Vec<_> = (0..36_000).map(|i| tone(0.25, i)).collect();
    render(&mut wide, &mut frames[..24_000], 256, RATE);
    wide.set_parameter(5, 0.0);
    render(&mut wide, &mut frames[24_000..], 256, RATE);
    let peak_step = frames[23_999..]
        .windows(2)
        .map(|pair| (pair[1][1] - pair[0][1]).abs())
        .fold(0.0_f32, f32::max);
    assert!(peak_step < 0.12, "right channel clicked: {peak_step}");

    let mut env = processor(30, RATE);
    for (parameter, value) in [(0, 0.5), (25, 1.0), (27, 0.35), (29, 0.75)] {
        env.set_parameter(parameter, value);
    }
    let mut burst: Vec<_> = (0..9_600).map(|i| tone(0.8, i)).collect();
    render(&mut env, &mut burst, 256, RATE);
    env.set_parameter(25, 0.0);
    render(&mut env, &mut vec![[0.0; 2]; 19_200], 256, RATE);
    env.set_parameter(25, 1.0);
    let mut quiet: Vec<_> = (28_800..48_000).map(|i| tone(0.02, i)).collect();
    render(&mut env, &mut quiet, 256, RATE);
    let magnitude = |hz| {
        let frames = &quiet[2_400..16_800];
        let (re, im) = frames
            .iter()
            .enumerate()
            .fold((0.0, 0.0), |(re, im), (i, frame)| {
                let (sin, cos) =
                    (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(RATE)).sin_cos();
                let x = f64::from(frame[0]);
                (re + x * cos, im + x * sin)
            });
        re.hypot(im) * 2.0 / frames.len() as f64
    };
    let near_base = (430..510).map(magnitude).fold(0.0_f64, f64::max);
    assert!(near_base > 0.005 && near_base > 10.0 * magnitude(2440));

    let mut drive = processor(30, RATE);
    for (parameter, value) in [(0, 1.0), (3, 0.55), (30, 1.0), (31, 0.9)] {
        drive.set_parameter(parameter, value);
    }
    let mut burst: Vec<_> = (0..12_000).map(|i| tone(0.7, i)).collect();
    render(&mut drive, &mut burst, 256, RATE);
    drive.set_parameter(30, 0.0);
    render(&mut drive, &mut vec![[0.0; 2]; 24_000], 256, RATE);
    drive.set_parameter(30, 1.0);
    let mut silence = [[0.0; 2]; 256];
    render(&mut drive, &mut silence, 256, RATE);
    assert!(silence.iter().flatten().all(|sample| sample.abs() < 1.0e-5));
}

fn fusion(mode: usize) -> Effect {
    let p = [
        0.5,
        0.5,
        0.64,
        0.35,
        (mode % 15) as f32 / 14.0,
        (mode / 15) as f32 / 2.0,
        0.65,
        0.5,
        0.5,
        0.35,
        0.45,
        0.6,
        1.0,
        0.0,
        0.45,
        0.9,
        0.7,
        1.0,
        0.75,
        1.0,
        5.0 / 6.0,
        0.0,
        0.0,
        0.3,
        0.7,
        0.0,
        0.0,
        0.0,
        0.0,
        1.0,
        0.6,
        0.0,
        0.0,
        0.0,
        1.0,
        1.0,
        0.5,
        1.0,
        0.0,
    ];
    Effect::prepare(
        &json!({"builtinKind":29,"params":p.as_slice()}),
        48_000,
        4_096,
    )
    .unwrap()
}

fn render_fusion(effect: &mut Effect, frames: &mut [[f32; 2]], block: usize) {
    let key: Vec<_> = (0..frames.len())
        .map(|i| {
            [
                ((i * 15 % 61) as f32 - 30.0) / 128.0,
                ((i * 9 % 47) as f32 - 23.0) / 128.0,
            ]
        })
        .collect();
    HEAP_OPS.set(0);
    PROCESSING.set(true);
    for (block_index, (chunk, key)) in frames.chunks_mut(block).zip(key.chunks(block)).enumerate() {
        effect.process(
            chunk,
            ProcessContext {
                sidechain: Some(Sidechain {
                    frames: key,
                    gain_db: -3.0,
                    mix: 1.0,
                }),
                start_frame: (block_index * block) as u64,
                beat: (block_index * block) as f64 / 24_000.0,
                ..context()
            },
        );
    }
    PROCESSING.set(false);
    assert_eq!(HEAP_OPS.get(), 0);
}

#[test]
fn fusion_shape_modes_are_zero_latency_and_reset_without_dropping_aux() {
    assert_eq!(processor(29, 48_000).latency_frames(), 2048);
    for mode in [4, 5, 19, 20, 34, 35] {
        let mut effect = fusion(mode);
        assert_eq!(effect.latency_frames(), 0);
        assert!(effect.supports_parameter(4));
        assert!(effect.supports_parameter(5));
        let input = signal(1_024);
        let mut a = input.clone();
        let mut b = input.clone();
        render_fusion(&mut effect, &mut a, 128);
        effect.reset();
        render_fusion(&mut effect, &mut b, 173);
        compare(&a, &b, 0.0);
        assert_ne!(a, input);
        effect.reset();
        let mut b = input.clone();
        render(&mut effect, &mut b, 64, 48_000);
        assert_eq!(b, input);
    }
}

#[test]
fn fusion_switch_aligns_short_pulses_and_cancels_warmup_without_losing_time() {
    let mut effect = fusion(4);
    let mut frames = vec![[0.0; 2]; 4096];
    frames[127] = [0.5, -0.25];
    frames[1800] = [-0.75, 0.125];
    frames[2480] = [0.25; 2];
    HEAP_OPS.set(0);
    PROCESSING.set(true);
    effect.process(&mut frames[..64], context());
    effect.set_parameter(4, 3.0 / 14.0);
    effect.process(&mut frames[64..164], context());
    effect.set_parameter(4, 4.0 / 14.0);
    effect.process(&mut frames[164..1024], context());
    effect.set_parameter(4, 3.0 / 14.0);
    effect.set_parameter(5, 1.0);
    effect.process(&mut frames[1024..], context());
    PROCESSING.set(false);
    assert_eq!(HEAP_OPS.get(), 0);
    // Cancel the first alignment after 100 samples. The 50-frame extra
    // delay shrinks by 0.65 per sample and straddles the original pulse.
    assert!((frames[171][0] - 0.10).abs() < 1e-5, "{:?}", frames[171]);
    assert!((frames[172][0] - 0.075).abs() < 1e-5, "{:?}", frames[172]);
    // On the second edit the delay grows by 0.5 until it reaches 1024.
    assert_eq!(frames[2577], [-0.75, 0.125]);
    assert_eq!(frames[3504], [0.25; 2]);
    assert_eq!(effect.latency_frames(), 1024);
    assert!(!effect.has_pending_update());
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn fusion_default_spectral_matches_pinned_native_samples() {
    // Frames 13312..13316 from Nota ea4778c at 48 kHz with the same synthetic AUX.
    let expected = [
        [-0.295_570_34, -0.029_961_765],
        [0.044_225_26, 0.001_491_289_1],
        [0.105_726_94, -0.075_089_7],
        [-0.058_640_257, 0.055_891_003],
    ];
    for block in [128, 227] {
        let mut effect = processor(29, 48_000);
        let mut audio = signal(16_384);
        render_fusion(&mut effect, &mut audio, block);
        assert_eq!(effect.latency_frames(), 2048);
        compare(&audio[13_312..13_316], &expected, 1.0e-6);
    }
}

fn compare_fusion(reference: &std::path::Path) {
    for mode in 0..46 {
        let path = reference.join(format!("fusion-{mode}.pcm"));
        let bytes = std::fs::read(&path).unwrap();
        let expected: Vec<[f32; 2]> = bytes
            .chunks_exact(8)
            .map(|bytes| {
                [
                    f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    f32::from_le_bytes(bytes[4..].try_into().unwrap()),
                ]
            })
            .collect();
        let mut audio = signal(expected.len());
        let mut effect = if mode == 45 {
            processor(29, 48_000)
        } else {
            fusion(mode)
        };
        render_fusion(&mut effect, &mut audio, 128);
        assert!(audio.iter().flatten().all(|x| x.is_finite()));
        let mut peak = 0.0_f32;
        let energy = audio
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .map(|(a, b)| {
                let difference = (a - b).abs();
                peak = peak.max(difference);
                f64::from(difference) * f64::from(difference)
            })
            .sum::<f64>();
        let rms = (energy / (2 * audio.len()) as f64).sqrt();
        let algorithm = mode % 15;
        let (peak_limit, rms_limit) = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            // The pinned ARM64 Apple reference uses the same real FFT backend.
            if mode == 45 {
                (4.0e-5, 1.0e-5)
            } else {
                (7.0e-6, 2.0e-6)
            }
        } else {
            match algorithm {
                0 => (2.0e-4, 6.0e-5),
                // Different FFT backends can choose opposite branches near antipodal phases.
                8 => (2.0e-3, 4.0e-4),
                10 => (2.5e-5, 5.0e-6),
                _ => (7.0e-6, 2.0e-6),
            }
        };
        eprintln!("Fusion {mode}: peak {peak:e}, rms {rms:e}");
        assert!(
            peak <= peak_limit && rms <= rms_limit,
            "Fusion {mode}: peak {peak:e} (limit {peak_limit:e}), rms {rms:e} (limit {rms_limit:e})"
        );
    }
}

#[test]
fn fusion_spectral_modes_preserve_latency_and_hop_state() {
    let input = signal(8_195);
    for (mode, latency) in [
        2048, 2048, 2048, 512, 0, 0, 2048, 1024, 2048, 1024, 2048, 2048, 1024, 512, 2048,
    ]
    .into_iter()
    .enumerate()
    .map(|(mode, latency)| (mode + 15, latency))
    {
        let mut effect = fusion(mode);
        assert_eq!(effect.latency_frames(), latency);
        let mut a = input.clone();
        let mut b = input.clone();
        render_fusion(&mut effect, &mut a, 128);
        effect.reset();
        render_fusion(&mut effect, &mut b, 227);
        compare(&a, &b, 2.0e-6);
        assert_ne!(a, input);
    }
    for rate in [8_000, 48_000, 96_000, 192_000] {
        let mut effect = processor(29, rate);
        let latency = if rate >= 150_000 {
            8192
        } else if rate >= 75_000 {
            4096
        } else {
            2048
        };
        assert_eq!(effect.latency_frames(), latency);
        let mut impulse = vec![[0.0; 2]; latency + 1];
        impulse[0] = [0.25, -0.5];
        render(&mut effect, &mut impulse, 127, rate);
        assert!(impulse[..latency].iter().all(|sample| *sample == [0.0; 2]));
        assert_eq!(impulse[latency], [0.25, -0.5]);
    }
}

#[test]
fn strata_observer_rejects_active_takes_and_aligns_wrapped_partial_overdubs() {
    let mut effect = processor(15, 1000);
    effect.set_parameter(3, 0.0);
    let observer = effect.enable_observation().unwrap();
    assert!(observer.read_strata_loop(usize::MAX).is_none());
    assert!(effect.device_action(0, 0, 0.0));
    let source = [[0.125, -0.25], [0.0, 0.125], [0.0; 2], [0.5; 2]];
    render(&mut effect, &mut source.clone(), 2, 1000);
    assert!(observer.read_strata_loop(usize::MAX).is_none());
    assert!(observer.read_strata_layer(0).is_none());
    let mut wave = [0.0; 2];
    assert_eq!(observer.read_layer_wave(0, &mut wave), 2);
    assert_eq!(wave, [0.1875, 0.5]);
    assert!(effect.device_action(2, 0, 0.0));
    render(&mut effect, &mut [[0.0; 2]; 3], 2, 1000);
    assert_eq!(observer.read_strata_layer(0), Some((1000, source.to_vec())));
    assert!(effect.device_action(1, 0, 0.0));
    render(&mut effect, &mut [[0.25, -0.5], [-0.75, 0.0]], 2, 1000);
    assert!(observer.read_strata_layer(1).is_none());
    let open = observer.read_strata_loop(usize::MAX).unwrap();
    assert_eq!(&open[40..44], &2_i32.to_le_bytes());
    assert!(effect.device_action(3, 0, 0.0));
    render(&mut effect, &mut [[0.0; 2]], 1, 1000);
    assert!(effect.device_action(6, 1, 1.0));
    assert!(effect.device_action(7, 1, -6.0));
    let expected = vec![[-0.75, 0.0], [0.0; 2], [0.0; 2], [0.25, -0.5]];
    assert_eq!(
        observer.read_strata_layer(1),
        Some((1000, expected.clone()))
    );
    let state = observer.read_strata_loop(usize::MAX).unwrap();
    assert_eq!(&state[32..36], &(-6.0_f32).to_le_bytes());
    assert_eq!(&state[36..40], &1_i32.to_le_bytes());
    assert_eq!(
        &state[76..],
        expected
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert!(effect.device_action(4, 0, 0.0));
    render(&mut effect, &mut [[0.0; 2]], 1, 1000);
    assert!(observer.read_strata_layer(1).is_none());
    assert!(effect.device_action(5, 0, 0.0));
    render(&mut effect, &mut [[0.0; 2]], 1, 1000);
    assert_eq!(observer.read_layer_wave(0, &mut wave), 0);
    assert!(observer.read_strata_loop(usize::MAX).is_none());
    assert!(effect.device_action(0, 0, 0.0));
    render(&mut effect, &mut [[0.125; 2]], 1, 1000);
    effect.reset();
    assert_eq!(
        observer.read_strata_layer(0),
        Some((1000, vec![[0.125; 2]]))
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
fn render_portable_spectral_pair(fx: &mut Effect, blocks: usize) -> Vec<[f32; 2]> {
    let mut frames = Vec::new();
    for block in 0..blocks {
        let mut a = [[0.; 2]; 128];
        let mut b = a;
        for j in 0..128 {
            let k = (block * 128 + j) as i32;
            a[j] = [
                (k * 17 % 73 - 36) as f32 / 128.,
                (k * 13 % 51 - 25) as f32 / 128.,
            ];
            b[j] = [
                (k * 15 % 61 - 30) as f32 / 128.,
                (k * 9 % 47 - 23) as f32 / 128.,
            ];
        }
        fx.process(
            &mut a,
            ProcessContext {
                start_frame: block as u64 * 128,
                beat: block as f64 * 128. / 24000.,
                sidechain: Some(Sidechain {
                    frames: &b,
                    gain_db: 0.,
                    mix: 1.,
                }),
                ..context()
            },
        );
        frames.extend(a);
    }
    frames
}

// Portable RealFft reference generated with Nota ea4778c2, Fusion default
// (Spectral, 2048). A sustained input exposes drift in the phase accumulator.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn fusion_spectral_pcm_and_peaks_match_native_after_48_hops() {
    let mut fx = Effect::prepare(&json!({"builtinKind":29}), 48000, 128).unwrap();
    let observer = fx.enable_observation().unwrap();
    let frames = render_portable_spectral_pair(&mut fx, 192);
    for (frame, reference) in [
        (2047, [-0.0023008517, -0.0791016]),
        (4096, [0.18819283, -0.032896023]),
        (8191, [-0.15237433, -0.0764099]),
        (16383, [-0.2088937, -0.13454871]),
        (23442, [-0.25608644, 0.08052012]),
        (24575, [-0.17169921, -0.15934752]),
    ] {
        assert_eq!(frames[frame], reference, "PCM at frame {frame}");
    }
    let mut scope = [0.; 128];
    assert_eq!(observer.read_desktop_scope(&mut scope), 11);
    assert_eq!(&scope[4..6], &[0.495_794_53, 0.251_786_65]);
}

// Cyber fracture preset switched to Spectral / 512, with Morph at 52%.
// The slight offset from centre exercises the directional bias.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn fusion_directional_bias_matches_native_off_centre() {
    let mut fx = Effect::prepare(&json!({"builtinKind":29}), 48_000, 128).unwrap();
    for (index, value) in [
        (4, 10. / 14.),
        (6, 0.68),
        (7, 0.25),
        (2, 0.52),
        (12, 1.),
        (4, 0.),
        (5, 0.),
    ] {
        fx.set_parameter(index, value);
    }
    assert_eq!(
        render_portable_spectral_pair(&mut fx, 64)[5995],
        [0.145_529_6, -0.125_192_1]
    );
}

// Lens.cpp:201-213, 413-441, 471-533. Both K-weighting stages retain
// double precision, and the analyzer uses the packed portable RealFft.
#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
fn lens_peak_and_momentary_loudness_match_portable_native() {
    let mut lens = Effect::prepare(&json!({"builtinKind":22}), 48_000, 128).unwrap();
    let observer = lens.enable_observation().unwrap();
    for block in 0..96 {
        let mut signal = std::array::from_fn::<_, 128, _>(|k| {
            [0.5 * (std::f32::consts::TAU * k as f32 / 128.).sin(); 2]
        });
        lens.process(
            &mut signal,
            ProcessContext {
                start_frame: block * 128,
                ..context()
            },
        );
    }
    let mut scope = [0.; 22];
    assert_eq!(observer.read_desktop_scope(&mut scope), 22);
    assert_eq!(scope[6], -11.737_308);
    let mut lens = Effect::prepare(&json!({"builtinKind":22}), 48_000, 128).unwrap();
    lens.set_parameter(4, 1.);
    let observer = lens.enable_observation().unwrap();
    render_portable_spectral_pair(&mut lens, 192);
    assert_eq!(observer.read_desktop_scope(&mut scope), 22);
    assert_eq!(scope[14], 16_384.);
    assert_eq!(scope[1], -27.528_744);
}
