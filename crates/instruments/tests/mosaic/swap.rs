// SPDX-License-Identifier: AGPL-3.0-only

//! A Mosaic whose program is replaced while it sounds, against `swap.cpp`.

use std::fs;
use std::path::Path;

use ndms_instruments::{Instrument, MosaicActivity};
use ndms_media::Audio;
use ndms_midi::MidiEvent;
use serde_json::json;

use super::fixtures::{RATE, note_off, note_on, open, sample, track, without_allocations};

const BLOCK: usize = 128;
const LOOP: &str = "file oracle.wav\nzone f=0 root=60 lm=1 ls=200 le=1800\n";

fn prepare(root: &Path, program: &str, parameters: &[(usize, f32)]) -> Instrument {
    let row = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|row| row.kind == 17)
        .unwrap();
    let mut values: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    for &(index, value) in parameters {
        values[index] = value;
    }
    let instrument = json!({"kind":17,"state":"plugin-states/device.bin"});
    let state = crate::state(&values, &format!("mosaic 1\n{program}"));
    let doc = open(root, &instrument, &state);
    Instrument::prepare(&doc, &track(instrument), RATE).unwrap()
}

fn samples(root: &Path) {
    sample(&root.join("oracle.wav"));
    let frame = |i: i32| [(i % 11 - 5) as f32 / 32., (i % 19 - 9) as f32 / 32.];
    Audio {
        sample_rate: 32_000,
        frames: (0..2048).map(frame).collect(),
    }
    .write_pcm16(&root.join("other.wav"))
    .unwrap();
}

enum Step {
    Notes(Vec<MidiEvent>),
    Program(Box<Instrument>),
}
use Step::{Notes, Program};

/// Every 37th frame of 64 blocks, and the voices that sound after each block.
fn capture(mut device: Instrument, mut steps: Vec<(usize, Step)>) -> (Vec<[f32; 2]>, Vec<usize>) {
    let mut output = vec![[0.; 2]; 64 * BLOCK];
    let mut voices = Vec::with_capacity(64);
    let mut retired = Vec::with_capacity(steps.len());
    without_allocations(|| {
        for (block, frames) in output.chunks_exact_mut(BLOCK).enumerate() {
            let mut notes = &[][..];
            match steps.iter_mut().find(|(at, _)| *at == block) {
                Some((_, Notes(events))) => notes = events,
                Some((_, Program(next))) => {
                    assert!(next.continue_sampler_from(&mut device));
                    std::mem::swap(&mut **next, &mut device);
                }
                None => {}
            }
            device.process(frames, notes);
            voices.push(device.active_voices().unwrap());
        }
    });
    retired.extend(steps);
    (output.into_iter().step_by(37).collect(), voices)
}

fn assert_native(actual: &[[f32; 2]], expected: &[u8]) {
    assert_eq!(expected.len(), actual.len() * 8);
    assert!(actual.iter().flatten().any(|value| value.abs() > 1e-3));
    for (index, (actual, expected)) in actual
        .as_flattened()
        .iter()
        .zip(expected.chunks_exact(4))
        .enumerate()
    {
        let expected = f32::from_le_bytes(expected.try_into().unwrap());
        assert!(
            (actual - expected).abs() < 3e-6,
            "frame {}: {actual} differs from {expected}",
            index / 2 * 37
        );
    }
}

#[test]
fn f1273_loop_crossfades_match_the_native_render() {
    let temp = tempfile::tempdir().unwrap();
    samples(temp.path());
    for (markers, expected) in [
        (
            "ls=200 le=1800 xf=0.02",
            &include_bytes!("crossfade-checkpoints.f32le")[..],
        ),
        (
            "ls=1000 le=1400 xf=0.5",
            include_bytes!("crossfade-limited-checkpoints.f32le"),
        ),
    ] {
        let program = format!("file oracle.wav\nzone f=0 root=60 lm=1 {markers}\n");
        let device = prepare(temp.path(), &program, &[]);
        let steps = vec![
            (0, Notes(vec![note_on(64)])),
            (48, Notes(vec![note_off(64)])),
        ];
        assert_native(&capture(device, steps).0, expected);
    }
}

