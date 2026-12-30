// SPDX-License-Identifier: AGPL-3.0-only
// Nota v8 test state adapted from tests/Nota.SmokeTest/Fixtures/racks-v8/effect.bin.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{Frame, PrepareSpec, ProcessContext, Processor, Sidechain};
use ndms_racks::{AudioRack, Chain, Child, MacroMapping, Payload, RackKind, RackState};

const SPEC: PrepareSpec = PrepareSpec {
    sample_rate: 48_000,
    max_block: 128,
};

fn context(start: usize) -> ProcessContext<'static> {
    ProcessContext {
        start_frame: start as u64,
        beat: start as f64 / 24_000.,
        bpm: 120.,
        playing: true,
        beats_per_bar: 4.,
        sidechain: None,
    }
}

fn utility(params: Vec<f32>) -> Child {
    Child {
        kind: 4,
        params,
        ..Child::default()
    }
}

fn render_one(rack: &mut AudioRack, input: Frame) -> Frame {
    let mut out = [input];
    rack.process(&mut out, context(0));
    out[0]
}

#[test]
fn restored_wet_routing_and_macro_selector() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![
        Chain {
            gain: 0.5,
            pan: 0.5,
            velocity: [0, 63],
            ..Chain::default()
        },
        Chain {
            gain: 2.,
            pan: -0.5,
            velocity: [64, 127],
            ..Chain::default()
        },
    ];
    state.dry_wet = 0.75;
    state.volume = 0.5;
    let mut parallel = AudioRack::prepare(&state, SPEC).unwrap();
    assert_eq!([0.96875, 0.6875], render_one(&mut parallel, [1., 1.]));
    state.mode = 1;
    let mut serial = AudioRack::prepare(&state, SPEC).unwrap();
    assert_eq!([0.5, 0.5], render_one(&mut serial, [1., 1.]));

    state.mode = 2;
    state.dry_wet = 1.;
    state.volume = 1.;
    state.mappings.push(MacroMapping {
        macro_index: 0,
        chain: -1,
        device: -3,
        parameter: 0,
        min: 1.,
        max: 0.,
        curve: 1,
    });
    let mut selector = AudioRack::prepare(&state, SPEC).unwrap();
    assert_eq!(selector.parameter_index("macro1"), Some(0));
    assert_eq!([2., 1.], render_one(&mut selector, [1., 1.]));
    selector.set_parameter(0, 0.75);
    assert_eq!([0.25, 0.5], render_one(&mut selector, [1., 1.]));
    state.selector_follow = true;
    let mut selector = AudioRack::prepare(&state, SPEC).unwrap();
    assert_eq!([0.0025, 0.005], render_one(&mut selector, [0.01, 0.01]));
    assert_eq!([2., 1.], render_one(&mut selector, [1., 1.]));
}

#[test]
fn restored_copies_execute_independently_and_reject_nested_effect_racks() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![utility(vec![])],
        ..Chain::default()
    });
    state.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 0,
        min: -24.,
        max: 0.,
        curve: 2,
    });
    state.macro_values[0] = 1.;
    let encoded = state.encode().unwrap();
    let restored = RackState::decode(RackKind::Audio, &encoded).unwrap();
    let mut original = AudioRack::prepare(&restored, SPEC).unwrap();
    let mut copy = AudioRack::prepare(&restored, SPEC).unwrap();
    assert_eq!([0.5, -0.25], render_one(&mut original, [0.5, -0.25]));
    copy.set_parameter(0, 0.);
    let actual = render_one(&mut copy, [0.5, -0.25]);
    let gain = 10f32.powf(-1.2);
    assert!((actual[0] - 0.5 * gain).abs() < 1e-6);
    assert_eq!([0.5, -0.25], render_one(&mut original, [0.5, -0.25]));
    assert!(RackState::decode(RackKind::Audio, &encoded[..encoded.len() - 1]).is_err());
    assert_eq!(encoded, restored.encode().unwrap());

    let mut invalid = RackState::empty(RackKind::Audio);
    invalid.chains.push(Chain {
        effects: vec![Child {
            kind: 5,
            payload: Payload::Rack(Box::new(state)),
            ..Child::default()
        }],
        ..Chain::default()
    });
    assert!(AudioRack::prepare(&invalid, SPEC).is_err());
}

