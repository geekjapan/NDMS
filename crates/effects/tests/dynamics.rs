// SPDX-License-Identifier: AGPL-3.0-only

use ndms_effects::{Effect, Frame, ProcessContext, Sidechain};
use serde_json::{Value, json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct AudioAllocator;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: AudioAllocator = AudioAllocator;

fn count_heap_op() {
    let _ = HEAP_OPS.try_with(|ops| {
        if let Some(count) = ops.get() {
            ops.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for AudioAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn context(start_frame: usize, key: Option<&[Frame]>) -> ProcessContext<'_> {
    ProcessContext {
        start_frame: start_frame as u64,
        beat: start_frame as f64 / 24_000.0,
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: key.map(|frames| Sidechain {
            frames,
            gain_db: 3.0,
            mix: 0.4,
        }),
    }
}

fn render(effect: &mut Effect, audio: &mut [Frame], key: Option<&[Frame]>, block: usize) {
    HEAP_OPS.set(Some(0));
    for (i, chunk) in audio.chunks_mut(block).enumerate() {
        let start = i * block;
        effect.process(
            chunk,
            context(start, key.map(|key| &key[start..start + chunk.len()])),
        );
    }
    let ops = HEAP_OPS.replace(None);
    assert_eq!(ops, Some(0));
}

fn signal(length: usize) -> (Vec<Frame>, Vec<Frame>) {
    let mut seed = 42u32;
    (0..length)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
            let envelope = if i < 513 {
                0.08
            } else if i < 2048 {
                0.7
            } else {
                0.23
            };
            let sine = (i as f64 * 0.136528380740038).sin() as f32;
            let cosine = (i as f64 * 0.811578102177363).cos() as f32;
            let l = envelope * (0.65 * sine + 0.2 * cosine + 0.15 * noise);
            let r = envelope * (0.45 * sine - 0.4 * cosine - 0.15 * noise);
            let external = (if i < 127 { 0.02 } else { 0.6 }) * sine;
            ([l, r], [external, 0.75 * external])
        })
        .unzip()
}

fn dyneq(overrides: &[(usize, f32)]) -> Value {
    let mut params = vec![0.0; 137];
    let default_bands = [
        (1.0, 0.0, 30.0, 0.71),
        (1.0, 2.0, 120.0, 1.0),
        (1.0, 2.0, 800.0, 0.90),
        (1.0, 2.0, 3000.0, 1.50),
        (0.0, 2.0, 4500.0, 1.0),
        (0.0, 2.0, 6000.0, 1.20),
        (1.0, 4.0, 10000.0, 0.71),
        (1.0, 5.0, 20000.0, 0.71),
    ];
    for (slot, (on, shape, frequency, q)) in params.chunks_exact_mut(10).zip(default_bands) {
        slot.copy_from_slice(&[on, shape, frequency, 0.0, q, 0.0, -24.0, -6.0, 10.0, 120.0]);
    }
    params[83] = 1.0;
    params[117..125].fill(6.0);
    for &(index, value) in overrides {
        params[index] = value;
    }
    json!({"builtinKind":13,"params":params})
}

struct Scenario {
    name: &'static str,
    device: Value,
    external: bool,
    length: usize,
    latency: usize,
}

fn scenarios() -> [Scenario; 10] {
    [
        (
            "compressor-default",
            json!({"builtinKind":1}),
            false,
            4096,
            0,
        ),
        (
            "compressor-key",
            json!({"builtinKind":1,"params":[-18,3,0.2,120,0,6,100,3,2,0,0,48,1,80,4500]}),
            true,
            4096,
            144,
        ),
        (
            "ceiling-sample",
            json!({"builtinKind":14,"params":[-1,9,120,1,2,3,35,0,0,100]}),
            true,
            4096,
            144,
        ),
        (
            "ceiling-true",
            json!({"builtinKind":14,"params":[-1,9,120,0,0,0,100,1]}),
            false,
            4096,
            16,
        ),
        ("dyneq-default", json!({"builtinKind":13}), false, 4096, 0),
        (
            "dyneq-dynamic",
            dyneq(&[
                (21, 2.0),
                (22, 1043.0),
                (23, 4.0),
                (24, 2.0),
                (25, 1.0),
                (26, -36.0),
                (27, -18.0),
                (28, 1.0),
                (29, 90.0),
                (86, 1.0),
                (103, 4.0),
                (111, 1.0),
                (119, 9.0),
                (135, 1.0),
            ]),
            true,
            4096,
            144,
        ),
        (
            "dyneq-natural",
            dyneq(&[(13, 8.0), (16, -30.0), (134, 1.0)]),
            false,
            4096,
            0,
        ),
        (
            "dyneq-solo",
            dyneq(&[(82, 2.0), (102, 2.0)]),
            false,
            4096,
            0,
        ),
        (
            "autogain-manual",
            json!({"builtinKind":18,"params":[0.611,0.5,0,0.57,0,0.841,0.5,1,0.833,0.72]}),
            false,
            4096,
            241,
        ),
        (
            "autogain-auto",
            json!({"builtinKind":18,"params":[0.611,0.5,1,0.5,0,0,0.5,0]}),
            true,
            96000,
            0,
        ),
    ]
    .map(|(name, device, external, length, latency)| Scenario {
        name,
        device,
        external,
        length,
        latency,
    })
}

// Captured via the fixed Nota revision's DeviceRegistry, 48 kHz with 128-frame blocks.
// Rows follow scenarios(); columns are frames 767, 1389, 2029, and the final frame.
const NATIVE_CHECKPOINTS: [[Frame; 4]; 10] = [
    [
        [-0.1579381, -0.6091484],
        [0.1827263, 0.3610092],
        [0.177331, -0.0134506],
        [0.01849, -0.0677298],
    ],
    [
        [-0.1053014, 0.0912966],
        [0.0531094, 0.0089624],
        [-0.0661923, 0.0491933],
        [-0.0472057, -0.0075384],
    ],
    [
        [-0.4682421, 0.3775589],
        [0.2435236, 0.0416998],
        [-0.2988546, 0.2243335],
        [-0.221283, -0.0357666],
    ],
    [
        [0.7833219, -0.0355096],
        [-0.6874117, -0.0952415],
        [-0.4428371, -0.7302796],
        [-0.1283845, -0.2505567],
    ],
    [
        [-0.1962063, -0.6185415],
        [0.2905716, 0.5335152],
        [0.3284762, -0.0320071],
        [0.0284699, -0.0926744],
    ],
    [
        [-0.323551, 0.2686157],
        [0.1982031, -0.1002837],
        [-0.2152878, 0.1918862],
        [-0.1545196, 0.0620584],
    ],
    [
        [-0.2044436, 0.131737],
        [0.1064946, 0.1619509],
        [-0.206629, 0.0927583],
        [-0.1308332, -0.0844117],
    ],
    [
        [0.0025264, -0.0025264],
        [-0.0010637, 0.0010637],
        [-0.0035682, 0.0035682],
        [-0.0027358, 0.0027358],
    ],
    [
        [0.44899, -0.1979242],
        [-0.3556384, 0.0547184],
        [-0.2771865, -0.7186319],
        [-0.2829264, -0.4286159],
    ],
    [
        [-0.1631174, -0.6291244],
        [0.2754914, 0.5442834],
        [0.3065747, -0.0232537],
        [0.0208331, -0.2077606],
    ],
];

#[test]
fn fixed_native_scenarios_preserve_latency_and_reset() {
    let oracle = std::env::var_os("NDMS_DYNAMICS_NATIVE_DIR");
    for (scenario, expected) in scenarios().into_iter().zip(NATIVE_CHECKPOINTS) {
        let mut effect = Effect::prepare(&scenario.device, 48_000, 128).unwrap();
        let (input, key) = signal(scenario.length);
        let key = scenario.external.then_some(key.as_slice());
        let mut actual = input.clone();
        assert_eq!(
            effect.latency_frames(),
            scenario.latency,
            "{}",
            scenario.name
        );
        render(&mut effect, &mut actual, key, 128);
        assert!(
            actual.iter().flatten().all(|v| v.is_finite()),
            "{}",
            scenario.name
        );
        effect.reset();
        let mut rerender = input;
        render(&mut effect, &mut rerender, key, 128);
        assert_eq!(rerender, actual, "{} reset", scenario.name);

        for (index, expected) in [767, 1389, 2029, actual.len() - 1]
            .into_iter()
            .zip(expected)
        {
            for (actual, expected) in actual[index].into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 3e-5,
                    "{} native frame {index}: {actual} != {expected}",
                    scenario.name
                );
            }
        }

        if let Some(dir) = &oracle {
            let file = std::path::Path::new(dir).join(format!("{}.f32", scenario.name));
            let bytes = std::fs::read(file).unwrap();
            assert_eq!(bytes.len(), actual.len() * 8);
            let native = bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap()));
            let error = actual
                .iter()
                .flatten()
                .zip(native)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            eprintln!("{}: native max sample error {error}", scenario.name);
            assert!(
                error < 3e-5,
                "{} native max sample error {error}",
                scenario.name
            );
        }
    }
}

