// SPDX-License-Identifier: AGPL-3.0-only
//! Callback times of the endpoint the desktop app plays through.
//!
//! cargo test --release -p ndms-realtime --test device_load -- --ignored --nocapture
#![cfg(target_os = "linux")]

use std::{
    fs, thread,
    time::{Duration, Instant},
};

use ndms_engine::{HybridCounters, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, connect};
use serde_json::{Value, json};

const RATE: u32 = 48_000;

fn clip(notes: Vec<Value>) -> Value {
    json!([{"startBeat":0, "lengthBeats":64, "notes":notes}])
}

/// Volt, Synth and Aurora tracks with a compressor and a delay. Every fourth track
/// feeds the key of the next one, and all of them send to a reverb.
fn tracks(count: usize) -> ProjectDocument {
    let volume = 0.5 / (count as f32).sqrt();
    let mut tracks: Vec<_> = (0..count)
        .map(|index| {
            let notes = (0..64 * 4)
                .map(|note| {
                    let (beat, voice) = (note / 4, note % 4);
                    json!({"pitch":36 + (index * 5 + beat * 3) % 24 + voice * 7,
                        "start":beat as f64 + 0.03 * voice as f64, "length":0.9, "velocity":0.7})
                })
                .collect();
            let kind = [6, 0, 5][index % 3];
            let key = if index % 4 == 1 { index as i64 - 1 } else { -1 };
            json!({"type":1, "instrument":{"kind":kind}, "midiClips":clip(notes),
                "volume":volume, "sends":[0.25], "devices":[
                    {"builtinKind":1, "params":[-30,8,0.1,20,0,0,100,1], "sidechainSource":key},
                    {"builtinKind":3}]})
        })
        .collect();
    tracks.push(json!({"type":2, "returnIndex":0, "devices":[{"builtinKind":2}]}));
    document(tracks)
}

/// One Aurora track that holds sixteen voices.
fn chord() -> ProjectDocument {
    let notes = (0..16)
        .map(|note| json!({"pitch":36 + 3 * note, "start":0, "length":60, "velocity":0.6}))
        .collect();
    document(vec![
        json!({"type":1, "instrument":{"kind":5}, "midiClips":clip(notes), "volume":0.2}),
    ])
}

fn document(tracks: Vec<Value>) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "transport":{"bpm":120}, "tracks":tracks}))
        .unwrap()
}

/// Time on a core, in seconds.
fn used(path: &str) -> f64 {
    let stat = fs::read_to_string(path).unwrap_or_default();
    let nanoseconds = stat.split_whitespace().next();
    nanoseconds.map_or(0.0, |value| value.parse::<f64>().unwrap() * 1e-9)
}

fn process() -> f64 {
    let tasks = fs::read_dir("/proc/self/task").unwrap();
    tasks
        .map(|task| used(&format!("{}/schedstat", task.unwrap().path().display())))
        .sum()
}

fn measure(name: &str, doc: &ProjectDocument, block: usize, seconds: f64) {
    let counters = HybridCounters::default();
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let observer = renderer
        .enable_device_hybrid(doc, 0, counters.clone())
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer, stamp);
    control.play();
    let period = Duration::from_secs_f64(block as f64 / f64::from(RATE));
    let warm = (0.75 / period.as_secs_f64()) as usize;
    let count = (seconds / period.as_secs_f64()) as usize;
    let mut times = Vec::with_capacity(count);
    let mut pcm = vec![[0.0; 2]; block];
    let mut peak = 0.0_f32;
    let (mut callback, mut start) = (0.0, (process(), Instant::now()));
    let mut next = Instant::now();
    for index in 0..warm + count {
        if index == warm {
            (callback, start) = (0.0, (process(), Instant::now()));
        }
        let before = used("/proc/thread-self/schedstat");
        let began = Instant::now();
        audio.process(&mut pcm);
        let time = began.elapsed();
        callback += used("/proc/thread-self/schedstat") - before;
        if index >= warm {
            times.push(time);
        }
        let samples = pcm.as_flattened().iter();
        peak = samples.fold(peak, |peak, sample| peak.max(sample.abs()));
        // A late block delays the schedule instead of bunching the next ones.
        next = (next + period).max(Instant::now());
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    let elapsed = start.1.elapsed().as_secs_f64();
    let cores = (process() - start.0) / elapsed;
    assert!(peak > 0.01 && !control.snapshot().render_faulted);
    times.sort();
    let at = |part: f64| times[((count as f64 * part) as usize).min(count - 1)].as_secs_f64() * 1e6;
    let late = times.iter().filter(|&&time| time > period).count();
    let stats = observer.map(|observer| observer.stats(true));
    println!(
        "{name:>6} {block:4} | {:7.0} {:7.0} {:7.0} | {:5.3} {cores:5.3} | {:5.1} {:3} {:6}",
        at(0.5),
        at(0.99),
        at(1.0),
        callback / elapsed,
        100.0 * late as f64 / count as f64,
        stats.map_or(0, |stats| stats.anticipative_tracks),
        counters.stats().cache_hits,
    );
}

#[test]
#[ignore = "measures callback times"]
fn callback_times_of_instrument_songs() {
    println!("  song block | median p99 max us | callback process cores | late% ahead hits");
    for block in [64, 128, 512] {
        measure("chord", &chord(), block, 1.0);
        for count in [8, 32, 64] {
            measure(&count.to_string(), &tracks(count), block, 1.5);
        }
    }
}
