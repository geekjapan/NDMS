// SPDX-License-Identifier: AGPL-3.0-only
// Expected values are Nota's own: PresetAudition.cs 226-356, PresetAudition.Kits.cs 64-101 and
// io/Audition.cpp 215-390 at ea4778c2.

use super::*;
use ndms_session::SessionNote;

/// (beats, tail seconds, rolling, notes, first and last onset, lowest and highest key)
type Shape = (f64, f64, bool, usize, [f64; 2], [u8; 2]);

fn shape(input: Input) -> Shape {
    let phrase = input.phrase();
    let onset = |f: fn(f64, f64) -> f64, from| phrase.notes.iter().map(|n| n.start).fold(from, f);
    (
        phrase.beats,
        phrase.tail,
        phrase.rolling,
        phrase.notes.len(),
        [onset(f64::min, f64::MAX), onset(f64::max, 0.0)],
        [
            phrase.notes.iter().map(|n| n.pitch).min().unwrap(),
            phrase.notes.iter().map(|n| n.pitch).max().unwrap(),
        ],
    )
}

#[test]
fn each_category_plays_two_bars_in_its_own_register_and_rings_out_as_in_nota() {
    for (input, label, expected) in [
        (
            Input::Pad,
            "pad chord",
            (8., 4.5, false, 10, [0., 4.], [45, 74]),
        ),
        (
            Input::Bass,
            "bass riff",
            (8., 1.5, false, 14, [0., 7.5], [36, 48]),
        ),
        (
            Input::Lead,
            "lead line",
            (8., 2.0, false, 11, [0., 5.5], [60, 72]),
        ),
        (
            Input::Keys,
            "keys",
            (8., 2.5, false, 20, [0., 6.5], [43, 76]),
        ),
        (
            Input::Pluck,
            "arpeggio",
            (8., 3.0, false, 16, [0., 6.], [57, 76]),
        ),
        (
            Input::Texture,
            "texture",
            (8., 4.5, false, 4, [0., 3.], [36, 62]),
        ),
        (
            Input::Held,
            "held chord",
            (8., 3.0, true, 5, [0., 0.], [48, 67]),
        ),
        (
            Input::Groove,
            "groove",
            (8., 1.5, false, 26, [0., 7.5], [36, 46]),
        ),
        (
            Input::Arpeggiate,
            "held chord",
            (8., 2.0, true, 8, [0., 4.], [45, 64]),
        ),
        (
            Input::Melody,
            "melody",
            (8., 2.0, true, 8, [0., 7.], [60, 72]),
        ),
        (
            Input::Chromatic,
            "chromatic run",
            (8., 1.5, true, 16, [0., 7.5], [60, 72]),
        ),
        (
            Input::Lengths,
            "mixed lengths",
            (8., 1.5, true, 10, [0., 7.], [60, 72]),
        ),
        (
            Input::Velocity,
            "velocity ramp",
            (8., 1.5, true, 16, [0., 7.5], [60, 67]),
        ),
        (
            Input::Repeat,
            "repeating line",
            (8., 1.5, true, 16, [0., 7.5], [60, 76]),
        ),
    ] {
        assert_eq!(input.label(), label);
        assert_eq!(shape(input), expected, "{label}");
        assert!(
            input
                .phrase()
                .notes
                .iter()
                .all(|n| n.start + n.length <= 8.0),
            "{label}"
        );
    }
}

fn velocities(input: Input) -> Vec<f64> {
    let mut values: Vec<_> = input.phrase().notes.iter().map(|n| n.velocity).collect();
    values.sort_by(f64::total_cmp);
    values.dedup();
    values
}

