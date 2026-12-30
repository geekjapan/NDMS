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

fn note_on(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOn {
        note_id: u64::from(pitch),
        pitch,
        velocity: ndms_midi::normalized_velocity(91),
    })
}

fn note_off(pitch: u8) -> MidiEvent {
    event(MidiEventKind::NoteOff {
        note_id: u64::from(pitch),
        pitch,
        velocity: 0,
    })
}

fn capture(mut synth: impl VoiceEngine) -> [[f32; 2]; 1024] {
    let mut frames = [[0.0; 2]; 1024];
    synth.render(&mut frames[..17]);
    synth.event(&note_on(69));
    synth.render(&mut frames[17..273]);
    synth.event(&note_off(69));
    synth.render(&mut frames[273..]);
    frames
}

#[test]
fn operator_matches_nota_init_and_stacked_fm() {
    let doc = ProjectDocument::new();
    let state = include_bytes!("reference/operator0.bin");
    assert_eq!(
        *state,
        PARAMETERS
            .map(|param| param.default.to_le_bytes())
            .as_flattened(),
    );
    for (state, expected) in [
        (
            state.as_slice(),
            include_bytes!("reference/operator0.f32le").as_slice(),
        ),
        (
            include_bytes!("reference/operator1.bin").as_slice(),
            include_bytes!("reference/operator1.f32le").as_slice(),
        ),
    ] {
        let synth = Operator::prepare(&doc, &Value::Null, Some(state), 48_000.0).unwrap();
        let actual = capture(synth);
        let max_error = expected
            .chunks_exact(4)
            .zip(actual.as_flattened())
            .map(|(expected, actual)| {
                assert!(actual.is_finite());
                (f32::from_le_bytes(expected.try_into().unwrap()) - actual).abs()
            })
            .fold(0.0_f32, f32::max);
        assert!(max_error < 2e-5, "maximum sample error {max_error}");
    }
}

#[test]
fn operator_legacy_state_limits_and_sustain() {
    let doc = ProjectDocument::new();
    let state = include_bytes!("reference/operator0.bin");
    let make = |state: Option<&[u8]>| Operator::prepare(&doc, &Value::Null, state, 48_000.0);
    // Pre-macro state ended at master volume.
    assert_eq!(
        capture(make(Some(&state[..38 * 4])).unwrap()),
        capture(make(None).unwrap())
    );
    assert!(make(Some(&[0])).is_err());
    assert!(make(Some(&f32::NAN.to_le_bytes())).is_err());
    let out_of_range = 2.0_f32.to_le_bytes();
    assert_eq!(make(Some(&out_of_range)).unwrap().route, ALGORITHMS[10]);

    let mut synth = make(None).unwrap();
    let pedal = |value| {
        event(MidiEventKind::ControlChange {
            controller: 64,
            value,
        })
    };
    let mut pedals = crate::pedals::Pedals::default();
    let mut send = |synth: &mut Operator, event| {
        let event = pedals.message(event).unwrap();
        pedals.hold(event, |event| synth.event(event));
    };
    send(&mut synth, note_on(69));
    send(&mut synth, pedal(127));
    send(&mut synth, note_off(69));
    let mut frames = [[0.0; 2]; 4096];
    synth.render(&mut frames);
    assert!(synth.voices[0].env[3].playing());
    send(&mut synth, pedal(0));
    assert_eq!(synth.voices[0].env[3].stage, Stage::Release);
    synth.reset();
    frames.fill([0.0; 2]);
    synth.render(&mut frames);
    assert_eq!(frames, [[0.0; 2]; 4096]);
}

#[test]
fn operator_steals_first_quietest_voice() {
    let doc = ProjectDocument::new();
    let mut synth = Operator::prepare(&doc, &Value::Null, None, 48_000.0).unwrap();
    synth.event(&note_on(48));
    synth.render(&mut [[0.0; 2]; 16]);
    for pitch in 49..=60 {
        synth.event(&note_on(pitch));
    }
    assert_eq!(synth.voices[0].key.pitch, 48);
    assert_eq!(synth.voices[1].key.pitch, 60);
    assert!(synth.voices.iter().all(|voice| voice.active));
}
