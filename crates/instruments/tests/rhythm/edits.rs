// SPDX-License-Identifier: AGPL-3.0-only
// Edits of a playing kit. Nota ea4778c2 makes them on the running machine: RhythmMachine.cpp:207
// (steps, sources), :295-345 (effects) and :400-437 (macros). Only a sample load swaps in a copy.

use super::{STATE, allocator::assert_no_heap, new, note};
use ndms_instruments::{Instrument, compatible_control_edit, with_parameter_value};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const GRID: usize = 4 + 95 * 4 + 4;
const BLOCK: usize = 256;
const TEMPO: f64 = 8192.0; // frames per beat, 2048 for each step
const DELAY: u32 = 2;
const REVERB: u32 = 3;
const UTILITY: u32 = 4;

type Fx = (u32, bool, Vec<f32>);

fn fx(kind: u32, changes: &[(usize, f32)]) -> Fx {
    let mut values: Vec<f32> = (ndms_effects::builtin_parameters(kind).unwrap().iter())
        .map(|parameter| parameter.default)
        .collect();
    for &(index, value) in changes {
        values[index] = value;
    }
    (kind, false, values)
}

/// A kit with glue. Every pad plays on the first step, and the first pad has `chain`.
fn kit(steps: &[(usize, usize)], chain: &[Fx], maps: &[[u32; 7]]) -> Vec<u8> {
    let mut state = STATE[..STATE.windows(4).position(|t| t == b"RFX1").unwrap()].to_vec();
    state[GRID..GRID + 1536].fill(0);
    let first = (0..8).filter(|&pad| pad != 4).map(|pad| (pad, 0));
    for (pad, step) in first.chain(steps.iter().copied()) {
        state[GRID + (pad * 16 + step) * 3..][..3].copy_from_slice(&[1, 180, 0]);
    }
    state.extend(b"RFX1");
    state.push(chain.len() as u8);
    for (kind, bypassed, values) in chain {
        state.extend(kind.to_le_bytes());
        state.push(u8::from(*bypassed));
        state.extend((values.len() as u32).to_le_bytes());
        state.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    }
    state.extend([0; 7 + 4]);
    state.extend(b"RMC1");
    state.extend((maps.len() as u32).to_le_bytes());
    state.extend(maps.iter().flatten().flat_map(|word| word.to_le_bytes()));
    state.extend([0; 32]);
    with_parameter_value(12, Some(&state), 84, 0.8).unwrap()
}

fn prepare(state: &[u8]) -> Instrument {
    new(Some(state), Value::Null, 48_000).unwrap()
}

fn play(device: &mut Instrument, blocks: std::ops::Range<usize>, output: &mut Vec<[f32; 2]>) {
    for block in blocks {
        device.set_transport((block * BLOCK) as f64 / TEMPO, TEMPO, true);
        let mut audio = [[0.0; 2]; BLOCK];
        device.process(&mut audio, &[]);
        output.extend(audio);
    }
}

/// Play `before`, edit it to `after` in the middle, and return the sound after the edit.
fn edit(before: &[u8], after: &[u8]) -> Vec<[f32; 2]> {
    let (mut old, mut next) = (prepare(before), prepare(after));
    let mut output = Vec::with_capacity(BLOCK * 64);
    assert_no_heap(|| {
        play(&mut old, 0..12, &mut output);
        next.release_for_playback_seek();
        assert!(next.continue_program_from(&mut old));
        output.clear();
        play(&mut next, 12..64, &mut output);
    });
    output
}

fn uninterrupted(state: &[u8]) -> Vec<[f32; 2]> {
    let mut output = Vec::with_capacity(BLOCK * 64);
    play(&mut prepare(state), 0..64, &mut output);
    output.split_off(BLOCK * 12)
}

#[test]
fn a_step_edit_keeps_every_voice_the_glue_and_the_effects() {
    let chain = [fx(DELAY, &[]), fx(REVERB, &[])];
    let before = kit(&[], &chain, &[]);
    let after = kit(&[(6, 5), (4, 7)], &chain, &[]);
    let expected = uninterrupted(&after);
    assert!(expected[..BLOCK].iter().flatten().any(|v| v.abs() > 0.01));
    assert_ne!(expected, uninterrupted(&before));
    assert!(edit(&before, &after) == expected);
}