#[test]
fn dry_and_parallel_compensation_cross_blocks_and_reset() {
    let mut limiter = vec![0.; 17];
    limiter[2] = 100.;
    limiter[4] = 120.;
    limiter[13] = -14.;
    limiter[15] = 1.;
    limiter[16] = -1.;
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![
        Chain {
            effects: vec![utility(limiter.clone())],
            ..Chain::default()
        },
        Chain::default(),
    ];
    state.dry_wet = 0.5;
    state.pdc = true;
    let spec = PrepareSpec {
        max_block: 8,
        ..SPEC
    };
    let mut rack = AudioRack::prepare(&state, spec).unwrap();
    assert_eq!(rack.latency_frames(), 16);
    let mut frames = [[0.; 2]; 40];
    frames[0] = [0.2, -0.1];
    rack.process(&mut frames, context(0));
    let direct = ndms_effects::Effect::prepare(
        &serde_json::json!({"builtinKind": 4, "params": limiter}),
        48_000,
        8,
    )
    .unwrap();
    assert_eq!(direct.latency_frames(), 16);
    assert_eq!(frames[0], [0.; 2]);
    assert_eq!(frames[16], [0.3, -0.15]);
    assert_eq!(frames.iter().filter(|&&frame| frame != [0.; 2]).count(), 1);
    let mut impulse = [[0.2, -0.1]];
    rack.process(&mut impulse, context(40));
    rack.reset();
    let mut zeros = [[0.; 2]; 40];
    rack.process(&mut zeros, context(0));
    assert_eq!(zeros, [[0.; 2]; 40]);

    state.pdc = false;
    let rack = AudioRack::prepare(&state, spec).unwrap();
    assert_eq!(rack.latency_frames(), 0);
    assert!(rack.tail_frames() >= 16);
}

/// RackDevice.cpp:378-386. Nota runs plug-ins in its own process. With the switch off only the
/// latency that a plug-in reports stays in the sound, and not the time that a worker adds.
#[test]
fn f1858_the_time_of_a_worker_stays_out_of_the_mix_with_compensation_off() {
    use ndms_racks::{HostedEffect, HostedEffectAddress, RackHosts};
    use std::collections::VecDeque;

    const REPORTED: usize = 5;
    const WORKER: usize = 8;

    struct Late(VecDeque<Frame>);
    impl HostedEffect for Late {
        fn identifier(&self) -> &str {
            "vst2:0000002a"
        }
        fn process(&mut self, frames: &mut [Frame], _: ProcessContext<'_>) {
            for frame in frames {
                self.0.push_back(*frame);
                *frame = self.0.pop_front().unwrap();
            }
        }
        fn latency_frames(&self) -> usize {
            REPORTED + WORKER
        }
        fn pipeline_frames(&self) -> usize {
            WORKER
        }
        fn reset(&mut self) {}
    }

    let child = Child {
        plugin_id: "vst2:0000002a".into(),
        ..Child::default()
    };
    // The frames at which one impulse sounds, and how loud, as Nota counts them.
    let sounds = |plugins: &[usize], mode, pdc| {
        let mut state = RackState::empty(RackKind::Audio);
        state.mode = mode;
        state.pdc = pdc;
        state.dry_wet = 0.5;
        let mut hosts = RackHosts {
            align_workers: true,
            ..Default::default()
        };
        for (chain, &count) in plugins.iter().enumerate() {
            state.chains.push(Chain {
                effects: vec![child.clone(); count],
                ..Chain::default()
            });
            for slot in 0..count {
                let address = HostedEffectAddress {
                    drum: None,
                    chain,
                    slot,
                };
                let late = Late(vec![[0.; 2]; REPORTED + WORKER].into());
                hosts.effects.insert(address, Box::new(late));
            }
        }
        let mut rack = AudioRack::prepare_with_bindings(&state, SPEC, hosts).unwrap();
        let workers = rack.latency_frames() - rack.reported_latency();
        let mut frames = [[0.; 2]; 64];
        frames[0] = [1.; 2];
        rack.process(&mut frames, context(0));
        let heard: Vec<_> = frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| **frame != [0.; 2])
            .map(|(at, frame)| (at - workers, frame[0]))
            .collect();
        (rack.reported_latency(), heard)
    };
    // The dry signal and the empty chain sound at once, the plug-in where it reports.
    assert_eq!(sounds(&[1, 0], 0, false), (0, vec![(0, 1.), (5, 0.5)]));
    assert_eq!(sounds(&[1, 0], 0, true), (5, vec![(5, 1.5)]));
    // Two plug-ins one after the other need two workers.
    assert_eq!(
        sounds(&[2, 1, 0], 0, false),
        (0, vec![(0, 1.), (5, 0.5), (10, 0.5)])
    );
    assert_eq!(sounds(&[1, 1], 1, false), (0, vec![(0, 0.5), (10, 0.5)]));
    assert_eq!(sounds(&[1, 1], 1, true), (10, vec![(10, 1.)]));
}

