// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_effects::{Effect, Frame, ProcessContext, Sidechain};
use serde_json::json;

const KINDS: [u32; 4] = [7, 23, 24, 25];
const NAMES: [&str; 4] = ["auto-filter", "flanger", "phaser", "chorus"];
const FRAMES: usize = 6144;
const BLOCK: usize = 128;

struct CountAllocations;

thread_local! {
    static ALLOCATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn track_allocation() {
    let _ = ALLOCATIONS.try_with(|count| {
        if let Some(n) = count.get() {
            count.set(Some(n + 1));
        }
    });
}

// The thread-local counter leaves allocations on other test threads alone.
unsafe impl GlobalAlloc for CountAllocations {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        track_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        track_allocation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        track_allocation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountAllocations = CountAllocations;

fn legacy_params(kind: u32, variant: usize) -> Vec<f32> {
    if variant == 0 {
        return vec![];
    }
    match kind {
        7 => vec![
            0.52,
            0.43,
            0.33,
            1.,
            0.27,
            0.8,
            0.1,
            0.3,
            1.,
            0.77,
            0.51,
            if variant == 1 { 1. } else { 0.75 },
            0.7,
            0.35,
            0.83,
            1.,
            1.,
            0.58,
            1.,
            1.,
            0.96,
            1.,
            0.18,
            0.3,
            0.42,
            1.,
            2.,
        ],
        25 => vec![
            0.69, 0.5, 1., 0.625, 0.62, 0.36, 0.88, 0.11, 0.84, 0.55, 0.28, 1.,
        ],
        23 => vec![0.81, 0.88, 0.76, 0.13, 0.66, 1., 1., 0.625, 0.77],
        24 => vec![0.81, 0.88, 0.76, 0.13, 0.66, 1., 1., 0.625, 0.77, 1.],
        _ => unreachable!(),
    }
}

fn prepare(kind: u32, variant: usize, rate: u32) -> Effect {
    Effect::prepare(
        &json!({"builtinKind": kind, "params": legacy_params(kind, variant)}),
        rate,
        BLOCK,
    )
    .unwrap()
}

fn automate(effect: &mut Effect, kind: u32, at: usize) {
    let first = at == 2048;
    match kind {
        7 => {
            effect.set_parameter(0, if first { 0.8 } else { 0.31 });
            effect.set_parameter(4, if first { 0.15 } else { 0.8 });
            effect.set_parameter(10, if first { 0.71 } else { 0.38 });
        }
        25 => {
            effect.set_parameter(1, if first { 1. } else { 0. });
            effect.set_parameter(5, if first { 0. } else { 0.66 });
        }
        _ => {
            effect.set_parameter(1, if first { 0.31 } else { 0.99 });
            effect.set_parameter(3, if first { 0.92 } else { 0.22 });
            if kind == 24 {
                effect.set_parameter(9, if first { 0. } else { 0.5 });
            }
        }
    }
}

fn render(effect: &mut Effect, kind: u32, variant: usize, rate: u32, output: &mut [Frame]) {
    let mut beat = 3.25;
    let mut rng = 1_528_183u32;
    let mut noise = || {
        rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((rng >> 16) as i32 - 32_768) as f32 / 131_072.
    };
    for (block, frames) in output.chunks_exact_mut(BLOCK).enumerate() {
        let at = block * BLOCK;
        let (bpm, beats_per_bar) = if at < 3072 { (127., 3.5) } else { (95., 3.) };
        if variant != 0 && (at == 2048 || at == 4096) {
            automate(effect, kind, at);
        }
        let mut key = [[0.; 2]; BLOCK];
        for (i, (frame, key)) in frames.iter_mut().zip(&mut key).enumerate() {
            let index = at + i;
            let noise = [noise(), noise()];
            *frame = match index {
                0 => [0.8, -0.4],
                1024..5120 => noise,
                _ => [0.; 2],
            };
            if (1536..3584).contains(&index) {
                *key = noise;
            }
        }
        let sidechain = (kind == 7 && variant != 0).then_some(Sidechain {
            frames: &key,
            gain_db: 6.,
            mix: 1.,
        });
        effect.process(
            frames,
            ProcessContext {
                start_frame: at as u64,
                beat,
                bpm,
                playing: beat.is_finite(),
                beats_per_bar,
                sidechain,
            },
        );
        beat += BLOCK as f64 / (f64::from(rate) * 60. / bpm);
    }
}

#[test]
fn matches_pinned_nota_modulation() {
    let oracle = std::env::var_os("NDMS_MODULATION_NATIVE_PCM").map(|p| std::fs::read(p).unwrap());
    if let Some(bytes) = &oracle {
        assert_eq!(bytes.len(), KINDS.len() * 3 * FRAMES * 2 * 4);
    }
    let mut output = vec![[0.; 2]; FRAMES];
    for (device, (&kind, name)) in KINDS.iter().zip(NAMES).enumerate() {
        for variant in 0..3 {
            let rate = if variant == 2 { 96_000 } else { 48_000 };
            let mut effect = prepare(kind, variant, rate);
            assert_eq!(effect.id(), Some(name));
            ALLOCATIONS.with(|count| count.set(Some(0)));
            render(&mut effect, kind, variant, rate, &mut output);
            assert_eq!(ALLOCATIONS.with(|count| count.replace(None)), Some(0));
            assert!(output.iter().flatten().all(|sample| sample.is_finite()));
            if let Some(bytes) = &oracle {
                let base = (device * 3 + variant) * FRAMES * 8;
                let max = output
                    .iter()
                    .flatten()
                    .zip(bytes[base..base + FRAMES * 8].chunks_exact(4))
                    .map(|(actual, raw)| {
                        (actual - f32::from_le_bytes(raw.try_into().unwrap())).abs()
                    })
                    .fold(0., f32::max);
                eprintln!("{name} variant {variant}: peak absolute error {max}");
                assert!(
                    max < tolerance(device),
                    "{name} variant {variant}: peak absolute error {max}"
                );
            }
            check_checkpoints(device, variant, &output);
        }
    }
}

fn tolerance(device: usize) -> f32 {
    // The cascaded, driven Auto Filter diverges slightly around high cutoff modulation.
    if device == 0 { 2.5e-4 } else { 5e-6 }
}

fn check_checkpoints(device: usize, variant: usize, output: &[Frame]) {
    let frames = [0, 121, 381, 1207, 2059, 2873, 3789, 4113, 5017, 5381];
    let expected = CHECKPOINTS[device * 3 + variant];
    for (i, (&frame, expected)) in frames.iter().zip(expected).enumerate() {
        for (actual, expected) in output[frame].into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < tolerance(device),
                "{} case {variant} checkpoint {i}",
                NAMES[device]
            );
        }
    }
}

