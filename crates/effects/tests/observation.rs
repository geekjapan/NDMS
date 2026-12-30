// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{EFFECT_SCOPE_CAPACITY, Effect, Frame, ProcessContext, builtin_parameters};
use serde_json::json;

const RATE: u32 = 48_000;

fn fx(kind: u32, changes: &[(usize, f32)], state: Option<&[u8]>) -> Effect {
    let mut params: Vec<_> = builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|spec| spec.default)
        .collect();
    for &(index, value) in changes {
        params[index] = value;
    }
    Effect::prepare_with_state(
        &json!({"builtinKind":kind,"params":params}),
        state,
        RATE,
        256,
    )
    .unwrap()
}

fn render(
    effect: &mut Effect,
    blocks: usize,
    frequency: f32,
    amplitude: f32,
    start: u64,
) -> [Frame; 256] {
    let mut frames = [[0.0; 2]; 256];
    for block in 0..blocks {
        let start = start + block as u64 * 256;
        for (index, frame) in frames.iter_mut().enumerate() {
            let phase =
                (start + index as u64) as f32 * std::f32::consts::TAU * frequency / RATE as f32;
            *frame = [phase.sin() * amplitude; 2];
        }
        effect.process(
            &mut frames,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    frames
}

#[test]
fn all_native_gain_slots_report_their_own_dsp_quantity() {
    // Observed from native.cpp using Nota ea4778c2d0b1048340542d955fdaec28642636e7.
    for (kind, changes, expected) in [
        (1, &[(0, -60.0), (2, 0.1)][..], 39.3627),
        (7, &[(0, 0.37)][..], 0.37),
        (9, &[(1, 1.0), (2, 0.75), (4, 0.5)][..], 0.0),
        (10, &[][..], 0.543307),
        (11, &[][..], 0.133323),
        (
            13,
            &[(1, 2.0), (2, 440.0), (5, 1.0), (6, -55.0), (7, -20.0)][..],
            -20.0,
        ),
        (14, &[(0, -12.0)][..], 11.0125),
        (17, &[][..], 0.396172),
        (19, &[(0, 1.0), (5, 0.0)][..], 100.0),
        (21, &[(26, 0.1), (27, 0.7)][..], 36.3544),
    ] {
        let mut effect = fx(kind, changes, None);
        let observer = effect.enable_observation().unwrap();
        let amplitude = if kind == 19 { 0.05 } else { 0.9 };
        render(&mut effect, 50, 440.0, amplitude, 0);
        let value = observer.gain_reduction_db();
        assert!(
            (value - expected).abs() < 0.002,
            "kind {kind}: observed {value}, pinned {expected}"
        );
    }
}

#[test]
fn scoped_histories_and_replacement_keep_separate_observers() {
    let mut filter = fx(7, &[(0, 0.34)], None);
    let filter_meter = filter.enable_observation().unwrap();
    let mut scope = [0.0; EFFECT_SCOPE_CAPACITY];
    assert_eq!(filter_meter.read_scope(&mut scope[..5]), 5);
    assert_eq!(filter_meter.read_layer_wave(0, &mut scope), 0);
    render(&mut filter, 12, 440.0, 0.75, 0);
    assert_eq!(filter_meter.read_scope(&mut scope), 6160);
    assert!((scope[0] - 0.34).abs() < 0.001);
    assert_eq!(scope[0], filter_meter.gain_reduction_db());
    assert!(scope[6] > 0.7 && scope[9] == RATE as f32);
    assert!(scope[16..2064].iter().any(|&value| value > 0.1));
    assert!(scope[4112..].iter().any(|&value| value.abs() > 0.5));
    filter.reset();
    assert_eq!(filter_meter.read_scope(&mut scope), 6160);
    assert!(scope[4112..].iter().all(|&value| value == 0.0));

    let mut prism = fx(21, &[(26, 0.1), (27, 0.7)], None);
    let prism_meter = prism.enable_observation().unwrap();
    assert_eq!(prism_meter.read_scope(&mut scope[..19]), 0);
    render(&mut prism, 24, 440.0, 0.9, 0);
    assert_eq!(prism_meter.read_scope(&mut scope), 20);
    assert_eq!(scope[13], RATE as f32);
    assert_eq!(
        prism_meter.gain_reduction_db(),
        scope[..3].iter().copied().fold(0.0, f32::max)
    );
    assert_eq!(prism_meter.read_layer_wave(0, &mut scope[..3000]), 2048);
    assert!(scope[..2048].iter().any(|&sample| sample > 0.8));
    assert_eq!(prism_meter.read_layer_wave(5, &mut scope), 256);
    assert!(scope[..256].iter().any(|&sample| sample > 0.1));

    let mut replacement = fx(21, &[], None);
    let replacement_meter = replacement.enable_observation().unwrap();
    assert_eq!(replacement_meter.read_layer_wave(0, &mut scope[..5]), 5);
    assert_eq!(&scope[..5], &[0.0; 5]);
    assert_eq!(replacement_meter.gain_reduction_db(), 0.0);
    assert!(prism_meter.gain_reduction_db() > 0.0);
}

#[test]
fn stateful_waveform_and_scope_follow_the_loaded_asset() {
    let samples = [0.5_f32, 1.0, 0.25, 0.0];
    let state: Vec<_> = [1_u32, RATE, 2, 1, 1, 0, 1, 0]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .chain(samples.into_iter().flat_map(f32::to_le_bytes))
        .collect();
    let mut strata = fx(15, &[], Some(&state));
    let observer = strata.enable_observation().unwrap();
    let mut scope = [0.0; 35];
    assert_eq!(observer.read_scope(&mut scope[..33]), 30);
    assert_eq!(observer.read_scope(&mut scope), 35);
    assert_eq!(&scope[..9], &[4.0, 1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 0.0, 1.0]);
    assert_eq!(strata.read_layer_wave(0, &mut scope[..2]), 2);
    assert_eq!(&scope[..2], &[0.75, 0.125]);

    let mut ir = b"CHMB\x01\x00\x00\x00\x01\x00\x00\x00".to_vec();
    let name = "Impulse 木";
    ir.extend((name.len() as u32).to_le_bytes());
    ir.extend(name.as_bytes());
    ir.extend((RATE as f32).to_le_bytes());
    ir.extend(1_u32.to_le_bytes());
    ir.extend(32_u32.to_le_bytes());
    ir.extend((0..32).flat_map(|i| {
        (if i == 1 {
            0.75_f32
        } else if i == 17 {
            0.25
        } else {
            0.0
        })
        .to_le_bytes()
    }));
    let loaded = fx(20, &[(6, 1.0)], Some(&ir));
    let cleared = fx(20, &[(6, 1.0)], None);
    assert_eq!(loaded.device_text(2).as_deref(), Some(name));
    assert_eq!(cleared.device_text(2).as_deref(), Some(""));
    assert_eq!(loaded.read_layer_wave(0, &mut scope[..2]), 2);
    assert!((scope[1] - 1.0 / 3.0).abs() < 1e-6);
    assert_eq!(cleared.read_layer_wave(0, &mut scope[..2]), 0);
    assert_eq!(loaded.read_layer_wave(2, &mut scope), 35);
    assert!(scope.contains(&1.0));
    assert_eq!(loaded.read_layer_wave(3, &mut scope), 35);
    assert!(scope.contains(&1.0));
}

#[test]
fn observed_scope_layouts_keep_native_return_lengths() {
    for (kind, length, first, verify) in [
        (0, 1040, 1, 5),
        (1, 6158, 14, 4),
        (2, 5131, 11, 4),
        (3, 5131, 11, 4),
        (4, 784, 1, 33),
        (6, 416, 1, 16),
        (7, 6160, 1, 9),
        (8, 2128, 1, 25),
        (9, 32, 1, 11),
        (10, 1196, 1, 8),
        (11, 352, 1, 15),
        (12, 112, 1, 22),
        (13, 1056, 1, 18),
        (14, 848, 1, 16),
        (15, 35, 6, 32),
        (16, 272, 1, 7),
        (17, 1096, 1, 8),
        (18, 21, 1, 17),
        (19, 416, 1, 10),
        (20, 22, 22, 7),
        (21, 20, 20, 13),
        (22, 22, 22, 18),
        (23, 32, 1, 10),
        (24, 32, 1, 10),
        (25, 32, 1, 14),
        (26, 100, 1, 68),
        (27, 1027, 2, 0),
        (29, 11, 1, 7),
    ] {
        let mut effect = fx(kind, &[], None);
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.0; EFFECT_SCOPE_CAPACITY];
        assert_eq!(
            observer.read_scope(&mut scope[..first - 1]),
            0,
            "kind {kind}"
        );
        assert_eq!(
            observer.read_scope(&mut scope[..first]),
            first,
            "kind {kind}"
        );
        render(&mut effect, 40, 440.0, 0.8, 0);
        assert_eq!(observer.read_scope(&mut scope), length, "kind {kind}");
        assert!(
            scope[..length].iter().all(|value| value.is_finite()),
            "kind {kind}"
        );
        assert!(scope[verify] > 0.0, "kind {kind} slot {verify}: {scope:?}");
    }
}

#[test]
fn opt_in_observation_does_not_allocate_or_free_during_processing() {
    let mut scope = [0.0; EFFECT_SCOPE_CAPACITY];
    for kind in [
        0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26, 27, 29,
    ] {
        let mut effect = fx(kind, &[], None);
        let observer = effect.enable_observation().unwrap();
        observer.read_scope(&mut scope);
        let count = HEAP_OPS.with(|operations| {
            operations.set(Some(0));
            render(&mut effect, 12, 440.0, 0.75, 0);
            if kind == 4 {
                effect.set_parameter(1, 0.3);
                let [left, right] = render(&mut effect, 12, 440.0, 0.75, 12 * 256)[255];
                assert_ne!(left, right);
            }
            effect.reset();
            operations.replace(None).unwrap()
        });
        assert_eq!(count, 0, "kind {kind}");
    }
}

struct TrackedAllocator;

thread_local! {
    static HEAP_OPS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn record_allocation() {
    HEAP_OPS.with(|count| {
        if let Some(value) = count.get() {
            count.set(Some(value + 1));
        }
    });
}

#[global_allocator]
static ALLOCATOR: TrackedAllocator = TrackedAllocator;

unsafe impl std::alloc::GlobalAlloc for TrackedAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        record_allocation();
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        record_allocation();
        unsafe { std::alloc::System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        record_allocation();
        unsafe { std::alloc::System.realloc(ptr, layout, size) }
    }
}

#[test]
fn fusion_contour_reports_current_filter_bank_and_stft_output() {
    let mut contour = [0.0; 64];
    for algorithm in [0.0, 4.0 / 14.0] {
        let mut fusion = fx(29, &[(4, algorithm)], None);
        let observer = fusion.enable_observation().unwrap();
        render(&mut fusion, 40, 440.0, 0.8, 0);
        let mut scope = [0.0; 11];
        assert_eq!(observer.read_scope(&mut scope), 11);
        assert!(scope[0] > 0.7 && scope[4] > 0.7);
        assert_eq!(&scope[2..4], &[0.0; 2]);
        assert_eq!(&scope[6..10], &[0.0, 1.0, 0.0, 0.0]);
        assert!((scope[10] - fusion.latency_frames() as f32 * 1000.0 / RATE as f32).abs() < 1e-5);
        assert_eq!(observer.read_layer_wave(0, &mut contour), 0);
        assert_eq!(observer.read_layer_wave(1, &mut contour), 64);
        assert!(
            contour.iter().any(|&value| value > 0.05),
            "algorithm {algorithm}: {contour:?}"
        );
        assert!(contour.iter().all(|value| (0.0..=1.0).contains(value)));
        fusion.reset();
        assert_eq!(observer.read_layer_wave(1, &mut contour[..7]), 7);
        assert_eq!(&contour[..7], &[0.0; 7]);
    }
}

#[test]
fn eq3_meter_and_window_match_pinned_native() {
    let mut effect = fx(16, &[(10, 1.0)], None);
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.0; 272];
    assert_eq!(observer.read_scope(&mut scope[..16]), 16);
    assert_eq!(scope[7], 0.0);
    render(&mut effect, 50, 440.0, 0.9, 0);
    assert_eq!(observer.read_scope(&mut scope), 272);
    for (index, expected) in [
        (0, -0.91527),
        (1, -0.91535),
        (2, -19.05529),
        (3, -1.78409),
        (4, -37.44705),
        (9, 250.0061),
        (10, 2499.7961),
        (130, -1.00654),
        (131, -1.84473),
        (132, -5.32206),
    ] {
        assert!(
            (scope[index] - expected).abs() < 0.015,
            "slot {index}: {}",
            scope[index]
        );
    }
    assert_eq!(scope[7], 1.0);
    assert_eq!(observer.read_layer_wave(0, &mut scope), 0);
    effect.reset();
    assert_eq!(observer.read_scope(&mut scope), 272);
    assert_eq!(scope[7], 0.0);
    assert_eq!(&scope[..5], &[-120.0; 5]);
    assert!(scope[16..].iter().all(|&point| point == -150.0));
}