#[test]
fn delay_is_audible_and_only_dynamic_eq_rejects_latency_modulation() {
    // Of these, only DynamicEq.h:117 overrides isLatencyConfigurationParam (Device.h:112).
    for (device, latency_parameter, latency) in [
        (
            json!({"builtinKind":1,"params":[-18,1,10,120,0,6,100,4]}),
            7,
            192,
        ),
        (dyneq(&[(0, 0.0), (70, 0.0), (135, 1.0)]), 135, 144),
        (json!({"builtinKind":14,"params":[0,0,120,0,0,4]}), 5, 192),
        (json!({"builtinKind":18}), 7, 961),
    ] {
        let mut effect = Effect::prepare(&device, 48_000, 127).unwrap();
        let fixed = device["builtinKind"] == 13;
        assert_eq!(effect.supports_parameter(latency_parameter), !fixed);
        effect.set_parameter(latency_parameter, 0.0);
        let playing = if fixed { latency } else { 0 };
        assert_eq!(effect.playing_latency_frames(), playing);
        // The song keeps its compensation until an edit (EngineDeviceParams.cpp:126-131).
        assert_eq!(effect.latency_frames(), latency);
        let authored = device["params"][latency_parameter as usize].as_f64();
        effect.set_parameter(latency_parameter, authored.unwrap_or(1.0) as f32);
        assert_eq!(effect.playing_latency_frames(), latency);
        let mut audio = vec![[0.0; 2]; 1300];
        audio[0] = [0.025, -0.025];
        render(&mut effect, &mut audio, None, 127);
        assert_eq!(audio.iter().position(|x| x[0].abs() > 1e-6), Some(latency));
    }
}