#[test]
fn sidechain_resolver_selects_one_leaf_and_slices_prepared_chunks() {
    let params = vec![0.55, 0.1, 0., 0., 0., 1., 0.];
    let leaf = Child {
        kind: 7,
        params: params.clone(),
        ..Child::default()
    };
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![leaf.clone(), leaf],
        ..Chain::default()
    });
    let spec = PrepareSpec {
        max_block: 64,
        ..SPEC
    };
    let mut rack = AudioRack::prepare(&state, spec).unwrap();
    let mut actual = [[0.15, -0.11]; 192];
    let key: [Frame; 192] = std::array::from_fn(|i| if i < 64 { [0.; 2] } else { [0.35, -0.3] });
    rack.process_with_sidechains(&mut actual, context(0), |path| {
        (path == [(0, 0)]).then_some(Sidechain {
            frames: &key,
            gain_db: 0.,
            mix: 1.,
        })
    });
    let dto = serde_json::json!({"builtinKind": 7, "params": params});
    let mut first = ndms_effects::Effect::prepare(&dto, 48_000, 64).unwrap();
    let mut second = ndms_effects::Effect::prepare(&dto, 48_000, 64).unwrap();
    let mut expected = [[0.15, -0.11]; 192];
    for (i, frames) in expected.chunks_exact_mut(64).enumerate() {
        let ctx = context(i * 64);
        let sidechain = Some(Sidechain {
            frames: &key[i * 64..(i + 1) * 64],
            gain_db: 0.,
            mix: 1.,
        });
        first.process(frames, ProcessContext { sidechain, ..ctx });
        second.process(frames, ctx);
    }
    assert_eq!(actual, expected);
}