#[test]
fn dynamic_eq_preserves_legacy_and_extended_analyzer_reads() {
    let mut effect = fx(
        13,
        &[(1, 2.0), (2, 440.0), (5, 1.0), (6, -55.0), (7, -20.0)],
        None,
    );
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.0; 1056];
    assert_eq!(observer.read_scope(&mut scope[..32]), 32);
    assert_eq!(scope[22], 96.0);
    assert_eq!(scope[18], 0.0);
    render(&mut effect, 50, 440.0, 0.9, 0);
    // The analyzer decays a stationary cursor on wall time. Check the fresh peak first.
    assert_eq!(observer.read_scope(&mut scope), 1056);
    assert_eq!(scope[22], 256.0);
    assert!(scope[32..288].iter().any(|&point| point > -3.0));
    assert!(scope[288..544].iter().any(|&point| point > -30.0));
    assert_eq!(&scope[800..], &[-150.0; 256]);
    render(&mut effect, 1, 440.0, 0.9, 50 * 256);
    assert_eq!(observer.read_scope(&mut scope[..128]), 128);
    assert!((scope[0] + 20.0).abs() < 0.001);
    assert_eq!(scope[18], 1.0);
    assert_eq!(scope[22], 96.0);
    assert!(scope[32..128].iter().any(|&point| point > -30.0));
    assert_eq!(observer.read_layer_wave(0, &mut scope), 0);
}