#[test]
fn legacy_layout_reset_and_limits() {
    let context = ProcessContext {
        start_frame: 0,
        beat: 0.,
        bpm: 120.,
        playing: true,
        beats_per_bar: 4.,
        sidechain: None,
    };
    for (kind, (count, control)) in KINDS.into_iter().zip([
        (27, ("LFO Stereo", 20)),
        (10, ("Delay", 1)),
        (11, ("Stages", 9)),
        (12, ("Warmth", 9)),
    ]) {
        let mut effect = prepare(kind, 0, 8_000);
        assert_eq!(effect.parameter_index(control.0), Some(control.1));
        assert_eq!(effect.parameter_index("View"), Some(count - 1));
        assert!(!effect.supports_parameter(count));
        for index in 0..count {
            effect.set_parameter(index, if index % 2 == 0 { -5. } else { 5. });
        }
        let mut expected = [[0.; 2]; BLOCK];
        expected[0] = [0.5, -0.25];
        effect.process(&mut expected, context);
        assert!(expected.iter().flatten().all(|sample| sample.is_finite()));
        effect.reset();
        let mut actual = [[0.; 2]; BLOCK];
        actual[0] = [0.5, -0.25];
        effect.process(&mut actual, context);
        assert_eq!(actual, expected);

        let legacy = json!({"builtinKind": kind, "params": [0.37, 0.21]});
        assert!(Effect::prepare(&legacy, 48_000, BLOCK).is_ok());
        let unresolved = json!({"builtinKind": kind, "state": "legacy-state.bin"});
        // These effects read no state. Nota drops it without a check (Device.h:92-93).
        assert!(Effect::prepare_with_state(&unresolved, Some(&[1]), 48_000, BLOCK).is_ok());
    }
}

#[test]
fn wakes_after_silence_and_clears_feedback() {
    for kind in KINDS {
        let mut effect = prepare(kind, 0, 48_000);
        let mut frames = [[0.; 2]; BLOCK];
        let context = |i| ProcessContext {
            start_frame: i * BLOCK as u64,
            beat: (i * BLOCK as u64) as f64 / 24_000.,
            bpm: 120.,
            playing: true,
            beats_per_bar: 4.,
            sidechain: None,
        };
        for i in 0..160 {
            effect.process(&mut frames, context(i));
            assert_eq!(frames, [[0.; 2]; BLOCK]);
        }
        assert!(effect.device_action(0, 0, 0.));
        frames[0] = [0.8, -0.4];
        effect.process(&mut frames, context(160));
        assert!(frames.iter().flatten().any(|v| v.abs() > 1e-4));
        assert!(effect.device_action(1, 0, 0.));
        if kind != 7 {
            frames.fill([0.; 2]);
            effect.process(&mut frames, context(161));
            assert_eq!(frames, [[0.; 2]; BLOCK]);
        }
        assert!(!effect.device_action(9, 0, 0.));
    }
}