#[test]
fn compressor_key_changes_gain_and_disabling_external_restores_self_detector() {
    let device = json!({"builtinKind":1,"params":[-36,6,0.1]});
    let mut effect = Effect::prepare(&device, 48_000, 64).unwrap();
    assert_eq!(effect.parameter_index("External Key"), Some(19));
    let source = [[0.03, 0.03]; 1024];
    let key = [[0.7, 0.7]; 1024];
    let mut keyed = source;
    render(&mut effect, &mut keyed, Some(&key), 64);
    effect.reset();
    effect.set_parameter(19, 0.0);
    let mut internal = source;
    render(&mut effect, &mut internal, Some(&key), 64);
    effect.reset();
    let mut reference = source;
    render(&mut effect, &mut reference, None, 64);
    assert_eq!(internal, reference);
    assert!(keyed[1023][0] < reference[1023][0] / 8.0);
}

#[test]
fn legacy_parameter_prefix_clamps_and_binary_payload_returns_error() {
    let presets = [
        (1, vec![-18.0, 20.0], vec![-18.0, 1e3]),
        (13, vec![1.0, 9.0, 30.0], vec![1.0, 1e3, 30.0]),
        (14, vec![-12.0, 24.0], vec![-1e3, 1e3]),
        (18, vec![0.0, 1.0], vec![-1e3, 1e3]),
    ];
    for rate in [8000, 192000] {
        for (kind, bounded, over) in &presets {
            let a = json!({"builtinKind":kind,"params":bounded});
            let b = json!({"builtinKind":kind,"params":over});
            let mut a = Effect::prepare(&a, rate, 127).unwrap();
            let mut b = Effect::prepare(&b, rate, 127).unwrap();
            let mut bounded = signal(8192).0;
            let mut clamped = bounded.clone();
            render(&mut a, &mut bounded, None, 127);
            render(&mut b, &mut clamped, None, 127);
            assert_eq!(bounded, clamped, "kind {kind}");
            assert!(bounded.iter().flatten().all(|sample| sample.is_finite()));
            let payload = json!({"builtinKind":kind,"state":"state.bin"});
            // These effects read no state. Nota drops it without a check (Device.h:92-93).
            assert!(Effect::prepare_with_state(&payload, Some(&[1]), rate, 127).is_ok());
        }
    }
}

