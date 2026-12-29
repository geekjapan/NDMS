// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn session() -> ProjectSession {
    ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({"formatVersion":39,"tracks":[{"type":0}]}))
            .unwrap(),
    )
}

fn controller(input_name: &str, output_name: &str, fail_at: Option<usize>) -> Controller {
    let source = MidiPortInfo {
        id: 1,
        name: input_name.into(),
    };
    let destination = MidiPortInfo {
        id: 2,
        name: output_name.into(),
    };
    let mut controller = Controller {
        input: Some(Subscription::synthetic_for_test()),
        feedback: Some(Feedback::new(FeedbackOutput::Synthetic(TestOutput {
            present: true,
            fail_at,
            packets: Vec::new(),
        }))),
        ..Controller::default()
    };
    controller.preferences.source = Some(Port::from(&source));
    controller.preferences.destination = Some(Port::from(&destination));
    controller.rematch_profile(&Catalog::default());
    controller.refresh_minilab_pair(&MidiInventory {
        backend: None,
        inputs: vec![source],
        outputs: vec![destination],
        error: None,
    });
    controller
}

fn output(controller: &mut Controller) -> &mut TestOutput {
    let FeedbackOutput::Synthetic(output) = &mut controller.feedback.as_mut().unwrap().output
    else {
        panic!("expected synthetic output");
    };
    output
}

#[test]
fn minilab_sends_learned_feedback_to_an_explicit_non_minilab_destination() {
    let session = session();
    let track = session.track_id(0).unwrap();
    let ctx = Context::default();
    let cc = Control {
        kind: Kind::Cc,
        channel: 2,
        number: 71,
    };
    let note = Control {
        kind: Kind::Note,
        channel: 2,
        number: 38,
    };
    for paired in [false, true] {
        let destination = if paired {
            "MiniLab 3 MIDI"
        } else {
            "LED Test Output"
        };
        let mut controller = controller("MiniLab 3 MIDI", destination, None);
        assert!(controller.profile.is_minilab());
        assert_eq!(controller.minilab_feedback_enabled(), paired);
        controller.sync_project(Some(&session));
        let port = controller.preferences.source.clone().unwrap();
        for (control, parameter) in [(cc, Parameter::Pan), (note, Parameter::Gain)] {
            controller
                .preferences
                .bind(
                    port.clone(),
                    control,
                    LearnTarget::Selected(parameter),
                    &session,
                    None,
                )
                .unwrap();
        }
        assert!(
            controller
                .poll(
                    &ctx,
                    Some(&session),
                    Some(track),
                    true,
                    &mut |_, _, _, _| {}
                )
                .is_empty()
        );

        controller.minilab_feedback(Some(minilab::Readback {
            session: &session,
            track: Some(track),
            device: None,
            device_id: None,
            knobs: &[],
            hosted: None,
            latches: &[],
            playing: false,
            recording: false,
            looping: false,
        }));
        if paired {
            let packets = &output(&mut controller).packets;
            assert!(!packets.is_empty());
            assert!(
                packets
                    .iter()
                    .all(|packet| packet.starts_with(&[0xf0, 0, 0x20, 0x6b]))
            );
        } else {
            assert_eq!(
                output(&mut controller).packets,
                [[0xb2, 71, 64], [0x92, 38, 85]]
            );
            let sent = &controller.feedback.as_ref().unwrap().sent.0;
            let echo = [
                (sent[&cc].1, [0xb2, 71, 64]),
                (sent[&note].1, [0x92, 38, 85]),
            ];
            controller.queue_timed_for_test(&session, echo, true);
            assert!(
                controller
                    .poll(
                        &ctx,
                        Some(&session),
                        Some(track),
                        true,
                        &mut |_, _, _, _| { panic!("feedback echo was forwarded") }
                    )
                    .is_empty()
            );
            assert_eq!(output(&mut controller).packets.len(), 2);
        }
    }
}

fn tick(controller: &mut Controller, session: &ProjectSession, now: Instant) {
    controller.surface_feedback_at(
        Some(surface::Readback {
            session,
            selected: session.track_id(0),
            playing: false,
            recording: false,
            looping: false,
            position: (0, 0.0),
            levels: &[],
            knobs: &[],
            master_volume: None,
        }),
        now,
    );
}

