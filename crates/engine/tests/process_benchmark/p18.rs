// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    f64::consts::TAU,
    fs,
    hint::black_box,
    time::{Duration, Instant},
};

use ndms_effects::{builtin_id, builtin_is_supported, builtin_parameters};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::COUNTS;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const WARMUP: usize = 512;
const DRAWS: usize = 2_048;
const FRAMES: usize = (WARMUP + DRAWS) * BLOCK;
const DEADLINE: Duration = Duration::from_nanos(BLOCK as u64 * 1_000_000_000 / RATE as u64);
const TOTAL_TARGET: Duration = Duration::from_micros(2_130);
const INCREMENT_TARGET: Duration = Duration::from_micros(1_500);

type Frame = [f32; 2];
type Settings = &'static [(&'static str, f32)];

const CASES: &[(u32, &str, Settings)] = &[
    (0, "bell boost", &[("3 Gain", 8.0)]),
    (
        1,
        "peak compression",
        &[("Thresh", -28.0), ("Ratio", 4.0), ("Attack", 2.0)],
    ),
    (2, "modulated reverb", &[("Dry/Wet", 0.65)]),
    (
        3,
        "synced stereo feedback",
        &[("Div R", 3.0 / 7.0), ("Dry/Wet", 0.6)],
    ),
    (4, "left polarity inversion", &[("Invert L", 1.0)]),
    (6, "amp and cabinet", &[("Gain", 6.0)]),
    (7, "modulated low-pass", &[("Freq", 0.38), ("LFO Amt", 0.4)]),
    (8, "tape color", &[("Drive", 0.55)]),
    (9, "tempo-synced pan", &[("Amount", 0.8), ("Sync", 1.0)]),
    (10, "pitch shift", &[("Shift", 0.625)]),
    (
        11,
        "tempo repeat",
        &[("Interval", 0.4), ("Gate", 0.75), ("Pitch", 0.6)],
    ),
    (
        12,
        "bit and rate reduction",
        &[("Bits", 0.35), ("Rate", 0.25)],
    ),
    (
        13,
        "dynamic bell",
        &[("3 Mode", 1.0), ("3 Thr", -35.0), ("3 Rng", -9.0)],
    ),
    (
        14,
        "true-peak limiting",
        &[("Gain", 15.0), ("True Peak", 1.0)],
    ),
    (15, "input trim, empty looper", &[("InputGain", -6.0)]),
    (16, "mid attenuation", &[("Mid", 0.5)]),
    (
        17,
        "dual-stage saturation",
        &[("Amount", 0.55), ("S2 On", 1.0)],
    ),
    (
        18,
        "manual gain with safety",
        &[("Auto", 0.0), ("Gain", 0.65)],
    ),
    (19, "synced pattern gate", &[("Pattern Target", 0.5)]),
    (
        20,
        "live room IR and algorithm",
        &[("IR", 5.0 / 16.0), ("Dry/Wet", 0.65)],
    ),
    (
        21,
        "multiband dynamics",
        &[
            ("Low Above Thresh", 0.45),
            ("Mid Above Thresh", 0.45),
            ("High Above Thresh", 0.45),
        ],
    ),
    (22, "scope capture", &[("Graph", 0.5)]),
    (23, "feedback flanger", &[("Depth", 0.65)]),
    (24, "feedback phaser", &[("Stages", 0.5)]),
    (25, "widened chorus", &[("Amount", 0.65), ("Width", 0.75)]),
    (26, "internal saw carrier", &[("Bands", 0.5)]),
    (27, "spectral resonance", &[("Resonance", 0.55)]),
    (
        29,
        "medium spectral with pre-insert self-key",
        &[("Morph", 0.65), ("X-fade", 0.35)],
    ),
    (30, "frequency shift", &[("Mode", 0.5), ("Frequency", 0.65)]),
];