#[test]
fn choosing_a_voice_is_not_an_edit_of_the_sound() {
    let before = kit(&[], &[fx(DELAY, &[])], &[]);
    let mut after = before.clone();
    after[GRID - 3] = 5;
    let node = |state: &[u8]| {
        let (doc, id) = ProjectDocument::new().with_plugin_state(state).unwrap();
        (doc, json!({"kind":12,"state":id}))
    };
    let ((old, a), (next, b)) = (node(&before), node(&after));
    assert!(compatible_control_edit(12, (&old, &a), (&next, &b)).unwrap());
    assert!(edit(&before, &after) == uninterrupted(&before));
}

#[test]
fn effects_keep_their_sound_when_the_chain_around_them_changes() {
    let delay = fx(DELAY, &[]);
    let reverb = fx(REVERB, &[]);
    let mut silent = fx(UTILITY, &[]);
    silent.1 = true;
    let chain = |chain: &[Fx]| kit(&[], chain, &[]);
    let expected = uninterrupted(&chain(&[delay.clone(), reverb.clone()]));
    assert_ne!(expected, uninterrupted(&chain(&[])));
    let both = [delay.clone(), reverb.clone()];
    let first = [silent.clone(), delay.clone(), reverb.clone()];
    let last = [delay.clone(), reverb.clone(), silent.clone()];
    for (before, after) in [
        (&first[..], &both[..]),
        (&last, &both),
        (&both, &last),
        (&both, &first),
        (&first, &last),
    ] {
        assert!(edit(&chain(before), &chain(after)) == expected);
    }
}

#[test]
fn an_effect_value_moves_on_the_playing_effect() {
    let map = [0, 0, 1, 0, 0, (-12_f32).to_bits(), 0];
    let before = kit(&[], &[fx(DELAY, &[]), fx(UTILITY, &[])], &[map]);
    let chain = [fx(DELAY, &[]), fx(UTILITY, &[(0, -12.0)])];
    let after = with_parameter_value(12, Some(&kit(&[], &chain, &[map])), 85, 1.0).unwrap();
    // Turning the mapped macro sets the same value on the same running effect.
    let mut turned = prepare(&before);
    let mut expected = Vec::new();
    play(&mut turned, 0..12, &mut expected);
    turned.set_automated_parameter(85, 1.0);
    expected.clear();
    play(&mut turned, 12..64, &mut expected);
    assert_ne!(expected, uninterrupted(&before));
    assert!(edit(&before, &after) == expected);

    // A lane that moved the macro does not leave its value behind.
    let mut moved = prepare(&before);
    let mut next = prepare(&before);
    let mut output = Vec::new();
    play(&mut moved, 0..12, &mut output);
    moved.set_automated_parameter(85, 1.0);
    assert!(next.continue_program_from(&mut moved));
    output.clear();
    play(&mut next, 12..64, &mut output);
    assert!(output == uninterrupted(&before));
}

#[test]
fn a_ringing_sample_outlasts_a_switch_to_the_synth_but_not_a_new_sample() {
    let state = with_parameter_value(12, Some(STATE), 0, 0.5).unwrap();
    let row = |sample: &str, synth| json!([{"voice":0,"sample":sample,"synth":synth}]);
    let prepare = |rows| new(Some(&state), rows, 48_000).unwrap();
    let sample = "samples/synthetic.wav";
    let hit = |device: &mut Instrument, pitch: Option<u8>| {
        let mut audio = [[0.0; 2]; 96];
        device.process(&mut audio, pitch.map(|pitch| note(0, pitch)).as_slice());
        audio
    };
    let mut reference = prepare(row(sample, false));
    let mut synth_reference = prepare(json!([]));
    let mut sampled = prepare(row(sample, false));
    let mut synth = prepare(row(sample, true));
    assert_eq!(hit(&mut sampled, Some(36)), hit(&mut reference, Some(36)));
    assert_no_heap(|| {
        assert!(synth.continue_program_from(&mut sampled));
        let ringing = hit(&mut synth, None);
        assert!(ringing.iter().flatten().any(|value| value.abs() > 0.01));
        assert_eq!(ringing, hit(&mut reference, None));
    });
    // The next hit plays the synth. Its noise stream continues, so compare the pitch part.
    let struck = hit(&mut synth, Some(36));
    let expected = hit(&mut synth_reference, Some(36));
    assert_eq!(struck, expected);

    // And back: the synth rings on under the sample that the next hit plays.
    let mut sampled = prepare(row(sample, false));
    assert!(sampled.continue_program_from(&mut synth));
    assert_eq!(hit(&mut sampled, None), hit(&mut synth_reference, None));

    // A load swaps in a copy, which starts silent (RhythmMachine.cpp:619-637).
    let mut other = prepare(row("samples/other.wav", false));
    assert!(!other.continue_program_from(&mut sampled));
    assert_eq!(hit(&mut other, None), [[0.0; 2]; 96]);
}