#[test]
fn mcu_feedback_retries_query_and_partial_refresh_at_one_second() {
    let session = session();
    let query = [0xf0, 0, 0, 0x66, 0x14, 0, 0xf7];
    let start = Instant::now();
    for fail_at in [0, 2] {
        let mut controller = controller("Synthetic MCU", "Surface Output", Some(fail_at));
        assert_eq!(controller.profile.protocol(), Some(surface::Protocol::Mcu));
        controller.surface_track_order = vec![session.track_id(0).unwrap()];

        tick(&mut controller, &session, start);
        assert!(controller.surface_retrying);
        assert_eq!(output(&mut controller).packets.len(), fail_at);

        tick(
            &mut controller,
            &session,
            start + Duration::from_millis(999),
        );
        assert_eq!(output(&mut controller).packets.len(), fail_at);

        tick(&mut controller, &session, start + Duration::from_secs(1));
        assert!(!controller.surface_retrying);
        assert!(controller.error.is_none());
        let packets = &output(&mut controller).packets;
        assert_eq!(packets[0], query);
        assert_eq!(
            packets
                .iter()
                .filter(|packet| packet.as_slice() == query)
                .count(),
            1
        );
        assert_eq!(packets[1], [0xe0, 0x2a, 0x55]);
        if fail_at > 0 {
            assert_eq!(packets[fail_at], packets[1]);
        }
    }
}

#[test]
fn mcu_feedback_stops_retrying_when_output_is_disabled_or_removed() {
    let session = session();
    let start = Instant::now();
    for removed in [false, true] {
        let mut controller = controller("Synthetic MCU", "Surface Output", Some(0));
        tick(&mut controller, &session, start);
        assert!(controller.surface_retrying);
        if removed {
            output(&mut controller).present = false;
        } else {
            controller.stop_feedback();
        }
        tick(&mut controller, &session, start + Duration::from_secs(1));
        assert!(!controller.surface_retrying);
        assert!(controller.feedback.is_none());
    }
}

#[test]
fn rack_midi_learn_feedback_preserves_reachable_claims_and_explicit_mappings() {
    use ndms_session::{DeviceKind, RackEdit};

    let mut project = session();
    let track = project.track_id(0).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 4,
                    index: 0,
                },
                Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 5,
                    index: 1,
                },
            ],
        )
        .unwrap();
    let rack = project.device_id(track, DeviceKind::Audio, 1).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: None,
                },
            }],
        )
        .unwrap();
    let ctx = Context::default();
    let arrange = |slot, chain| {
        let mut doc = project.document().clone();
        doc.edit_midi_map().unwrap().push(serde_json::json!({
            "Kind": 13, "TrackIndex": 0, "DeviceIndex": slot, "ParamIndex": chain,
            "SourceKind": 0, "Channel": 0, "Number": 7
        }));
        ProjectSession::new(doc)
    };
    for (slot, chain, valid) in [(0, 0, false), (1, 9, false), (1, 0, true)] {
        let project = arrange(slot, chain);
        let track = project.track_id(0).unwrap();
        let rack = project.device_id(track, DeviceKind::Audio, 1).unwrap();
        let mut controller = controller("Rack MIDI Test Input", "Rack MIDI Test Output", None);
        controller.preferences.auto_mixer = true;
        let poll = |controller: &mut Controller| {
            controller.poll(
                &ctx,
                Some(&project),
                Some(track),
                true,
                &mut |_, _, _, _| {},
            )
        };
        assert!(poll(&mut controller).is_empty());
        let packets = &output(&mut controller).packets;
        let auto_feedback = [0xb0, 7, 85];
        assert_eq!(packets.contains(&auto_feedback.to_vec()), !valid);
        assert!(packets.contains(&vec![0xb0, 10, 64]));

        if valid {
            let port = controller.preferences.source.clone().unwrap();
            controller
                .preferences
                .bind(
                    port,
                    Control {
                        kind: Kind::Cc,
                        channel: 0,
                        number: 7,
                    },
                    LearnTarget::Selected(Parameter::Pan),
                    &project,
                    None,
                )
                .unwrap();
            assert!(poll(&mut controller).is_empty());
            assert!(output(&mut controller).packets.contains(&vec![0xb0, 7, 64]));
        }
        controller.queue_physical_for_test(&project, &[[0xb0, 7, 127]]);
        let commands = poll(&mut controller);
        let expected = if valid {
            vec![
                Command::SetPan { track, value: 1.0 },
                crate::midi_monitor::rack_learn::Target {
                    rack,
                    chain: 0,
                    solo: false,
                }
                .mix(true),
            ]
        } else {
            vec![Command::SetVolume { track, value: 1.5 }]
        };
        assert_eq!(commands, expected);
        assert_eq!(project.document().midi_map_rows().len(), 1);
    }
}

