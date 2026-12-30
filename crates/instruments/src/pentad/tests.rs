// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn event(kind: MidiEventKind) -> MidiEvent {
    MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    }
}

fn on(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOn {
        note_id: u64::from(pitch),
        pitch,
        velocity: ndms_midi::normalized_velocity(91),
    })
}

fn off(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOff {
        note_id: u64::from(pitch),
        pitch,
        velocity: 0,
    })
}

#[test]
fn same_pitch_from_another_note_or_channel_is_a_new_key() {
    let mut another_channel = on(67);
    another_channel.channel = 1;
    let another_note = event(MidiEventKind::NoteOn {
        note_id: 987,
        pitch: 67,
        velocity: ndms_midi::normalized_velocity(91),
    });
    for replacement in [another_channel, another_note] {
        let mut synth =
            Pentad::prepare(&ProjectDocument::new(), &Value::Null, None, 48_000.).unwrap();
        for input in [on(67), on(59), off(67), replacement] {
            synth.event(&input);
        }
        let mut pitches = [0; 2];
        assert_eq!(synth.held_notes(&mut pitches), 2);
        assert_eq!(pitches, [59, 67]);
    }
}

#[test]
fn retrigger_preserves_key_order_until_a_real_release() {
    let mut synth = Pentad::prepare(&ProjectDocument::new(), &Value::Null, None, 48_000.).unwrap();
    let mut pitches = [0; 2];
    for event in [on(67), on(59)] {
        synth.event(&event);
    }
    synth.render(&mut [[0.; 2]; 32]);
    synth.event(&off(67));
    synth.event(&on(67));
    synth.render(&mut [[0.; 2]; 32]);
    assert_eq!(synth.held_notes(&mut pitches), 2);
    assert_eq!(pitches, [67, 59]);
    synth.event(&off(67));
    assert_eq!(synth.held_notes(&mut pitches), 1);
    assert_eq!(pitches[0], 59);
    synth.render(&mut [[0.; 2]; 1]);
    synth.event(&on(67));
    assert_eq!(synth.held_notes(&mut pitches), 2);
    assert_eq!(pitches, [59, 67]);
}

fn capture(synth: &mut Pentad, block: usize) -> [[f32; 2]; 1024] {
    let mut frames = [[0.0; 2]; 1024];
    synth.render(&mut frames[..17]);
    synth.event(&on(69));
    for chunk in frames[17..273].chunks_mut(block) {
        synth.render(chunk);
    }
    synth.event(&off(69));
    for chunk in frames[273..].chunks_mut(block) {
        synth.render(chunk);
    }
    frames
}