// Nota ea4778c2d0b1048340542d955fdaec28642636e7, DeviceRegistry audio renders.
const CHECKPOINTS: [[[f32; 2]; 10]; 12] = [
    [
        [0.003388588, -0.001694294],
        [0.0003851167, -0.0001925583],
        [-2.702243e-07, 1.351122e-07],
        [0.02805887, -0.009181872],
        [0.04408896, 0.03419146],
        [-0.00801538, 0.0335526],
        [0.03014098, -0.02842193],
        [0.01800264, -0.1263345],
        [0.03056892, -0.06927963],
        [-1.022314e-08, -2.201878e-06],
    ],
    [
        [0.2325297, -0.1250787],
        [0.2121882, -0.1956955],
        [0.05528153, -0.05093643],
        [-0.2918549, 0.1624171],
        [0.3962107, -0.5020139],
        [1.545836, -1.545164],
        [1.470574, 0.9897583],
        [-1.10401, -0.1177102],
        [-1.499226, -1.511835],
        [0.3278984, -0.07673594],
    ],
    [
        [0.2219576, -0.1147008],
        [-0.01107854, -0.09375644],
        [0.09999363, 0.1123856],
        [1.382005, -0.07634791],
        [1.438175, 0.195642],
        [1.545836, 0.4016895],
        [1.470574, 1.439752],
        [-1.42815, 1.512449],
        [-1.51058, -1.514394],
        [-0.01023026, -1.488086],
    ],
    [
        [0.4, -0.2],
        [0.0, 0.0],
        [0.0, 0.0],
        [-0.06056976, -0.1134387],
        [-0.1966851, -0.01362658],
        [0.05781092, 0.09167442],
        [-0.1932264, -0.3807271],
        [0.04190888, -0.03511916],
        [0.01499616, -0.11932],
        [0.03797792, -0.01102832],
    ],
    [
        [0.3238095, -0.1619048],
        [0.0, 0.0],
        [0.0, 0.0],
        [-0.04862474, -0.08279164],
        [-0.2168618, 0.04668735],
        [0.06771605, -0.08944637],
        [-0.09116827, -0.1593726],
        [0.03886088, -0.08383518],
        [-0.08968976, -0.07742438],
        [-0.0126693, -0.007174331],
    ],
    [
        [0.3238095, -0.1619048],
        [0.0, 0.0],
        [0.02413362, 0.0],
        [-0.04903266, -0.08279164],
        [-0.1103557, -0.04324111],
        [0.1603342, -0.1541495],
        [-0.09153467, -0.08946969],
        [0.2196022, -0.005180122],
        [-0.05594291, -0.04539306],
        [0.006835125, -0.02650237],
    ],
    [
        [0.9164341, -0.4666258],
        [0.004409735, -0.0002006608],
        [0.0003925323, -0.0007638645],
        [-0.1555493, -0.2231101],
        [-0.3118947, -0.1446503],
        [0.1976017, -0.2667527],
        [-0.2130061, -0.2067906],
        [0.1863645, 0.007379007],
        [-0.1187306, -0.1649074],
        [0.00536015, 0.004567807],
    ],
    [
        [0.3238039, -0.1130965],
        [0.0050873, -0.002457097],
        [-0.0001895658, -0.001559587],
        [0.07968154, -0.01725477],
        [-0.2002123, -0.09311192],
        [0.124397, -0.2258979],
        [-0.1687429, -0.3855803],
        [0.08360288, 0.1053508],
        [0.03311647, -0.01791941],
        [0.0, -0.0001061225],
    ],
    [
        [0.3210023, -0.07512727],
        [0.001791313, 0.001881976],
        [-0.002660937, 0.001552248],
        [-0.004602062, -0.09972897],
        [0.05880367, -0.1066285],
        [0.1423098, -0.1165489],
        [-0.1678919, -0.2492688],
        [0.1854928, 0.08996645],
        [-0.03182835, -0.02307153],
        [2.386831e-09, -0.003562941],
    ],
    [
        [0.4, -0.2],
        [0.0, 0.0],
        [0.0, 0.0],
        [-0.06056976, -0.102272],
        [-0.1179575, -0.07770345],
        [0.05200609, -0.1913629],
        [-0.07369171, -0.07755414],
        [0.2166029, -0.0550822],
        [0.01282496, 0.07129645],
        [0.03058085, -0.01114192],
    ],
    [
        [0.5128205, -0.2564103],
        [0.0, 0.0],
        [0.0, 0.0],
        [-0.07782856, -0.1310263],
        [-0.1905212, -0.1022249],
        [-0.04305215, -0.05592752],
        [-0.1378972, -0.01708771],
        [0.2214196, -0.06119277],
        [-0.1558542, -0.03182083],
        [0.01892168, -0.039253],
    ],
    [
        [0.5128205, -0.2564103],
        [0.0, 0.0],
        [0.0, 0.0],
        [-0.07769588, -0.1310772],
        [-0.1072016, -0.1642083],
        [0.109923, -0.1118293],
        [-0.1688879, -0.0605299],
        [0.06286437, 0.01319287],
        [-0.005182644, -0.02000697],
        [0.0619555, -0.02239204],
    ],
];
