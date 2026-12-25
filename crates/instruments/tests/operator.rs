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
