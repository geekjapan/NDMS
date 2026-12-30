// SPDX-License-Identifier: AGPL-3.0-only

use ndms_custom::{Approval, Error, ProcessContext, Program, ProgramDigest, compiler::compile};
use ndms_midi::{MidiEvent, MidiEventKind};

fn reviewed(source: &str) -> Program {
    let bytes = compile(source).unwrap();
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    Program::load(&bytes, Some(approval)).unwrap()
}

#[test]
fn rendered_audio_uses_the_exact_output_clock() {
    let program = reviewed(
        r#"
        export default device({
            process(l, r) {
                return [sr - 48000 + phasor(0.125), beat];
            },
        });
        "#,
    );
    let context = ProcessContext {
        playing: true,
        ..ProcessContext::default()
    };
    for rate in [48_000.0, 48_000.5, 0.5] {
        let mut dsp = program.prepare(rate, 4).unwrap();
        let mut output = [[0.0; 2]; 4];
        dsp.process_audio(&mut output, None, context).unwrap();
        let expected = std::array::from_fn(|i| {
            [
                (rate - 48_000.0 + (i as f64 * 0.125) / rate) as f32,
                (i as f64 * 2.0 / rate) as f32,
            ]
        });
        assert_eq!(output, expected);
    }
}

#[test]
fn fractional_buffer_length_respects_the_existing_memory_limit() {
    let program = reviewed(
        r#"
        const delay = buffer(4);
        export default device({
            process(l, r) {
                delay.write(l);
                return [delay.read(1000000), r];
            },
        });
        "#,
    );
    // 65,535 * 4 + 4 samples of mono f32 fill the 1 MiB state budget.
    assert!(program.prepare(65_535_u32, 1).is_ok());
    assert!(matches!(
        program.prepare(65_535.25, 1),
        Err(Error::Limit(_))
    ));
    let mut dsp = program.prepare(0.5, 6).unwrap();
    let mut output = [[0.0; 2]; 6];
    output[0][0] = 1.0;
    dsp.process_audio(&mut output, None, ProcessContext::default())
        .unwrap();
    assert_eq!(output.map(|frame| frame[0]), [0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);

    for invalid in [
        0.0,
        -0.5,
        f64::NAN,
        f64::INFINITY,
        f64::MAX,
        f64::from_bits(1),
    ] {
        assert!(matches!(program.prepare(invalid, 1), Err(Error::Limit(_))));
    }
}

#[test]
fn low_output_clock_controls_sample_playback_and_voice_release() {
    let program = reviewed(
        r#"
        const waveform = sample();
        export default device({
            kind: "instrument",
            voices: 1,
            voice: {
                process() {
                    return [waveform.play(1 / 16000), waveform.rate / 8000];
                },
            },
        });
        "#,
    );
    let mut instrument = program.prepare(0.5, 7).unwrap();
    let pcm = [0.25, 0.5, 0.75, 1.0, 0.125, 0.375];
    instrument.set_sample(0, 8_000, 1, &pcm).unwrap();
    let event = |frame_offset, kind| MidiEvent {
        frame_offset,
        track: 0,
        role: 0,
        channel: 0,
        kind,
    };
    let notes = [
        event(
            0,
            MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 1.0,
            },
        ),
        event(
            1,
            MidiEventKind::NoteOff {
                note_id: 1,
                pitch: 60,
                velocity: 0,
            },
        ),
    ];
    let mut output = [[0.0; 2]; 7];
    instrument
        .process_instrument(&mut output, &notes, ProcessContext::default())
        .unwrap();
    assert_eq!(output[..6], pcm.map(|sample| [sample, 1.0]));
    // Past the sample, the right channel still sounds, so the released voice rings on
    // (CustomInstrumentDsp.cpp:278-286).
    assert_eq!(output[6], [0.0, 1.0]);
}

#[test]
fn midi_tick_sees_the_exact_fractional_block_end() {
    let program = reviewed(
        r#"
        export default device({
            kind: "midi",
            onTick(t) {
                if (t.to > 8 / 48000.75 && t.to < 8 / 48000.25) {
                    send(noteOn(64, 0.5, 0));
                }
            },
        });
        "#,
    );
    let mut midi = program.prepare(48_000.5, 4).unwrap();
    let context = ProcessContext {
        playing: true,
        ..ProcessContext::default()
    };
    let mut emitted = Vec::new();
    midi.process_midi(4, &[], context, |event| emitted.push(event))
        .unwrap();
    assert!(matches!(
        emitted.as_slice(),
        [MidiEvent {
            frame_offset: 0,
            kind: MidiEventKind::NoteOn { pitch: 64, .. },
            ..
        }]
    ));
}
