// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    env, fs,
    hint::black_box,
    io::{BufWriter, Write},
    path::Path,
    process::Command,
    time::Instant,
};

use ndms_effects::{Effect, ProcessContext, Sidechain, builtin_id};
use serde_json::{Value, json};

use super::{
    BLOCK, CASES, COUNTS, DEADLINE, DRAWS, FRAMES, Frame, INCREMENT_TARGET, RATE, WARMUP,
    assert_case_coverage, case_params, rms, signal,
};

const PCM_TOLERANCE: f64 = 1e-6;
const SAMPLES_PER_BEAT: f64 = RATE as f64 / 2.0;
const _: () = assert!(DRAWS.is_power_of_two() && BLOCK.is_power_of_two());

#[test]
#[ignore = "requires the pinned C++ probe built by tools/rt-check/effects.py"]
fn p18_original_components() {
    assert_case_coverage();
    let work = env::var_os("NDMS_P18_COMPONENT_WORK").expect("run tools/rt-check/effects.py");
    let work = Path::new(&work);
    let input: Vec<_> = signal().collect();
    let input_path = work.join("input.f32le");
    write_pcm(&input_path, input.as_flattened());
    let mut report = Vec::with_capacity(CASES.len());
    for &(kind, mode, settings) in CASES {
        let id = builtin_id(kind).unwrap();
        let dir = work.join(format!("{kind:02}-{id}"));
        fs::create_dir(&dir).unwrap();
        let params = case_params(kind, settings, id);
        write_pcm(&dir.join("params.f32le"), &params);
        let self_key = kind == 29;
        let output = Command::new(work.join("original-effects"))
            .args([
                kind.to_string(),
                RATE.to_string(),
                BLOCK.to_string(),
                WARMUP.to_string(),
                DRAWS.to_string(),
                u32::from(self_key).to_string(),
            ])
            .arg(&input_path)
            .arg(&dir)
            .current_dir(work)
            .output()
            .unwrap();
        fs::write(dir.join("original.stderr"), &output.stderr).unwrap();
        fs::write(dir.join("original.json"), &output.stdout).unwrap();
        if !output.status.success() {
            report.push(json!({"kind": kind, "id": id, "mode": mode, "pass": false,
                               "probe_error": output.status.to_string()}));
            continue;
        }
        let mut original: Value = serde_json::from_slice(&output.stdout).unwrap();
        let original_pcm = read_pcm(&dir.join("original.f32le"), FRAMES * 2);

        let mut runs = [true, false].map(|bypassed| {
            let device = json!({"builtinKind": kind, "params": params, "bypassed": bypassed});
            let mut effect = Effect::prepare(&device, RATE, BLOCK).unwrap();
            if kind == 22 && !bypassed {
                assert!(effect.enable_observation().is_some());
            }
            ComponentRun {
                effect,
                pcm: input.clone(),
                times: Vec::with_capacity(DRAWS),
                heap: (0, 0),
            }
        });
        let latency = runs[1].effect.latency_frames();
        let silence = [[0.0; 2]; BLOCK];
        for block in 0..WARMUP + DRAWS {
            let start = block * BLOCK;
            let key = if block == 0 {
                &silence
            } else {
                &input[start - BLOCK..start]
            };
            let context = ProcessContext {
                start_frame: start as u64,
                beat: start as f64 / SAMPLES_PER_BEAT,
                bpm: 120.0,
                playing: true,
                beats_per_bar: 4.0,
                sidechain: self_key.then_some(Sidechain {
                    frames: key,
                    gain_db: 0.0,
                    mix: 1.0,
                }),
            };
            for offset in 0..2 {
                runs[(block + offset) % 2].process(block, context);
            }
        }
        let [dry, wet] = &runs;
        let actual = wet.pcm.as_flattened();
        write_pcm(&dir.join("rust.f32le"), actual);
        let mut timings = BufWriter::new(fs::File::create_new(dir.join("rust-times.csv")).unwrap());
        writeln!(timings, "dry_ns,wet_ns").unwrap();
        for (dry_ns, wet_ns) in dry.times.iter().zip(&wet.times) {
            writeln!(timings, "{dry_ns},{wet_ns}").unwrap();
        }
        timings.flush().unwrap();
        let mut rust = json!({
            "latency_frames": latency,
            "dry": dry.timings(),
            "wet": wet.timings(),
        });
        let [original_timing_ok, rust_timing_ok] = [&mut original, &mut rust].map(timing_ok);
        fs::write(
            dir.join("rust.json"),
            serde_json::to_vec_pretty(&rust).unwrap(),
        )
        .unwrap();

        let latency_matches = original["latency_frames"].as_u64() == Some(latency as u64)
            && wet.effect.latency_frames() == latency
            && dry.effect.latency_frames() == 0
            && latency <= WARMUP * BLOCK;
        let max_error = pcm_error(actual, &original_pcm);
        let start = WARMUP * BLOCK * 2;
        let effective = |samples: &[f32]| {
            let dry = input.as_flattened();
            if kind == 22 {
                return samples == dry;
            }
            if !latency_matches {
                return false;
            }
            let delay = latency * 2;
            rms(samples[start..].iter().copied()) > 1e-3
                && rms(samples[start..]
                    .iter()
                    .zip(&dry[start - delay..samples.len() - delay])
                    .map(|(&wet, &dry)| wet - dry))
                    > 1e-5
        };
        let lens_capture = (kind == 22).then(|| {
            let mut actual = [0.0; 512];
            assert_eq!(wet.effect.read_layer_wave(3, &mut actual), actual.len());
            write_pcm(&dir.join("rust-lens.f32le"), &actual);
            let expected = read_pcm(&dir.join("original-lens.f32le"), actual.len());
            json!({
                "max_abs_error": pcm_error(&actual, &expected).map(|(error, _)| error),
                "original_rms": rms(expected.into_iter()),
                "rust_rms": rms(actual.into_iter()),
            })
        });
        let responds = effective(actual)
            && effective(&original_pcm)
            && dry.pcm == input
            && lens_capture.as_ref().is_none_or(|lens| {
                lens["max_abs_error"]
                    .as_f64()
                    .is_some_and(|error| error <= PCM_TOLERANCE)
                    && ["original_rms", "rust_rms"]
                        .iter()
                        .all(|path| lens[*path].as_f64().is_some_and(|rms| rms > 1e-3))
            });
        let timings_ok =
            original_timing_ok && rust_timing_ok && [dry.heap, wet.heap] == [(0, 0); 2];
        let (error, sample) = max_error.unwrap_or((f64::INFINITY, 0));
        let pass = latency_matches && responds && timings_ok && error <= PCM_TOLERANCE;
        report.push(json!({
            "kind": kind, "id": id, "mode": mode, "pass": pass,
            "finite_pcm": max_error.is_some(),
            "pcm_max_abs_error": error,
            "pcm_max_error_frame": sample / 2,
            "pcm_max_error_channel": sample % 2,
            "pcm_rms_error": rms(actual.iter().zip(&original_pcm).map(|(&a, &b)| a - b)),
            "latency_matches": latency_matches, "responds": responds, "timings_ok": timings_ok,
            "lens_capture": lens_capture,
            "original": original, "rust": rust
        }));
        println!("{}", report.last().unwrap());
    }
    fs::write(
        work.join("results.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    let failed: Vec<_> = report
        .iter()
        .filter(|row| row["pass"] == false)
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert!(
        failed.is_empty(),
        "P18 original/Rust component failures: {failed:?}"
    );
}

struct ComponentRun {
    effect: Effect,
    pcm: Vec<Frame>,
    times: Vec<u64>,
    heap: (usize, usize),
}

impl ComponentRun {
    fn process(&mut self, block: usize, context: ProcessContext<'_>) {
        let start_frame = block * BLOCK;
        let pcm = &mut self.pcm[start_frame..start_frame + BLOCK];
        COUNTS.set((0, 0));
        let start = Instant::now();
        black_box(&mut self.effect).process(black_box(pcm), black_box(context));
        let elapsed = start.elapsed();
        let (allocs, frees) = COUNTS.get();
        self.heap.0 += allocs;
        self.heap.1 += frees;
        if block >= WARMUP {
            self.times.push(elapsed.as_nanos().try_into().unwrap());
        }
    }

    fn timings(&self) -> Value {
        assert_eq!(self.times.len(), DRAWS);
        let mut sorted = self.times.clone();
        sorted.sort_unstable();
        json!({
            "p99_ns": sorted[(DRAWS * 99).div_ceil(100) - 1],
            "max_ns": sorted[DRAWS - 1],
            "breaches": sorted.iter().filter(|&&ns| u128::from(ns) > DEADLINE.as_nanos()).count(),
            "allocations": self.heap.0, "frees": self.heap.1,
        })
    }
}

fn timing_ok(report: &mut Value) -> bool {
    let [dry, wet] = ["dry", "wet"].map(|path| &report[path]);
    let increment = wet["p99_ns"]
        .as_u64()
        .unwrap()
        .saturating_sub(dry["p99_ns"].as_u64().unwrap());
    let no_breaches = [dry, wet].iter().all(|path| path["breaches"] == 0);
    report["p99_increase_ns"] = json!(increment);
    u128::from(increment) <= INCREMENT_TARGET.as_nanos() && no_breaches
}

fn pcm_error(actual: &[f32], expected: &[f32]) -> Option<(f64, usize)> {
    assert_eq!(actual.len(), expected.len());
    let mut peak = (0.0, 0);
    for (sample, (&a, &b)) in actual.iter().zip(expected).enumerate() {
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        let error = (f64::from(a) - f64::from(b)).abs();
        if error > peak.0 {
            peak = (error, sample);
        }
    }
    Some(peak)
}

fn write_pcm(path: &Path, samples: &[f32]) {
    let mut out = BufWriter::new(fs::File::create_new(path).unwrap());
    for sample in samples {
        out.write_all(&sample.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}

fn read_pcm(path: &Path, samples: usize) -> Vec<f32> {
    let bytes = fs::read(path).unwrap();
    assert_eq!(bytes.len(), samples * 4, "{}", path.display());
    bytes
        .chunks_exact(4)
        .map(|sample| f32::from_le_bytes(sample.try_into().unwrap()))
        .collect()
}

#[test]
fn pcm_error_identifies_drift_and_nonfinite_samples() {
    let original = [0.25, -0.5, 0.125, -0.25];
    assert_eq!(pcm_error(&original, &original), Some((0.0, 0)));
    let drift = [0.25, -0.5, 0.25, -0.25];
    assert_eq!(pcm_error(&drift, &original), Some((0.125, 2)));
    let nonfinite = [0.25, -0.5, 0.125, f32::NAN];
    assert_eq!(pcm_error(&original, &nonfinite), None);
    assert_eq!(pcm_error(&nonfinite, &original), None);
}
