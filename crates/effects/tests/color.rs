// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{
    Effect, Frame, ProcessContext, builtin_accepts_midi_key, builtin_accepts_sidechain,
    builtin_parameters,
};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f64::consts::TAU;

const FRAMES: usize = 8192;
const BLOCK: usize = 113;

struct CountingAllocator;
thread_local! {
    static HEAP_OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn track_heap_operation() {
    let _ = HEAP_OPERATIONS.try_with(|counter| {
        if let Some(count) = counter.get() {
            counter.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track_heap_operation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        track_heap_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct Case {
    kind: u32,
    rate: u32,
    tone: bool,
    params: &'static [(usize, f32)],
    latency: usize,
    tolerance: f32,
    output: [Frame; 4],
}

// Sampled directly from Nota ea4778c2d0b1048340542d955fdaec28642636e7 using
// DeviceRegistry::createAudioEffect, setSampleRate, setParam, setTransport, and process.
const CASES: &[Case] = &[
    Case {
        kind: 6,
        rate: 16000,
        tone: false,
        params: &[],
        latency: 0,
        tolerance: 0.0002,
        output: [
            [-0.2762474, -0.3222158],
            [-0.1853419, -0.5042687],
            [-0.7405626, -0.04345249],
            [0.2036834, 0.2037143],
        ],
    },
    Case {
        kind: 6,
        rate: 44100,
        tone: false,
        params: &[(0, 4.0), (1, 7.0), (13, 0.33)],
        latency: 0,
        tolerance: 0.0005,
        output: [
            [0.0428105, 0.08936751],
            [0.02161855, 0.1806154],
            [0.02260357, 0.2338152],
            [0.08099908, -0.0371532],
        ],
    },
    Case {
        kind: 6,
        rate: 44100,
        tone: false,
        params: &[(0, 4.0), (1, 7.0), (13, 0.66)],
        latency: 0,
        tolerance: 0.0002,
        output: [
            [0.1270043, 0.1398738],
            [-0.06476219, 0.00617991],
            [-0.03262934, 0.2354069],
            [0.04770835, -0.1716834],
        ],
    },
    Case {
        kind: 6,
        rate: 44100,
        tone: false,
        params: &[(0, 4.0), (1, 7.0), (13, 1.0)],
        latency: 0,
        tolerance: 0.0005,
        output: [
            [0.1639665, 0.1642433],
            [-0.08897783, -0.04098043],
            [-0.04288929, 0.2416097],
            [0.05667159, -0.1585266],
        ],
    },
    Case {
        kind: 6,
        rate: 96000,
        tone: false,
        params: &[
            (0, 6.0),
            (9, 4.0),
            (10, 2.0),
            (11, 0.6),
            (12, 0.7),
            (16, 1.0),
            (18, 0.7),
            (20, 1.0),
            (21, 1.0),
            (22, 1.0),
        ],
        latency: 0,
        tolerance: 0.003,
        output: [
            [-0.1107993, -0.03477313],
            [-0.03405358, -0.07152441],
            [0.1401665, 0.2229758],
            [-0.1281645, -0.2492932],
        ],
    },
    Case {
        kind: 8,
        rate: 44100,
        tone: false,
        params: &[],
        latency: 0,
        tolerance: 0.0002,
        output: [
            [0.2595047, 0.1754093],
            [-0.1080538, -0.01544715],
            [0.3339875, -0.5010021],
            [0.1512161, -0.1206661],
        ],
    },
    Case {
        kind: 8,
        rate: 96000,
        tone: false,
        params: &[
            (0, 0.2),
            (10, 1.0),
            (15, 1.0),
            (18, 1.0),
            (21, 1.0),
            (22, 0.5),
        ],
        latency: 0,
        tolerance: 0.0005,
        output: [
            [-0.299858, -0.3100418],
            [-0.5638592, -0.1263354],
            [0.00502784, 0.1020673],
            [0.268633, 0.4319377],
        ],
    },
    Case {
        kind: 12,
        rate: 44100,
        tone: false,
        params: &[],
        latency: 0,
        tolerance: 2e-06,
        output: [
            [0.2664617, 0.05329233],
            [-0.2107576, 0.02349531],
            [-0.2359644, -0.07857702],
            [-0.1954306, 0.06947325],
        ],
    },
    Case {
        kind: 12,
        rate: 16000,
        tone: false,
        params: &[
            (0, 0.11),
            (2, 0.5),
            (3, 0.8),
            (4, 0.4),
            (5, 0.4),
            (8, 1.0),
            (11, 1.0),
            (12, 1.0),
        ],
        latency: 0,
        tolerance: 2e-06,
        output: [
            [0.00596785, -0.3348252],
            [0.1702072, -0.00316126],
            [0.5522051, 0.04996463],
            [-0.4014697, -0.1424573],
        ],
    },
    Case {
        kind: 12,
        rate: 96000,
        tone: false,
        params: &[(2, 1.0), (10, 0.7)],
        latency: 0,
        tolerance: 2e-06,
        output: [
            [0.498215, -0.06953248],
            [-0.6230147, -0.1895962],
            [-0.4052616, 0.1909575],
            [0.2827994, -0.7849922],
        ],
    },
    Case {
        kind: 17,
        rate: 44100,
        tone: false,
        params: &[],
        latency: 0,
        tolerance: 2e-06,
        output: [
            [0.4340011, -0.4864774],
            [-0.48795, -0.40487],
            [-0.48795, 0.4640452],
            [-0.4791633, 0.4737009],
        ],
    },
    Case {
        kind: 17,
        rate: 96000,
        tone: false,
        params: &[
            (6, 1.0),
            (19, 0.6),
            (20, 1.0),
            (25, 1.0),
            (26, 1.0),
            (27, 0.7),
            (28, 0.3),
            (33, 0.4),
        ],
        latency: 0,
        tolerance: 0.0002,
        output: [
            [-0.2648867, 0.4227423],
            [-0.5679478, 0.1724192],
            [-0.1962768, 0.2062232],
            [-0.2647414, -0.1447237],
        ],
    },
    Case {
        kind: 17,
        rate: 44100,
        tone: false,
        params: &[
            (6, 0.66),
            (7, 0.8),
            (8, 0.3),
            (18, 0.8),
            (20, 1.0),
            (24, 0.6),
            (25, 1.0),
            (26, 0.66),
        ],
        latency: 0,
        tolerance: 2e-05,
        output: [
            [-0.6295681, 0.2263765],
            [-0.1813732, 0.429944],
            [-0.3433372, 0.3493001],
            [-0.08525604, 0.1162977],
        ],
    },
    Case {
        kind: 17,
        rate: 16000,
        tone: false,
        params: &[
            (6, 0.33),
            (16, 0.6),
            (20, 1.0),
            (21, 1.0),
            (25, 1.0),
            (26, 0.33),
        ],
        latency: 0,
        tolerance: 2e-06,
        output: [
            [0.3722665, 0.7727839],
            [0.1827456, -0.07142349],
            [0.7613009, 0.65214],
            [0.03883322, -0.1534392],
        ],
    },
    Case {
        kind: 27,
        rate: 44100,
        tone: true,
        params: &[],
        latency: 1024,
        tolerance: 2e-06,
        output: [
            [0.08564308, -0.00093736],
            [-0.02803417, -0.02173079],
            [-0.1855323, -0.1373764],
            [-0.3067309, -0.1755692],
        ],
    },
    Case {
        kind: 27,
        rate: 16000,
        tone: true,
        params: &[(28, 0.0), (21, 1.0), (15, 0.0)],
        latency: 512,
        tolerance: 2e-06,
        output: [
            [0.3959391, 0.1698569],
            [0.4355548, 0.2323704],
            [0.1931782, 0.1912181],
            [-0.1822648, -0.1046854],
        ],
    },
    Case {
        kind: 27,
        rate: 96000,
        tone: true,
        params: &[(28, 1.0), (22, 1.0), (23, 0.48)],
        latency: 4096,
        tolerance: 2e-06,
        output: [
            [-0.3566819, -0.2640616],
            [0.4285315, 0.259179],
            [-0.1303989, -0.08125698],
            [-0.05094976, -0.02753635],
        ],
    },
    Case {
        kind: 27,
        rate: 44100,
        tone: true,
        params: &[(29, 0.8), (30, 0.15), (31, 1.0)],
        latency: 3072,
        tolerance: 2e-05,
        output: [
            [-0.09816535, -0.01694083],
            [-0.5433396, -0.2531049],
            [0.1942346, 0.2514975],
            [-0.1519895, -0.2086878],
        ],
    },
    Case {
        kind: 27,
        rate: 44100,
        tone: true,
        params: &[
            (22, 1.0),
            (23, 0.42),
            (28, 0.0),
            (29, 0.28),
            (30, 0.71),
            (31, 1.0),
        ],
        latency: 3072,
        tolerance: 2e-06,
        output: [
            [0.182277, 0.1395828],
            [-0.2829859, -0.2146984],
            [-0.247926, -0.09984644],
            [0.6331674, 0.4060143],
        ],
    },
];

fn prepare(kind: u32, changes: &[(usize, f32)], rate: u32, block: usize) -> Effect {
    let layout = builtin_parameters(kind).unwrap();
    let mut params = layout
        .iter()
        .map(|parameter| parameter.default)
        .collect::<Vec<_>>();
    for (i, value) in changes {
        params[*i] = *value;
    }
    params.truncate(changes.iter().map(|(i, _)| i + 1).max().unwrap_or(0));
    Effect::prepare(&json!({"builtinKind": kind, "params": params}), rate, block).unwrap()
}

fn signal(rate: u32, tone: bool) -> Vec<Frame> {
    let mut seed = 1_985_789_u32;
    let mut output = (0..FRAMES)
        .map(|i| {
            if tone {
                let phase = TAU * 277.18263 * i as f64 / f64::from(rate);
                let level = if i < FRAMES * 3 / 4 {
                    (i as f64 / 193.0).min(1.0)
                } else {
                    0.0
                };
                [
                    (0.65 * level * phase.sin()) as f32,
                    (0.41 * level * (phase + 0.2).sin()) as f32,
                ]
            } else {
                [1.2, 0.6].map(|amplitude| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / 16_777_216.0 - 0.5) * amplitude
                })
            }
        })
        .collect::<Vec<_>>();
    output[0] = [1.0, -0.3];
    output
}

fn render(effect: &mut Effect, input: &mut [Frame], rate: u32, block: usize) {
    HEAP_OPERATIONS.with(|counter| counter.set(Some(0)));
    for (i, frames) in input.chunks_mut(block).enumerate() {
        let start = (i * block) as u64;
        effect.process(
            frames,
            ProcessContext {
                start_frame: start,
                beat: start as f64 / (f64::from(rate) / 2.0),
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
    assert_eq!(
        HEAP_OPERATIONS.with(|counter| counter.replace(None)),
        Some(0)
    );
}

fn peak_difference(actual: &[Frame], expected: &[Frame]) -> f32 {
    actual
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max)
}

#[test]
fn native_waveforms_latency_partitioning_and_reset() {
    let oracle = std::env::var_os("NDMS_COLOR_NATIVE_PCM").map(|path| std::fs::read(path).unwrap());
    let case_bytes = FRAMES * 2 * size_of::<f32>();
    if let Some(bytes) = &oracle {
        assert_eq!(bytes.len(), CASES.len() * case_bytes);
    }
    for (case_index, case) in CASES.iter().enumerate() {
        let mut effect = prepare(case.kind, case.params, case.rate, BLOCK);
        assert_eq!(effect.latency_frames(), case.latency);
        let input = signal(case.rate, case.tone);
        let mut result = input.clone();
        render(&mut effect, &mut result, case.rate, BLOCK);
        assert!(result.iter().flatten().all(|x| x.is_finite()));
        let offsets = [case.latency + 827, case.latency + 1733, 6981, 7519];
        let actual = offsets.map(|offset| result[offset]);
        let discrepancy = peak_difference(&actual, &case.output);
        assert!(
            discrepancy <= case.tolerance,
            "kind {} snapshots differ by {discrepancy}",
            case.kind
        );

        if let Some(oracle) = &oracle {
            let bytes = &oracle[case_index * case_bytes..][..case_bytes];
            let peak = result
                .iter()
                .flatten()
                .zip(bytes.chunks_exact(4))
                .map(|(actual, raw)| (actual - f32::from_le_bytes(raw.try_into().unwrap())).abs())
                .fold(0.0, f32::max);
            eprintln!(
                "kind={} rate={} latency={} abs_peak={peak:e}",
                case.kind, case.rate, case.latency
            );
            assert!(
                peak <= case.tolerance,
                "kind {} native waveform differs by {peak}",
                case.kind
            );
        }

        effect.reset();
        let mut split = input;
        render(&mut effect, &mut split, case.rate, 17);
        let discrepancy = peak_difference(&result, &split);
        assert!(
            discrepancy <= 2e-6,
            "kind {} reset/repartition differs by {discrepancy}",
            case.kind
        );
    }
}

// Synthetic noise at 48 kHz rendered with the same pinned Nota component as CASES.
#[test]
fn amp_matches_native_stereo_pcm_at_48_khz() {
    check_native_pcm_at_48_khz(
        6,
        6.0,
        [
            [-0.188_390_3, 0.267_717_2],
            [0.385_272_06, 0.101_654_74],
            [-0.045_050_677, -0.166_467_6],
            [-0.150_112_27, 0.348_761_14],
        ],
    );
}

#[test]
fn vintage_matches_native_stereo_pcm_at_48_khz() {
    check_native_pcm_at_48_khz(
        8,
        0.55,
        [
            [-0.387_52, 0.229_830_18],
            [0.155_967_71, 0.188_710_82],
            [-0.572_710_93, -0.235_687_3],
            [0.082_158_74, 0.058_196_27],
        ],
    );
}

fn check_native_pcm_at_48_khz(kind: u32, drive: f32, expected: [Frame; 4]) {
    const RATE: u32 = 48_000;
    const TOLERANCE: f32 = 1e-6;
    let mut effect = prepare(kind, &[(1, drive)], RATE, 128);
    let mut result = signal(RATE, false);
    render(&mut effect, &mut result, RATE, 128);
    assert!(result.iter().flatten().all(|sample| sample.is_finite()));
    let actual = [827, 1733, 6981, 7519].map(|offset| result[offset]);
    let error = peak_difference(&actual, &expected);
    assert!(error <= TOLERANCE, "kind {kind}: peak sample error {error}");
}

#[test]
fn crush_rounds_dithered_drive_at_the_native_quantization_boundary() {
    // Nota ea4778c2 lands on a half step on the first frame.
    let expected = [
        [0.005_524_917_5, 0.0],
        [0.007_012_516_3, 0.0],
        [0.007_413_056, 0.0],
        [0.007_520_903, 0.0],
    ];
    for block in [1, 2, 4] {
        let mut effect = prepare(12, &[(0, 0.35), (1, 0.25)], 48_000, block);
        let mut frames = [[0.0; 2]; 4];
        frames[0][0] = 0.006_701_917;
        render(&mut effect, &mut frames, 48_000, block);
        let error = peak_difference(&frames, &expected);
        assert!(error <= 1e-6, "block {block}: peak sample error {error}");
    }
}

#[test]
fn persisted_parameter_prefixes_and_invalid_states() {
    for (kind, name, legacy_count, parameter) in [
        (6, "amp", 13, "Oversampling"),
        (8, "vintage", 11, "Flutter Rate"),
        (12, "crush", 10, "DC Filter"),
        (17, "forge", 27, "S3 Width"),
        (27, "color", 21, "Morph"),
    ] {
        let rate = 16_000;
        let defaults = builtin_parameters(kind).unwrap();
        let legacy: Vec<_> = defaults[..legacy_count].iter().map(|p| p.default).collect();
        let mut legacy_effect =
            Effect::prepare(&json!({"builtinKind": kind, "params": legacy}), rate, BLOCK).unwrap();
        let mut modern_effect = prepare(kind, &[], rate, BLOCK);
        assert_eq!(legacy_effect.id(), Some(name));
        assert!(legacy_effect.parameter_index(parameter).is_some());
        let mut input = signal(rate, kind == 27);
        let mut expected = input.clone();
        render(&mut legacy_effect, &mut input, rate, BLOCK);
        render(&mut modern_effect, &mut expected, rate, BLOCK);
        assert_eq!(input, expected, "{name} changed its legacy defaults");

        let mut bypassed =
            Effect::prepare(&json!({"builtinKind": kind, "bypassed": true}), rate, BLOCK).unwrap();
        let mut passthrough = signal(rate, false);
        let expected = passthrough.clone();
        render(&mut bypassed, &mut passthrough, rate, BLOCK);
        assert_eq!(passthrough, expected);
        // These effects read no state. Nota drops it without a check (Device.h:92-93).
        assert!(
            Effect::prepare_with_state(
                &json!({"builtinKind": kind, "state": "unknown.dat"}),
                Some(&[1, 2, 3]),
                rate,
                BLOCK,
            )
            .is_ok()
        );
        assert!(
            Effect::prepare(
                &json!({"builtinKind": kind, "params": vec![0.0; defaults.len() + 1]}),
                rate,
                BLOCK,
            )
            .is_err()
        );
    }

    let color = prepare(27, &[(22, 1.0), (28, 1.0), (31, 1.0)], 44_100, BLOCK);
    assert_eq!(color.latency_frames(), 6144);
    for index in [22, 28, 31] {
        assert!(!color.supports_parameter(index));
    }
    // Color.h:55 does not name the retired control. ColorDsp.cpp:71 ignores what it receives.
    assert!(color.supports_parameter(24));
    assert!(color.tail_frames() >= color.latency_frames() as u64);

    // A neutral custom note mask leaves only the delayed dry path, with no spectral preroll.
    let mut neutral = (9..21).map(|index| (index, 0.0)).collect::<Vec<_>>();
    neutral.extend([(1, 1.0), (22, 1.0), (28, 1.0), (31, 1.0)]);
    let mut delay = prepare(27, &neutral, 44_100, BLOCK);
    let mut impulse = vec![[0.0; 2]; FRAMES];
    impulse[0] = [0.75, -0.5];
    render(&mut delay, &mut impulse, 44_100, BLOCK);
    assert_eq!(impulse[6144], [0.75, -0.5]);
    assert!(impulse[..6144].iter().all(|x| *x == [0.0; 2]));
    assert!(
        Effect::prepare(
            &json!({"builtinKind": 27, "sidechainSource": 0}),
            44_100,
            BLOCK
        )
        .is_ok()
    );
}

#[test]
fn overloaded_saturation_matches_pinned_native_response() {
    const RATE: u32 = 48_000;
    const BLOCK: usize = 128;
    const OFFSETS: [usize; 8] = [127, 128, 513, 2047, 4096, 6143, 6144, 7019];
    type Case = (u32, &'static [(usize, f32)], f32, [Frame; OFFSETS.len()]);
    // Nota ea4778c2, acceptance/native.cpp. Input reaches +14/-14 and +12/-12.
    let cases: [Case; 4] = [
        (
            6,
            &[(1, 6.0)],
            2e-4,
            [
                [4.541_597_7e-1, 3.876_614_3e-1],
                [1.705_119_5e-1, 1.699_611_5e-1],
                [1.370_526_6e-1, -1.593_698e-1],
                [4.408_423_6e-1, -2.121_421_2e-1],
                [1.606_157e-1, 4.634_876_3e-1],
                [1.363_601_7e-1, -1.791_796_7e-1],
                [-1.022_418_8e-1, -3.343_824_4e-1],
                [-3.531_602_5e-5, 1.467_316_8e-4],
            ],
        ),
        (
            8,
            &[(1, 0.55)],
            2e-4,
            [
                [-8.181_105e-3, -4.164_952_3e-3],
                [8.404_909e-3, -4.973_025e-3],
                [2.855_811_7e-1, -2.845_174e-1],
                [-3.197_763_6e-1, 6.442_014_6e-1],
                [6.471_528e-1, -3.448_726_2e-1],
                [2.901_790_4e-1, 6.736_676_7e-1],
                [6.575_01e-1, 3.120_592_5e-1],
                [-6.118_948e-4, 8.472_768e-3],
            ],
        ),
        (
            12,
            &[],
            2e-6,
            [
                [8.318_818, 6.075_658_3],
                [8.625_075, 6.196_736_3],
                [7.489_722e-1, -5.242_718_7],
                [-1.398_064_1e1, 2.496_570_8],
                [1.131_470_3e1, 4.328_078_3],
                [-1.223_311_9e1, -1.997_256_6],
                [-1.223_311_9e1, -1.997_256_6],
                [0.000000000e+00, 0.000000000e+00],
            ],
        ),
        (
            17,
            &[],
            2e-6,
            [
                [-4.879_500_3e-1, -4.879_500_3e-1],
                [-4.879_5e-1, -4.879_5e-1],
                [-4.879_5e-1, 4.879_5e-1],
                [4.879_5e-1, -4.879_5e-1],
                [-4.879_5e-1, 4.879_5e-1],
                [-4.879_5e-1, -4.879_5e-1],
                [0.000000000e+00, 0.000000000e+00],
                [0.000000000e+00, 0.000000000e+00],
            ],
        ),
    ];
    let oracle = std::env::var_os("NDMS_P18_NATIVE_PCM").map(std::path::PathBuf::from);
    for (kind, params, tolerance, expected) in cases {
        let mut effect = prepare(kind, params, RATE, BLOCK);
        let mut audio = vec![[0.0; 2]; FRAMES];
        for (i, frame) in audio[..6144].iter_mut().enumerate() {
            *frame = [
                ((i * 17 % 113) as f32 - 56.0) / 4.0,
                ((i * 13 % 97) as f32 - 48.0) / 4.0,
            ];
        }
        render(&mut effect, &mut audio, RATE, BLOCK);
        assert!(
            audio.iter().flatten().all(|sample| sample.is_finite()),
            "kind {kind}"
        );
        let actual = OFFSETS.map(|i| audio[i]);
        let error = peak_difference(&actual, &expected);
        assert!(error <= tolerance, "kind {kind}: sample error {error:e}");
        if let Some(dir) = &oracle {
            let native = std::fs::read(dir.join(format!("{kind}.pcm"))).unwrap();
            assert_eq!(native.len(), FRAMES * 8);
            let error = audio
                .iter()
                .flatten()
                .zip(native.chunks_exact(4))
                .map(|(a, b)| {
                    let sample = f32::from_le_bytes(b.try_into().unwrap());
                    assert!(sample.is_finite(), "kind {kind}, nonfinite native sample");
                    (a - sample).abs()
                })
                .fold(0.0, f32::max);
            eprintln!("kind {kind}: native max absolute error {error:e}");
            assert!(
                error <= tolerance,
                "kind {kind}: full native PCM error {error:e}"
            );
        }
    }
}

#[test]
fn maximum_parameters_automation_and_wake_remain_finite() {
    for (kind, quiet_controls) in [
        (6, &[][..]),
        (8, &[(5, 0.0), (6, 0.0), (7, 0.0)][..]),
        (12, &[(3, 0.0), (4, 0.0), (5, 0.0)][..]),
        (17, &[][..]),
        (27, &[][..]),
    ] {
        for rate in [16_000, 96_000] {
            let mut effect = prepare(kind, quiet_controls, rate, BLOCK);
            let mut idle = vec![[0.0; 2]; 30_000];
            render(&mut effect, &mut idle, rate, BLOCK);
            let mut resumed = vec![[0.5, -0.3]; FRAMES];
            render(&mut effect, &mut resumed, rate, BLOCK);
            assert!(resumed.iter().flatten().any(|sample| sample.abs() > 1e-3));

            let defaults = builtin_parameters(kind).unwrap();
            let maximum: Vec<_> = defaults.iter().map(|parameter| parameter.maximum).collect();
            let mut effect = Effect::prepare(
                &json!({"builtinKind": kind, "params": maximum}),
                rate,
                BLOCK,
            )
            .unwrap();
            let mut frames = [[14.0, -12.0]; BLOCK];
            let mut beat = 0.0;
            for block in 0..48 {
                let tempo = if block < 24 { 108.0 } else { 131.0 };
                for (index, parameter) in defaults.iter().enumerate() {
                    let amount = f32::from(block as u16) / 47.0;
                    effect.set_parameter(
                        index as u32,
                        parameter.maximum * (1.0 - amount) + parameter.minimum * amount,
                    );
                }
                frames.fill([14.0, -12.0]);
                HEAP_OPERATIONS.with(|counter| counter.set(Some(0)));
                effect.process(
                    &mut frames,
                    ProcessContext {
                        start_frame: (block * BLOCK) as u64,
                        beat,
                        bpm: tempo,
                        playing: true,
                        beats_per_bar: 4.0,
                        sidechain: None,
                    },
                );
                assert_eq!(
                    HEAP_OPERATIONS.with(|counter| counter.replace(None)),
                    Some(0)
                );
                assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
                beat += (BLOCK as f64 * tempo) / (60.0 * f64::from(rate));
            }
        }
    }
}

fn render_key(
    effect: &mut Effect,
    frames: &mut [Frame],
    spans: &[(usize, Option<u16>)],
    block: usize,
) {
    let mut start = 0;
    HEAP_OPERATIONS.with(|counter| counter.set(Some(0)));
    for &(end, key) in spans {
        for span in frames[start..end].chunks_mut(block) {
            effect.set_midi_key_mask(key);
            effect.process(
                span,
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 / 24_000.0,
                    bpm: 120.0,
                    playing: true,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
            start += span.len();
        }
    }
    let allocations = HEAP_OPERATIONS.with(|counter| counter.replace(None));
    assert_eq!(allocations, Some(0));
    assert_eq!(start, frames.len());
}

#[test]
fn midi_key_color_changes_pcm_at_the_delayed_note_boundaries() {
    const ON: usize = 293;
    const OFF: usize = 4011;
    const KEY: u16 = 1 << 1;
    let oracle =
        std::env::var_os("NDMS_COLOR_MIDI_NATIVE_PCM").map(|path| std::fs::read(path).unwrap());
    let input = signal(48_000, true);
    let spans = [(ON, Some(0)), (OFF, Some(KEY)), (FRAMES, Some(0))];
    for (with_pre, pre) in [0.0, 1.0].into_iter().enumerate() {
        let params = [(31, pre)];
        let mut routed = prepare(27, &params, 48_000, BLOCK);
        let mut audio = input.clone();
        render_key(&mut routed, &mut audio, &spans, BLOCK);
        let latency = routed.latency_frames();
        let mut neutral = input.clone();
        let mut held = input.clone();
        render_key(
            &mut prepare(27, &params, 48_000, BLOCK),
            &mut neutral,
            &[(FRAMES, Some(0))],
            BLOCK,
        );
        render_key(
            &mut prepare(27, &params, 48_000, BLOCK),
            &mut held,
            &[(ON, Some(0)), (FRAMES, Some(KEY))],
            BLOCK,
        );
        assert_eq!(audio[..=ON + latency], neutral[..=ON + latency]);
        assert_eq!(audio[..=OFF + latency], held[..=OFF + latency]);
        for (boundary, reference) in [(ON, &neutral), (OFF, &held)] {
            let at = boundary + latency;
            assert!(peak_difference(&audio[at..at + 256], &reference[at..at + 256]) > 1e-3);
        }

        // Nota ea4778c2 Color::setMidiKeyBlock/process, aligned to each FFT delay.
        let reference = [
            [0.330_367_92, 0.254_004_15],
            [0.403_434_37, 0.276_586_6],
            [-0.928_128_5, -0.656_486_75],
            [0.148_227_33, 0.005_270_365_6],
        ];
        let probes = [ON + 64, ON + 220, OFF + 64, OFF + 220].map(|sample| audio[sample + latency]);
        assert!(peak_difference(&probes, &reference) < 2e-5);

        let mut split = input.clone();
        routed.reset();
        render_key(&mut routed, &mut split, &spans, 17);
        assert_eq!(audio, split);
        if let Some(bytes) = &oracle {
            let size = FRAMES * size_of::<Frame>();
            let expected = bytes[with_pre * size..][..size]
                .chunks_exact(size_of::<Frame>())
                .map(|data| {
                    std::array::from_fn(|channel| {
                        let from = channel * size_of::<f32>();
                        f32::from_le_bytes(data[from..][..4].try_into().unwrap())
                    })
                })
                .collect::<Vec<Frame>>();
            let difference = peak_difference(&audio, &expected);
            println!("Pre {pre} native peak difference {difference}");
            assert!(
                difference < 2e-5,
                "Pre {pre} native difference {difference}"
            );
        }
    }
}

#[test]
fn midi_key_scope_reports_the_raw_held_mask_during_silence_and_after_reset() {
    assert!(builtin_accepts_midi_key(27));
    assert_eq!(builtin_accepts_sidechain(27), Some(true));
    assert!(!builtin_accepts_midi_key(26));
    assert!(!builtin_accepts_midi_key(u32::MAX));

    let mut color = prepare(27, &[(31, 1.0)], 48_000, BLOCK);
    let observer = color.enable_observation().unwrap();
    let mut scope = [0.0; 1027];
    for (key, expected) in [(Some(0xf401), 0x401_u16), (Some(0), 0), (None, 0)] {
        let mut silence = [[0.0; 2]; BLOCK];
        render_key(&mut color, &mut silence, &[(BLOCK, key)], BLOCK);
        assert_eq!(silence, [[0.0; 2]; BLOCK]);
        assert_eq!(observer.read_scope(&mut scope), 1027);
        assert_eq!(&scope[..2], &[48_000.0, 3072.0]);
        assert_eq!(scope[1026], f32::from(expected));
    }
    render_key(
        &mut color,
        &mut [[0.0; 2]; BLOCK],
        &[(BLOCK, Some(32))],
        BLOCK,
    );
    color.reset();
    assert_eq!(observer.read_scope(&mut scope), 1027);
    assert_eq!(scope[1026], 0.0);

    let input = signal(48_000, true);
    let mut routed = input.clone();
    let mut unrouted = input;
    render(&mut color, &mut routed, 48_000, BLOCK);
    render_key(&mut color, &mut unrouted, &[(FRAMES, None)], BLOCK);
    assert!(peak_difference(&routed[4096..], &unrouted[4096..]) > 0.01);
}

#[test]
fn vintage_wear_restart_wins_over_a_seek_without_flushing_delayed_audio() {
    let mut effect = prepare(8, &[(5, 0.0), (6, 0.0), (7, 0.0)], 48_000, 128);
    let observer = effect.enable_observation().unwrap();
    let context = |start_frame| ProcessContext {
        start_frame,
        beat: start_frame as f64 / 24_000.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    };
    let mut block = [[0.0; 2]; 128];
    block[0] = [0.5; 2];
    effect.process(&mut block, context(0));
    assert!(!effect.device_action(1, 0, 0.0));
    assert!(!effect.device_action(0, 1, 0.0));
    assert!(!effect.device_action(0, 0, 1.0));
    HEAP_OPERATIONS.with(|counter| counter.set(Some(0)));
    assert!(effect.device_action(0, 0, 0.0));
    block.fill([0.0; 2]);
    effect.process(&mut block, context(24_000));
    assert_eq!(
        HEAP_OPERATIONS.with(|counter| counter.replace(None)),
        Some(0)
    );

    let mut scope = [0.0; 32];
    assert_eq!(observer.read_scope(&mut scope), scope.len());
    let increment = 128.0 * scope[6] / 48_000.0;
    assert!((scope[27] - increment).abs() < 1e-6);
    block.fill([0.0; 2]);
    effect.process(&mut block, context(24_128));
    assert!(block.iter().flatten().any(|s| s.abs() > 0.01));
    observer.read_scope(&mut scope);
    assert!((scope[27] - 2.0 * increment).abs() < 1e-6);
    effect.process(&mut block, context(48_000));
    observer.read_scope(&mut scope);
    assert!((scope[27] - (scope[6] + increment).fract()).abs() < 1e-6);
}