#[test]
fn matches_pinned_nota_using_the_real_v8_blob() {
    let state = RackState::decode(RackKind::Audio, &EFFECT_V8).unwrap();
    assert_eq!(state.version, 8);
    assert_eq!(state.mode, 2);
    assert_eq!(state.chains[0].velocity, [0, 63]);
    assert_eq!(state.chains[1].velocity, [30, 127]);
    assert_eq!(state.macro_names[0], "Tone");
    let oracle = std::env::var_os("NDMS_RACK_NATIVE_PCM").map(|path| std::fs::read(path).unwrap());
    if let Some(bytes) = &oracle {
        assert_eq!(bytes.len(), 3 * 4096 * 8);
    }
    for (mode, expected) in NATIVE_CHECKPOINTS.into_iter().enumerate() {
        let mut state = state.clone();
        state.mode = mode as i32;
        let mut rack = AudioRack::prepare(&state, SPEC).unwrap();
        let mut output = [[0.; 2]; 4096];
        let mut seed = 949_117u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 16) as i32 - 32_768) as f32 / 131_072.
        };
        for (i, frame) in output.iter_mut().enumerate() {
            let stereo = [noise(), noise()];
            *frame = match i {
                0 => [0.8, -0.4],
                512..3584 => stereo,
                _ => [0.; 2],
            };
        }
        for (i, block) in output.chunks_mut(128).enumerate() {
            rack.process(block, context(i * 128));
        }
        if let Some(bytes) = &oracle {
            let first = mode * 4096 * 8;
            let peak_error = output
                .iter()
                .flatten()
                .zip(bytes[first..first + 4096 * 8].chunks_exact(4))
                .map(|(actual, bytes)| {
                    (*actual - f32::from_le_bytes(bytes.try_into().unwrap())).abs()
                })
                .fold(0., f32::max);
            eprintln!("mode {mode}: peak absolute difference {peak_error}");
            assert!(
                peak_error < 1e-5,
                "mode {mode}: peak absolute difference {peak_error}"
            );
        }
        for (frame, want) in [0, 7, 119, 512, 630, 991, 1901, 3087, 3805]
            .into_iter()
            .zip(expected)
        {
            for (actual, expected) in output[frame].into_iter().zip(want) {
                assert!(
                    (actual - expected).abs() < 1e-5,
                    "mode {mode}, frame {frame}: {actual} != {expected}"
                );
            }
        }
    }
}

const EFFECT_V8: [u8; 396] = [
    0x4e, 0x52, 0x4b, 0x31, 0x08, 0x00, 0x00, 0x00, 0xcd, 0xcc, 0xcc, 0x3e, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x66, 0x66, 0x66, 0x3f, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x54, 0x6f, 0x6e, 0x65, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00,
    0x33, 0x33, 0x33, 0x3f, 0x01, 0x9a, 0x99, 0x99, 0x3e, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x40, 0xc1, 0x00, 0x00, 0x40, 0x41, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x80, 0x3f, 0x9a, 0x99, 0x99, 0xbe, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00,
    0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00,
    0x00, 0x11, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc8,
    0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x60, 0xc1, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xbf, 0x33, 0x33, 0x33, 0x3f, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x1e,
    0x00, 0x00, 0x00, 0x7f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x80, 0x3f, 0xcd, 0xcc, 0x4c, 0x3f, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb7, 0x62, 0xdf, 0x3e, 0x6f, 0xf0, 0xe5, 0x3e,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x3f, 0x00, 0x00, 0x80, 0x3f,
];

// Fixed Nota ea4778c2d0b1048340542d955fdaec28642636e7, RackDevice with v8 state.
const NATIVE_CHECKPOINTS: [[[f32; 2]; 9]; 3] = [
    [
        [0.4821276, -0.2031741],
        [0.02847421, -0.01423711],
        [0.006903663, -0.003451831],
        [-0.1323759, 0.04073338],
        [0.02732496, -0.01970114],
        [0.03504538, 0.09933076],
        [-0.03732974, 0.08154336],
        [0.009941883, 0.05604239],
        [0.000739186, 0.0001721136],
    ],
    [
        [0.2227807, -0.1113903],
        [0.01427091, -0.007135457],
        [0.003460027, -0.001730014],
        [-0.06116806, 0.02233207],
        [0.0121981, -0.01114389],
        [0.01642946, 0.0529626],
        [-0.01788382, 0.04480942],
        [0.004424763, 0.03107698],
        [0.0003704706, 8.626116e-05],
    ],
    [
        [0.4821276, -0.2031741],
        [0.02847421, -0.01423711],
        [0.006903663, -0.003451831],
        [-0.1323759, 0.04073338],
        [0.02732496, -0.01970114],
        [0.03504538, 0.09933076],
        [-0.03732974, 0.08154336],
        [0.009941883, 0.05604239],
        [0.000739186, 0.0001721136],
    ],
];