#[test]
fn phrases_carry_nota_accents_lengths_and_overlaps() {
    let bass = Input::Bass.phrase().notes;
    let tuple = |n: &SessionNote| (n.start, n.length, n.pitch, n.velocity);
    assert_eq!(tuple(&bass[0]), (0., 0.45, 36, 0.95));
    assert_eq!(tuple(&bass[2]), (1., 0.45, 48, 0.85));
    // The glide at 6.9 begins before the note at 6 ends.
    assert_eq!(tuple(&bass[11]), (6., 0.95, 44, 0.9));
    assert_eq!(tuple(&bass[12]), (6.9, 0.6, 43, 0.8));
    let lead = Input::Lead.phrase().notes;
    assert_eq!(tuple(&lead[2]), (1., 1., 67, 0.85));
    assert_eq!(tuple(&lead[10]), (5.5, 2.3, 72, 0.9));
    assert_eq!(velocities(Input::Pad), [0.7]);
    assert_eq!(velocities(Input::Held), [0.8]);
    assert_eq!(velocities(Input::Texture), [0.55, 0.7]);
    assert_eq!(velocities(Input::Keys), [0.65, 0.7, 0.75, 0.8]);
    assert_eq!(
        Input::Texture.phrase().notes.last().map(tuple),
        Some((3., 3.5, 62, 0.55))
    );
    let groove = Input::Groove.phrase().notes;
    let hits = |pitch| {
        groove
            .iter()
            .filter(|n| n.pitch == pitch)
            .map(|n| n.start)
            .collect::<Vec<_>>()
    };
    assert_eq!(hits(36), [0., 1.75, 2., 4., 5.75, 6.]);
    assert_eq!(hits(38), [1., 3., 5.]);
    assert_eq!((hits(37), hits(39)), (vec![3.75], vec![7.]));
    assert_eq!(hits(46), [7.5, 3.5]);
    assert_eq!(hits(42).len(), 11);
    assert_eq!((hits(45), hits(41)), (vec![6.5], vec![6.75]));

    let lengths = Input::Lengths.phrase().notes;
    assert_eq!(
        lengths.iter().map(|n| n.length).collect::<Vec<_>>(),
        [0.2, 0.2, 1.5, 0.1, 0.1, 0.4, 2., 0.25, 0.25, 0.9]
    );
    let ramp: Vec<_> = Input::Velocity
        .phrase()
        .notes
        .iter()
        .map(|n| n.velocity)
        .collect();
    assert!((ramp[0] - 0.15).abs() < 1e-6 && (ramp[7] - 1.0).abs() < 1e-6);
    assert!(ramp[..8].windows(2).all(|pair| pair[0] < pair[1]));
    assert!(ramp[8..].windows(2).all(|pair| pair[0] > pair[1]));
    let melody = Input::Melody.phrase().notes;
    assert_eq!(
        melody.iter().map(|n| n.pitch).collect::<Vec<_>>(),
        [60, 62, 64, 65, 67, 69, 71, 72]
    );
    assert!(melody.iter().all(|n| n.length == 0.9));
}

/// A Synth that speaks at once, holds its level and stops soon after each key is released.
fn gate(gain: f32) -> PresetPatch {
    let named = [
        ("attack", 0.0),
        ("decay", 0.0),
        ("sustain", 1.0),
        ("release", 0.0),
        ("cutoff", 1.0),
        ("gain", gain),
    ];
    PresetPatch::factory(
        DeviceKind::Instrument,
        0,
        &named
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        true,
    )
    .unwrap()
}

/// Runs of sound above −60 dB, joined when the pause between them is under 2 ms.
fn sounds(audio: &Audio) -> Vec<[usize; 2]> {
    let mut runs: Vec<[usize; 2]> = Vec::new();
    for (frame, [left, right]) in audio.frames.iter().enumerate() {
        if left.abs().max(right.abs()) < 1e-3 {
            continue;
        }
        match runs.last_mut() {
            Some(run) if frame - run[1] < 96 => run[1] = frame,
            _ => runs.push([frame, frame]),
        }
    }
    runs
}

fn play(patch: PresetPatch, input: Input) -> Audio {
    render_phrase(patch, input.phrase(), None, &AtomicBool::new(false)).unwrap()
}

#[test]
fn rendered_notes_start_and_stop_on_the_phrase_beats() {
    const BEAT: f64 = 24_000.0;
    for input in [Input::Bass, Input::Lead, Input::Lengths, Input::Repeat] {
        let phrase = input.phrase();
        let audio = play(gate(0.5), input);
        // Join notes that touch or overlap: they sound as one run.
        let mut expected: Vec<[f64; 2]> = Vec::new();
        for note in &phrase.notes {
            let end = note.start + note.length;
            match expected.last_mut() {
                Some(run) if note.start <= run[1] + 0.01 => run[1] = run[1].max(end),
                _ => expected.push([note.start, end]),
            }
        }
        let heard = sounds(&audio);
        assert_eq!(heard.len(), expected.len(), "{input:?}: {heard:?}");
        for (heard, expected) in heard.iter().zip(&expected) {
            let [start, end] = expected.map(|beat| (beat * BEAT).round() as usize);
            // 5 ms covers the attack and the shortest release.
            assert!(
                (start..start + 240).contains(&heard[0]) && heard[1].abs_diff(end) < 1_200,
                "{input:?}: heard {heard:?}, wrote {start}..{end}"
            );
        }
    }
}