/// DynamicEq.cpp:176-186.
#[test]
fn a_dynamic_eq_reset_clears_the_peaks_and_the_spectrum_but_no_band() {
    let make = || {
        fx(
            13,
            &[(1, 2.0), (2, 440.0), (5, 1.0), (6, -55.0), (7, -20.0)],
            None,
        )
    };
    let (mut effect, mut reference) = (make(), make());
    let observer = effect.enable_observation().unwrap();
    render(&mut effect, 50, 440.0, 0.9, 0);
    render(&mut reference, 50, 440.0, 0.9, 0);
    let mut before = [0.0; 1056];
    assert_eq!(observer.read_scope(&mut before), 1056);
    assert!(
        before[19] > -1.5 && before[20] > -40.0,
        "{:?}",
        &before[19..21]
    );
    let peak = |scope: &[f32]| scope[32..288].iter().copied().fold(-150.0, f32::max);
    assert!(peak(&before) > -3.0);

    let action = ndms_effects::DeviceAction {
        id: 0,
        index: 0,
        value: 0.0,
    };
    assert!(ndms_effects::accepts_builtin_action(13, action));
    assert!(effect.device_action(0, 0, 0.0));
    assert!(!effect.device_action(1, 0, 0.0));
    let mut after = [0.0; 1056];
    assert_eq!(observer.read_scope(&mut after), 1056);
    assert_eq!(&after[19..21], &[-120.0; 2]);
    assert_eq!(&after[..16], &before[..16]);
    assert_eq!(
        render(&mut effect, 1, 440.0, 0.0, 50 * 256),
        render(&mut reference, 1, 440.0, 0.0, 50 * 256)
    );
    assert_eq!(observer.read_scope(&mut after), 1056);
    assert_eq!(after[19], -120.0);
}

