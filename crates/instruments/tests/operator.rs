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

fn fm_patch(algorithm: u32) -> Vec<u8> {
    let mut p: Vec<_> = include_bytes!("../src/operator/reference/operator0.bin")
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap()))
        .collect();
    p[0] = algorithm as f32 / 10.;
    p[1] = 0.15;
    for op in 0..4 {
        let base = 2 + op * 8;
        let i = op as f32;
        p[base] = (i + 1.) / 15.;
        p[base + 1] = 0.1 + i * 0.2;
        p[base + 2] = 0.65 + i * 0.1;
        p[base + 3] = i / 3.;
        p[base + 4] = 0.15 * i;
        p[base + 6] = 0.5;
        p[48 + op * 3..51 + op * 3].copy_from_slice(&[0.2, 0.9, (op % 2) as f32]);
        p[60 + op] = 0.3125 + i * 0.125;
    }
    p[34..37].copy_from_slice(&[(algorithm % 3) as f32 * 0.5, 0.67, 0.41]);
    p[38..48].copy_from_slice(&[0.31, 0.38, 0.82, 0.62, 1., 0.75, 4. / 11., 0.29, 0.5, 0.72]);
    data(p)
}

#[test]
fn eleven_routes_match_nota_through_mono_glide_and_release() {
    // OperatorSynth ea4778c2, 48 kHz, sample 877 of each 1024-frame block.
    let reference = [
        [-0.11396688, -0.08995671, 0.004244745],
        [0.02740771, 0.27847975, -0.003316909],
        [0.008426758, 0.0953725, 0.003899757],
        [-0.12331251, -0.10392503, 0.003001488],
        [0.074583605, -0.19675207, -0.003316909],
        [-0.03545339, -0.029633218, 0.002757545],
        [-0.30254304, -0.056906886, 0.002450704],
        [0.021423943, 0.068846785, -0.002345409],
        [0.1354838, 0.050763376, 0.002251526],
        [0.030022133, -0.1472358, 0.002450704],
        [0.03508554, 0.077882074, -0.001658455],
    ];
    for (algorithm, expected) in reference.into_iter().enumerate() {
        let mut synth = prepare(9, &fm_patch(algorithm as u32), 39, RATE).unwrap();
        let mut legato = note(0, 54, 127);
        if let MidiEventKind::NoteOn {
            ref mut velocity, ..
        } = legato.kind
        {
            *velocity = 0.5;
        }
        let mut block = [[0.; 2]; 1024];
        for (message, sample) in [note(0, 69, 127), legato, note(0, 54, 0)]
            .into_iter()
            .zip(expected)
        {
            synth.process(&mut block, &[message]);
            assert!(
                (block[877][0] - sample).abs() < 2e-6,
                "algorithm {}: {:?} vs {sample}",
                algorithm + 1,
                block[877]
            );
            assert_eq!(block[877][0], block[877][1]);
        }
    }
}

#[test]
fn operator_scope_reports_pre_volume_harmonics_and_four_independent_envelopes() {
    let mut synth = prepare(9, &fm_patch(0), 39, RATE).unwrap();
    synth.set_automated_parameter(37, 0.);
    let scope = synth.observe_synth_scope().expect("Operator scope");
    let mut values = [0.; 40];
    let idle = [4., 0., 4., 0., 4., 0., 4., 0.];
    assert_eq!(scope.read(&mut values), 40);
    assert_eq!(&values[32..], &idle);
    let mut pcm = [[0.; 2]; 1024];
    no_allocations(|| {
        synth.process(&mut pcm, &[note(0, 69, 127)]);
        assert_eq!(scope.read(&mut values), 40);
    });
    assert_eq!(pcm, [[0.; 2]; 1024]);
    // OperatorSynth::scopeRead, ea4778c2.
    for (index, expected) in [(0, 0.153522), (10, 1.), (14, 0.655148), (31, 0.361802)] {
        assert!((values[index] - expected).abs() < 2e-5, "{values:?}");
    }
    for (actual, expected) in values[32..]
        .iter()
        .zip([1., 0.825869, 1., 0.725966, 1., 0.253156, 0., 0.510657])
    {
        assert!((actual - expected).abs() < 2e-5, "{values:?}");
    }
    synth.process(&mut pcm[..32], &[note(0, 69, 0)]);
    assert_eq!(scope.read(&mut values), 40);
    assert!(
        values[32..]
            .chunks_exact(2)
            .all(|op| op[0] == 3. && op[1] > 0.)
    );
    no_allocations(|| synth.reset());
    scope.read(&mut values);
    assert_eq!(&values[32..], &idle);
    assert_eq!(values[..32], [0.; 32]);
}