#[test]
fn a_dry_sound_ends_after_its_last_note_and_a_long_one_fades_at_the_tail_limit() {
    // Quiet for a quarter second past the phrase: keep 50 ms after the last block above −80 dB.
    let dry = play(gate(0.5), Input::Bass);
    let last = dry
        .frames
        .iter()
        .rposition(|frame| frame.iter().any(|v| v.abs() > 1e-4))
        .unwrap();
    let end = dry.frames.len();
    assert!(
        (last + 1 + 2_400..=last + 1 + 2_400 + 256).contains(&end),
        "last sound {last}, end {end}"
    );
    // The riff's last note is released at 7.95 beats, before the phrase itself is over.
    assert!((190_800..198_000).contains(&end), "{end}");

    // A latched arpeggio never dies away.
    let arp = ndms_midi_effects::MidiEffectKind::Arpeggiator;
    let mut latched = DeviceKind::Midi.builtin_parameter_defaults(0).unwrap();
    let hold = (0..arp.param_count())
        .find(|&index| arp.param(index).unwrap().name == "Hold")
        .unwrap();
    latched[hold] = 1.0;
    let latched = PresetPatch::from_values(DeviceKind::Midi, 0, &latched).unwrap();
    let ringing = play(latched, Input::Arpeggiate);
    let limit = 8 * 24_000 + 96_000;
    assert_eq!(ringing.frames.len(), limit);
    assert_eq!(ringing.frames[limit - 1], [0.0; 2]);
    let peak = |range: std::ops::Range<usize>| {
        ringing.frames[range]
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()))
    };
    assert!(peak(limit - 24_000..limit - 14_400) > 1e-3);
    assert!(peak(limit - 1_440..limit) < 0.15 * peak(limit - 24_000..limit - 14_400));
}

#[test]
fn a_hot_sound_is_brought_back_to_minus_a_fifth_of_a_decibel_and_a_soft_one_keeps_its_level() {
    let peak = |gain: f64| {
        let mut utility = DeviceKind::Audio.builtin_parameter_defaults(4).unwrap();
        utility[0] = gain;
        let patch = PresetPatch::from_values(DeviceKind::Audio, 4, &utility).unwrap();
        let input = Audio {
            sample_rate: SAMPLE_RATE,
            frames: vec![[0.25; 2]; 24_000],
        };
        render_audio_effect(patch, input, &AtomicBool::new(false))
            .unwrap()
            .frames
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()))
    };
    assert!((peak(24.0) - 0.977).abs() < 1e-5);
    assert!((peak(0.0) - 0.25).abs() < 1e-5);
}

#[test]
fn a_loud_chord_keeps_its_shape_instead_of_clipping_at_the_mixer() {
    // Five keys on the struck stock tone pass full scale; the melody after them does not.
    let sampler = DeviceKind::Instrument
        .builtin_parameter_defaults(1)
        .unwrap();
    let sampler = PresetPatch::from_values(DeviceKind::Instrument, 1, &sampler).unwrap();
    let audio = play(sampler, Input::Keys);
    let peak = |range: std::ops::Range<usize>| {
        audio.frames[range]
            .iter()
            .flatten()
            .fold(0.0_f32, |peak, v| peak.max(v.abs()))
    };
    let (first, second, stab) = (
        peak(0..24_000),
        peak(96_000..120_000),
        peak(156_000..168_000),
    );
    assert!((stab - 0.977).abs() < 1e-5, "{stab}");
    // io/Audition.cpp scales the whole phrase, so the softer chords stay below the loudest one.
    assert!(first < 0.9 && second < 0.9, "{first} {second}");
}

#[test]
fn stopping_the_preview_abandons_a_render_that_is_under_way() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let stop = cancelled.clone();
    let worker = std::thread::spawn(move || {
        render_phrase(gate(0.5), Input::Pad.phrase(), None, &cancelled)
            .map(|audio| audio.frames.len())
    });
    stop.store(true, Relaxed);
    assert_eq!(worker.join().unwrap(), Err("Audition cancelled.".into()));
}

#[test]
fn a_kit_groove_follows_the_kit_tempo_and_swing_over_two_bars() {
    let notes = input::kit_groove(0.4);
    assert_eq!(notes.len(), 41);
    let starts = |pitch| {
        notes
            .iter()
            .filter(|n| n.pitch == pitch)
            .map(|n| n.start)
            .collect::<Vec<_>>()
    };
    // Off sixteenths move by swing/8 of a beat; the others stay.
    assert_eq!(starts(36), [0., 1.75 + 0.05, 2.5, 4., 4.75 + 0.05, 6.5]);
    assert_eq!(starts(38), [1., 3., 5., 7., 3.75 + 0.05]);
    assert_eq!((starts(49), starts(39)), (vec![0.], vec![7.]));
    assert_eq!(starts(46), [3.5]);
    assert_eq!(starts(42).len(), 19);
    assert_eq!(starts(45), [7.25 + 0.05]);
    let cancelled = AtomicBool::new(false);
    let kit = kit_by_id("kompakt").unwrap();
    let excerpt = kit_excerpt("kompakt", false, &cancelled).unwrap();
    let bpm = demo::kit_tempo(&kit.blurb);
    assert_eq!(excerpt.phrase, (8.0 * 60.0 / bpm * 48_000.0).ceil() as u64);
    assert_eq!((excerpt.tail, excerpt.rolling), (120_000, false));
    let audio = render(excerpt, &cancelled).unwrap();
    assert!(audio.frames.len() as f64 > 7.75 * 60.0 / bpm * 48_000.0);
}
