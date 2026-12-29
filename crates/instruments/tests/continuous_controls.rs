// SPDX-License-Identifier: AGPL-3.0-only

#[path = "physical/support.rs"]
#[allow(dead_code)]
mod support;

use ndms_instruments::{
    Instrument, REGISTRATIONS, named_automation_parameter, supports_live_parameter,
};
use ndms_project::ProjectDocument;
use serde_json::json;
use support::{RATE, data, no_allocations, note};

fn prepared(kind: i32, values: &[f32]) -> Instrument {
    Instrument::prepare_with_state(
        &ProjectDocument::new(),
        &json!({"kind":kind}),
        Some(&data(values.iter().copied())),
        RATE,
    )
    .unwrap()
}

#[test]
fn automated_controls_match_a_saved_patch_and_unsupported_choices_stay_excluded() {
    for (kind, control, configuration) in [
        (0, "cutoff", "view"),
        (6, "fil2freq", "view"),
        (7, "filfreq", ""),
        (9, "drel", "algo"),
        (13, "cutoff", "priority"),
        (14, "cutoff", "oversample"),
        (15, "cutoff", "truepoly"),
        (8, "tone", "motion"),
        (2, "volume", "noisetype"),
        (5, "resonance", "fil1type"),
        (11, "filter", "target"),
        (16, "volume", "model"),
    ] {
        let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
        let init: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
        let index = |id| row.parameters.iter().position(|p| p.id == id).unwrap();
        if !configuration.is_empty() {
            let expected =
                matches!(kind, 2 | 5 | 8 | 9 | 11 | 13 | 14 | 15 | 16).then_some(configuration);
            assert_eq!(
                named_automation_parameter(kind, index(configuration)),
                expected
            );
        }
        assert_eq!(named_automation_parameter(kind, init.len()), None);
        if kind == 16 {
            assert_eq!(named_automation_parameter(kind, index("view")), None);
        }
        assert_eq!(
            named_automation_parameter(kind, index(control)),
            Some(control)
        );
        // Pendulum emits its first strike on a clock boundary.
        let (length, off) = if kind == 8 {
            (32_768, 28_000)
        } else {
            (2048, 701)
        };
        let events = [note(0, 63, 99), note(off, 63, 0)];
        let mut plain = vec![[0.; 2]; length];
        prepared(kind, &init).process(&mut plain, &events);
        let mut count = 0;
        let mut supported = 0;
        for (i, parameter) in row.parameters.iter().enumerate() {
            let Some(id) = named_automation_parameter(kind, i) else {
                continue;
            };
            supported += 1;
            assert_eq!(parameter.id, id);
            assert!(supports_live_parameter(kind, i), "{kind} {id}");
            let mut values = init.clone();
            values[i] = if values[i] > 0.5 { 0.21 } else { 0.78 };
            let mut reference = vec![[0.; 2]; length];
            prepared(kind, &values).process(&mut reference, &events);
            let mut automated = prepared(kind, &init);
            let mut pcm = vec![[0.; 2]; length];
            no_allocations(|| {
                automated.set_automated_parameter(i, values[i]);
                automated.process(&mut pcm, &events);
            });
            assert!(pcm.as_flattened().iter().all(|s| s.is_finite()));
            if plain != reference {
                count += 1;
            }
            let peak = pcm
                .as_flattened()
                .iter()
                .zip(reference.as_flattened())
                .map(|(a, b)| (a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(peak < 2e-6, "{} {id}: {peak}", row.slug);
        }
        assert!(count > 0, "{}", row.slug);
        eprintln!(
            "{}: {count}/{supported} controls changed the default note",
            row.slug
        );
    }
}

#[test]
fn consort_keeps_cable_slots_across_gaps_and_modulates_a_held_note() {
    let row = REGISTRATIONS.iter().find(|r| r.kind == 15).unwrap();
    let index = |id| row.parameters.iter().position(|p| p.id == id).unwrap();
    let mut initial: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
    // Route velocity to cutoff on the last cable with an empty slot in front of it.
    initial[index("c12src")] = 15. / 63.;
    initial[index("c12dst")] = 10. / 63.;
    initial[index("c12amt")] = 0.5;
    let mut active = prepared(15, &initial);
    let mut reference = prepared(15, &initial);
    let mut a = [[0.; 2]; 1024];
    let mut b = a;
    let depth = index("c12amt");
    assert_eq!(
        named_automation_parameter(15, index("c12dst")),
        Some("c12dst")
    );
    assert_eq!(named_automation_parameter(15, row.parameters.len()), None);
    assert_eq!(named_automation_parameter(15, depth), Some("c12amt"));
    no_allocations(|| {
        for device in [&mut active, &mut reference] {
            device.process(&mut a, &[note(0, 63, 111)]);
        }
        active.set_automated_parameter(depth, 0.0);
        active.process(&mut a, &[]);
        reference.process(&mut b, &[]);
    });
    assert_ne!(a, b);
    assert!(a.iter().flatten().all(|s| s.is_finite()));
}

#[test]
fn sampler_controls_follow_the_saved_program_and_do_not_seek_the_playhead() {
    use ndms_instruments::sampler_control_state;
    let row = REGISTRATIONS.iter().find(|r| r.kind == 1).unwrap();
    let audio = ndms_media::Audio {
        sample_rate: RATE,
        frames: (0..4096).map(|i| [(i % 59 - 29) as f32 / 50.; 2]).collect(),
    };
    let sampler = json!({"sample":"synthetic.wav"});
    let state = sampler_control_state(&sampler, &[], 14, 1. / 3.).unwrap();
    let prepare = |bytes: &[u8]| {
        Instrument::prepare_embedded_sampler(audio.clone(), 60, false, Some(bytes), RATE).unwrap()
    };
    let mut active = prepare(&state);
    let mut reference = prepare(&state);
    let mut a = [[0.; 2]; 256];
    let mut b = a;
    assert_eq!(named_automation_parameter(1, 15), Some("cutoff"));
    assert_eq!(named_automation_parameter(1, 4), Some("start"));
    assert_eq!(named_automation_parameter(1, row.parameters.len()), None);
    no_allocations(|| {
        for synth in [&mut active, &mut reference] {
            synth.process(&mut a, &[note(0, 60, 110)]);
        }
        active.set_automated_parameter(0, 0.);
        active.process(&mut a, &[]);
        reference.process(&mut b, &[]);
        assert!(a.iter().flatten().all(|x| *x == 0.));
        assert!(b.iter().flatten().any(|x| x.abs() > 0.001));
        active.set_automated_parameter(0, row.parameters[0].default);
        active.process(&mut a, &[]);
        reference.process(&mut b, &[]);
        assert_eq!(a, b);
    });
    let mut count = 0;
    for (index, parameter) in row.parameters.iter().enumerate() {
        if named_automation_parameter(1, index).is_none() {
            continue;
        }
        let value = if parameter.default < 0.5 { 0.79 } else { 0.21 };
        let changed = sampler_control_state(&sampler, &state, index, value).unwrap();
        let mut automated = prepare(&state);
        let mut expected = prepare(&changed);
        let events = [note(0, 60, 110), note(142, 60, 0)];
        no_allocations(|| {
            automated.set_automated_parameter(index, value);
            automated.process(&mut a, &events);
            expected.process(&mut b, &events);
        });
        let error = a
            .iter()
            .flatten()
            .zip(b.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0_f32, f32::max);
        assert!(error < 2e-6, "{}: {error}", parameter.id);
        count += 1;
    }
    eprintln!("sampler: {count} controls");
}

#[test]
fn continuous_controllers_match_hardware_at_exact_wire_values() {
    use ndms_midi::MidiEventKind;
    use support::{event, pedal};
    let wire = [
        event(0, MidiEventKind::PitchBend { value: 12288 }),
        event(1, MidiEventKind::ChannelPressure { value: 95 }),
        event(
            2,
            MidiEventKind::ControlChange {
                controller: 1,
                value: 32,
            },
        ),
        event(
            3,
            MidiEventKind::ControlChange {
                controller: 74,
                value: 92,
            },
        ),
        note(4, 60, 103),
        pedal(64, 64),
        note(400, 60, 0),
        pedal(1456, 63),
    ];
    let continuous = [
        // Nota reads the wire's 14 bits over 8191 steps (MpeInput.cpp:39).
        event(0, MidiEventKind::controller(128, 4096.0 / 8191.0)),
        event(1, MidiEventKind::controller(129, 95.0 / 127.0)),
        event(2, MidiEventKind::controller(1, 32.0 / 127.0)),
        event(3, MidiEventKind::controller(74, 92.0 / 127.0)),
        note(4, 60, 103),
        event(64, MidiEventKind::controller(64, 0.5)),
        note(400, 60, 0),
        event(1456, MidiEventKind::controller(64, 0.49999)),
    ];
    for kind in [0, 2, 5, 6, 7, 9, 11, 13, 14, 15, 16] {
        let row = REGISTRATIONS.iter().find(|r| r.kind == kind).unwrap();
        let init: Vec<_> = row.parameters.iter().map(|p| p.default).collect();
        let render = |events: &[_]| {
            let mut instrument = prepared(kind, &init);
            let mut pcm = vec![[0.; 2]; 2048];
            no_allocations(|| instrument.process(&mut pcm, events));
            pcm
        };
        let expected = render(&wire);
        assert!(
            expected.as_flattened().iter().any(|x| x.abs() > 1e-5),
            "{}",
            row.slug
        );
        assert!(expected == render(&continuous), "{}", row.slug);
    }
}
