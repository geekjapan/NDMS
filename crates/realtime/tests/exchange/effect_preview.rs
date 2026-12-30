// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{EffectId, EffectTarget};
use ndms_realtime::{AudioEndpoint, Control};

use super::*;

fn graph(automated: bool) -> Renderer {
    let mut track = json!({
        "type": 1,
        "instrument": {"kind": 0},
        "devices": [{"builtinKind": 4, "params": [-6.0]}],
        "midiClips": [{"startBeat": 0, "lengthBeats": 24, "notes": [
            {"pitch": 60, "start": 0, "length": 24, "velocity": 0.75}
        ]}]
    });
    if automated {
        track["automation"] = json!([{
            "target": 2, "deviceIndex": 0, "paramIndex": 0,
            "points": [{"beat": 0.0, "value": -3.0}]
        }]);
    }
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion": 39, "transport": {"bpm": 120}, "tracks": [track]}))
        .unwrap();
    Renderer::prepare(&document, RATE).unwrap()
}

fn settled_audio(audio: &mut AudioEndpoint, reference: &mut AudioEndpoint) -> f32 {
    let mut actual = [[0.0; 2]; 128];
    let mut expected = [[0.0; 2]; 128];
    for _ in 0..64 {
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        reference.process(&mut expected);
    }
    let peak = |frames: &[[f32; 2]]| frames.iter().flatten().map(|x| x.abs()).fold(0.0, f32::max);
    let reference_peak = peak(&expected);
    assert!(reference_peak > 0.001);
    peak(&actual) / reference_peak
}

#[test]
fn f1022_effect_touches_override_live_audio_and_restore_without_callback_memory_operations() {
    for (automated, normal_gain) in [(false, -6.0_f32), (true, -3.0)] {
        let (mut control, mut audio) = connect(graph(automated), FIRST);
        let (mut reference_control, mut reference_audio) = connect(graph(automated), FIRST);
        let effect = EffectTarget::Insert(EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        });
        let touch = |control: &mut Control, stamp| {
            control.preview_effect_parameters(stamp, &[(effect, 0, -24.0)])
        };
        let ratio = 10.0_f32.powf((-24.0 - normal_gain) / 20.0);
        // Nota sets a held control while stopped (nota_engine_device.cpp:342).
        assert!(touch(&mut control, FIRST));
        assert!(control.preview_effect_parameters(FIRST, &[]));
        control.play();
        reference_control.play();
        assert_eq!(settled_audio(&mut audio, &mut reference_audio), 1.0);
        assert!(touch(&mut control, FIRST));
        assert!((settled_audio(&mut audio, &mut reference_audio) - ratio).abs() < 1e-4);

        assert!(control.preview_effect_parameters(FIRST, &[]));
        assert!((settled_audio(&mut audio, &mut reference_audio) - 1.0).abs() < 1e-4);
        assert!(touch(&mut control, FIRST));
        assert!((settled_audio(&mut audio, &mut reference_audio) - ratio).abs() < 1e-4);

        control.seek(0);
        reference_control.seek(0);
        assert!((settled_audio(&mut audio, &mut reference_audio) - 1.0).abs() < 1e-4);
        assert!(touch(&mut control, FIRST));
        assert!((settled_audio(&mut audio, &mut reference_audio) - ratio).abs() < 1e-4);

        control
            .publish_routing_edit(revision(1), graph(automated))
            .unwrap();
        reference_control
            .publish_routing_edit(revision(1), graph(automated))
            .unwrap();
        assert!(!touch(&mut control, FIRST));
        assert!((settled_audio(&mut audio, &mut reference_audio) - 1.0).abs() < 1e-4);
        assert!(touch(&mut control, revision(1)));
        assert!((settled_audio(&mut audio, &mut reference_audio) - ratio).abs() < 1e-4);

        control.stop();
        reference_control.stop();
        assert_eq!(memory_operations(|| audio.process(&mut [])), (0, 0));
        reference_audio.process(&mut []);
        assert!(touch(&mut control, revision(1)));
        assert!(control.preview_effect_parameters(revision(1), &[]));
        control.play();
        reference_control.play();
        assert!((settled_audio(&mut audio, &mut reference_audio) - 1.0).abs() < 1e-4);
    }
}