#[test]
fn dynamic_eq_accepts_saved_band_annotations() {
    let device = json!({"builtinKind":13,"state":"eq-state.bin"});
    let mut annotations = b"NEQ1".to_vec();
    for field in ["低域", "Band note"]
        .into_iter()
        .chain(std::iter::repeat_n("", 14))
    {
        annotations.extend_from_slice(&(field.len() as u16).to_le_bytes());
        annotations.extend_from_slice(field.as_bytes());
    }
    let mut annotated =
        Effect::prepare_with_state(&device, Some(&annotations), 48000, 128).unwrap();
    let mut plain = Effect::prepare(&json!({"builtinKind":13}), 48000, 128).unwrap();
    let mut a = signal(1024).0;
    let mut b = a.clone();
    render(&mut annotated, &mut a, None, 128);
    render(&mut plain, &mut b, None, 128);
    assert_eq!(a, b);
    let malformed = &annotations[..annotations.len() - 1];
    // Nota keeps the bands before the damage and plays (SlotAnnotationState.h:89-111).
    assert!(Effect::prepare_with_state(&device, Some(malformed), 48000, 128).is_ok());
}

#[test]
fn automation_and_resume_keep_processing_allocation_free() {
    for (kind, index, automation) in [
        (1, 4, [0.0, 4.0, 12.0, 2.0]),
        (13, 13, [0.0, 4.0, -8.0, 2.0]),
        (14, 1, [0.0, 4.0, 12.0, 2.0]),
        (18, 3, [0.5, 0.9, 0.1, 0.75]),
    ] {
        let mut effect = Effect::prepare(&json!({"builtinKind":kind}), 48000, 128).unwrap();
        let latency = effect.latency_frames();
        assert!(effect.supports_parameter(index));
        let mut silence = [[0.0; 2]; 128];
        for i in 0..140 {
            effect.process(&mut silence, context(i * 128, None));
        }
        assert_eq!(silence, [[0.0; 2]; 128]);

        let mut impulse = vec![[0.0; 2]; latency + 1];
        impulse[0] = [0.025, 0.025];
        render(&mut effect, &mut impulse, None, 128);
        assert!(impulse[latency][0].abs() > 0.001, "kind {kind}");

        let (input, _) = signal(1024);
        let mut actual = input.clone();
        for (step, gain) in automation.into_iter().enumerate() {
            let offset = 17600 + latency + 1 + step * 256;
            let block = &mut actual[step * 256..(step + 1) * 256];
            HEAP_OPS.set(Some(0));
            effect.set_parameter(index, gain);
            effect.process(&mut block[..128], context(offset, None));
            effect.process(&mut block[128..], context(offset + 128, None));
            assert_eq!(HEAP_OPS.replace(None), Some(0));
        }
        assert!(actual.iter().flatten().all(|sample| sample.is_finite()));
        assert_ne!(actual, input);
    }
}

