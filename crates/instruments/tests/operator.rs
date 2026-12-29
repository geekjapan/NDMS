// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
mod support;

use ndms_midi::MidiEventKind;
use support::{RATE, compare, data, event, no_allocations, note, pedal, prepare};

#[test]
fn fm_and_analog_render_old_documents_through_registered_devices() {
    for (kind, prefix, state, reference) in [
        (
            9,
            38,
            include_bytes!("../src/operator/reference/operator0.bin").as_slice(),
            include_bytes!("../src/operator/reference/operator0.f32le").as_slice(),
        ),
        (
            14,
            76,
            include_bytes!("../src/pentad/reference/pentad0.bin").as_slice(),
            include_bytes!("../src/pentad/reference/pentad0.f32le").as_slice(),
        ),
    ] {
        let mut instrument = prepare(kind, &state[..prefix * 4], 23, RATE).unwrap();
        let mut samples = [[0.0; 2]; 1024];
        instrument.process(&mut samples, &[note(17, 69, 91), note(273, 69, 0)]);
        compare(&samples, reference);
    }
}

#[test]
fn voice_steal_pedal_release_render_and_reset_make_no_allocations() {
    for (kind, polyphony) in [(9, 12), (14, 16)] {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|item| item.kind == kind)
            .unwrap();
        let state = data(registration.parameters.iter().map(|param| match param.id {
            "alloc" | "polyphony" | "oversample" => 1.0,
            _ => param.default,
        }));
        let mut instrument = prepare(kind, &state, 39, RATE).unwrap();
        let notes = std::array::from_fn::<_, 17, _>(|i| note(0, 48 + i as u8, 91));
        let mut frames = [[0.0; 2]; 128];
        let mut peak = 0.0_f32;
        no_allocations(|| {
            instrument.process(&mut frames, &notes[..=polyphony]);
            peak = peak.max(
                frames
                    .as_flattened()
                    .iter()
                    .map(|sample| sample.abs())
                    .fold(0.0, f32::max),
            );
            instrument.process(&mut frames, &[pedal(0, 127), note(17, 60, 0), pedal(64, 0)]);
            instrument.process(&mut frames, &[event(16, MidiEventKind::AllNotesOff)]);
            instrument.reset();
            instrument.process(&mut frames, &[]);
        });
        assert!(peak > 1e-4, "device {kind} sounded before reset");
        assert_eq!(frames, [[0.0; 2]; 128]);
    }
}

#[test]
fn held_operator_filter_and_envelope_follow_nota_without_restarting() {
    let init = include_bytes!("../src/operator/reference/operator0.bin");
    let make = || prepare(9, init, 39, RATE).unwrap();
    let mut previous = make();
    let mut current = make();
    let mut pcm = [[0.0; 2]; 4096];
    no_allocations(|| {
        previous.process(&mut pcm[..512], &[note(0, 69, 127)]);
        assert!(current.continue_parameter_from(&mut previous, 35, 0.17));
        current.set_automated_parameter(36, 0.93);
        current.set_automated_parameter(57, 0.77);
        current.process(&mut pcm[512..1280], &[]);
        current.set_automated_parameter(57, 0.5);
        current.process(&mut pcm[1280..1536], &[]);
        current.set_automated_parameter(57, 0.23);
        current.process(&mut pcm[1536..2048], &[]);
        current.set_automated_parameter(33, 0.55);
        current.set_automated_parameter(58, 0.33);
        current.process(&mut pcm[2048..], &[note(0, 69, 0)]);
    });
    // OperatorSynth ea4778c2, 48 kHz. Includes linear decay between two shaped spans.
    for (frame, expected) in [
        (511, -0.19047011),
        (512, -0.11965926),
        (513, -0.04556273),
        (536, -0.0030773855),
        (634, -0.18971547),
        (752, 0.22861815),
        (1024, 0.23235321),
        (1279, 0.04021391),
        (1535, 0.047412716),
        (1536, 0.05390094),
        (1754, 0.02834459),
        (2047, 0.041188143),
        (2050, 0.039956626),
        (3035, 0.02418117),
        (4095, 0.008146204),
    ] {
        assert!(
            (pcm[frame][0] - expected).abs() < 2e-6,
            "frame {frame}: {:?} vs {expected}",
            pcm[frame]
        );
    }
}