/// A phone or a keyboard plays over a stopped song, and Nota's controls move at once.
#[test]
fn f0772_a_held_control_is_heard_on_live_notes_while_the_song_stands_still() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let instrument = EffectTarget::Instrument { track: 0 };
    let insert = EffectTarget::Insert(EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    });
    // Synth gain, and Utility gain in dB, which starts at -6.
    for (target, parameter, value) in [(instrument, 7, 0.0), (insert, 0, -24.0)] {
        let (mut control, mut audio) = connect(graph(false), FIRST);
        let press = LiveMidiEvent::new(MidiWireEvent {
            track: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1 << 63,
                pitch: 60,
                velocity: 0.75,
            },
            frame_offset: 0,
            role: 0,
            channel: 0,
        });
        control.enqueue_live_midi(FIRST, &[press]).unwrap();
        let mut peak = || {
            let mut out = [[0.0; 2]; 128];
            let mut peak = 0.0_f32;
            for block in 0..64 {
                assert_eq!(memory_operations(|| audio.process(&mut out)), (0, 0));
                if block >= 32 {
                    peak = out.iter().flatten().fold(peak, |peak, x| peak.max(x.abs()));
                }
            }
            peak
        };
        let open = peak();
        assert!(open > 1e-3, "{target:?}: {open}");
        assert!(control.preview_effect_parameters(FIRST, &[(target, parameter, value)]));
        let held = peak();
        assert!(held < open * 0.2, "{target:?}: {open} -> {held}");
        assert!(control.preview_effect_parameters(FIRST, &[]));
        assert!(peak() > open * 0.5, "{target:?}");
        assert!(!control.snapshot().playing);
    }
}

#[test]
fn hosted_attach_preserves_active_and_pending_previews_in_the_first_block() {
    use ndms_realtime::HostedAttachOutcome;

    let master = MixTarget::Volume(NodeId::Master);
    let effect = EffectTarget::Insert(EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    });
    let set_previews = |control: &mut Control, reference: &mut Control| {
        assert!(control.preview_mix(FIRST, &[(master, 0.5)]));
        assert!(control.preview_effect_parameters(FIRST, &[(effect, 0, -24.0)]));
        assert!(reference.preview_effect_parameters(FIRST, &[(effect, 0, -24.0)]));
    };
    let ratio = 10.0_f32.powf((-24.0 + 6.0) / 20.0);
    for already_rendered in [true, false] {
        let (mut control, mut audio) = connect(graph(false), FIRST);
        let (mut reference_control, mut reference_audio) = connect(graph(false), FIRST);
        control.play();
        reference_control.play();
        assert_eq!(settled_audio(&mut audio, &mut reference_audio), 1.0);
        if already_rendered {
            set_previews(&mut control, &mut reference_control);
            assert!((settled_audio(&mut audio, &mut reference_audio) - 0.5).abs() < 1e-4);
        }

        let request = control.request_hosted_attach(FIRST).unwrap();
        let receipt = control
            .publish_hosted_attach(request, graph(false))
            .unwrap();
        if !already_rendered {
            set_previews(&mut control, &mut reference_control);
        }
        let mut actual = [[0.0; 2]; 128];
        let mut expected = [[0.0; 2]; 128];
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
        assert_eq!(control.snapshot().master_controls[1], 0.5);
        reference_audio.process(&mut expected);
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.001));
        for (actual, expected) in actual
            .into_iter()
            .flatten()
            .zip(expected.into_iter().flatten())
        {
            assert!((actual - expected * 0.5).abs() < 1e-6);
        }

        control.clear_mix_previews();
        assert!((settled_audio(&mut audio, &mut reference_audio) - 1.0).abs() < 1e-4);
        control.clear_effect_parameter_previews();
        assert!((settled_audio(&mut audio, &mut reference_audio) * ratio - 1.0).abs() < 1e-4);
    }
}

/// A track full of inserts offers more controls than one word of the change set can carry.
#[test]
fn touches_beyond_the_first_controls_change_and_restore_independently() {
    let devices: Vec<_> = std::iter::once(4)
        .chain([1; 6])
        .chain([4])
        .map(|kind| json!({"builtinKind": kind}))
        .collect();
    let document = ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion": 39, "transport": {"bpm": 120}, "tracks": [{
                "type": 1, "instrument": {"kind": 0}, "devices": devices,
                "midiClips": [{"startBeat": 0, "lengthBeats": 24, "notes": [
                    {"pitch": 60, "start": 0, "length": 24, "velocity": 0.75}
                ]}]
            }]}),
        )
        .unwrap();
    let graph = || Renderer::prepare(&document, RATE).unwrap();
    let gain = |slot, value| {
        let id = EffectId {
            node: NodeId::Track(0),
            slot: Some(slot),
        };
        (EffectTarget::Insert(id), 0, value)
    };
    let index = graph()
        .effect_parameter_previews()
        .position(|(id, parameter, _)| (id, parameter) == (gain(7, 0.).0, 0))
        .unwrap();
    assert!(index > 64, "{index}");
    let (mut control, mut audio) = connect(graph(), FIRST);
    let (mut reference_control, mut reference_audio) = connect(graph(), FIRST);
    control.play();
    reference_control.play();
    for (touches, decibels) in [
        (vec![], 0.),
        (vec![gain(7, -6.)], -6.),
        (vec![gain(0, -3.), gain(7, -6.)], -9.),
        (vec![gain(0, -3.), gain(7, -12.)], -15.),
        (vec![gain(0, -3.)], -3.),
        (vec![], 0.),
    ] {
        assert!(control.preview_effect_parameters(FIRST, &touches));
        let actual = settled_audio(&mut audio, &mut reference_audio);
        let expected = 10_f32.powf(decibels / 20.);
        assert!((actual - expected).abs() < 1e-3, "{touches:?}: {actual}");
    }
}