#[test]
fn pentad_matches_nota_presets_across_rates() {
    let doc = ProjectDocument::new();
    let factory = include_bytes!("reference/pentad0.bin");
    assert_eq!(
        *factory,
        PARAMETERS
            .map(|param| param.default.to_le_bytes())
            .as_flattened(),
    );
    for (index, (state, expected)) in [
        (factory, include_bytes!("reference/pentad0.f32le")),
        (
            include_bytes!("reference/pentad1.bin"),
            include_bytes!("reference/pentad1.f32le"),
        ),
        (
            include_bytes!("reference/pentad2.bin"),
            include_bytes!("reference/pentad2.f32le"),
        ),
        (
            include_bytes!("reference/pentad3.bin"),
            include_bytes!("reference/pentad3.f32le"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let rate = if index == 3 { 96_000.0 } else { 48_000.0 };
        let mut synth = Pentad::prepare(&doc, &Value::Null, Some(state), rate).unwrap();
        if index == 3 {
            synth.set_transport(3.125, 48_000.0, true);
        }
        let actual = capture(&mut synth, 1024);
        let max_error = expected
            .chunks_exact(4)
            .zip(actual.as_flattened())
            .map(|(expected, actual)| {
                assert!(actual.is_finite());
                (f32::from_le_bytes(expected.try_into().unwrap()) - actual).abs()
            })
            .fold(0.0_f32, f32::max);
        assert!(
            max_error < 2e-5,
            "scenario {index}, maximum sample error {max_error}"
        );
    }
}

#[test]
fn pentad_legacy_parameter_bounds_block_size_and_reset() {
    let doc = ProjectDocument::new();
    let factory = include_bytes!("reference/pentad0.bin");
    let make = |state: Option<&[u8]>, rate| Pentad::prepare(&doc, &Value::Null, state, rate);
    let mut a = make(Some(&factory[..76 * 4]), 48_000.0).unwrap();
    let mut b = make(None, 48_000.0).unwrap();
    let expected = capture(&mut a, 21);
    assert_eq!(expected, capture(&mut b, 1024));
    b.reset();
    assert_eq!(expected, capture(&mut b, 64));
    assert!(make(Some(&[0]), 48_000.0).is_err());
    assert!(make(Some(&f32::INFINITY.to_le_bytes()), 48_000.0).is_err());
    let mut extreme = make(
        Some(&1.5_f32.to_le_bytes().repeat(PARAMETERS.len())),
        192_000.0,
    )
    .unwrap();
    assert_eq!(extreme.parameter(Param::Tune), 1.0);
    assert!(
        capture(&mut extreme, 1)
            .as_flattened()
            .iter()
            .all(|sample| sample.is_finite())
    );
}

#[test]
fn pentad_poly_allocation_sustain_and_transport_jump() {
    let doc = ProjectDocument::new();
    let mut params = PARAMETERS.map(|parameter| parameter.default);
    params[Param::Alloc as usize] = 1.0;
    let params = params.map(f32::to_le_bytes);
    let mut synth =
        Pentad::prepare(&doc, &Value::Null, Some(params.as_flattened()), 48_000.0).unwrap();
    let pedal = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    synth.set_transport(0.0, 24_000.0, true);
    for pitch in 60..66 {
        synth.event(&on(pitch));
    }
    assert_eq!(synth.voices[0].pending.unwrap().0.pitch, 65);
    synth.render(&mut [[0.0; 2]; 192]);
    assert_eq!(synth.voices[0].note.pitch, 65);
    assert!(synth.voices[..5].iter().all(|voice| voice.gate));
    let mut pedals = crate::pedals::Pedals::default();
    let mut send = |synth: &mut Pentad, event| {
        let event = pedals.message(event).unwrap();
        pedals.hold(event, |event| synth.event(event));
    };
    send(&mut synth, pedal(127));
    send(&mut synth, off(65));
    assert!(synth.voices[0].gate);
    send(&mut synth, pedal(0));
    assert!(!synth.voices[0].gate);
    synth.set_transport(4.0, 24_000.0, true);
    let mut frames = [[0.0; 2]; 192];
    synth.render(&mut frames);
    assert_eq!(frames, [[0.0; 2]; 192]);
}

/// Pentad.cpp:486-506: a change of mode releases the keys, and fewer voices fade the rest. The
/// note a stolen voice waits for still starts when its fade ends (Pentad.cpp:745-751).
#[test]
fn a_waiting_note_outlasts_a_change_of_voice_mode_and_of_the_voice_count() {
    let doc = ProjectDocument::new();
    let make = |polyphony: f32| {
        let mut params = PARAMETERS.map(|parameter| parameter.default);
        params[Param::Alloc as usize] = 1.0;
        params[Param::Polyphony as usize] = polyphony;
        let params = params.map(f32::to_le_bytes);
        Pentad::prepare(&doc, &Value::Null, Some(params.as_flattened()), 48_000.0).unwrap()
    };
    for mode in [0.5, 1.0] {
        let mut synth = make(0.0);
        for pitch in 60..67 {
            synth.event(&on(pitch));
        }
        let waiting = |synth: &Pentad, voice: usize| {
            let pending = synth.voices[voice].pending;
            pending.map(|(note, _)| note.pitch)
        };
        assert_eq!(
            [0, 1].map(|voice| waiting(&synth, voice)),
            [Some(65), Some(66)]
        );
        synth.set_automated_parameter(Param::VoiceMode as usize, mode);
        synth.render(&mut [[0.0; 2]; 512]);
        for (voice, pitch) in [(0, 65), (1, 66)] {
            assert_eq!(synth.voices[voice].note.pitch, pitch);
            assert!(synth.voices[voice].gate, "{pitch}");
        }
        assert!(synth.voices[2..5].iter().all(|voice| !voice.gate));
        // Its own key still ends it, also outside the group the new mode plays.
        for pitch in [65, 66] {
            synth.event(&off(pitch));
        }
        assert!(synth.voices.iter().all(|voice| !voice.gate));
    }

    let mut synth = make(0.5);
    for pitch in (60..70).chain(60..65).chain([75]) {
        synth.event(&on(pitch));
    }
    assert_eq!(synth.voices[5].pending.unwrap().0.pitch, 75);
    synth.set_automated_parameter(Param::Polyphony as usize, 0.0);
    synth.render(&mut [[0.0; 2]; 512]);
    assert_eq!(synth.voices[5].note.pitch, 75);
    assert!(synth.voices[5].gate);
    assert!(synth.voices[6..10].iter().all(|voice| !voice.gate));
    synth.event(&off(75));
    assert!(!synth.voices[5].gate);
}
