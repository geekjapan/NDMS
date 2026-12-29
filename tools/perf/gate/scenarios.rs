// SPDX-License-Identifier: AGPL-3.0-only
//! Render scenarios for tools/perf/gate.py, built against one checkout of ndms-engine.
//! `list` prints names. `time NAME REPEATS` prints one duration in nanoseconds per repeat.
//! `count NAME BLOCKS` renders that many blocks once inside `ndms_perf_region`.

use std::{env, error::Error, fs, hint::black_box, path::Path, time::Instant};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const WARMUP: usize = 64;
const TIMED: usize = RATE as usize / BLOCK;
const STOP: i32 = 19;

unsafe extern "C" {
    fn raise(signal: i32) -> i32;
}

/// Callgrind collects only while this function runs.
#[unsafe(no_mangle)]
#[inline(never)]
fn ndms_perf_region(renderer: &mut Renderer, output: &mut [[f32; 2]], blocks: usize) {
    for _ in 0..blocks {
        black_box(&mut *renderer).process(black_box(&mut *output));
    }
}

fn names() -> Vec<String> {
    let mut names = vec!["effect-base".to_owned()];
    names.extend(
        (0..)
            .map_while(ndms_effects::builtin_id)
            .enumerate()
            .filter_map(|(kind, id)| {
                ndms_effects::builtin_is_supported(kind as u32)
                    .then(|| format!("effect-{kind:02}-{id}"))
            }),
    );
    names.extend(
        ndms_instruments::REGISTRATIONS
            .iter()
            .map(|entry| format!("instrument-{:02}-{}", entry.kind, entry.slug)),
    );
    names.extend(["mix-1", "mix-32", "silent-32"].map(String::from));
    names
}

fn manifest(name: &str) -> Result<Value, Box<dyn Error>> {
    let audio = json!({"audioClips": [{"sample": "samples/signal.wav", "startBeat": 0}]});
    let kind = || {
        name.split('-')
            .nth(1)
            .ok_or("scenario kind")?
            .parse::<i32>()
            .map_err(Box::<dyn Error>::from)
    };
    let tracks = match name {
        "effect-base" | "mix-1" => vec![audio],
        "mix-32" => (0..32)
            .map(|track| {
                let mut track_audio = audio.clone();
                track_audio["volume"] = json!(0.03);
                track_audio["pan"] = json!(f64::from(track) / 16.0 - 1.0);
                track_audio["devices"] = json!([{"builtinKind": 0}]);
                track_audio
            })
            .collect(),
        "silent-32" => vec![json!({"devices": [{"builtinKind": 0}]}); 32],
        _ if name.starts_with("effect-") => {
            let kind = kind()?;
            let mut device = json!({"builtinKind": kind});
            // Fusion passes its input through without a key.
            if kind == 29 {
                device["sidechainSource"] = json!(0);
                device["sidechainTapPre"] = json!(true);
            }
            let mut track = audio;
            track["devices"] = json!([device]);
            vec![track]
        }
        _ if name.starts_with("instrument-") => {
            let notes: Vec<_> = [48, 55, 60, 64]
                .map(|pitch| json!({"pitch": pitch, "start": 0, "length": 64, "velocity": 0.7}))
                .into();
            let mut instrument = json!({"kind": kind()?});
            match kind()? {
                1 => {
                    instrument["sampler"] = json!({"sample": "samples/signal.wav", "rootNote": 60})
                }
                17 => instrument["state"] = json!("plugin-states/mosaic.bin"),
                _ => {}
            }
            vec![json!({
                "type": 1, "instrument": instrument,
                "midiClips": [{"startBeat": 0, "lengthBeats": 64, "notes": notes}],
            })]
        }
        _ => return Err(format!("Unknown scenario {name}").into()),
    };
    Ok(json!({"formatVersion": 39, "transport": {"bpm": 120}, "tracks": tracks}))
}

fn prepare(name: &str, work: &Path) -> Result<Renderer, Box<dyn Error>> {
    let root = work.join(format!("{name}.nota"));
    fs::create_dir_all(root.join("samples"))?;
    let mut seed = 0x79f5_a63d_u32;
    let signal = (0..RATE as usize * 4).map(move |frame| {
        let phase = std::f64::consts::TAU * 220.0 * frame as f64 / f64::from(RATE);
        let tone = 0.45 * phase.sin() as f32;
        std::array::from_fn(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            tone + 0.1 * ((seed >> 16) as f32 / 32_768.0 - 1.0)
        })
    });
    Audio::write_wav_frames(&root.join("samples/signal.wav"), RATE, signal.len(), signal)?;
    let mosaic = "file samples/signal.wav\nzone f=0\n";
    fs::create_dir_all(root.join("plugin-states"))?;
    fs::write(
        root.join("plugin-states/mosaic.bin"),
        ndms_instruments::with_mosaic_program(None, mosaic)?,
    )?;
    fs::write(root.join("project.json"), manifest(name)?.to_string())?;
    Ok(Renderer::prepare(&ProjectDocument::open(&root)?, RATE)?)
}

fn peak(output: &[[f32; 2]]) -> f32 {
    output.iter().flatten().fold(0.0, |peak, sample| {
        assert!(sample.is_finite(), "non-finite output");
        peak.max(sample.abs())
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if args == ["list"] {
        println!("{}", names().join("\n"));
        return Ok(());
    }
    let work = env::current_dir()?;
    let mut output = [[0.0; 2]; BLOCK];
    let mut heard = 0.0_f32;
    let name = match args.as_slice() {
        ["count", name, blocks] => {
            let blocks = blocks.parse()?;
            let mut renderer = prepare(name, &work)?;
            for _ in 0..WARMUP {
                renderer.process(&mut output);
                heard = heard.max(peak(&output));
            }
            // The single-step counter counts between these two stops.
            let stop = env::var_os("NDMS_PERF_STOP").is_some();
            let mark = || {
                if stop {
                    unsafe {
                        raise(STOP);
                    }
                }
            };
            mark();
            ndms_perf_region(&mut renderer, &mut output, blocks);
            mark();
            *name
        }
        ["time", name, repeats] => {
            let mut renderer = prepare(name, &work)?;
            for repeat in 0..=repeats.parse::<usize>()? {
                renderer.seek(0);
                let started = Instant::now();
                ndms_perf_region(&mut renderer, &mut output, TIMED);
                let elapsed = started.elapsed().as_nanos();
                // The first pass warms caches and is not reported.
                if repeat > 0 {
                    println!("{elapsed}");
                }
                heard = heard.max(peak(&output));
            }
            *name
        }
        _ => return Err("expected list, time NAME REPEATS or count NAME".into()),
    };
    heard = heard.max(peak(&output));
    if (heard <= 1e-6) != (name == "silent-32") {
        return Err(format!("{name} is unexpectedly silent or audible, peak {heard}").into());
    }
    Ok(())
}
