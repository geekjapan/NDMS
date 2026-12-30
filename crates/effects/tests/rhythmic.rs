// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Write;
use std::process::{Command, Stdio};

use ndms_effects::{Effect, Frame, MidiKey, ProcessContext, Sidechain};
use serde_json::json;

struct Tracked;

thread_local! {
    static HEAP_CALLS: Cell<Option<usize>> = const { Cell::new(None) };
}

fn record_heap_call() {
    HEAP_CALLS.with(|calls| {
        if let Some(count) = calls.get() {
            calls.set(Some(count + 1));
        }
    });
}

// SAFETY: The underlying allocator is System. The fixed thread-local counter does not allocate.
unsafe impl GlobalAlloc for Tracked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_heap_call();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record_heap_call();
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Tracked = Tracked;

const SAMPLE_RATE: u32 = 48_000;
const CHANGE: usize = 24_576;

fn context(start: usize, rate: u32, sidechain: Option<&[Frame]>) -> ProcessContext<'_> {
    let (bpm, beat, beats_per_bar) = if start < CHANGE {
        (120.0, start as f64 * 2.0 / f64::from(rate), 4.0)
    } else {
        (
            150.0,
            (CHANGE as f64 * 2.0 + (start - CHANGE) as f64 * 2.5) / f64::from(rate),
            3.0,
        )
    };
    ProcessContext {
        start_frame: start as u64,
        beat,
        bpm,
        playing: beat.is_finite(),
        beats_per_bar,
        sidechain: sidechain.map(|frames| Sidechain {
            frames,
            gain_db: 6.0,
            mix: 1.0,
        }),
    }
}

fn process(effect: &mut Effect, frames: &mut [Frame], context: ProcessContext<'_>) {
    HEAP_CALLS.set(Some(0));
    effect.process(frames, context);
    assert_eq!(
        HEAP_CALLS.replace(None),
        Some(0),
        "audio callback touched the allocator"
    );
}

fn prepare(kind: u32, params: &[f32], rate: u32) -> Effect {
    Effect::prepare(&json!({"builtinKind": kind, "params": params}), rate, 1024).unwrap()
}

fn assert_wave_close(label: &str, actual: &[Frame], expected: &[Frame], tolerance: f32) {
    let mut max = 0.0_f32;
    let mut at = 0;
    let mut sum = 0.0_f64;
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .enumerate()
    {
        assert!(
            actual.is_finite() && expected.is_finite(),
            "{label}: nonfinite sample {index}"
        );
        let error = (actual - expected).abs();
        if error > max {
            max = error;
            at = index;
        }
        sum += f64::from(error) * f64::from(error);
    }
    let rms = (sum / (actual.len() * 2) as f64).sqrt();
    assert!(
        max <= tolerance,
        "{label}: max={max} at frame {} ch {}, rms={rms}, actual={} expected={}",
        at / 2,
        at % 2,
        actual[at / 2][at % 2],
        expected[at / 2][at % 2]
    );
    if std::env::var_os("NDMS_RHYTHMIC_ORACLE").is_some() {
        eprintln!("{label}: max={max:.3e}, rms={rms:.3e}");
    }
}

#[test]
fn legacy_states_and_latency() {
    let original_shutter = [
        0.457, 0.125, 0.175, 0.588, 0.63, 0.0, 0.5, 0.0, 0.301, 0.548, 0.0,
    ];
    let original_shift = [0.0, 0.25, 1.0, 0.15, 0.5, 1.0, 0.3636, 0.0, 0.5, 0.0];
    for (kind, params, latency) in [
        (19, &original_shutter[..], 48),
        (10, &original_shift[..], 768),
    ] {
        let mut defaults = prepare(kind, &[], SAMPLE_RATE);
        let mut legacy = prepare(kind, params, SAMPLE_RATE);
        assert_eq!(legacy.latency_frames(), latency);
        let mut left = vec![[0.0; 2]; 1024];
        left[0] = [0.9, 0.65];
        let mut right = left.clone();
        process(&mut defaults, &mut left, context(0, SAMPLE_RATE, None));
        process(&mut legacy, &mut right, context(0, SAMPLE_RATE, None));
        assert_eq!(left, right);
        legacy.reset();
        right.fill([0.0; 2]);
        right[0] = [0.9, 0.65];
        process(&mut legacy, &mut right, context(0, SAMPLE_RATE, None));
        assert_eq!(left, right);
    }

    let mut shift = prepare(10, &[], 96_000);
    assert_eq!(shift.latency_frames(), 1536);
    assert!(shift.supports_parameter(5));
    shift.set_parameter(5, -1.0);
    let mut output = [[0.0; 2]; 1024];
    output[8] = [0.25, -0.2];
    process(&mut shift, &mut output, context(0, 96_000, None));
    assert!(output.iter().all(|&frame| frame == [0.0; 2]));
    process(&mut shift, &mut output, context(1024, 96_000, None));
    assert_eq!(output[520], [0.25, -0.2]);

    for kind in [10, 11, 19] {
        // These effects read no state. Nota drops it without a check (Device.h:92-93).
        assert!(
            Effect::prepare_with_state(&json!({"builtinKind": kind}), Some(&[1]), SAMPLE_RATE, 128)
                .is_ok()
        );
    }
}