#[test]
#[ignore = "run explicitly in release mode for the unpaced P18 built-in sweep"]
fn p18_builtin_effect_processing_sweep() {
    let supported: Vec<_> = (0..)
        .map_while(|kind| builtin_id(kind).map(|_| kind))
        .filter(|&kind| builtin_is_supported(kind))
        .collect();
    assert_eq!(CASES.len(), 29);
    assert_eq!(
        CASES.iter().map(|case| case.0).collect::<Vec<_>>(),
        supported
    );

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("synthetic.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    let mut seed = 0x79f5_a63d_u32;
    let frames = (0..FRAMES).map(|frame| {
        // The shared fundamental drives pitch detection. Independent noise excites both channels.
        let time = frame as f64 / f64::from(RATE);
        let phase = TAU * 220.0 * time;
        let tone = (0.45 * phase.sin() + 0.10 * (phase * 2.0).sin()) as f32;
        let envelope = (0.67 + 0.32 * (TAU * 2.7 * time).sin()) as f32;
        std::array::from_fn(|channel| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 16) as f32 / 32_768.0 - 1.0;
            let tone = if channel == 0 { tone } else { tone * 0.75 };
            (tone + 0.16 * noise) * envelope
        })
    });
    Audio::write_wav_frames(&root.join("samples/signal.wav"), RATE, FRAMES, frames).unwrap();
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm": 120},
        "tracks": [{"audioClips": [{"sample": "samples/signal.wav", "startBeat": 0}]}]
    });
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let document = ProjectDocument::open(&root).unwrap();
    let mut failed = Vec::new();
    println!(
        "P18 unpaced Renderer::process sweep, {RATE} Hz, {BLOCK} frames, {WARMUP} warm-up and \
         {DRAWS} measured blocks per path, deadline {DEADLINE:?}, p99 limits {TOTAL_TARGET:?} \
         total and {INCREMENT_TARGET:?} wet minus dry. Heap counts include warm-up."
    );
    for &(kind, mode, settings) in CASES {
        let label = format!("{kind:02} {} [{mode}]", builtin_id(kind).unwrap());
        let metadata = builtin_parameters(kind).unwrap();
        let mut params: Vec<_> = metadata.iter().map(|parameter| parameter.default).collect();
        for &(name, value) in settings {
            let index = metadata
                .iter()
                .position(|p| p.name == name)
                .unwrap_or_else(|| panic!("{label}: unknown parameter {name}"));
            assert!(
                (metadata[index].minimum..=metadata[index].maximum).contains(&value),
                "{label}: out-of-range {name}={value}"
            );
            params[index] = value;
        }
        let [mut dry, mut wet] = [true, false].map(|bypassed| {
            let mut device = json!({"builtinKind": kind, "params": params, "bypassed": bypassed});
            // Fusion passes through without a key. Its pre-insert self-key uses the previous block.
            if kind == 29 {
                device["sidechainSource"] = json!(0);
                device["sidechainTapPre"] = json!(true);
            }
            let mut variant = manifest.clone();
            variant["tracks"][0]["devices"] = json!([device]);
            let doc = document.with_manifest(variant).unwrap();
            let renderer = Renderer::prepare(&doc, RATE)
                .unwrap_or_else(|err| panic!("{label}, bypassed={bypassed}: {err}"));
            RenderRun::new(renderer)
        });
        let lens = (kind == 22).then(|| {
            wet.renderer
                .observe_effects()
                .pop()
                .unwrap()
                .observer
                .unwrap()
        });
        let latency = wet.renderer.main_latency();
        assert_eq!(dry.renderer.main_latency(), 0, "{label} bypass");
        assert!(latency <= WARMUP * BLOCK, "{label} latency {latency}");

        for block in 0..WARMUP + DRAWS {
            let paths = if block % 2 == 0 {
                [&mut dry, &mut wet]
            } else {
                [&mut wet, &mut dry]
            };
            for run in paths {
                run.process(block, &label);
            }
        }

        let start = WARMUP * BLOCK;
        let dry_pcm = &dry.pcm[start - latency..FRAMES - latency];
        let wet_pcm = &wet.pcm[start..];
        assert!(
            rms(dry_pcm.as_flattened().iter().copied()) > 1e-3,
            "{label}: silent input"
        );
        assert!(
            rms(wet_pcm.as_flattened().iter().copied()) > 1e-3,
            "{label}: silent output"
        );
        let delta = rms(wet_pcm
            .as_flattened()
            .iter()
            .zip(dry_pcm.as_flattened().iter())
            .map(|(&wet, &dry)| wet - dry));
        if let Some(lens) = lens {
            assert_eq!(latency, 0, "{label}");
            assert!(wet_pcm == dry_pcm, "{label}: analyzer changed PCM");
            let mut captured = [0.0; 512];
            assert_eq!(
                lens.read_layer_wave(3, &mut captured),
                captured.len(),
                "{label}"
            );
            assert!(
                rms(captured.into_iter()) > 1e-3,
                "{label}: empty analyzer capture"
            );
        } else {
            assert!(delta > 1e-5, "{label}: matched latency-aligned bypass");
        }

        let dry_times = dry.summarize();
        let wet_times = wet.summarize();
        let increment = wet_times.p99.saturating_sub(dry_times.p99);
        let pass = wet_times.p99 <= TOTAL_TARGET
            && increment <= INCREMENT_TARGET
            && [dry_times, wet_times].iter().all(|times| times.late == 0)
            && [dry.heap, wet.heap] == [(0, 0); 2];
        println!(
            "P18 {label}: latency {latency} frames, PCM delta RMS {delta:.6}, \
             dry p99 {:?} max {:?} breaches {} allocs {} frees {}, \
             wet p99 {:?} max {:?} breaches {} allocs {} frees {}, \
             p99 increase {increment:?}, limits met {pass}",
            dry_times.p99,
            dry_times.max,
            dry_times.late,
            dry.heap.0,
            dry.heap.1,
            wet_times.p99,
            wet_times.max,
            wet_times.late,
            wet.heap.0,
            wet.heap.1,
        );
        if !pass {
            failed.push(label);
        }
    }
    assert!(
        failed.is_empty(),
        "P18 observed budget, deadline or heap failures: {failed:?}"
    );
}