#[test]
fn ceiling_true_peak_catches_a_burst_under_the_sample_ceiling() {
    let mut input = [[0.0; 2]; 4096];
    for (index, frame) in input[2048..2064].iter_mut().enumerate() {
        *frame = [if index % 4 < 2 { 0.85 } else { -0.85 }; 2];
    }
    for block in [32, 257] {
        let peak = |true_peak| {
            let config = json!({"builtinKind":14,"params":[-1,0,120,0,0,0,100,true_peak]});
            let mut device = Effect::prepare(&config, 44100, block).unwrap();
            let mut audio = input;
            render(&mut device, &mut audio, None, block);
            audio
                .iter()
                .flatten()
                .map(|sample| sample.abs())
                .fold(0.0_f32, f32::max)
        };
        assert_eq!(peak(0), 0.85);
        let protected = peak(1);
        assert!(
            (0.50..0.80).contains(&protected),
            "sample peak after true-peak protection {protected}"
        );
    }
}

#[test]
fn ceiling_follows_the_pinned_limiter_across_keys_high_pass_and_link() {
    // RMS of Nota ea4778c2 Ceiling.cpp over blocks 94..188, for Character, SC HP and StereoLink:
    // [no key, loud key, quiet key, loud key with True Peak], left and right.
    #[rustfmt::skip]
    let expected: [(f32, f32, f32, [[f32; 2]; 4]); 27] = [
        (0., 20., 0., [[0.357084, 0.238461], [0.184558, 0.122974], [0.357073, 0.238449], [0.184505, 0.122940]]),
        (0., 20., 40., [[0.357120, 0.238461], [0.184558, 0.122974], [0.357108, 0.238449], [0.184505, 0.122940]]),
        (0., 20., 100., [[0.357173, 0.238461], [0.184558, 0.122974], [0.357161, 0.238449], [0.184505, 0.122940]]),
        (0., 120., 0., [[0.368389, 0.248605], [0.368071, 0.248293], [0.368389, 0.248605], [0.354624, 0.236283]]),
        (0., 120., 40., [[0.368400, 0.248605], [0.368079, 0.248293], [0.368400, 0.248605], [0.354624, 0.236283]]),
        (0., 120., 100., [[0.368416, 0.248605], [0.368091, 0.248293], [0.368416, 0.248605], [0.354624, 0.236283]]),
        (0., 500., 0., [[0.435799, 0.392146], [0.404250, 0.307801], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (0., 500., 40., [[0.435799, 0.392146], [0.404250, 0.307801], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (0., 500., 100., [[0.435799, 0.392146], [0.404250, 0.307801], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (1., 20., 0., [[0.366720, 0.248756], [0.203427, 0.135550], [0.366666, 0.248683], [0.203203, 0.135403]]),
        (1., 20., 40., [[0.367279, 0.248756], [0.203427, 0.135550], [0.367221, 0.248683], [0.203203, 0.135403]]),
        (1., 20., 100., [[0.368134, 0.248756], [0.203427, 0.135550], [0.368068, 0.248683], [0.203203, 0.135403]]),
        (1., 120., 0., [[0.376351, 0.258539], [0.374923, 0.256601], [0.376351, 0.258539], [0.354624, 0.236283]]),
        (1., 120., 40., [[0.376525, 0.258539], [0.375052, 0.256601], [0.376525, 0.258539], [0.354624, 0.236283]]),
        (1., 120., 100., [[0.376790, 0.258539], [0.375248, 0.256601], [0.376790, 0.258539], [0.354624, 0.236283]]),
        (1., 500., 0., [[0.435799, 0.392146], [0.409594, 0.321440], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (1., 500., 40., [[0.435799, 0.392146], [0.409594, 0.321440], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (1., 500., 100., [[0.435799, 0.392146], [0.409594, 0.321440], [0.435799, 0.392146], [0.354624, 0.236283]]),
        (2., 20., 0., [[0.317034, 0.224534], [0.177905, 0.120991], [0.317023, 0.224524], [0.177858, 0.120958]]),
        (2., 20., 40., [[0.317075, 0.224534], [0.177905, 0.120991], [0.317063, 0.224524], [0.177858, 0.120958]]),
        (2., 20., 100., [[0.317136, 0.224534], [0.177905, 0.120991], [0.317124, 0.224524], [0.177858, 0.120958]]),
        (2., 120., 0., [[0.328074, 0.233005], [0.327710, 0.232727], [0.328074, 0.233005], [0.314754, 0.222588]]),
        (2., 120., 40., [[0.328086, 0.233005], [0.327720, 0.232727], [0.328086, 0.233005], [0.314754, 0.222588]]),
        (2., 120., 100., [[0.328105, 0.233005], [0.327734, 0.232727], [0.328105, 0.233005], [0.314754, 0.222588]]),
        (2., 500., 0., [[0.424823, 0.362498], [0.383270, 0.280244], [0.424823, 0.362498], [0.314754, 0.222588]]),
        (2., 500., 40., [[0.424823, 0.362498], [0.383270, 0.280244], [0.424823, 0.362498], [0.314754, 0.222588]]),
        (2., 500., 100., [[0.424823, 0.362498], [0.383270, 0.280244], [0.424823, 0.362498], [0.314754, 0.222588]]),
    ];
    const BLOCK: usize = 256;
    let tone = |n: usize, hz: usize, level: f64| {
        (level * (std::f64::consts::TAU * (n * hz % 48_000) as f64 / 48_000.0).sin()) as f32
    };
    for (character, high_pass, link, levels) in expected {
        for (mode, expected) in levels.into_iter().enumerate() {
            let true_peak = u8::from(mode == 3);
            let config = json!({"builtinKind":14,"params":[
                -6, 0, 120, 0, character, 3, link, true_peak, 0, high_pass]});
            let mut effect = Effect::prepare(&config, 48_000, BLOCK).unwrap();
            let mut energy = [0.0_f64; 2];
            for block in 0..188 {
                let at = |i| block * BLOCK + i;
                let mut audio: [Frame; BLOCK] =
                    std::array::from_fn(|i| [tone(at(i), 220, 0.9), tone(at(i), 330, 0.6)]);
                let level = if mode == 2 { 0.1 } else { 1.0 };
                let key: [Frame; BLOCK] = std::array::from_fn(|i| {
                    [
                        tone(at(i), 60, 1.5 * level) + tone(at(i), 1000, 0.3 * level),
                        tone(at(i), 2000, 0.7 * level),
                    ]
                });
                let sidechain = (mode != 0).then_some(Sidechain {
                    frames: &key,
                    gain_db: 0.0,
                    mix: 1.0,
                });
                effect.process(
                    &mut audio,
                    ProcessContext {
                        sidechain,
                        ..context(at(0), None)
                    },
                );
                if block >= 94 {
                    for frame in audio {
                        for (energy, sample) in energy.iter_mut().zip(frame) {
                            *energy += f64::from(sample).powi(2);
                        }
                    }
                }
            }
            let rms = energy.map(|energy| (energy / (94 * BLOCK) as f64).sqrt() as f32);
            for (actual, expected) in rms.into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 2e-5,
                    "character {character}, high-pass {high_pass}, link {link}, key {mode}: {rms:?} {expected}"
                );
            }
        }
    }
}

#[test]
fn level_holds_through_silence_and_a_decaying_tail_like_nota() {
    // Nota ea4778c2 AutoGain.cpp on the same signal, for the key and Scale:
    // [correction, measured loudness, silent] after each of BLOCKS.
    const BLOCKS: [usize; 7] = [749, 1_000, 6_374, 7_124, 8_000, 9_374, 10_124];
    #[rustfmt::skip]
    let expected: [(bool, f32, [[f32; 3]; 7]); 6] = [
        (false, 0.0, [[6.5360, -20.7272, 0.0], [7.2159, -24.7219, 0.0], [7.2159, -24.7219, 1.0], [-2.5192, -11.1848, 0.0], [9.4975, -36.4772, 1.0], [9.4975, -36.4772, 1.0], [6.8571, -20.7272, 0.0]]),
        (false, 0.5, [[7.2748, -21.2272, 0.0], [7.4655, -21.7367, 0.0], [7.4655, -21.7367, 1.0], [-1.4891, -12.3783, 0.0], [1.8407, -16.2241, 1.0], [1.8407, -16.2241, 1.0], [4.8839, -19.0195, 0.0]]),
        (false, 1.0, [[7.9985, -22.1328, 0.0], [8.0338, -22.1457, 0.0], [8.0338, -22.1457, 1.0], [3.3026, -16.1842, 0.0], [2.1045, -16.0941, 1.0], [2.1045, -16.0941, 1.0], [2.7694, -16.9958, 0.0]]),
        (true, 0.0, [[-5.1565, -20.7272, 0.0], [1.0356, -35.2608, 0.0], [6.0754, -42.6632, 1.0], [-11.5912, -11.1848, 0.0], [-0.7810, -36.5867, 1.0], [-0.7810, -36.5867, 1.0], [-5.1475, -20.7272, 0.0]]),
        (true, 0.5, [[-5.3430, -21.2272, 0.0], [-3.6214, -23.1650, 0.0], [-2.5633, -24.1520, 1.0], [-11.9940, -12.4350, 0.0], [-11.9940, -16.2878, 1.0], [-11.9940, -16.2878, 1.0], [-7.1681, -19.0520, 0.0]]),
        (true, 1.0, [[-5.1317, -22.1328, 0.0], [-5.0963, -22.3323, 0.0], [-5.0020, -22.3323, 1.0], [-10.3565, -16.2175, 0.0], [-11.7206, -16.1256, 1.0], [-11.7206, -16.1256, 1.0], [-9.8437, -17.0292, 0.0]]),
    ];
    let sine =
        |n: usize, hz: usize| (std::f64::consts::TAU * (n * hz % 48_000) as f64 / 48_000.0).sin();
    // 4 s of tone, 30 s of silence, 4 s of louder tone, a 12 s tail and 4 s of tone.
    let envelope = |block: usize, index: usize| match block {
        0..750 | 9_375.. => 0.1,
        750..6_375 => 0.0,
        6_375..7_125 => 0.3,
        _ => 0.3 * (-(((block - 7_125) * 256 + index) as f64) / 48_000.0 / 0.8).exp(),
    };
    for (keyed, scale, expected) in expected {
        let response = if scale == 0.5 { 0.0 } else { 1.0 };
        let config = json!({"builtinKind":18,"params":[
            0.611, scale, 1.0, 0.5, response, 0.3, 0.5, 1.0, 0.833, 0.5, 0.0]});
        let mut effect = Effect::prepare(&config, 48_000, 256).unwrap();
        let observer = effect.enable_observation().unwrap();
        let mut expected = BLOCKS.into_iter().zip(expected);
        let mut next = expected.next();
        for block in 0..=BLOCKS[6] {
            let start = block * 256;
            let mut audio: [Frame; 256] = std::array::from_fn(|index| {
                [(sine(start + index, 440) * envelope(block, index)) as f32; 2]
            });
            let on = !(3_000..7_500).contains(&block);
            let key: [Frame; 256] = std::array::from_fn(|index| {
                [if on {
                    (sine(start + index, 1_000) * 0.05) as f32
                } else {
                    0.0
                }; 2]
            });
            let sidechain = keyed.then_some(Sidechain {
                frames: &key,
                gain_db: 0.0,
                mix: 1.0,
            });
            effect.process(
                &mut audio,
                ProcessContext {
                    sidechain,
                    ..context(start, None)
                },
            );
            if let Some((at, values)) = next
                && at == block
            {
                let mut scope = [0.0; 21];
                assert_eq!(observer.read_scope(&mut scope), 21);
                for (slot, expected) in [12, 9, 15].into_iter().zip(values) {
                    assert!(
                        (scope[slot] - expected).abs() < 0.002,
                        "key {keyed}, scale {scale}, block {block}, slot {slot}: {} {expected}",
                        scope[slot]
                    );
                }
                next = expected.next();
            }
        }
        assert!(next.is_none());
    }
}