#[test]
fn matches_archived_racks_v8_audio() {
    let state = RackState::decode(RackKind::Audio, &EFFECT_V8).unwrap();
    let mut rack = AudioRack::prepare(
        &state,
        PrepareSpec {
            max_block: 512,
            ..SPEC
        },
    )
    .unwrap();
    let mut output: Vec<Frame> = (0..12_288)
        .map(|i| {
            let sample = [110., 880., 5000.]
                .into_iter()
                .map(|hz| (std::f64::consts::TAU * hz * f64::from(i) / 48_000.).sin() * 0.2)
                .sum::<f64>();
            let pcm = (sample * 32_767.) as i16;
            let fade = (i as f32 / 144.).min(1.);
            [f32::from(pcm) / 32_768. * fade; 2]
        })
        .collect();
    for (i, frames) in output.chunks_exact_mut(512).enumerate() {
        rack.process(frames, context(i * 512));
        for sample in frames.iter_mut().flatten() {
            *sample *= std::f32::consts::FRAC_1_SQRT_2;
        }
    }
    if let Some(path) = std::env::var_os("NDMS_RACK_V8_PCM") {
        let archived = std::fs::read(path).unwrap();
        assert_eq!(archived.len(), output.len() * 8);
        let peak_error = output
            .iter()
            .flatten()
            .zip(archived.chunks_exact(4))
            .map(|(actual, bytes)| (*actual - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
            .fold(0., f32::max);
        eprintln!("archived v8 fixture: peak absolute difference {peak_error}");
        assert!(
            peak_error < 1e-5,
            "archived v8 fixture: peak absolute difference {peak_error}"
        );
    }
    for (i, want) in [1, 60, 143, 192, 280, 991, 5533, 12287]
        .into_iter()
        .zip(ARCHIVED_CHECKPOINTS)
    {
        for (actual, expected) in output[i].into_iter().zip(want) {
            assert!(
                (actual - expected).abs() < 1e-5,
                "archived v8 frame {i}: {actual} != {expected}"
            );
        }
    }
}

// The archived rack smoke-test output including Nota's clip fade and track pan.
const ARCHIVED_CHECKPOINTS: [[f32; 2]; 8] = [
    [0.0004368383, 0.0003681773],
    [0.09107456, 0.07796863],
    [-0.03296084, -0.02740506],
    [0.1046951, 0.1014429],
    [0.1724064, 0.1612621],
    [0.3158755, 0.2776472],
    [0.08909595, 0.08552086],
    [0.1157923, 0.09938244],
];

#[test]
fn hosted_macro_survives_preset_and_remains_dry_without_a_host() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        effects: vec![Child {
            plugin_id: "vst2:0000002A".into(),
            payload: Payload::Bytes(vec![123]),
            ..Child::default()
        }],
        ..Chain::default()
    });
    state.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 1,
        min: 1.0,
        max: 0.0,
        curve: 1,
    });

    assert!(state.apply_macro_with_changes(0, 0.5).unwrap());
    let encoded = state.encode().unwrap();
    let restored = RackState::decode(RackKind::Audio, &encoded).unwrap();
    assert_eq!(restored.macro_values[0], 0.5);
    assert_eq!(
        restored.chains[0].effects[0].payload.bytes(),
        Some(&[123][..])
    );
    assert!(!restored.chains[0].effects[0].bypassed);
    let mut dry = AudioRack::prepare(&restored, SPEC).unwrap();
    assert_eq!(render_one(&mut dry, [0.5, -0.25]), [0.5, -0.25]);
    dry.set_parameter(0, 1.0);
    assert_eq!(render_one(&mut dry, [0.5, -0.25]), [0.5, -0.25]);
}

