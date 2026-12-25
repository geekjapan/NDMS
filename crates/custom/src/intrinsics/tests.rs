// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn tests_call<const IN: usize, const OUT: usize>(
    name: &str,
    input: [f64; IN],
    state: &mut [f64],
    context: &mut IntrinsicContext<'_>,
) -> [f64; OUT] {
    let intrinsic = find_by_name(name).unwrap();
    let mut output = [0.0; OUT];
    assert!(intrinsic.call(&input, &mut output, state, context));
    output
}

#[test]
fn pinned_ordinals_defaults_and_call_bounds() {
    assert_eq!(all().len(), 38);
    for (ordinal, intrinsic) in all().iter().enumerate() {
        assert_eq!(intrinsic.id as usize, ordinal);
        assert!(intrinsic.args.len() <= MAX_INPUTS);
        assert!(usize::from(intrinsic.outputs) <= MAX_OUTPUTS);
        assert!(intrinsic.cost > 0);
    }
    assert_eq!(find(9).unwrap().name, "lowpass");
    assert_eq!(find(16).unwrap().name, "phasor");
    assert_eq!(find(27).unwrap().name, "spin");
    assert_eq!(find(33).unwrap().name, "samplePlay");
    assert!(find(38).is_none());
    let sample = find(34).unwrap();
    assert_eq!(sample.rate, Rate::Sample);
    assert_eq!(sample.required(), 1);
    assert_eq!(sample.args[1].default, Some(1.0));
    assert_eq!(
        [sample.outputs, sample.state as u8, sample.cost as u8],
        [2, 1, 10]
    );

    let mut ctx = IntrinsicContext::default();
    let mut outputs = [19.0; 2];
    let mut state = [12.0; 1];
    assert!(!sample.call(&[0.0, 1.0, 0.0], &mut outputs[..1], &mut state, &mut ctx));
    assert!(!sample.call(&[0.0, 1.0], &mut outputs, &mut state, &mut ctx));
    assert!(!sample.call(&[0.0, 1.0, 0.0], &mut outputs, &mut [], &mut ctx));
    assert_eq!(outputs, [19.0; 2]);
    assert_eq!(state, [12.0]);
    let spin = find(27).unwrap();
    assert!(spin.test_only && !spin.is_supported());
    assert!(!spin.call(&[1e10], &mut outputs, &mut [], &mut ctx));

    assert_eq!(tests_call("midiToHz", [69.0], &mut [], &mut ctx), [440.0]);
    assert_eq!(
        tests_call("mix", [1.0, -1.0, 0.25], &mut [], &mut ctx),
        [0.5]
    );
    assert_eq!(tests_call("gainToDb", [0.0], &mut [], &mut ctx), [-120.0]);
}

#[test]
fn filter_family_shares_pinned_svf_order_and_state() {
    let mut context = IntrinsicContext::default();
    let mut svf_state = [0.0; 2];
    let mut states = [[0.0; 2]; 3];
    let q = find_by_name("svf").unwrap().args[2].default.unwrap();
    for tick in 0..65 {
        let input = [if tick == 0 { 1.0 } else { 0.0 }, 1200.0, q];
        let [low, band, high] = tests_call("svf", input, &mut svf_state, &mut context);
        assert_eq!(
            tests_call("lowpass", input, &mut states[0], &mut context),
            [low]
        );
        assert_eq!(
            tests_call("bandpass", input, &mut states[1], &mut context),
            [band]
        );
        assert_eq!(
            tests_call("highpass", input, &mut states[2], &mut context),
            [high]
        );
        if tick == 0 {
            assert!((low - 0.005_542_711_916_075_983).abs() < 1e-15);
        }
    }
    assert_eq!(states, [svf_state; 3]);
}

#[test]
fn voice_sample_interpolation_and_loop_are_bounded() {
    let data = [0.0, 0.25, 0.5, 1.0, -1.0, -0.5, -0.25, 0.0];
    let stereo = SampleView {
        data: &data,
        frames: 4,
        channels: 2,
        sample_rate: 24_000.0,
    };
    let malformed = SampleView {
        frames: usize::MAX,
        ..stereo
    };
    let views = [stereo, malformed];
    let mut context = IntrinsicContext {
        samples: &views,
        ..IntrinsicContext::default()
    };
    assert_eq!(
        tests_call("sampleRead", [0.0, 1.5, 1.0], &mut [], &mut context),
        [-0.375]
    );
    assert_eq!(
        tests_call("sampleLength", [0.0], &mut [], &mut context),
        [4.0]
    );
    assert_eq!(
        tests_call("sampleRate", [0.0], &mut [], &mut context),
        [24_000.0]
    );
    assert_eq!(
        tests_call("sampleLength", [1.0], &mut [], &mut context),
        [0.0]
    );
    let mut state = [0.0];
    assert_eq!(
        tests_call("samplePlay2", [0.0, 1.0, 1.0], &mut state, &mut context),
        [0.0, -1.0]
    );
    assert_eq!(
        tests_call("samplePlay2", [0.0, 1.0, 1.0], &mut state, &mut context),
        [0.125, -0.75]
    );
    state[0] = 4.0;
    assert_eq!(
        tests_call("samplePlay2", [0.0, 1.0, 1.0], &mut state, &mut context),
        [0.0, -1.0]
    );
    assert_eq!(state, [0.5]);
}

#[test]
fn events_preserve_deterministic_call_site_state_and_taps() {
    let mut written = [0.0_f32; MAX_TAPS as usize];
    let mut write = |tap: i32, value: f32| written[tap as usize] = value;
    let mut context = IntrinsicContext {
        tap_write: Some(&mut write),
        ..IntrinsicContext::default()
    };
    assert_eq!(
        tests_call("quantize", [61.0, 0.0, 0.0], &mut [], &mut context),
        [60.0]
    );
    assert_eq!(
        tests_call("chordNote", [60.0, 0.0, -1.0], &mut [], &mut context),
        [60.0]
    );
    let mut state = [0.0];
    for expected in [0.0, 1.0, 2.0, 0.0] {
        assert_eq!(
            tests_call("counter", [3.0], &mut state, &mut context),
            [expected]
        );
    }
    let mut state = [[0.0], [0.0]];
    for _ in 0..16 {
        let a: [f64; 1] = tests_call("random", [42.0], &mut state[0], &mut context);
        let b: [f64; 1] = tests_call("random", [42.0], &mut state[1], &mut context);
        assert_eq!(a, b);
        assert!((0.0..1.0).contains(&a[0]));
    }
    assert_eq!(
        tests_call("meter", [0.5, 1.0], &mut [], &mut context),
        [0.5]
    );
    assert_eq!(
        tests_call("scope", [1.2, 8.0], &mut [], &mut context),
        [1.2]
    );
    assert_eq!(written, [0.0, 0.5, 0.0, 0.0]);
}