#[test]
fn f1273_sounding_notes_ring_on_the_sample_of_the_program_that_was_replaced() {
    let temp = tempfile::tempdir().unwrap();
    samples(temp.path());
    let program = |text| Program(Box::new(prepare(temp.path(), text, &[])));
    let other = "file other.wav\nzone f=0 root=60 lm=1 xf=0.01\nzone f=0 root=67 lm=2 pan=0.5\n";
    let steps = vec![
        (0, Notes(vec![note_on(60)])),
        (10, program(other)),
        (12, Notes(vec![note_on(67)])),
        (20, program("file other.wav\nzone f=0 root=60 gain=-12\n")),
        (30, Notes(vec![note_off(60)])),
        (36, program(LOOP)),
        (38, Notes(vec![note_on(62)])),
        (50, Notes(vec![note_off(67)])),
    ];
    let (audio, _) = capture(prepare(temp.path(), LOOP, &[]), steps);
    assert_native(&audio, include_bytes!("swap-checkpoints.f32le"));
}

#[test]
fn f1273_a_lowered_voice_limit_fades_every_voice_above_it() {
    let temp = tempfile::tempdir().unwrap();
    samples(temp.path());
    let program = "file oracle.wav\nzone f=0 root=60 lm=1\n";
    let steps = vec![
        (0, Notes((40..80).map(note_on).collect())),
        (
            8,
            Program(Box::new(prepare(
                temp.path(),
                program,
                &[(19, 0.), (21, 0.5)],
            ))),
        ),
        (16, Notes(vec![note_on(80)])),
    ];
    let device = prepare(temp.path(), program, &[(19, 1.), (21, 0.5)]);
    let (audio, voices) = capture(device, steps);
    assert_native(&audio, include_bytes!("limit-checkpoints.f32le"));
    // The new note leaves with the 25 voices above the limit fading.
    assert_eq!((voices[15], voices[16], voices[63]), (40, 41, 16));
}

#[test]
fn f1273_a_replaced_sample_leaves_when_its_note_has_ended() {
    let temp = tempfile::tempdir().unwrap();
    samples(temp.path());
    let mut device = prepare(temp.path(), LOOP, &[]);
    let sample =
        std::sync::Arc::downgrade(&device.mosaic_readback().unwrap().zone(0).unwrap().audio);
    let scope = prepare(temp.path(), LOOP, &[]).observe_synth_scope();
    assert!(scope.is_some());
    let mut audio = [[0.; 2]; BLOCK];
    device.process(&mut audio, &[note_on(60)]);

    let other = "file other.wav\nzone f=0 root=60\n";
    let swap = |device: &mut Instrument, keep: fn(&mut Instrument, &mut Instrument)| {
        let mut next = prepare(temp.path(), other, &[]);
        let scope = next.observe_synth_scope().unwrap();
        without_allocations(|| {
            keep(&mut next, device);
            std::mem::swap(&mut next, device);
        });
        scope
    };
    let program = |next: &mut Instrument, old: &mut Instrument| {
        assert!(next.continue_sampler_from(old));
    };
    let routing = |next: &mut Instrument, old: &mut Instrument| {
        next.continue_midi_routing_from(old);
    };
    let scope = swap(&mut device, program);
    device.process(&mut audio, &[]);
    assert!(sample.upgrade().is_some());
    // The held voice has no zone in the new program. Mosaic.cpp 379-383.
    let mut values = [0.; 138];
    scope.read(&mut values);
    assert_eq!((values[2], values[12]), (1., -1.));
    assert_eq!(MosaicActivity::read(&values).unwrap().zones().count(), 0);
    assert!(MosaicActivity::read(&values).unwrap().key(60));

    // It rings through later edits, and its sample goes with the first edit after its end.
    swap(&mut device, program);
    swap(&mut device, routing);
    device.process(&mut audio, &[note_off(60)]);
    assert!(audio.iter().flatten().any(|value| value.abs() > 1e-4));
    for _ in 0..200 {
        without_allocations(|| device.process(&mut audio, &[]));
    }
    assert_eq!(device.active_voices(), Some(0));
    swap(&mut device, routing);
    assert!(sample.upgrade().is_none());
    fs::remove_file(temp.path().join("oracle.wav")).unwrap();
}
