// SPDX-License-Identifier: AGPL-3.0-only
//! Instruments that spread their voices over spare threads.

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use std::sync::atomic::{AtomicUsize, Ordering};

use ndms_instruments::{Helpers, Instrument, REGISTRATIONS};
use ndms_midi::MidiEvent;
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, no_allocations, note};

/// Runs the tasks last to first on this thread, as a late first worker would.
#[derive(Default)]
struct Backwards {
    runs: AtomicUsize,
    most: AtomicUsize,
}

// SAFETY: every index runs once before the return.
unsafe impl Helpers for Backwards {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        self.runs.fetch_add(1, Ordering::Relaxed);
        self.most.fetch_max(count, Ordering::Relaxed);
        (0..count).rev().for_each(task);
    }
}

/// Real threads that offer no offline treatment.
struct Threads(rayon_core::ThreadPool);

// SAFETY: the pool's own implementation keeps the promise.
unsafe impl Helpers for Threads {
    fn run(&self, count: usize, task: &(dyn Fn(usize) + Sync)) {
        Helpers::run(&self.0, count, task);
    }
}

fn synth(kind: i32, controls: &[(&str, f32)]) -> Instrument {
    let doc = ProjectDocument::new();
    let mut synth =
        Instrument::prepare_with_state(&doc, &json!({"kind":kind}), None, RATE).unwrap();
    let row = REGISTRATIONS.iter().find(|row| row.kind == kind).unwrap();
    for &(name, value) in controls {
        let index = row.parameters.iter().position(|p| p.id == name).unwrap();
        synth.set_automated_parameter(index, value);
    }
    synth.set_transport(1.375, 24_000., true);
    synth
}

/// A chord, a second one that steals its voices, and the release of both.
fn passage() -> Vec<(usize, Vec<MidiEvent>)> {
    let chord = |low: u8, velocity: u8| -> Vec<_> {
        (0..16)
            .map(|i| note(u32::from(i) * 3, low + 2 * i, velocity))
            .collect()
    };
    vec![
        (512, chord(36, 100)),
        (64, vec![]),
        (48, vec![]),
        (16, vec![]),
        (1, vec![]),
        (333, vec![note(100, 90, 110)]),
        (512, chord(37, 90)),
        (512, vec![]),
        (512, chord(36, 0)),
        (512, chord(37, 0)),
        (512, vec![note(0, 90, 0)]),
        (4096, vec![]),
    ]
}

/// Returns how often the split synth asked for help while the passage kept its bits.
fn compare(kind: i32, controls: &[(&str, f32)], helpers: &dyn Helpers) {
    let (mut whole, mut split) = (synth(kind, controls), synth(kind, controls));
    let mut peak = 0.0_f32;
    let mut outputs = [vec![[0.0; 2]; 4096], vec![[0.0; 2]; 4096]];
    for (part, (frames, events)) in passage().iter().enumerate() {
        let [expected, actual] = &mut outputs;
        let (expected, actual) = (&mut expected[..*frames], &mut actual[..*frames]);
        no_allocations(|| whole.process(expected, events));
        split.process_with_helpers(actual, events, None, Some(helpers));
        for (frame, (a, b)) in expected.iter().zip(&*actual).enumerate() {
            assert_eq!(
                a.map(f32::to_bits),
                b.map(f32::to_bits),
                "kind {kind}, part {part}, frame {frame}"
            );
            peak = peak.max(a[0].abs());
        }
        assert_eq!(whole.active_voices(), split.active_voices());
    }
    assert!(peak > 0.01, "kind {kind}");
}

/// WavetableSynth.cpp:624, ConsortDsp.cpp:273 and Twin.cpp:477.
type Case = (i32, &'static [(&'static str, f32)], usize);

const CASES: [Case; 6] = [
    (5, &[], 4),
    (15, &[("truepoly", 1.0)], 8),
    (
        15,
        &[("truepoly", 1.0), ("noisecolor", 1.0), ("arelease", 0.1)],
        8,
    ),
    (15, &[], 0),
    (18, &[], 4),
    (18, &[("mode", 0.5)], 4),
];

#[test]
fn voices_keep_their_sound_whatever_order_they_render_in() {
    for (kind, controls, groups) in CASES {
        let helpers = Backwards::default();
        assert!(synth(kind, controls).helper_tasks() >= groups);
        no_split_allocates(kind, controls);
        compare(kind, controls, &helpers);
        assert_eq!(helpers.most.load(Ordering::Relaxed), groups, "kind {kind}");
        let runs = helpers.runs.load(Ordering::Relaxed);
        assert_eq!(runs > 8, groups > 0, "kind {kind}: {runs}");
    }
}

fn no_split_allocates(kind: i32, controls: &[(&str, f32)]) {
    let mut synth = synth(kind, controls);
    let helpers = Backwards::default();
    let mut output = [[0.0; 2]; 4096];
    let passage = passage();
    no_allocations(|| {
        for (frames, events) in &passage {
            synth.process_with_helpers(&mut output[..*frames], events, None, Some(&helpers));
        }
    });
}

#[test]
fn voices_on_other_threads_sound_like_one_thread() {
    let threads = rayon_core::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    let threads = Threads(threads);
    for (kind, controls, _) in CASES {
        compare(kind, controls, &threads);
    }
}

#[test]
fn few_voices_and_short_blocks_stay_on_the_calling_thread() {
    for (kind, controls, enough, frames) in [
        (5, &[][..], 12, 32),
        (15, &[("truepoly", 1.0)][..], 6, 16),
        (18, &[][..], 8, 32),
    ] {
        for (voices, frames, runs) in [
            (enough, frames, 1),
            (enough - 1, frames, 0),
            (enough, frames - 1, 0),
        ] {
            let mut synth = synth(kind, controls);
            let helpers = Backwards::default();
            let chord: Vec<_> = (0..voices).map(|i| note(0, 40 + 3 * i, 100)).collect();
            let mut output = [[0.0; 2]; 32];
            synth.process_with_helpers(&mut output[..frames], &chord, None, Some(&helpers));
            let actual = helpers.runs.load(Ordering::Relaxed);
            assert_eq!(
                actual, runs,
                "kind {kind}, {voices} voices, {frames} frames"
            );
        }
    }
}