struct RenderRun {
    renderer: Renderer,
    pcm: Vec<Frame>,
    times: Vec<Duration>,
    heap: (usize, usize),
}

impl RenderRun {
    fn new(renderer: Renderer) -> Self {
        Self {
            renderer,
            pcm: vec![[f32::NAN; 2]; FRAMES],
            times: Vec::with_capacity(DRAWS),
            heap: (0, 0),
        }
    }

    fn process(&mut self, block: usize, label: &str) {
        let end = (block + 1) * BLOCK;
        let output = &mut self.pcm[end - BLOCK..end];
        COUNTS.set((0, 0));
        let start = Instant::now();
        black_box(&mut self.renderer).process(black_box(output));
        let elapsed = start.elapsed();
        let (allocs, frees) = COUNTS.get();

        self.heap.0 += allocs;
        self.heap.1 += frees;
        assert!(!self.renderer.faulted(), "{label}, block {block}");
        assert_eq!(
            self.renderer.position(),
            end as u64,
            "{label}, block {block}"
        );
        assert!(
            output.iter().flatten().all(|sample| sample.is_finite()),
            "{label}, block {block}"
        );
        if block >= WARMUP {
            self.times.push(elapsed);
        }
    }

    fn summarize(&mut self) -> Timings {
        assert_eq!(self.times.len(), DRAWS);
        self.times.sort_unstable();
        Timings {
            p99: self.times[(DRAWS * 99).div_ceil(100) - 1],
            max: self.times[DRAWS - 1],
            late: self.times.iter().filter(|&&time| time > DEADLINE).count(),
        }
    }
}

#[derive(Clone, Copy)]
struct Timings {
    p99: Duration,
    max: Duration,
    late: usize,
}

fn rms(samples: impl ExactSizeIterator<Item = f32>) -> f64 {
    let count = samples.len();
    (samples.map(|sample| f64::from(sample).powi(2)).sum::<f64>() / count as f64).sqrt()
}