#[test]
fn observed_chain_peaks_follow_the_mixed_stereo_samples_and_return_to_silence() {
    for mode in [0, 1, 2] {
        let mut state = RackState::empty(RackKind::Audio);
        state.mode = mode;
        state.chains = vec![
            Chain {
                gain: 0.5,
                pan: -1.,
                ..Default::default()
            },
            Chain {
                gain: 0.25,
                pan: 1.,
                ..Default::default()
            },
            Chain {
                mute: true,
                ..Default::default()
            },
        ];
        let mut control = AudioRack::prepare(&state, SPEC).unwrap();
        let mut observed = AudioRack::prepare(&state, SPEC).unwrap();
        let levels = observed.observe();
        for (left, right) in [(1.0_f32, 0.5_f32), (0.25, 1.), (0., 0.)] {
            let mut frames = [[-left, 0.], [0., right]];
            let mut expected = frames;
            control.process(&mut expected, context(0));
            observed.process(&mut frames, context(0));
            assert_eq!(frames, expected);
            let peaks = if mode == 1 {
                let first = left.max(right) * 0.5;
                [first, first * 0.25]
            } else {
                [left * 0.5, right * 0.25]
            };
            assert_eq!(levels.chain_level(0), Some(peaks[0]));
            assert_eq!(levels.chain_level(1), Some(peaks[1]));
            assert_eq!(levels.chain_level(2), Some(0.));
        }
    }
}

#[test]
fn meter_and_transport_actions_reach_only_the_addressed_child() {
    // Nota sends these through RackOps::chainDeviceAction to the opened chain device.
    // The last number is the wall-clock CPU slot, which differs between identical devices.
    for (kind, action, cpu) in [
        (0, 0, Some(4)),
        (8, 0, Some(2)),
        (12, 0, Some(14)),
        (14, 0, Some(21)),
        (14, 1, Some(21)),
        (15, 0, None),
        (16, 0, Some(6)),
        (18, 0, None),
    ] {
        let mut state = RackState::empty(RackKind::Audio);
        state.chains = vec![
            Chain {
                effects: vec![Child {
                    kind,
                    ..Child::default()
                }],
                ..Chain::default()
            };
            2
        ];
        let render = |act: bool| {
            let mut rack = AudioRack::prepare(&state, SPEC).unwrap();
            let readback = rack.observe();
            for block in 0..400 {
                // End on a quieter passage so that held and gated values stay above the live ones.
                let level = if block < 200 { 0.8 } else { 0.1 };
                let mut frames: [Frame; 128] = std::array::from_fn(|i| {
                    let at = (block * 128 + i) as f32;
                    [(at * 0.06).sin() * level; 2]
                });
                if act && block == 399 {
                    let actions = readback
                        .effect_actions(0, 0)
                        .unwrap_or_else(|| panic!("kind {kind} takes no action in a rack"));
                    assert!(
                        actions.enqueue(action, 0, 0.),
                        "kind {kind} action {action}"
                    );
                }
                rack.process(&mut frames, context(block * 128));
            }
            [0, 1].map(|chain| {
                let mut scope = [0.; ndms_effects::EFFECT_SCOPE_CAPACITY];
                let observer = readback.effect(chain, 0).unwrap();
                let count = observer.read_scope(&mut scope);
                assert!(count > 0, "kind {kind}");
                if let Some(cpu) = cpu {
                    scope[cpu] = 0.;
                }
                if kind == 15 {
                    // Strata tags each processor with its own number.
                    scope[34] = 0.;
                }
                (scope, observer.strata_status().map(|s| s.recording))
            })
        };
        let untouched = render(false);
        let acted = render(true);
        assert!(untouched[0] == untouched[1], "kind {kind} starts out equal");
        assert!(
            acted[0] != untouched[0],
            "kind {kind} ignored action {action}"
        );
        assert!(
            acted[1] == untouched[1],
            "kind {kind} action {action} reached its sibling"
        );
    }
}
