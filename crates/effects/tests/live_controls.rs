// SPDX-License-Identifier: AGPL-3.0-only

//! Controls that move while audio runs. The reference samples come from the pinned devices,
//! compiled on their own and given the same noise, settings and moves.

use ndms_effects::{
    Effect, Frame, ParameterInfo, ProcessContext, builtin_is_supported, builtin_parameter_mappable,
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
        operations.set(operations.get().map(|count| count + 1));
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

/// The controls for which the pinned `isLatencyConfigurationParam` is true: Eq.h:113,
/// Utility.h:151, DynamicEq.h:117, Color.h:55 and fusion::isLatencyConfigParam (Fusion.h:37).
const LATENCY_CONFIGURATION: [(u32, u32); 9] = [
    (0, 64),
    (0, 65),
    (4, 15),
    (13, 135),
    (27, 22),
    (27, 28),
    (27, 31),
    (29, 4),
    (29, 5),
];

#[test]
fn every_control_moves_in_every_mode_except_the_nine_that_configure_latency() {
    let mut checked = 0;
    for kind in (0..=30).filter(|&kind| builtin_is_supported(kind)) {
        let parameters = builtin_parameters(kind).unwrap();
        let mut configs = vec![config(kind, &[])];
        for (index, parameter) in parameters.iter().enumerate() {
            configs.push(config(kind, &[(index, parameter.maximum)]));
        }
        for device in configs {
            let effect = Effect::prepare(&device, 48_000, 128).unwrap();
            for index in 0..parameters.len() as u32 {
                let moves = !LATENCY_CONFIGURATION.contains(&(kind, index));
                let name = parameters[index as usize].name;
                assert_eq!(
                    effect.automates_parameter(index),
                    moves,
                    "built-in {kind}, parameter {index} ({name}): {device}"
                );
                assert_eq!(
                    builtin_parameter_mappable(&device, index as usize),
                    moves && parameters[index as usize].flags & ParameterInfo::CONFIG == 0,
                    "built-in {kind}, parameter {index} ({name})"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 40_000, "{checked}");
}

/// Kind, settings, call length, moves as (frame, control, value) and samples as (frame, output).
struct Render {
    name: &'static str,
    kind: u32,
    settings: &'static [(usize, f32)],
    call: usize,
    moves: &'static [(usize, u32, f32)],
    latency: usize,
    samples: &'static [(usize, Frame)],
}

const RENDERS: [Render; 8] = [
    Render {
        name: "eq-gain",
        kind: 0,
        settings: &[(64, 2.0), (65, 1.0)],
        call: 128,
        moves: &[(4096, 13, 12.0), (8192, 13, -6.0)],
        latency: 1024,
        samples: &[
            (4096, [0.008_574_5, 0.166_947_7]),
            (5200, [-0.697_68, 0.223_560_9]),
            (5400, [-0.701_090_8, 0.031_292_4]),
            (5700, [-0.480_388_6, -0.262_750_3]),
            (8300, [-0.171_39, -0.363_225_3]),
            (9300, [0.550_912, -0.718_018_3]),
            (9700, [0.542_134_9, 0.583_405_9]),
            (12000, [0.010_664_3, -0.082_806_2]),
        ],
    },
    Render {
        name: "eq-route",
        kind: 0,
        settings: &[(64, 2.0), (65, 0.0), (13, 9.0)],
        call: 128,
        moves: &[(4096, 50, 1.0), (8192, 50, 3.0)],
        latency: 512,
        samples: &[
            (4400, [0.252_026_3, -0.242_919_4]),
            (4700, [-0.124_628_5, -0.480_049_4]),
            (5000, [-0.532_539_1, 0.155_572_9]),
            (8800, [0.318_499_6, -0.667_531_2]),
            (9100, [-0.811_453, 0.210_665_4]),
            (12000, [0.764_369, 0.030_993_9]),
        ],
    },
    Render {
        name: "eq-on",
        kind: 0,
        settings: &[(64, 2.0), (65, 2.0)],
        call: 128,
        moves: &[(4096, 15, 1.0), (4096, 18, 10.0), (9216, 15, 0.0)],
        latency: 2048,
        samples: &[
            (4300, [0.271_311, 0.099_750_6]),
            (6300, [-0.724_587_9, -0.566_970_9]),
            (6700, [0.139_617, -0.829_797_4]),
            (9000, [-0.055_965, 0.319_162_3]),
            (9300, [0.079_885_2, -0.154_404_4]),
            (11400, [0.320_013, -0.302_412_3]),
            (14000, [-0.230_909_6, -0.388_287_8]),
        ],
    },
    Render {
        name: "eq-solo",
        kind: 0,
        settings: &[(64, 2.0), (65, 1.0), (13, 12.0)],
        call: 128,
        moves: &[(4096, 72, 3.0), (8192, 72, 0.0)],
        latency: 1024,
        samples: &[
            (4100, [0.156_545_7, 0.079_703_4]),
            (4300, [-0.328_268, 0.249_478]),
            (5300, [0.063_062_8, -0.081_380_4]),
            (6000, [-0.161_107_6, -0.133_509_2]),
            (8300, [-0.399_950_4, -0.588_687_4]),
            (9300, [0.662_780_3, -0.677_532_4]),
            (9800, [0.440_872_8, 0.299_636_2]),
            (14000, [-0.608_268_7, 0.551_399_9]),
        ],
    },
    Render {
        name: "comp-look",
        kind: 1,
        settings: &[(7, 1.0)],
        call: 128,
        moves: &[(4096, 7, 8.0), (8192, 7, 0.0), (12032, 7, 10.0)],
        latency: 480,
        samples: &[
            (4000, [0.324_647_5, 0.072_903_8]),
            (4095, [-0.206_076_1, -0.193_903_3]),
            (4096, [0.208_175_3, -0.191_169_5]),
            (4300, [-0.008_586_6, -0.078_080_3]),
            (4479, [0.032_634_6, -0.113_277_2]),
            (4500, [0.058_884_9, 0.243_175]),
            (8191, [-0.224_912_8, -0.165_973]),
            (8192, [-0.277_131_9, 0.307_207_6]),
            (8400, [-0.158_888_7, -0.244_219]),
            (12031, [0.127_380_3, 0.208_971_6]),
            (12032, [0.314_295_6, -0.184_298_6]),
            (12500, [0.101_533_9, 0.170_714]),
        ],
    },
    Render {
        name: "ceiling-look",
        kind: 14,
        settings: &[(5, 1.0), (1, 6.0)],
        call: 128,
        moves: &[(4096, 5, 8.0), (8192, 5, 0.0), (12032, 5, 10.0)],
        latency: 480,
        samples: &[
            (4000, [0.852_154, 0.191_362_2]),
            (4095, [-0.539_645_7, -0.507_768_9]),
            (4096, [0.544_591_1, -0.500_103_5]),
            (4300, [-0.022_625_1, -0.205_735_7]),
            (4479, [0.086_462_9, -0.300_119_8]),
            (4500, [0.156_283_1, 0.645_397_1]),
            (8191, [-0.613_145_9, -0.452_467_2]),
            (8192, [-0.755_430_2, 0.837_413_2]),
            (8400, [-0.433_929_7, -0.666_969_4]),
            (12031, [0.349_199_4, 0.572_873_2]),
            (12032, [0.861_627, -0.505_246_3]),
            (12500, [0.281_236_3, 0.472_856_7]),
        ],
    },
    Render {
        name: "ceiling-tp",
        kind: 14,
        settings: &[(5, 0.0), (1, 6.0)],
        call: 128,
        moves: &[(4096, 7, 1.0), (8192, 7, 0.0), (12032, 7, 1.0)],
        latency: 16,
        samples: &[
            (4000, [-0.609_027_5, 0.118_147_9]),
            (4096, [-0.819_240_2, -0.828_403_7]),
            (4111, [0.067_174, -0.233_166_3]),
            (4200, [-0.602_764_7, -0.477_805_9]),
            (8191, [0.556_229_6, -0.129_322_4]),
            (8192, [-0.557_042_5, 0.617_495_6]),
            (8300, [-0.531_950_7, -0.196_036_6]),
            (12031, [0.339_195_5, 0.556_461_5]),
            (12032, [-0.193_530_6, -0.755_185_7]),
            (12060, [-0.534_882_6, 0.688_405_9]),
        ],
    },
    Render {
        name: "level-safe",
        kind: 18,
        settings: &[],
        call: 128,
        moves: &[(8192, 7, 0.0), (16384, 7, 1.0), (20480, 4, 0.0)],
        latency: 241,
        samples: &[
            (8000, [-0.200_739_2, -0.292_382_4]),
            (8191, [0.035_972_1, -0.572_278_4]),
            (8192, [-0.662_876_6, 0.734_815_3]),
            (8300, [-0.626_996_2, -0.231_063_2]),
            (16383, [-0.546_135_3, 0.421_798_8]),
            (16384, [0.0, 0.0]),
            (17344, [0.0, 0.0]),
            (17345, [0.320_028_7, 0.602_035_7]),
            (17500, [-0.351_985_8, 0.517_608]),
            (20479, [-0.323_654_7, -0.083_820_3]),
            (20480, [0.0, 0.0]),
            (20720, [0.0, 0.0]),
            (20721, [-0.683_438_2, 0.497_930_5]),
            (21000, [-0.419_278_5, 0.220_182_3]),
        ],
    },
];

fn noise(frames: usize) -> Vec<Frame> {
    let mut seed = 1_u32;
    let mut sample = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as i32 as f32 / 2_147_483_648.0 * 0.8
    };
    (0..frames)
        .map(|_| {
            let left = sample();
            [left, sample()]
        })
        .collect()
}

fn play(effect: &mut Effect, moves: &[(usize, u32, f32)], call: usize, frames: &mut [Frame]) {
    for (index, frames) in frames.chunks_mut(call).enumerate() {
        let start = index * call;
        for &(_, control, value) in moves.iter().filter(|(frame, ..)| *frame == start) {
            effect.set_parameter(control, value);
        }
        effect.process(
            frames,
            ProcessContext {
                start_frame: start as u64,
                beat: start as f64 / 24_000.0,
                bpm: 120.0,
                playing: false,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
    }
}

#[test]
fn controls_that_change_latency_or_a_kernel_move_like_the_pinned_devices() {
    for case in &RENDERS {
        let device = config(case.kind, case.settings);
        let mut effect = Effect::prepare(&device, 48_000, case.call).unwrap();
        let frames = case.samples.last().unwrap().0 + 1;
        let mut audio = noise(frames);
        HEAP_OPERATIONS.set(Some(0));
        play(&mut effect, case.moves, case.call, &mut audio);
        assert_eq!(HEAP_OPERATIONS.take(), Some(0), "{}", case.name);
        assert_eq!(
            effect.playing_latency_frames(),
            case.latency,
            "{}",
            case.name
        );
        for &(frame, expected) in case.samples {
            for (actual, expected) in audio[frame].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() <= 1.0e-5,
                    "{} at {frame}: {actual} instead of {expected}",
                    case.name
                );
            }
        }
    }
}

#[test]
fn a_moving_linear_phase_eq_starts_again_from_its_settings_after_a_reset() {
    let render = |effect: &mut Effect| {
        let mut audio = noise(4_096);
        play(effect, &[], 128, &mut audio);
        audio
    };
    let settings = [(64, 2.0), (65, 0.0), (13, 9.0), (50, 1.0)];
    let mut fresh = Effect::prepare(&config(0, &settings), 48_000, 128).unwrap();
    let expected = render(&mut fresh);
    fresh.reset();
    assert_eq!(render(&mut fresh), expected, "settled");

    let mut moved = Effect::prepare(&config(0, &[(64, 2.0), (65, 0.0)]), 48_000, 128).unwrap();
    render(&mut moved);
    moved.set_parameter(13, 9.0);
    moved.set_parameter(50, 1.0);
    let mut short = noise(128);
    play(&mut moved, &[], 128, &mut short);
    moved.reset();
    assert_eq!(render(&mut moved), expected, "while gliding");
}

#[test]
fn a_divided_call_glides_the_linear_phase_eq_once() {
    let device = config(0, &[(64, 2.0), (65, 0.0)]);
    let render = |pieces: &[usize]| {
        let mut effect = Effect::prepare(&device, 48_000, 256).unwrap();
        let mut audio = noise(4_096);
        for (index, call) in audio.chunks_mut(256).enumerate() {
            if index == 4 {
                effect.set_parameter(13, 12.0);
            }
            let mut offset = 0;
            for &frames in pieces {
                effect.set_ramp_frames(256 - offset);
                play(&mut effect, &[], 256, &mut call[offset..offset + frames]);
                offset += frames;
            }
        }
        audio
    };
    assert_eq!(render(&[100, 28, 128]), render(&[256]));
}

/// A loud start, then noise 26 dB lower: settings, moves and samples.
type Hold = (
    &'static str,
    [(usize, f32); 4],
    &'static [(usize, u32, f32)],
    [(usize, Frame); 6],
);

/// Controls 8 and 22 are Env Hold and Env Hold Time, whose top is endless.
const HOLDS: [Hold; 4] = [
    (
        "an endless hold uses up the time that a finite one then has",
        [(5, 1.0), (7, 0.5), (8, 1.0), (22, 1.0)],
        &[(32_768, 22, 0.5)],
        [
            (8_000, [-0.012_653_2, 0.020_193_8]),
            (24_000, [0.001_081_3, -0.030_741_8]),
            (32_700, [-0.003_069_2, -0.000_568_5]),
            (32_800, [0.032_586_8, -0.022_909_5]),
            (34_000, [-0.007_203_3, -0.041_310_8]),
            (40_000, [-0.013_934_3, 0.012_828_9]),
        ],
    ),
    (
        "a finite hold ends when the rest of that time has passed",
        [(5, 1.0), (7, 0.5), (8, 1.0), (22, 1.0)],
        &[(12_288, 22, 0.5)],
        [
            (8_000, [-0.012_653_2, 0.020_193_8]),
            (12_300, [-0.007_156_9, 0.021_065_3]),
            (20_000, [-0.031_974_8, 0.037_924]),
            (23_200, [0.003_808_6, -0.019_257_7]),
            (24_000, [0.008_681_8, 0.042_890_5]),
            (26_000, [0.013_693_7, 0.011_499]),
        ],
    ),
    (
        "an endless hold keeps the value it finds when it is turned on",
        [(5, 1.0), (7, 0.8), (8, 0.0), (22, 1.0)],
        &[(6_144, 8, 1.0), (32_768, 8, 0.0)],
        [
            (6_100, [0.018_527_8, 0.015_537_7]),
            (6_200, [-0.017_322_4, 0.007_516_3]),
            (12_000, [-0.019_510_1, -0.026_375]),
            (32_700, [-0.002_852_4, -0.000_649_8]),
            (33_000, [0.037_708_1, -0.015_419_5]),
            (36_000, [-0.021_224_2, 0.009_938_5]),
        ],
    ),
    (
        "a finite hold also keeps the value it finds",
        [(5, 1.0), (7, 0.8), (8, 0.0), (22, 0.8)],
        &[(6_144, 8, 1.0)],
        [
            (6_100, [0.018_527_8, 0.015_537_7]),
            (6_200, [-0.017_322_4, 0.007_516_3]),
            (12_000, [-0.019_510_1, -0.026_375]),
            (16_000, [0.031_184_1, 0.001_649_6]),
            (20_000, [-0.041_331_3, 0.006_112_9]),
            (30_000, [0.010_263_5, -0.003_699_6]),
        ],
    ),
];

#[test]
fn auto_filter_holds_its_envelope_like_nota_when_hold_changes_while_it_runs() {
    for (name, settings, moves, samples) in &HOLDS {
        let mut effect = Effect::prepare(&config(7, settings), 48_000, 128).unwrap();
        let mut audio = noise(samples[5].0 + 1);
        for frame in &mut audio[4_096..] {
            *frame = frame.map(|sample| sample * 0.05);
        }
        play(&mut effect, moves, 128, &mut audio);
        for &(at, expected) in samples {
            for (actual, expected) in audio[at].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() <= 1.0e-5,
                    "{name}, frame {at}: {actual} instead of {expected}"
                );
            }
        }
    }
}

#[test]
fn auto_filter_reports_a_hold_only_while_it_keeps_the_envelope() {
    // The meter behind the card's "(held)", with Hold off and then on and endless.
    for (hold, expected) in [(0.0, 0.0), (1.0, 1.0)] {
        let settings = [(5, 1.0), (7, 0.8), (8, hold), (22, 1.0)];
        let mut effect = Effect::prepare(&config(7, &settings), 48_000, 128).unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut held = |frames: &mut [Frame]| {
            play(&mut effect, &[], 128, frames);
            let mut scope = [0.0; 16];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            scope[12]
        };
        assert_eq!(held(&mut [[0.5; 2]; 128]), 0.0, "rising");
        assert_eq!(held(&mut [[0.1; 2]; 128]), expected, "quieter");
        assert_eq!(held(&mut [[0.0; 2]; 128]), expected, "silent");
    }
}

type Stopped = (&'static str, u32, &'static [(usize, f32)], [Frame; 6]);

const STOPPED_FRAMES: [usize; 6] = [2_000, 6_000, 8_300, 16_000, 16_500, 24_000];

/// Nota's output for a song that waits at frame 30,000, plays from frame 8,192 and stops at 16,384.
#[rustfmt::skip]
const STOPPED: [Stopped; 10] = [
    (
        "Orbit",
        9,
        &[(0, 0.6)],
        [
            [0.295_576_8, -0.269_005_7],
            [0.568_271_6, 0.121_085_1],
            [-0.322_87, -0.181_388_8],
            [0.324_843_9, -0.084_433_1],
            [0.644_217_9, 0.192_436],
            [0.410_045_4, -0.090_025_2],
        ],
    ),
    (
        "Orbit in sync",
        9,
        &[(6, 1.0)],
        [
            [0.360_923_6, -0.180_640_2],
            [0.387_321, 0.232_879_3],
            [-0.379_619_7, -0.160_457_1],
            [0.327_887_4, -0.082_516_4],
            [0.667_501_9, 0.174_280_9],
            [0.151_462_8, -0.211_704_4],
        ],
    ),
    (
        "Flanger",
        23,
        &[(6, 0.0)],
        [
            [0.369_805_2, -0.483_197_6],
            [-0.246_037_4, 0.587_875_8],
            [-0.772_123_6, -0.163_805_5],
            [0.096_593_1, -0.203_468_7],
            [0.343_683_2, 0.196_339_8],
            [0.470_109_8, -0.163_273_6],
        ],
    ),
    (
        "Flanger in sync",
        23,
        &[(6, 1.0)],
        [
            [0.292_143_7, -0.197_17],
            [0.358_287_5, 0.392_058_1],
            [-0.329_007, -0.470_447_5],
            [-0.133_687_5, -0.339_554_5],
            [0.190_816, 0.401_427],
            [0.163_656_6, 0.316_862_4],
        ],
    ),
    (
        "Phaser in sync",
        24,
        &[(6, 1.0)],
        [
            [0.513_680_1, -0.310_546_2],
            [0.598_357, 0.099_760_6],
            [-0.431_902_9, -0.202_353_9],
            [-0.047_751_6, -0.366_038_9],
            [0.456_203_2, 0.775_322_9],
            [0.676_617, -0.293_527_2],
        ],
    ),
    (
        "Chorus in sync",
        25,
        &[(2, 1.0)],
        [
            [0.256_865_9, -0.406_256_4],
            [0.362_070_2, 0.043_100_4],
            [-0.168_240_1, -0.033_182_6],
            [0.294_403_2, -0.269_510_1],
            [0.449_624_5, 0.051_212_7],
            [0.422_155_4, -0.344_064_5],
        ],
    ),
    (
        "Auto Filter",
        7,
        &[(16, 1.0), (9, 0.8), (10, 0.6)],
        [
            [0.067_312_3, -0.068_188_8],
            [0.537_300_5, 0.024_152],
            [0.024_114_8, -0.221_718_8],
            [-0.475_545, 0.546_665_2],
            [-0.052_907, -0.258_841_3],
            [0.169_186_2, 0.247_698_2],
        ],
    ),
    (
        "Auto Filter in sync",
        7,
        &[(16, 1.0), (9, 0.8), (19, 1.0)],
        [
            [-0.349_998_8, -0.417_909_6],
            [-0.008_785_4, 0.330_981],
            [-0.846_931_5, -0.319_824],
            [-0.038_406_6, -0.076_480_7],
            [-0.008_105_4, -0.044_759_8],
            [0.032_240_7, 0.042_625_7],
        ],
    ),
    (
        "Vintage in sync",
        8,
        &[(3, 0.8), (4, 0.5), (18, 1.0)],
        [
            [-0.423_093_3, -0.283_895_3],
            [0.580_444_4, 0.190_343_2],
            [-0.568_193_2, -0.084_449_6],
            [0.833_534_5, 0.064_899_7],
            [0.772_227_9, -0.324_067_6],
            [-0.024_692_7, -0.111_206_3],
        ],
    ),
    (
        "Forge",
        17,
        &[(7, 0.8), (10, 0.0)],
        [
            [0.457_678_9, -0.457_678_9],
            [0.408_006_8, 0.408_006_8],
            [-0.349_782_4, -0.349_782_4],
            [0.409_231_8, -0.409_231_8],
            [0.414_715_5, 0.414_715_5],
            [0.523_792_2, -0.518_666_1],
        ],
    ),
];

#[test]
fn lfos_run_on_by_themselves_while_the_song_is_stopped_like_nota() {
    for (name, kind, settings, samples) in &STOPPED {
        let mut effect = Effect::prepare(&config(*kind, settings), 48_000, 128).unwrap();
        let mut audio = noise(24_576);
        let mut song = 30_000_u32;
        for (block, frames) in audio.chunks_mut(128).enumerate() {
            let playing = (8_192..16_384).contains(&(block * 128));
            effect.process(
                frames,
                ProcessContext {
                    start_frame: block as u64 * 128,
                    beat: f64::from(song) / 24_000.0,
                    bpm: 120.0,
                    playing,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
            if playing {
                song += 128;
            }
        }
        // Vintage's saturation is rounded differently here; the wrong phase is off by more than 0.1.
        let tolerance = if *kind == 8 { 5.0e-4 } else { 1.0e-5 };
        for (at, expected) in STOPPED_FRAMES.into_iter().zip(samples) {
            for (actual, expected) in audio[at].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() <= tolerance,
                    "{name}, frame {at}: {actual} instead of {expected}"
                );
            }
        }
    }
}

#[test]
fn modulation_meters_say_whether_the_song_plays() {
    // The slots that hold Nota's "playing" (AutoPan.cpp:218, Flanger.cpp:267, Phaser.cpp:269,
    // Chorus.cpp:330).
    for (kind, playing_slot) in [(9, 9), (23, 8), (24, 8), (25, 12)] {
        let mut effect = Effect::prepare(&config(kind, &[]), 48_000, 128).unwrap();
        let observer = effect.enable_observation().unwrap();
        for playing in [false, true, false] {
            effect.process(
                &mut [[0.5; 2]; 128],
                ProcessContext {
                    start_frame: 0,
                    beat: 1.0,
                    bpm: 120.0,
                    playing,
                    beats_per_bar: 4.0,
                    sidechain: None,
                },
            );
            let mut scope = [0.0; 1024];
            assert!(observer.read_scope(&mut scope) > playing_slot);
            assert_eq!(
                scope[playing_slot],
                f32::from(u8::from(playing)),
                "kind {kind}"
            );
        }
    }
}
