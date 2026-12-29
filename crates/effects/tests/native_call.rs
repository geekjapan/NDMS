// SPDX-License-Identifier: AGPL-3.0-only

//! Nota runs a device once for each call, which can be longer than a span of this engine.
//! A device must sound the same whether it gets the call whole or in spans.

use ndms_effects::{
    Effect, Frame, ProcessContext, Sidechain, builtin_accepts_sidechain, builtin_is_supported,
    builtin_parameters,
};
use serde_json::json;

const RATE: u32 = 48_000;
const CALL: usize = 4096;

fn random(seed: &mut u64) -> f32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 40) as f32 / (1 << 24) as f32
}

fn noise(mut seed: u64) -> Vec<Frame> {
    (0..CALL * 16)
        .map(|_| [random(&mut seed) - 0.5, random(&mut seed) - 0.5])
        .collect()
}

/// Sound begins and ends inside calls. The long silence puts the devices to sleep.
fn bursts(seed: u64) -> Vec<Frame> {
    let mut frames = noise(seed);
    for (i, frame) in frames.iter_mut().enumerate() {
        if !matches!(i, 700..6000 | 51_300..51_340 | 57_000..58_500 | 60_001) {
            *frame = [0.0; 2];
        }
    }
    frames
}

struct Case {
    kind: u32,
    params: Vec<f32>,
    /// Alternates between two values every third call.
    change: Option<(u32, [f32; 2])>,
    input: Vec<Frame>,
    key: Option<Vec<Frame>>,
}

fn cases(kind: u32, sets: usize, changes: &[u32]) -> Vec<Case> {
    let info = builtin_parameters(kind).unwrap();
    let at = |index: usize, position: f32| {
        info[index].minimum + (info[index].maximum - info[index].minimum) * position
    };
    let defaults: Vec<f32> = info.iter().map(|parameter| parameter.default).collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15 ^ u64::from(kind);
    let mut cases = vec![];
    for set in 0..sets {
        let mut params = defaults.clone();
        for index in 0..params.len() {
            let position = random(&mut seed);
            if set > 0 && info[index].flags == 0 && random(&mut seed) < 0.4 {
                params[index] = at(index, position);
            }
        }
        cases.push(Case {
            kind,
            params,
            change: None,
            input: bursts(1),
            key: (set % 2 == 1 && builtin_accepts_sidechain(kind).unwrap()).then(|| bursts(7)),
        });
    }
    cases.extend(changes.iter().map(|&index| Case {
        kind,
        params: defaults.clone(),
        change: Some((
            index,
            [0.2, 0.8].map(|position| at(index as usize, position)),
        )),
        input: bursts(1),
        key: None,
    }));
    cases
}

fn render(case: &Case, spans: &[usize]) -> Vec<Frame> {
    let config = json!({"builtinKind": case.kind, "params": case.params});
    let mut effect = Effect::prepare(&config, RATE, CALL).unwrap();
    let mut pcm = case.input.clone();
    let mut spans = spans.iter().cycle();
    for (index, call) in pcm.chunks_mut(CALL).enumerate() {
        if let Some((parameter, values)) = case.change {
            effect.set_parameter(parameter, values[index / 3 % 2]);
        }
        let mut offset = 0;
        while offset < CALL {
            let start = index * CALL + offset;
            let mut span = (*spans.next().unwrap()).min(CALL - offset);
            effect.prepare_offline_span(&mut span);
            effect.set_ramp_frames(CALL - offset);
            effect.process(
                &mut call[offset..offset + span],
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: case.key.as_ref().map(|key| Sidechain {
                        frames: &key[start..start + span],
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                },
            );
            offset += span;
        }
    }
    pcm
}

fn assert_whole(kind: u32, sets: usize, changes: &[u32], divisions: &[&[usize]]) {
    assert_cases(&cases(kind, sets, changes), divisions);
}

fn assert_cases(cases: &[Case], divisions: &[&[usize]]) {
    for (index, case) in cases.iter().enumerate() {
        let whole = render(case, &[CALL]);
        for spans in divisions {
            for (frame, (actual, expected)) in render(case, spans).iter().zip(&whole).enumerate() {
                assert!(
                    actual
                        .iter()
                        .zip(expected)
                        .all(|(a, b)| (a - b).abs() <= 1e-6),
                    "kind {}, case {index}, spans {spans:?}, frame {frame}: \
                     {actual:?} != {expected:?}",
                    case.kind
                );
            }
        }
    }
}

const SPANS: [&[usize]; 2] = [&[256], &[25, 256, 63, 1, 199]];

#[test]
fn a_dynamics_device_judges_the_whole_call() {
    assert_whole(1, 6, &[], &SPANS);
    assert_whole(13, 6, &[2, 72, 74], &SPANS);
    assert_whole(14, 6, &[], &SPANS);
    assert_whole(18, 6, &[0], &SPANS);
    assert_whole(21, 6, &[], &SPANS);
}

#[test]
fn a_modulation_device_judges_the_whole_call() {
    assert_whole(9, 6, &[0, 6], &SPANS);
    for kind in [7, 23, 24, 25] {
        assert_whole(kind, 6, &[5, 9], &SPANS);
    }
}

#[test]
fn utility_reads_its_matched_gain_once_for_each_call() {
    let mut cases = cases(4, 1, &[]);
    cases[0].input = noise(1);
    // Match a quiet target.
    for (index, value) in [(11, 1.0), (12, 1.0), (13, -30.0)] {
        cases[0].params[index] = value;
    }
    assert_cases(&cases, &SPANS);
}

#[test]
fn chamber_ends_its_engines_with_the_call() {
    assert_whole(20, 2, &[2, 3, 20], &SPANS);
}

#[test]
fn the_other_devices_do_not_depend_on_the_call() {
    for kind in [0, 2, 3, 4, 6, 8, 10, 11, 12] {
        assert_whole(kind, 2, &[], &SPANS);
    }
    for kind in [16, 17, 19, 22, 26, 27, 29, 30] {
        assert_whole(kind, 2, &[], &SPANS);
    }
}

#[test]
fn every_parameter_write_keeps_a_device_awake() {
    let mut asleep: Vec<u32> = vec![];
    // Color and Fusion sleep through writes in Nota.
    for kind in (0..32).filter(|&kind| builtin_is_supported(kind) && !matches!(kind, 27 | 29)) {
        let info = builtin_parameters(kind).unwrap();
        let params: Vec<f32> = info.iter().map(|parameter| parameter.default).collect();
        let mut effect =
            Effect::prepare(&json!({"builtinKind": kind, "params": params}), RATE, 256).unwrap();
        for block in 0..1200 {
            effect.set_parameter(0, params[0]);
            effect.process(
                &mut [[0.0; 2]; 256],
                ProcessContext {
                    start_frame: block * 256,
                    beat: block as f64 * 256.0 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
        }
        if effect.is_idle() {
            asleep.push(kind);
        }
    }
    assert!(asleep.is_empty(), "asleep: {asleep:?}");
}