/// AutoShift.cpp:80-105 and 779-782.
#[test]
fn learn_reports_the_key_that_it_sets_once_it_has_heard_enough() {
    for (source, manual) in [(0.0, true), (0.5, false), (1.0, false)] {
        let mut effect = fx(10, &[(8, source), (17, 1.0)], None);
        assert!(effect.device_action(1, 1, 0.0));
        render(&mut effect, 20, 440.0, 0.3, 0);
        assert_eq!(effect.commit_auto_shift_learn(), None);
        assert!(effect.device_action(1, 1, 0.0));
        render(&mut effect, 200, 440.0, 0.3, 20 * 256);
        let key = effect.commit_auto_shift_learn().unwrap();
        assert_eq!(key.key, 9);
        assert!(key.scale == 1 || key.scale == 2);
        assert_eq!(key.manual, manual);
        assert_eq!(effect.commit_auto_shift_learn(), None);
    }
}

#[test]
fn dynamic_eq_action_zero_resets_peaks_and_analysis() {
    // Pinned Nota EqBottomDock.cs:641: action 0 resets Dynamic EQ peaks and spectrum analysis.
    let reset = ndms_effects::DeviceAction {
        id: 0,
        index: 0,
        value: 0.0,
    };
    assert!(ndms_effects::accepts_builtin_action(13, reset));
    assert!(ndms_effects::accepts_live_action(13, reset));

    let mut effect = fx(
        13,
        &[(1, 2.0), (2, 440.0), (5, 1.0), (6, -55.0), (7, -20.0)],
        None,
    );
    let observer = effect.enable_observation().unwrap();
    render(&mut effect, 50, 440.0, 0.9, 0);
    let mut scope = [0.0; 1056];
    assert_eq!(observer.read_scope(&mut scope), 1056);
    assert_eq!(scope[18], 1.0);
    assert!(scope[19] > -20.0 && scope[20] > -20.0);

    // Direct action id 0 clears peaks and analysis.
    assert!(effect.device_action(0, 0, 0.0));
    assert!(!effect.device_action(1, 0, 0.0));
    assert_eq!(observer.read_scope(&mut scope), 1056);
    assert_eq!(scope[18], 0.0);
    assert_eq!(scope[19], -120.0);
    assert_eq!(scope[20], -120.0);

    // Queued rack action id 0 also resets on the next silent block.
    let mut racked = fx(
        13,
        &[(1, 2.0), (2, 440.0), (5, 1.0), (6, -55.0), (7, -20.0)],
        None,
    );
    let racked_observer = racked.enable_observation().unwrap();
    let nested = racked.enable_nested_actions().expect("rack action queue");
    render(&mut racked, 50, 440.0, 0.9, 0);
    assert_eq!(racked_observer.read_scope(&mut scope), 1056);
    assert_eq!(scope[18], 1.0);
    assert!(nested.enqueue(0, 0, 0.0));
    let mut silence = [[0.0; 2]; 256];
    racked.process(
        &mut silence,
        ProcessContext {
            start_frame: 50 * 256,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    assert_eq!(racked_observer.read_scope(&mut scope), 1056);
    assert_eq!(scope[18], 0.0);
    assert_eq!(scope[19], -120.0);
}

#[test]
fn equalizer_spectrum_reads_external_key_without_changing_program_audio() {
    let mut plain = fx(0, &[], None);
    let mut observed = fx(0, &[], None);
    let meter = observed.enable_observation().unwrap();
    let program = [[0.25; 2]; 256];
    let key = std::array::from_fn::<_, 256, _>(|index| {
        [(std::f32::consts::TAU * index as f32 / 64.0).sin() * 0.5; 2]
    });
    for block in 0..40 {
        let hint = ProcessContext {
            start_frame: block * 256,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: Some(ndms_effects::Sidechain {
                frames: &key,
                gain_db: 0.0,
                mix: 1.0,
            }),
        };
        let (mut reference, mut actual) = (program, program);
        plain.process(&mut reference, hint);
        observed.process(&mut actual, hint);
        assert_eq!(actual, reference);
    }
    let mut scope = [0.0; 1040];
    assert_eq!(meter.read_scope(&mut scope), 1040);
    assert_eq!(&scope[8..10], &[1.0; 2]);
    assert!(scope[784..].iter().any(|&point| point > -10.0));
}

#[test]
fn vintage_scope_uses_native_transfer_curve_and_live_wow_history() {
    let mut vintage = fx(8, &[], None);
    let observer = vintage.enable_observation().unwrap();
    let mut scope = [0.0; 2128];
    render(&mut vintage, 50, 440.0, 0.9, 0);
    assert_eq!(observer.read_scope(&mut scope), 2128);
    for (slot, expected) in [
        (0, 0.8999875),
        (5, 288.0),
        (6, 0.5499357),
        (7, 7.000515),
        (8, 7.163578),
        (9, 9.142284),
        (10, 11570.0),
        (11, -45.68636),
        (12, 0.2885624),
        (15, -11.5629),
        (17, -19.44242),
        (19, -26.73328),
    ] {
        assert!(
            (scope[slot] - expected).abs() < 0.02,
            "slot {slot}: {}",
            scope[slot]
        );
    }
    assert!(scope[80..1104].iter().any(|&point| point.abs() > 2.0));
    assert!(scope[1104..].iter().any(|&point| point.abs() > 2.0));
    assert_eq!(observer.read_scope(&mut scope[..47]), 47);
    vintage.reset();
    observer.read_scope(&mut scope);
    assert_eq!(scope[0], 0.0);
    assert!(scope[80..].iter().all(|&point| point == 0.0));
}

#[test]
fn color_scope_reads_actual_dry_and_tuned_spectra() {
    let mut color = fx(27, &[], None);
    let observer = color.enable_observation().unwrap();
    let mut scope = [0.0; 1027];
    let exact_dry_peak = |scope: &[f32]| scope[2..514].iter().copied().fold(0.0, f32::max);
    render(&mut color, 60, 415.3, 0.8, 0);
    assert_eq!(observer.read_scope(&mut scope), 1027);
    assert_eq!(&scope[..2], &[48_000.0, 1024.0]);
    assert!(exact_dry_peak(&scope) > 0.9);
    assert!(scope[514..1026].iter().any(|&point| point > 0.1));
    assert_eq!(scope[1026], 0.0);
    color.reset();
    assert_eq!(observer.read_scope(&mut scope[..1026]), 1026);
    assert!(scope[2..1026].iter().all(|&point| point == 0.0));
}

#[test]
fn device_text_matches_pinned_control_formatters() {
    let cases = [
        (4, &[][..], "Stereo - L/R width 100 % - gain +0.0 dB"),
        (
            6,
            &[][..],
            "Blues - gain 3.0 - bass 5.0 / mid 5.0 @ 650 Hz / treble 5.0 / presence 5.0 - cab Match, dynamic mic 5 cm, on-axis, cap - mix 100 % - out +0.0 dB - OS off",
        ),
        (
            8,
            &[][..],
            "Vinyl - drive 35 % - tone +0.0 - warm - wow 30 % @ 0.55 Hz - flutter 25 % @ 7.0 Hz - noise 30 % - crackle 45 % - wear 20 % - mix 100 % - out +0.0 dB - OS off",
        ),
        (
            12,
            &[][..],
            "Digital - 13.7 bit - rate 1911 Hz (hold 25.1) - drive -0.0 dB - wet 100 % - dither 15 % - post filter 10024 Hz - output +0.0 dB",
        ),
        (
            14,
            &[(0, -12.0)][..],
            "Clean - gain +0.0 dB - ceiling -12.0 dB - release 120 ms - look-ahead 3.0 ms - link 100 % - target -14 LUFS",
        ),
        (
            16,
            &[(10, 1.0)][..],
            "LR4 24 dB/oct - low/mid 250 Hz - mid/high 2.5 kHz | low +0.0 dB | mid +0.0 dB | high +0.0 dB | range isolator -24..+6 dB | output +0.0 dB",
        ),
        (
            17,
            &[][..],
            "serial - amount +10.5 dB - wet 100 % - output +0.0 dB - S1 Tube drive 40 % - S2 off - S3 off - oversampling off",
        ),
    ];
    for (kind, params, expected) in cases {
        let effect = fx(kind, params, None);
        assert_eq!(
            effect.device_text(0).as_deref(),
            Some(expected),
            "kind {kind}"
        );
        assert!(effect.device_text(2).is_some_and(|text| text.len() > 500));
        assert_eq!(effect.device_text(400), None);
    }
}

/// The texts of Nota's own devices with a sidechain from track 7 and without one (ea4778c2).
#[test]
fn texts_name_the_track_that_keys_the_device() {
    let level = "short-term 3 s - auto (slow, glide 6.0 s) - max gain 12 dB - true-peak safe -1.0 dBTP, look-ahead 20 ms";
    let gate = "Gate - threshold -38.0 dB - return 3.0 dB - log 0.05 ms / 15.0 ms / 120 ms - floor -inf - look 1 ms";
    let filter = "key filter 80 Hz...2.5 kHz";
    let dynamic = "| B8 High cut 20000 Hz Q 0.71 | output +0.0 dB";
    let ceiling = "- link 100 %";
    let passes = "- no carrier track (passes through)";
    let cases = [
        (
            7,
            "LP 12 dB/oct - 1.01 kHz - Q 1.95 - mix 100 %".to_owned(),
            "LP 12 dB/oct - 1.01 kHz - Q 1.95 - mix 100 % - sidechain key".to_owned(),
        ),
        (
            13,
            dynamic.to_owned(),
            format!("{dynamic} - sidechain routed"),
        ),
        (
            14,
            format!("{ceiling} - target -14 LUFS"),
            format!("{ceiling} - key from track 7 - target -14 LUFS"),
        ),
        (
            18,
            format!("target -14.0 LUFS - {level}"),
            format!("target = the reference track (7) - {level}"),
        ),
        (
            19,
            format!("{gate} - internal key - {filter}"),
            format!("{gate} - external key - {filter}"),
        ),
        (
            26,
            format!("- mix 100 % {passes}"),
            "- mix 100 %".to_owned(),
        ),
    ];
    for (kind, free, keyed) in cases {
        let mut effect = fx(kind, if kind == 26 { &[(8, 1.0)] } else { &[] }, None);
        for (track, expected) in [(None, &free), (Some(7), &keyed), (None, &free)] {
            effect.set_key_source(track);
            let text = effect.device_text(0).unwrap();
            assert!(text.ends_with(expected.as_str()), "kind {kind}: {text}");
        }
    }
    let mut lens = fx(22, &[], None);
    lens.enable_observation().unwrap();
    for (track, expected) in [(None, "· key none,"), (Some(7), "· key routed, silent,")] {
        lens.set_key_source(track);
        let text = lens.device_text(2).unwrap();
        assert!(text.contains(expected), "{text}");
    }
}

/// AutoFilter.cpp:100-106, Shutter.cpp:555 and the limiters' readings at rest.
#[test]
fn texts_format_the_filter_the_pattern_and_a_resting_limiter_like_nota() {
    let pattern = fx(19, &[(16, 0.5), (24, 1.0)], None);
    let text = pattern.device_text(0).unwrap();
    assert!(text.contains(" %, MIDI retrig ["), "{text}");
    for kind in [4, 18] {
        let mut effect = fx(kind, &[], None);
        let observer = effect.enable_observation().unwrap();
        for block in 0..8 {
            effect.process(
                &mut [[0.0; 2]; 128],
                ProcessContext {
                    start_frame: block * 128,
                    beat: 0.0,
                    bpm: 120.0,
                    playing: false,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
        let text = effect.device_text_observed(1, Some(&observer)).unwrap();
        assert!(text.contains("limiter 0.0 dB"), "{text}");
        assert!(!text.contains("-0.0"), "{text}");
    }
}

#[test]
fn utility_pre_gain_follows_pinned_native_measurements() {
    // Utility::gainMatch, Nota ea4778c2.
    for (mode, expected) in [(0.0, 6.057163), (1.0, 6.020601), (2.0, 9.030899)] {
        let mut effect = fx(4, &[(0, 3.0), (12, 1.0), (13, -6.0206), (14, mode)], None);
        let observer = effect.enable_observation().unwrap();
        render(&mut effect, 600, 1000.0, 0.25, 0);
        let mut scope = [0.0; 48];
        assert_eq!(observer.read_scope(&mut scope), 48);
        let gain = effect.utility_gain_match().unwrap().db();
        assert!((gain - expected).abs() < 0.001, "mode {mode}: {gain}");
        assert!((scope[35] + gain + 6.0206).abs() < 0.001);
        assert!(effect.device_action(1, 0, 0.0));
        assert!(effect.utility_gain_match().is_none());
    }
}

#[test]
fn level_response_and_scales_follow_pinned_native_measurements() {
    // AutoGain::scopeRead, Nota ea4778c2.
    for (scale, input, corrections) in [
        (0.0, -8.324319, [-6.057616, -1.957453]),
        (0.5, -12.93737, [-4.032321, -1.266163]),
        (1.0, -18.3785, [-1.619492, -0.51707]),
    ] {
        for (response, correction) in corrections.into_iter().enumerate() {
            let mut effect = fx(
                18,
                &[(0, 13.0 / 36.0), (1, scale), (4, response as f32)],
                None,
            );
            let observer = effect.enable_observation().unwrap();
            render(&mut effect, 192, 1000.0, 0.1, 0);
            render(&mut effect, 192, 1000.0, 0.4, 192 * 256);
            let mut scope = [0.0; 21];
            assert_eq!(observer.read_scope(&mut scope), 21);
            for (slot, expected) in [
                (3, -23.0),
                (9, input),
                (10, input + correction),
                (12, correction),
                (16, [241.0, 961.0][response]),
                (18, 1.0),
            ] {
                assert!(
                    (scope[slot] - expected).abs() < 0.01,
                    "scale {scale} response {response} slot {slot}: {} vs {expected}",
                    scope[slot]
                );
            }
            assert!(effect.device_action(0, 0, 0.0));
            let (_, reset) = effect.level_measurement().unwrap().values();
            assert!((reset[9] - scope[2]).abs() < 0.001);
        }
    }
}

#[test]
fn ceiling_character_and_release_follow_native_reduction_and_delta_reconstructs_dry() {
    // Nota ea4778c2, Ceiling::scopeRead after 94 loud blocks and 9 quieter ones.
    for (character, reduction, release, peak) in [
        (0., [5.51914, 7.710503], [120., 600.], -6.),
        (1., [4.125401, 7.405519], [78., 390.], -6.),
        (2., [7.187251, 8.060335], [312., 1560.], -7.169251),
    ] {
        for automatic in 0..2 {
            let make = |delta| {
                fx(
                    14,
                    &[
                        (0, -6.),
                        (3, automatic as f32),
                        (4, character),
                        (7, 1.),
                        (8, delta),
                    ],
                    None,
                )
            };
            let run = |effect: &mut Effect| {
                render(effect, 94, 1000., 1.25, 0);
                render(effect, 9, 1000., 0.25, 94 * 256)
            };
            let mut limiter = make(0.);
            let observer = limiter.enable_observation().unwrap();
            let limited = run(&mut limiter);
            let mut scope = [0.; 40];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            for (index, expected) in [
                (2, reduction[automatic]),
                (9, 8.278557),
                (10, peak),
                (16, release[automatic]),
                (22, 144.),
            ] {
                assert!(
                    (scope[index] - expected).abs() < 0.01,
                    "character {character}, auto {automatic}, slot {index}: {} vs {expected}",
                    scope[index]
                );
            }
            let delta = run(&mut make(1.));
            for (i, (wet, difference)) in limited.iter().zip(delta).enumerate() {
                let dry_at = 102 * 256 + i - limiter.latency_frames();
                let dry =
                    (dry_at as f32 * std::f32::consts::TAU * 1000. / RATE as f32).sin() * 0.25;
                for channel in 0..2 {
                    assert!((wet[channel] + difference[channel] - dry).abs() < 1e-6);
                }
            }
        }
    }
}

#[test]
fn ceiling_loudness_reset_restarts_the_window_but_peak_reset_preserves_it() {
    let mut effect = fx(14, &[(10, -23.0)], None);
    let observer = effect.enable_observation().unwrap();
    let read = || {
        let mut scope = [0.0; 848];
        assert_eq!(observer.read_scope(&mut scope), 848);
        scope
    };
    render(&mut effect, 960, 1000.0, 0.1, 0);
    render(&mut effect, 960, 1000.0, 0.4, 960 * 256);
    let before = read();
    // Nota ea4778c2, 1 kHz at 0.1 then 0.4, 960 blocks of 256 frames each.
    for (slot, expected) in [(5, -10.760268), (11, 12.1), (12, 2.80194), (30, 10.2)] {
        assert!(
            (before[slot] - expected).abs() < 0.01,
            "{slot}: {}",
            before[slot]
        );
    }
    assert!((before[12] - (before[10] - before[5])).abs() < 0.001);
    assert!(effect.device_action(0, 0, 0.0));
    render(&mut effect, 1, 1000.0, 0.0, 1920 * 256);
    let peaks = read();
    for i in [3, 4, 5, 11, 30, 31, 32] {
        assert_eq!(peaks[i], before[i]);
    }
    assert!(effect.device_action(1, 0, 0.0));
    render(&mut effect, 1, 1000.0, 0.0, 1921 * 256);
    let reset = read();
    assert_eq!(&reset[3..6], &[-120.0; 3]);
    assert_eq!(&reset[11..13], &[0.0; 2]);
    assert_eq!(&reset[30..33], &[0.0, -120.0, -120.0]);
    assert!(reset[488..].iter().all(|&sample| sample == -120.0));
    render(&mut effect, 73, 1000.0, 0.1, 1922 * 256);
    assert_eq!(read()[5], -120.0);
    render(&mut effect, 1, 1000.0, 0.1, 1995 * 256);
    let resumed = read();
    assert_eq!(resumed[30], 0.4);
    assert!((resumed[5] + 20.0).abs() < 0.2);
}

#[test]
fn final_scope_families_match_pinned_native_meters() {
    for (kind, params, values) in [
        (
            4,
            &[][..],
            &[
                (0, 0.8999875),
                (4, 1.0),
                (5, -1.6446338),
                (7, -3.925452),
                (11, -0.9150643),
                (22, 100.0),
            ][..],
        ),
        (
            12,
            &[][..],
            &[
                (0, -0.9152703),
                (2, -6.221512),
                (6, 1910.7301),
                (8, 13.65),
                (11, 0.4156008),
                (12, -8.326319),
                (22, 1.0),
            ][..],
        ),
        (
            14,
            &[(0, -12.0)][..],
            &[
                (0, -0.9152703),
                (1, -12.0),
                (2, 11.012521),
                (6, -11.995031),
                (13, 0.818333),
                (16, 120.0),
                (19, 1.0),
            ][..],
        ),
    ] {
        let mut effect = fx(kind, params, None);
        let observer = effect.enable_observation().unwrap();
        render(&mut effect, 50, 440.0, 0.9, 0);
        let mut data = [0.0; 848];
        observer.read_scope(&mut data);
        for &(slot, expected) in values {
            assert!(
                (data[slot] - expected).abs() < 0.035,
                "kind {kind} slot {slot}: {} vs {expected}",
                data[slot]
            );
        }
        if kind == 4 {
            assert_eq!(observer.read_scope(&mut data[..687]), 528);
            assert_eq!(observer.read_scope(&mut data[..688]), 688);
        }
    }
}

#[test]
fn lens_trace_keeps_pass_through_pcm_and_captures_key_with_trigger() {
    let mut lens = fx(22, &[(15, 1.0 / 3.0)], None);
    let observer = lens.enable_observation().unwrap();
    let mut expected = [[0.0; 2]; 256];
    for (i, frame) in expected.iter_mut().enumerate() {
        *frame = [0.8 * (std::f32::consts::TAU * i as f32 / 64.0).sin(); 2];
    }
    let key = [[0.25; 2]; 256];
    for block in 0..8 {
        let mut pcm = expected;
        lens.process(
            &mut pcm,
            ProcessContext {
                start_frame: block * 256,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: Some(ndms_effects::Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
            },
        );
        assert_eq!(pcm, expected);
    }
    let mut raw = [0.0; 512];
    let count = observer.read_layer_wave(3, &mut raw);
    assert_eq!(count, 77);
    assert!(raw[..count].iter().any(|&value| value > 0.7));
    assert_eq!(observer.read_layer_wave(2, &mut raw), 512);
    assert!(raw.contains(&0.8));
    assert_eq!(observer.read_layer_wave(5, &mut raw), 512);
    assert_eq!(raw, [0.25; 512]);
    assert_eq!(observer.read_layer_wave(0, &mut raw), 512);
    assert!(raw.iter().any(|&db| db > -30.0));
    assert_eq!(observer.read_layer_wave(1, &mut raw), 512);
    assert!(raw.iter().any(|&db| db > -30.0));
    assert_eq!(observer.read_layer_wave(4, &mut raw), 256);
    assert_eq!(observer.read_layer_wave(-1, &mut raw), 0);
    assert!(raw[..256].iter().any(|&level| level > 0.5));
}

#[test]
fn f2433_lens_reports_the_size_bin_width_and_span_of_its_fft() {
    for (choice, size) in [512.0, 2048.0, 4096.0, 16384.0].into_iter().enumerate() {
        let mut lens = fx(22, &[(4, choice as f32 / 3.0)], None);
        let observer = lens.enable_observation().unwrap();
        lens.process(
            &mut [[0.5; 2]; 256],
            ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        let mut scope = [0.0; 22];
        assert_eq!(observer.read_scope(&mut scope), 22);
        assert_eq!(
            scope[13..16],
            [48_000.0 / size, size, size * 1000.0 / 48_000.0]
        );
    }
}

#[test]
fn lens_main_and_key_reads_share_the_triggered_window() {
    let mut lens = fx(22, &[(36, 0.0)], None);
    let observer = lens.enable_observation().unwrap();
    for block in 0..8 {
        let start = block * 256;
        let mut main: [Frame; 256] = std::array::from_fn(|offset| {
            let sample = (start as usize + offset) as f32;
            let phase = sample * std::f32::consts::TAU * 220.0 / RATE as f32;
            [phase.sin() * (0.25 + sample / 8192.0); 2]
        });
        let key = main.map(|frame| frame.map(|sample| sample * 0.5));
        lens.process(
            &mut main,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: Some(ndms_effects::Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
            },
        );
    }
    let mut main = [0.0; 512];
    let mut key = [0.0; 512];
    assert_eq!(observer.read_layer_wave(2, &mut main), 512);
    assert_eq!(observer.read_layer_wave(5, &mut key), 512);
    assert!(main.iter().any(|sample| *sample > 0.25));
    assert_eq!(main.map(|sample| sample * 0.5), key);
}

#[test]
fn lens_beat_scope_preserves_passes_and_drops_history_across_a_seek() {
    let mut lens = fx(22, &[(37, 1.0), (38, 0.0)], None);
    let observer = lens.enable_observation().unwrap();
    render(&mut lens, 50, 440.0, 0.9, 0);
    let mut scope = [0.0; 5128];
    assert_eq!(observer.read_layer_wave(6, &mut scope), 5128);
    assert_eq!(scope[0], 1.0);
    assert!((scope[1] - 0.133_333_3).abs() < 0.0001);
    assert_eq!(&scope[2..7], &[120.0, 4.0, 0.25, 0.5, 0.0]);
    assert!(
        scope[8..]
            .chunks_exact(5)
            .any(|column| column[4] == 0.0 && column[1] > 0.8)
    );
    assert!(
        scope[8..]
            .chunks_exact(5)
            .any(|column| column[4] == 1.0 && column[1] > 0.8)
    );
    render(&mut lens, 1, 440.0, 0.9, 240_000);
    observer.read_layer_wave(6, &mut scope);
    assert_eq!(scope[5], 10.0);
    assert!(scope[8..].chunks_exact(5).all(|column| column[4] != 1.0));
    assert!(scope[8..].chunks_exact(5).any(|column| column[4].is_nan()));

    let mut stopped = [[0.3; 2]; 256];
    lens.process(
        &mut stopped,
        ProcessContext {
            start_frame: 240_256,
            beat: 10.0 + 256.0 / 24_000.0,
            bpm: 120.0,
            playing: false,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    observer.read_layer_wave(6, &mut scope);
    assert_eq!(&scope[..2], &[0.0, 1.0]);
}

#[test]
fn orbit_preview_shares_the_playing_scope_window() {
    let params = [1.0, 1.0, 1.0, 0.0, 0.5, 1.0, 0.0, 0.0, 0.0];
    let mut orbit =
        Effect::prepare_with_state(&json!({"builtinKind":9,"params":params}), None, RATE, 256)
            .unwrap();
    let observer = orbit.enable_observation().unwrap();
    render(&mut orbit, 1, 440.0, 0.75, 4_000);
    let live = observer.lfo_readback().unwrap();
    assert!(live.cycle > 1);
    let mut scope = [0.0; 32];
    assert_eq!(observer.read_scope(&mut scope), 32);
    let (mut left, mut right) = ([0.0; 129], [0.0; 129]);
    assert_eq!(
        ndms_effects::orbit_lfo_preview(&params, Some(live), &mut left, &mut right),
        Some(scope[6])
    );
    assert!((left[0] - (1.0 + scope[13]) * 0.5).abs() < 1e-6);
    assert_eq!(left[0], right[0]);
    assert_eq!(left[64], right[32]);
    assert_ne!(left[0], left[64]);
}

#[test]
fn auto_filter_readback_pairs_the_held_value_with_its_retrigger() {
    let mut filter = fx(
        7,
        &[(9, 1.0), (10, 1.0), (11, 1.0), (19, 1.0), (25, 1.0)],
        None,
    );
    let observer = filter.enable_observation().unwrap();
    assert!(observer.lfo_readback().is_none());
    render(&mut filter, 8, 440.0, 0.0, 0);
    let before = observer.lfo_readback().unwrap();
    assert!(before.cycle > 0);
    assert!(filter.device_action(0, 0, 0.0));
    render(&mut filter, 1, 440.0, 0.0, 2048);
    let after = observer.lfo_readback().unwrap();
    assert_eq!(after.cycle, 0);
    assert_eq!(after.epoch, before.epoch + 1);
    assert_eq!(
        after.value,
        ndms_effects::auto_filter_sample_hold(after.cycle, after.epoch)
    );
    assert_ne!(after.value, before.value);
    filter.reset();
    assert!(observer.lfo_readback().is_none());
}

/// An edit right after a stop hands the running device over, so its meters still have to fall.
#[test]
fn a_device_that_plays_on_through_an_edit_lets_its_meters_fall() {
    for kind in [7, 13, 14] {
        for prepared in [false, true] {
            let (mut old, mut next) = (fx(kind, &[], None), fx(kind, &[], None));
            old.enable_observation().unwrap();
            next.enable_observation().unwrap();
            render(&mut old, 50, 440.0, 0.9, 0);
            assert!(old.needs_stopped_idle_render() && !next.needs_stopped_idle_render());
            if prepared {
                next.continue_with_prepared_observation_from(&mut old);
            } else {
                next.continue_observed_runtime_from(&mut old);
            }
            assert!(next.needs_stopped_idle_render(), "{kind} {prepared}");
        }
    }
}