#[test]
fn wheel_targets_the_current_graph_and_scope_follows_live_edits() {
    let state = include_bytes!("../src/operator/reference/operator0.bin");
    let make = || prepare(9, state, 39, RATE).unwrap();
    let mut old = make();
    let mut current = make();
    let mut reference = make();
    let scope = current.observe_synth_scope().unwrap();
    let wheel = current.enable_pitch_wheel().unwrap();
    let mut readout = [0.; 42];
    let mut actual = [[0.; 2]; 512];
    let mut expected = actual;
    let on = [note(0, 69, 127)];
    old.process(&mut actual, &on);
    reference.process(&mut expected, &on);
    assert!(current.continue_parameter_from(&mut old, 44, 1.));
    reference.set_automated_parameter(44, 1.);
    reference.set_automated_parameter(43, 0.75);
    wheel.set(12288);
    no_allocations(|| current.process(&mut actual, &[]));
    reference.process(&mut expected, &[]);
    assert_eq!(actual, expected);
    assert_eq!(scope.read(&mut readout), 42);
    assert_eq!(readout[40..], [0.75, 0.]);
    assert_eq!(readout[38], 1.);
    assert!(readout[..32].contains(&1.));
    wheel.release();
    let cc = [event(
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 127,
        },
    )];
    current.process(&mut actual, &cc);
    reference.set_automated_parameter(43, 0.5);
    reference.set_automated_parameter(45, 1.);
    reference.process(&mut expected, &[]);
    assert_eq!(actual, expected);
    scope.read(&mut readout);
    assert_eq!(readout[40..], [0.5, 1.]);
}

#[test]
fn one_curved_operator_starts_tracking_every_envelope_at_the_stage_boundary() {
    // OperatorSynth ea4778c2 publishes the all-straight path only at block end.
    for (curve, expected) in [
        (0.5, [1., 0., 1., 0., 1., 0., 0., 0.]),
        (
            0.2,
            [1., 0.825869, 1., 0.725966, 1., 0.253183, 0., 0.510657],
        ),
    ] {
        let mut synth = prepare(9, &fm_patch(0), 39, RATE).unwrap();
        for i in (48..60).step_by(3) {
            synth.set_automated_parameter(i, if i == 48 { curve } else { 0.5 });
            synth.set_automated_parameter(i + 1, 0.5);
            synth.set_automated_parameter(i + 2, 0.);
        }
        let scope = synth.observe_synth_scope().unwrap();
        synth.process(&mut [[0.; 2]; 1024], &[note(0, 69, 127)]);
        let mut values = [0.; 40];
        assert_eq!(scope.read(&mut values), 40);
        for (actual, expected) in values[32..].iter().zip(expected) {
            assert!((actual - expected).abs() < 2e-5, "{values:?}");
        }
    }
}

#[test]
fn modulation_preview_sounds_while_dragging_and_returns_to_the_controller() {
    let make = || prepare(9, &fm_patch(4), 39, RATE).unwrap();
    let mut synth = make();
    let mut reference = make();
    let mut actual = [[0.; 2]; 512];
    let mut expected = actual;
    let scope = synth.observe_synth_scope().unwrap();
    let sender = synth.enable_actions().expect("Operator mod wheel preview");
    let mut values = [0.; 42];
    let on = [note(0, 69, 127)];
    synth.process(&mut actual, &on);
    reference.process(&mut expected, &on);
    for (drag, raw) in [(Some(0.83), 0.83), (Some(0.1), 0.1), (None, 0.29)] {
        assert!(ndms_instruments::preview_operator_modulation(&sender, drag));
        reference.set_automated_parameter(45, raw);
        no_allocations(|| synth.process(&mut actual, &[]));
        reference.process(&mut expected, &[]);
        assert_eq!(actual, expected);
        scope.read(&mut values);
        assert_eq!(values[41], raw);
    }
    assert!(ndms_instruments::preview_operator_modulation(
        &sender,
        Some(0.77)
    ));
    let cc = event(
        0,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 127,
        },
    );
    synth.process(&mut actual, &[cc]);
    scope.read(&mut values);
    assert_eq!(values[41], 0.77);
    for _ in 0..25 {
        synth.process(&mut actual, &[]);
    }
    scope.read(&mut values);
    assert_eq!(values[41], 1.);
}
