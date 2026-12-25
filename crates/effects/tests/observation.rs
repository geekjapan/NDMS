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