#[test]
fn auto_shift_follows_the_routed_target_and_releases_it() {
    let mut effect = prepare(10, &[0., 0., 1., 0., 0., 1., 1., 0., 1.], SAMPLE_RATE);
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.0; 1184];
    for (block, pitch) in [Some(71), None, None].into_iter().enumerate() {
        if block == 2 {
            effect.set_parameter(31, 0.0); // Disable the default pitch latch.
        }
        effect.set_midi_key(MidiKey::Tuning {
            pitch,
            mask: pitch.map_or(0, |n| 1 << (n % 12)),
        });
        // All three phases must precede the input fixture's silent interval.
        for i in 0..8 {
            let start = (block * 8 + i) * 1024;
            let mut audio: [Frame; 1024] =
                std::array::from_fn(|i| signal(10, start + i, SAMPLE_RATE, false));
            process(&mut effect, &mut audio, context(start, SAMPLE_RATE, None));
        }
        assert!(observer.read_scope(&mut scope) >= 32);
        assert!((scope[0] - 69.0).abs() < 1.0);
        assert_eq!(scope[1], if block < 2 { 71.0 } else { 0.0 });
    }
}

#[test]
fn auto_shift_learn_commits_on_non_start_cancel_args_and_auto_publishes_live_key() {
    // Pinned Nota AutoShift.cpp:83: intArg 1=start, 2=cancel, anything else=commit.
    for arg in [-1, 0, 1, 2, 3, 42] {
        assert!(ndms_effects::accepts_builtin_action(
            10,
            ndms_effects::DeviceAction {
                id: 1,
                index: arg,
                value: 0.0,
            },
        ));
    }

    // Feed a synthetic A major scale while learning, then commit with intArg=3.
    let mut effect = prepare(
        10,
        &[0., 0.25, 1., 0.15, 0.5, 1., 0.3636, 0., 0.0],
        SAMPLE_RATE,
    );
    let observer = effect.enable_observation().unwrap();
    assert!(effect.device_action(1, 1, 0.0));
    let notes = [
        440.0_f64, 493.883_30, 554.365_26, 587.329_54, 659.255_11, 739.988_85, 830.609_40,
    ];
    for block in 0..48 {
        let start = block * 1024;
        let hz = notes[(block / 4) % notes.len()];
        let mut audio: [Frame; 1024] = std::array::from_fn(|i| {
            let t = (start + i) as f64 / f64::from(SAMPLE_RATE);
            let s = (0.35 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            [s, s]
        });
        process(&mut effect, &mut audio, context(start, SAMPLE_RATE, None));
    }
    let learned = effect
        .commit_auto_shift_learn()
        .expect("should commit learned key");
    assert_eq!(learned.key, 9); // A
    assert_eq!(learned.scale, 1); // Major
    assert!(learned.manual);

    // Confirm device_action(1, 3, 0.0) also commits on a fresh instance (AutoShift.cpp:83).
    let mut other = prepare(
        10,
        &[0., 0.25, 1., 0.15, 0.5, 1., 0.3636, 0., 0.0],
        SAMPLE_RATE,
    );
    let other_obs = other.enable_observation().unwrap();
    assert!(other.device_action(1, 1, 0.0));
    for block in 0..48 {
        let start = block * 1024;
        let hz = notes[(block / 4) % notes.len()];
        let mut audio: [Frame; 1024] = std::array::from_fn(|i| {
            let t = (start + i) as f64 / f64::from(SAMPLE_RATE);
            let s = (0.35 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            [s, s]
        });
        process(&mut other, &mut audio, context(start, SAMPLE_RATE, None));
    }
    assert!(other.device_action(1, 3, 0.0));
    let mut tail = [[0.0; 2]; 512];
    process(&mut other, &mut tail, context(48 * 1024, SAMPLE_RATE, None));
    let mut scope = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
    let n = other_obs.read_scope(&mut scope);
    assert_eq!(scope[15], 0.0);
    assert_eq!(ndms_effects::auto_shift_live_key(&scope[..n]), Some((9, 1)));

    // Auto mode (source=0.0) publishes detected key & scale via auto_shift_live_key once total >= 3.0.
    let mut auto = prepare(
        10,
        &[0., 0.25, 1., 0.15, 0.5, 1., 0.3636, 0., 0.0],
        SAMPLE_RATE,
    );
    let auto_obs = auto.enable_observation().unwrap();
    for block in 0..220 {
        let start = block * 1024;
        let hz = notes[(block / 4) % notes.len()];
        let mut audio: [Frame; 1024] = std::array::from_fn(|i| {
            let t = (start + i) as f64 / f64::from(SAMPLE_RATE);
            let s = (0.35 * (std::f64::consts::TAU * hz * t).sin()) as f32;
            [s, s]
        });
        process(&mut auto, &mut audio, context(start, SAMPLE_RATE, None));
    }
    let n = auto_obs.read_scope(&mut scope);
    assert_eq!(ndms_effects::auto_shift_live_key(&scope[..n]), Some((9, 1)));
    let _ = observer;
}

fn signal(kind: u32, i: usize, rate: u32, sidechain: bool) -> Frame {
    match kind {
        10 => {
            let t = i as f64 / f64::from(rate);
            let angle = std::f64::consts::TAU * 447.1 * t;
            let sample = (0.32 * angle.sin() + 0.08 * (2.0 * angle).sin()) as f32;
            if !(28_000..61_000).contains(&i) {
                [sample, sample * 0.8]
            } else {
                [0.0; 2]
            }
        }
        19 if sidechain && silent_gap(i) => [0.0; 2],
        19 => [0.17, -0.07],
        _ => {
            let s = ((i * 29 % 547) as f32 - 273.0) / 1500.0;
            [s, s * 0.5]
        }
    }
}

fn silent_gap(i: usize) -> bool {
    (16_000..61_000).contains(&i)
}

fn key(i: usize) -> Frame {
    if !silent_gap(i) && (i % 1301) < 160 {
        let even = if i % 14 < 7 { 0.6 } else { -0.6 };
        [even, even * 0.8]
    } else {
        [0.0; 2]
    }
}

const REPEAT: [f32; 20] = [
    0.0, 0.1875, 0.8, 0.33, 0.88, 1.0, 0.65, 0.2, 0.61, 0.12, 1.0, 0.45, 0.38, 0.5, 0.81, 0.0, 0.0,
    0.0, 0.5, 1.0,
];
const GATE: [f32; 11] = [0.55, 0.22, 0.17, 0.31, 0.35, 0.05, 1.0, 0.0, 0.36, 0.6, 0.0];
const PATTERN: [f32; 28] = [
    0.457, 0.125, 0.175, 0.588, 0.63, 0.0, 0.5, 0.0, 0.301, 0.548, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0,
    0.5, 0.5, 0.92, 1.0, 0.3, 0.7, 0.5, 0.5, 0.0, 0.0, 0.5, 1.0,
];
const SHIFT: [f32; 17] = [
    0.0,
    0.25,
    0.83,
    0.15,
    0.69,
    0.86,
    0.41,
    0.65,
    0.5,
    0.0,
    0.24,
    0.55,
    0.53,
    12.0 / 72.0,
    60.0 / 72.0,
    0.7,
    1.0,
];

fn native_packet(
    stream: &mut Vec<u8>,
    frames: &[Frame],
    source: Option<&[Frame]>,
    context: ProcessContext<'_>,
) {
    stream
        .write_all(&(frames.len() as i32).to_le_bytes())
        .unwrap();
    stream.write_all(&context.bpm.to_le_bytes()).unwrap();
    stream.write_all(&context.beat.to_le_bytes()).unwrap();
    stream
        .write_all(&(context.beats_per_bar as i32).to_le_bytes())
        .unwrap();
    stream.write_all(&4_i32.to_le_bytes()).unwrap();
    stream
        .write_all(&i32::from(source.is_some()).to_le_bytes())
        .unwrap();
    stream.write_all(&6.0_f32.to_le_bytes()).unwrap();
    for sample in frames.iter().chain(source.into_iter().flatten()).flatten() {
        stream.write_all(&sample.to_le_bytes()).unwrap();
    }
}

fn render(
    kind: u32,
    rate: u32,
    params: &[f32],
    sidechain: bool,
    block: usize,
    packet: Option<&mut Vec<u8>>,
) -> (usize, Vec<Frame>) {
    let mut effect = prepare(kind, params, rate);
    let mut frames = (0..65_536)
        .map(|i| signal(kind, i, rate, sidechain))
        .collect::<Vec<_>>();
    let key = sidechain.then(|| (0..frames.len()).map(key).collect::<Vec<_>>());
    let mut packet = packet;
    if let Some(stream) = &mut packet {
        stream
            .write_all(&(params.len() as i32).to_le_bytes())
            .unwrap();
        for param in params {
            stream.write_all(&param.to_le_bytes()).unwrap();
        }
    }
    for (first, last) in [(0, CHANGE), (CHANGE, frames.len())] {
        let mut start = first;
        while start < last {
            let end = (start + block).min(last);
            let source = key.as_ref().map(|frames| &frames[start..end]);
            let context = context(start, rate, source);
            if let Some(stream) = &mut packet {
                native_packet(stream, &frames[start..end], source, context);
            }
            process(&mut effect, &mut frames[start..end], context);
            start = end;
        }
    }
    (effect.latency_frames(), frames)
}

#[test]
fn synthetic_signal_is_repeatable_across_callback_sizes() {
    for (kind, params, sidechain) in [
        (11, &REPEAT[..], false),
        (19, &GATE[..], true),
        (19, &PATTERN[..], false),
        (10, &SHIFT[..], false),
    ] {
        let (_, expected) = render(kind, SAMPLE_RATE, params, sidechain, 128, None);
        let (_, actual) = render(kind, SAMPLE_RATE, params, sidechain, 511, None);
        assert_wave_close(&format!("device {kind}"), &actual, &expected, 0.004);
    }
}

#[test]
#[ignore = "requires the reference-build native Oracle executable in NDMS_RHYTHMIC_ORACLE"]
fn pinned_native_waveforms() {
    let native = std::env::var_os("NDMS_RHYTHMIC_ORACLE").expect("set NDMS_RHYTHMIC_ORACLE");
    let mut free = PATTERN;
    free[19] = 0.0;
    for (label, kind, rate, params, sidechain, tolerance) in [
        (
            "Beat Repeat legacy / tempo change",
            11,
            48_000,
            &REPEAT[..],
            false,
            0.0001,
        ),
        (
            "Shutter legacy / external key",
            19,
            48_000,
            &GATE[..],
            true,
            0.0001,
        ),
        (
            "Shutter pattern / tempo and signature change",
            19,
            48_000,
            &PATTERN[..],
            false,
            0.0001,
        ),
        (
            "Shutter free pattern / tempo change",
            19,
            48_000,
            &free[..],
            false,
            0.0001,
        ),
        (
            "Auto Shift correction + formants",
            10,
            48_000,
            &SHIFT[..],
            false,
            0.003,
        ),
        ("Auto Shift at 96 kHz", 10, 96_000, &SHIFT[..], false, 0.004),
    ] {
        let mut packet = Vec::new();
        let (latency, actual) = render(kind, rate, params, sidechain, 128, Some(&mut packet));
        let mut child = Command::new(&native)
            .args([kind.to_string(), rate.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || stdin.write_all(&packet));
        let output = child.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        assert!(output.status.success(), "{label}: {}", output.status);
        assert_eq!(
            i32::from_le_bytes(output.stdout[..4].try_into().unwrap()),
            latency as i32
        );
        let expected = output.stdout[4..]
            .chunks_exact(8)
            .map(|frame| {
                [
                    f32::from_le_bytes(frame[..4].try_into().unwrap()),
                    f32::from_le_bytes(frame[4..].try_into().unwrap()),
                ]
            })
            .collect::<Vec<_>>();
        assert_wave_close(label, &actual, &expected, tolerance);
    }
}

#[test]
fn beat_repeat_manual_capture_and_reset() {
    let params = [0.6, 0.0, 1.0, 0.0, 0.0, 0.5];
    let rate = 8_000;
    let mut effect = prepare(11, &params, rate);
    let mut capture = [[0.2, -0.1]; 666];
    assert!(effect.device_action(1, 0, 0.0));
    process(&mut effect, &mut capture, context(0, rate, None));
    let mut repeated = [[0.0; 2]; 128];
    process(&mut effect, &mut repeated, context(666, rate, None));
    assert!(repeated[48][0] > 0.19 && repeated[48][1] < -0.095);
    effect.reset();
    repeated.fill([0.0; 2]);
    process(&mut effect, &mut repeated, context(794, rate, None));
    assert_eq!(repeated, [[0.0; 2]; 128]);
}

#[test]
fn shutter_map_preserves_gate_audio() {
    let mut map = PATTERN;
    map[16] = 1.0;
    let mut off = map;
    off[16] = 0.0;
    let mut map_effect = prepare(19, &map, 8_000);
    let mut gate_effect = prepare(19, &off, 8_000);
    let mut left = [[0.25, 0.125]; 1024];
    let mut right = left;
    process(&mut map_effect, &mut left, context(0, 8_000, None));
    process(&mut gate_effect, &mut right, context(0, 8_000, None));
    assert_eq!(left, right);

    map[24] = 1.0;
    let mut retrigger = prepare(19, &map, 8_000);
    let observer = retrigger.enable_observation().unwrap();
    let mut scope = [0.0; 416];
    process(&mut retrigger, &mut left, context(0, 8_000, None));
    retrigger.set_midi_key(MidiKey::Trigger(true));
    for i in 1..=2 {
        process(&mut retrigger, &mut right, context(i * 1024, 8_000, None));
        assert_eq!(observer.read_scope(&mut scope), 416);
        assert!((scope[408] - i as f32 * 1024.0 / 16_000.0).abs() < 1e-6);
    }
}

#[test]
fn shutter_follows_external_tempo_and_runs_when_transport_stops() {
    let mut params = PATTERN;
    params[6] = 0.0;
    params[17] = 0.0;
    let mut shutter = prepare(19, &params, 8_000);
    let observer = shutter.enable_observation().unwrap();
    let mut scope = [0.0; 416];
    let mut block = |beat, bpm, playing, value, expected: f32, tempo| {
        let ctx = ProcessContext {
            beat,
            bpm,
            playing,
            ..context(0, 8_000, None)
        };
        let mut frames = [[value; 2]; 500];
        process(&mut shutter, &mut frames, ctx);
        assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
        assert_eq!(observer.read_scope(&mut scope), 416);
        assert!((scope[408] - expected).abs() < 1e-6, "{}", scope[408]);
        assert_eq!(scope[19], tempo);
        assert_eq!(scope[414], 1.0);
    };
    block(1.25, 120.0, true, 0.25, 0.25 + 499.0 / 4000.0, 120.0);
    block(1.375, 240.0, true, 0.25, 0.375 + 499.0 / 2000.0, 240.0);
    let mut phase = 0.375 + 499.0 / 2000.0;
    for i in 0..48 {
        phase = (phase + 0.25) % 1.0;
        let bpm = [0.0, f64::NAN, f64::INFINITY, 1.0][i % 4];
        block(1.625, bpm, false, 0.0, phase, 240.0);
    }
    block(2.0, 60.0, true, 0.25, 499.0 / 8000.0, 60.0);
}

#[test]
fn shutter_pattern_out_follows_native_map_idle_wake_volume_and_off() {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(19)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    for (i, value) in [
        (0, 1.0),
        (5, 1.0),
        (6, 0.0),
        (16, 1.0),
        (17, 0.0),
        (18, 0.75),
        (22, 0.0),
        (27, 0.125),
        (28, 0.0),
        (29, 1.0),
    ] {
        params[i] = value;
    }
    let mut shutter = prepare(19, &params, SAMPLE_RATE);
    assert_eq!(shutter.cv_output(28), None);
    // Shutter.cpp:518 stores any control. The next block writes the pattern's value over it.
    assert!(shutter.supports_parameter(27));
    shutter.set_parameter(27, 0.0);
    assert_eq!(shutter.cv_output(27), Some(0.0));
    for n in 0..=390 {
        if n == 380 {
            shutter.set_parameter(16, 0.5);
        } else if n == 390 {
            shutter.set_parameter(16, 0.0);
        }
        let input = if (64..355).contains(&n) { 0.0 } else { 0.25 };
        let mut frames = [[input; 2]; 64];
        process(
            &mut shutter,
            &mut frames,
            context(n * 64, SAMPLE_RATE, None),
        );
        assert_eq!(shutter.is_idle(), (324..355).contains(&n), "block {n}");
        let value = shutter.cv_output(27).unwrap();
        let gain = if (380..390).contains(&n) { value } else { 1.0 };
        assert_eq!(frames[63], [input * gain; 2]);
        let expected = match n {
            0 => 0.44769758,
            46 => 0.36513883,
            50 => 0.996935,
            324..355 => 0.9999989,
            355 => 0.44769722,
            380..390 => 0.25,
            390 => 1.0,
            _ => continue,
        };
        assert!((value - expected).abs() < 1e-6, "block {n} gave {value}");
    }
    shutter.set_parameter(16, 1.0);
    process(
        &mut shutter,
        &mut [[0.25; 2]; 64],
        context(0, SAMPLE_RATE, None),
    );
    assert!(shutter.cv_output(27).unwrap() < 0.5);
    shutter.reset();
    assert_eq!(shutter.cv_output(27), Some(1.0));
}

#[test]
fn beat_repeat_stops_scheduled_bursts_but_holds_the_manual_slice_until_release() {
    let rate = 8000;
    let mut effect = prepare(11, &[0., 0., 0.6, 0., 1., 1.], rate);
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.; 352];
    let stopped = ProcessContext {
        playing: false,
        ..context(3000, rate, None)
    };
    let mut signal = vec![[0.3, -0.2]; 2600];
    process(&mut effect, &mut signal, context(0, rate, None));
    observer.read_scope(&mut scope);
    assert_eq!(scope[3], 2.);
    let position = scope[7];
    let mut block = [[0.; 2]; 128];
    process(&mut effect, &mut block, stopped);
    observer.read_scope(&mut scope);
    assert_eq!(scope[24], 0.);
    assert_eq!(scope[7], position);
    assert_eq!(scope[3], 0.);
    assert_eq!(block, [[0.; 2]; 128]);

    effect.set_parameter(15, 1.);
    let mut slice = [[0.25, -0.1]; 500];
    process(&mut effect, &mut slice, stopped);
    for _ in 0..22 {
        block.fill([0.; 2]);
        process(&mut effect, &mut block, stopped);
        assert!(block.iter().any(|f| f[0] > 0.24 && f[1] < -0.09));
    }
    observer.read_scope(&mut scope);
    assert_eq!((scope[3], scope[18], scope[24]), (2., 1., 0.));
    effect.set_parameter(15, 0.);
    block.fill([0.; 2]);
    process(&mut effect, &mut block, stopped);
    assert_eq!(block, [[0.; 2]; 128]);
    process(&mut effect, &mut block, context(12_000, rate, None));
    observer.read_scope(&mut scope);
    assert_eq!((scope[3], scope[18], scope[24]), (0., 0., 1.));
    assert_eq!(scope[23], 2.);
}

#[test]
fn beat_repeat_reports_pitch_filter_and_rounded_burst_length_during_capture_and_after_release() {
    let rate = 8000;
    // 5/16 of one beat is 1.25 slices. The burst length counts the capture.
    let mut effect = prepare(
        11,
        &[
            0.2,
            0.,
            0.4,
            0.,
            0.,
            5. / 16.,
            0.75,
            0.5,
            0.5,
            0.,
            0.,
            0.5,
            0.5,
        ],
        rate,
    );
    let observer = effect.enable_observation().unwrap();
    let mut scope = [0.; 352];
    assert!(effect.device_action(1, 0, 0.));
    process(&mut effect, &mut [[0.2, -0.3]; 128], context(0, rate, None));
    observer.read_scope(&mut scope);
    assert_eq!(&scope[3..6], &[1., 1., 1.]);
    assert_eq!(scope[20], 6.);
    assert!((scope[21] - 948.6833).abs() < 0.01);
    assert_eq!(scope[22], 2.);
    effect.set_parameter(15, 1.);
    effect.set_parameter(19, 1.);
    process(
        &mut effect,
        &mut [[0.2, -0.3]; 1600],
        context(128, rate, None),
    );
    observer.read_scope(&mut scope);
    assert_eq!(&scope[3..6], &[2., 3., 0.]);
    assert_eq!(scope[20], 3.);
    assert!((scope[21] - 948.6833 * 2f32.powf(-0.25)).abs() < 0.01);
    assert_eq!(scope[22], 1.5);
    effect.set_parameter(15, 0.);
    process(&mut effect, &mut [[0.; 2]; 128], context(1728, rate, None));
    observer.read_scope(&mut scope);
    assert_eq!(&scope[3..6], &[0., 0., 1.]);
    assert_eq!(scope[20], 3.);
}