#[test]
fn f1055_cc14_motor_and_nrpn_ring_follow_the_project_and_yield_to_learn() {
    use crate::midi_monitor::profiles::ProfileFiles;
    use serde_json::json;

    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("motor.json");
    let profile = json!({
        "format":1,"id":"test.motor","name":"Test motor",
        "match":{"portNames":["^Test motor$"]},"pickup":true,
        "controls":[
            {"role":"fader","index":1,"message":"cc14","channel":1,"number":7,
                "motorised":true,"feedback":{"value":"E1 ll hh"}},
            {"role":"master-fader","message":"nrpn","channel":1,"number":300,
                "feedback":{"value":"B3 10 vv"}}
        ]
    });
    std::fs::write(&file, profile.to_string()).unwrap();
    let mut files = ProfileFiles::default();
    files.select(vec![file]);
    let catalog = Catalog::load(&files);
    assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    let ctx = Context::default();
    let mut project = session();
    let track = project.track_id(0).unwrap();
    let mut c = controller("Test motor", "Output", None);
    c.rematch_profile(&catalog);
    assert!(c.profile.pickup_enabled());
    let poll = |c: &mut Controller, project: &ProjectSession, input: &[[u8; 3]]| {
        for &[status, number, value] in input {
            let word = u32::from_be_bytes([0x20, status, number, value]);
            c.input_for_test()
                .queue_packet_for_test(MidiEvent::new(midi_host_time(), &[word]).unwrap());
        }
        c.poll(&ctx, Some(project), Some(track), true, &mut |_, _, _, _| {})
    };
    assert!(poll(&mut c, &project, &[]).is_empty());
    assert!(poll(&mut c, &project, &[]).is_empty());
    let packets = std::mem::take(&mut output(&mut c).packets);
    assert_eq!(packets, [[0xB3, 16, 85], [0xE1, 42, 85]]);

    // A motor follows immediately. Its output must retain the low seven bits.
    let commands = poll(&mut c, &project, &[[0xB0, 7, 2], [0xB0, 39, 17]]);
    assert_eq!(commands.len(), 1);
    project.apply(project.stamp(), &commands).unwrap();
    poll(&mut c, &project, &[]);
    project.undo(project.stamp()).unwrap();
    poll(&mut c, &project, &[]);
    project.redo(project.stamp()).unwrap();
    poll(&mut c, &project, &[]);
    assert_eq!(
        std::mem::take(&mut output(&mut c).packets),
        [[0xE1, 17, 2], [0xE1, 42, 85], [0xE1, 17, 2]]
    );

    // The non-motorised NRPN waits until the input crosses the master value.
    assert!(
        poll(
            &mut c,
            &project,
            &[[0xB0, 99, 2], [0xB0, 98, 44], [0xB0, 6, 3]]
        )
        .is_empty()
    );
    let commands = poll(&mut c, &project, &[[0xB0, 6, 109], [0xB0, 38, 1]]);
    assert_eq!(commands.len(), 1);
    project.apply(project.stamp(), &commands).unwrap();
    poll(&mut c, &project, &[]);
    assert_eq!(
        std::mem::take(&mut output(&mut c).packets),
        [[0xB3, 16, 109]]
    );

    c.preferences
        .bind(
            c.preferences.source.clone().unwrap(),
            Control {
                kind: Kind::Cc,
                channel: 0,
                number: 39,
            },
            LearnTarget::Selected(Parameter::Pan),
            &project,
            None,
        )
        .unwrap();
    project
        .apply(project.stamp(), &[Command::SetVolume { track, value: 0.9 }])
        .unwrap();
    poll(&mut c, &project, &[]);
    assert_eq!(output(&mut c).packets, [[0xB0, 39, 64]]);
}
