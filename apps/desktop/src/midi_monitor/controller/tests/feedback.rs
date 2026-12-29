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

fn motor_profile() -> Catalog {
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
    catalog
}

#[test]
fn f1055_cc14_motor_and_nrpn_ring_follow_the_project_and_yield_to_learn() {
    let catalog = motor_profile();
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

fn ring_profile(extra: serde_json::Value) -> Catalog {
    use crate::midi_monitor::profiles::ProfileFiles;
    use serde_json::json;
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("ring.json");
    let profile = json!({
        "format":1,"id":"test.ring","name":"Test ring",
        "match":{"portNames":["^Ring input$"]},"pickup":false,
        "controls":[
            {"role":"knob","index":1,"message":"cc","channel":1,"number":27,
                "feedback":{"value":"B3 10 vv"}},
            extra
        ]
    });
    std::fs::write(&file, profile.to_string()).unwrap();
    let mut files = ProfileFiles::default();
    files.select(vec![file]);
    let catalog = Catalog::load(&files);
    assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    catalog
}

#[test]
fn f1055_ring_uses_the_page_and_mode_shown_by_remote_and_the_controller_list() {
    use crate::devices_editor::DeviceEditor;
    use crate::midi_monitor::{Monitor, surface::DeviceKnob};
    use ndms_mcp::ControllerAction::*;
    use ndms_remote::KnobTarget;
    use serde_json::json;
    let ctx = Context::default();
    let project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":0, "devices":[{"builtinKind":4}]}]
            }))
            .unwrap(),
    );
    let track = project.track_id(0).unwrap();
    let device = project
        .device_id(track, ndms_session::DeviceKind::Audio, 0)
        .unwrap();
    let mut monitor = Monitor {
        controller: controller("Ring input", "Output", None),
        profiles: ring_profile(json!({"role":"mode-pan","message":"cc","channel":1,"number":40})),
        ..Default::default()
    };
    let c = &mut monitor.controller;
    c.sync_project(Some(&project));
    c.rematch_profile(&monitor.profiles);
    c.set_device_knobs(
        (0..9)
            .map(|index| DeviceKnob::Local {
                device,
                index,
                name: format!("Dial {index}"),
                value: if index == 8 { 0.75 } else { 0.25 },
                low: 0.,
                high: 1.,
                levels: 0,
            })
            .collect(),
    );
    let poll = |monitor: &mut Monitor| {
        assert!(
            monitor
                .poll(&ctx, Some(&project), Some(track), true, |_, _, _, _| {})
                .is_empty()
        );
    };
    poll(&mut monitor);
    monitor.controller.step_knob_page(1);
    poll(&mut monitor);
    poll(&mut monitor);
    assert_eq!(
        std::mem::take(&mut output(&mut monitor.controller).packets),
        [[0xB3, 16, 32], [0xB3, 16, 95]]
    );
    let focus = monitor
        .remote_focus(&project, Some(track), &DeviceEditor::default())
        .unwrap();
    assert!(matches!(focus.target, KnobTarget::Device { page: 1, .. }));
    assert_eq!(
        monitor.mcp(&Controllers, &project, None).unwrap(),
        json!([])
    );
    monitor.controller.verify_profile_port(&[MidiPortInfo {
        id: 1,
        name: "Ring input".into(),
    }]);
    let approved = monitor.mcp_input(&project);
    let info = monitor
        .mcp(&Controllers, &project, approved.as_deref())
        .unwrap();
    assert_eq!(info[0]["portName"], "Selected MIDI controller");
    assert_eq!(info[0]["profileName"], focus.controller);
    assert_eq!(info[0]["knobMode"], "Device");
    assert_eq!(info[0]["page"], 1);

    let port = "Ring input".to_owned();
    let pan = [0xb0, 40, 127];
    monitor
        .controller
        .queue_timed_for_test(&project, [(midi_host_time(), pan)], true);
    monitor
        .mcp(
            &Inject {
                port: port.clone(),
                packets: vec![pan],
            },
            &project,
            None,
        )
        .unwrap();
    poll(&mut monitor);
    poll(&mut monitor);
    let info = monitor
        .mcp(&Controllers, &project, approved.as_deref())
        .unwrap();
    for index in 0..2 {
        assert_eq!(info[index]["knobMode"], "Pan");
        assert_eq!(info[index]["page"], 0);
    }
    assert_eq!(
        monitor
            .remote_focus(&project, Some(track), &DeviceEditor::default())
            .unwrap()
            .target,
        KnobTarget::Pan { origin: 0 }
    );
    assert_eq!(output(&mut monitor.controller).packets, [[0xB3, 16, 64]]);
    assert_eq!(
        monitor.mcp(&Sent { port }, &project, None).unwrap(),
        "B3 10 40"
    );
}

#[test]
fn f1055_send_mode_cycles_existing_returns_and_follows_undo_redo() {
    use crate::devices_editor::DeviceEditor;
    use crate::midi_monitor::Monitor;
    use ndms_mcp::ControllerAction::Controllers;
    use ndms_remote::KnobTarget;
    use serde_json::json;
    let mut project = ProjectSession::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0, "sends":[0.5,1.5,0,0]},
                    {"type":2, "returnIndex":0}, {"type":2, "returnIndex":1}]
            }))
            .unwrap(),
    );
    let track = project.track_id(0).unwrap();
    let mut monitor = Monitor {
        controller: controller("Ring input", "Output", None),
        profiles: ring_profile(json!({"role":"mode-send","message":"cc","channel":1,"number":40})),
        ..Default::default()
    };
    monitor.controller.sync_project(Some(&project));
    monitor.refresh_controller_profile(&[MidiPortInfo {
        id: 1,
        name: "Ring input".into(),
    }]);
    let ctx = Context::default();
    let poll = |monitor: &mut Monitor, session: &ProjectSession, packets: &[[u8; 3]]| {
        let c = &mut monitor.controller;
        for &[status, number, value] in packets {
            let word = u32::from_be_bytes([0x20, status, number, value]);
            c.input_for_test()
                .queue_packet_for_test(MidiEvent::new(midi_host_time(), &[word]).unwrap());
        }
        c.poll(&ctx, Some(session), Some(track), true, &mut |_, _, _, _| {})
    };
    let cycle = |monitor: &mut Monitor, session: &ProjectSession, label: &str| {
        assert!(
            poll(
                monitor,
                session,
                &[[0xB0, 40, 127], [0xB0, 40, 127], [0xB0, 40, 0]]
            )
            .is_empty()
        );
        let uid = monitor.mcp_input(session);
        let info = monitor.mcp(&Controllers, session, uid.as_deref()).unwrap();
        assert_eq!(info[0]["knobMode"], label);
    };
    assert!(poll(&mut monitor, &project, &[]).is_empty());
    cycle(&mut monitor, &project, "Send A");
    assert_eq!(
        monitor
            .remote_focus(&project, Some(track), &DeviceEditor::default())
            .unwrap()
            .target,
        KnobTarget::Send { origin: 0, bus: 0 }
    );
    let commands = poll(&mut monitor, &project, &[[0xB0, 27, 127]]);
    assert_eq!(
        commands,
        [Command::SetSend {
            track,
            bus: 0,
            value: 2.
        }]
    );
    project.apply_manual(project.stamp(), &commands).unwrap();
    assert!(!project.can_undo());
    poll(&mut monitor, &project, &[]);
    project
        .apply(
            project.stamp(),
            &[Command::SetSend {
                track,
                bus: 0,
                value: 0.5,
            }],
        )
        .unwrap();
    poll(&mut monitor, &project, &[]);
    project.undo(project.stamp()).unwrap();
    poll(&mut monitor, &project, &[]);
    project.redo(project.stamp()).unwrap();
    poll(&mut monitor, &project, &[]);
    cycle(&mut monitor, &project, "Send B");
    assert_eq!(
        output(&mut monitor.controller).packets,
        [
            [0xB3, 16, 32],
            [0xB3, 16, 127],
            [0xB3, 16, 32],
            [0xB3, 16, 127],
            [0xB3, 16, 32],
            [0xB3, 16, 95]
        ]
    );
    project
        .apply_manual(
            project.stamp(),
            &[Command::SetControllerOverride {
                target: ndms_session::ControllerTarget::Send(track, 1),
                change: ndms_session::ControllerOverride::Unbind,
            }],
        )
        .unwrap();
    assert!(poll(&mut monitor, &project, &[[0xb0, 27, 127]]).is_empty());
    project.undo(project.stamp()).unwrap();
    assert_eq!(
        poll(&mut monitor, &project, &[[0xb0, 27, 127]]),
        [Command::SetSend {
            track,
            bus: 1,
            value: 2.0
        }]
    );
    monitor.controller.profile.step_surface_bank(&project, 1);
    assert!(poll(&mut monitor, &project, &[[0xB0, 27, 30]]).is_empty());
    cycle(&mut monitor, &project, "Device");
    let empty = session();
    poll(&mut monitor, &empty, &[]);
    cycle(&mut monitor, &empty, "Device");
}

#[test]
fn f1055_transport_lamps_follow_the_local_port_during_recording_and_loop_undo() {
    use crate::midi_monitor::profiles::ProfileFiles;
    use serde_json::json;
    let mut storage = Storage::default();
    let profile = json!({
        "format":1,"id":"test.lamps","name":"Test lamps",
        "match":{"portNames":[],"exactPortName":"Lamp input","portId":1},
        "controls":[
            {"role":"play","message":"cc","channel":1,"number":40,
                "feedback":{"on":"B3 10 7f","off":"B3 10 02"}},
            {"role":"stop","message":"cc","channel":1,"number":41,
                "feedback":{"on":"B3 11 50","off":"B3 11 00"}},
            {"role":"record","message":"cc","channel":1,"number":42,
                "feedback":{"on":"90 30 7F","off":"90 30 00"}},
            {"role":"loop","message":"cc","channel":1,"number":43,
                "feedback":{"on":"90 31 1A","off":"90 31 00"}},
            {"role":"master-fader","message":"cc","channel":1,"number":44,
                "feedback":{"value":"E1 ll hh"}}
        ]
    });
    eframe::set_value(
        &mut storage,
        "midi-controller-learned-profiles",
        &vec![profile.to_string()],
    );
    let catalog = Catalog::load(&ProfileFiles::load_learned(Some(&storage)));
    assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
    let mut c = controller("Lamp input", "Explicit output", None);
    c.rematch_profile(&catalog);
    assert!(c.profile.active.is_none());
    c.verify_profile_port(&[MidiPortInfo {
        id: 1,
        name: "Lamp input".into(),
    }]);
    c.rematch_profile(&catalog);
    assert!(c.profile.active.is_some());
    c.profile_actions_enabled = true;
    let ctx = Context::default();
    let mut app = crate::Desktop::empty(None, vec![]);
    app.midi_monitor.controller = c;
    let mut project = session();
    let poll = |app: &mut crate::Desktop, project: &ProjectSession, editing: bool| {
        app.sync_hardware_surface_tracks();
        let c = &mut app.midi_monitor.controller;
        assert!(
            c.poll(&ctx, Some(project), None, editing, &mut |_, _, _, _| {})
                .is_empty()
        );
        std::mem::take(&mut output(c).packets)
    };
    assert_eq!(
        poll(&mut app, &project, true),
        [
            [0xB3, 16, 2],
            [0xB3, 17, 80],
            [0x90, 48, 0],
            [0x90, 49, 0],
            [0xE1, 42, 85]
        ]
    );
    assert!(poll(&mut app, &project, true).is_empty());
    app.playback.playing = true;
    app.tempo_recording.transport_armed = true;
    assert_eq!(
        poll(&mut app, &project, false),
        [[0xB3, 16, 127], [0xB3, 17, 0], [0x90, 48, 127]]
    );
    assert!(poll(&mut app, &project, false).is_empty());
    app.tempo_recording.transport_armed = false;
    assert_eq!(poll(&mut app, &project, true), [[0x90, 48, 0]]);
    project
        .apply(
            project.stamp(),
            &[Command::SetLoop {
                enabled: true,
                start_beat: 0.,
                end_beat: 4.,
            }],
        )
        .unwrap();
    assert_eq!(poll(&mut app, &project, true), [[0x90, 49, 26]]);
    project.undo(project.stamp()).unwrap();
    assert_eq!(poll(&mut app, &project, true), [[0x90, 49, 0]]);
    project.redo(project.stamp()).unwrap();
    assert_eq!(poll(&mut app, &project, true), [[0x90, 49, 26]]);
    app.midi_monitor.controller.listening_paused = true;
    app.playback.playing = false;
    assert!(poll(&mut app, &project, true).is_empty());
}

#[test]
fn song_note_feedback_follows_first_mapping_and_yields_on_remove_and_undo() {
    use ndms_session::{ControllerTarget, LaunchSource, SongMidiTarget};
    let mut project = session();
    let track = project.track_id(0).unwrap();
    let edit = |target, enable: bool| Command::SetSongMidiMapping {
        target: SongMidiTarget::Mixer(target),
        mapping: enable.then_some(LaunchMapping::new(LaunchSource::Note {
            channel: 1,
            number: 56,
        })),
        name: String::new(),
    };
    let gain = ControllerTarget::Gain(track);
    project
        .apply_manual(
            project.stamp(),
            &[edit(gain, true), edit(ControllerTarget::Pan(track), true)],
        )
        .unwrap();
    let mut c = controller("Unassigned", "Lights", None);
    let poll = |c: &mut Controller, s: &ProjectSession| {
        c.sync_project(Some(s));
        assert!(
            c.poll(
                &Context::default(),
                Some(s),
                Some(track),
                true,
                &mut |_, _, _, _| {}
            )
            .is_empty()
        );
        std::mem::take(&mut output(c).packets)
    };
    assert_eq!(poll(&mut c, &project), [[0x91, 56, 85]]);
    assert!(poll(&mut c, &project).is_empty());
    project
        .apply_manual(project.stamp(), &[edit(gain, false)])
        .unwrap();
    assert_eq!(poll(&mut c, &project), [[0x91, 56, 64]]);
    project.undo(project.stamp()).unwrap();
    assert_eq!(poll(&mut c, &project), [[0x91, 56, 85]]);
    project.undo(project.stamp()).unwrap();
    assert_eq!(poll(&mut c, &project), [[0x91, 56, 0]]);
}

#[test]
fn song_motor_and_ring_use_decoded_pin_values_and_yield_to_learned_components() {
    use ndms_session::{ControllerOverride, ControllerTarget};
    let mut project = session();
    let track = project.track_id(0).unwrap();
    let ctx = Context::default();
    let mut c = controller("Test motor", "Output", None);
    c.rematch_profile(&motor_profile());
    let poll = |c: &mut Controller, p: &ProjectSession, input: &[[u8; 3]]| {
        for &[status, number, value] in input {
            let word = u32::from_be_bytes([0x20, status, number, value]);
            c.input_for_test()
                .queue_packet_for_test(MidiEvent::new(midi_host_time(), &[word]).unwrap());
        }
        c.poll(&ctx, Some(p), Some(track), true, &mut |_, _, _, _| {})
    };
    let pin = |target, control: &str| Command::SetControllerOverride {
        target,
        change: ControllerOverride::Pin {
            profile: "test.motor".into(),
            control: control.into(),
            label: "Assigned".into(),
        },
    };
    project
        .apply_manual(
            project.stamp(),
            &[
                pin(ControllerTarget::Pan(track), "cc14:1:7"),
                pin(ControllerTarget::Gain(track), "nrpn:1:300"),
            ],
        )
        .unwrap();
    poll(&mut c, &project, &[]);
    assert_eq!(
        std::mem::take(&mut output(&mut c).packets),
        [[0xb3, 16, 85], [0xe1, 0, 64]]
    );
    let edits = poll(
        &mut c,
        &project,
        &[
            [0xb0, 7, 2],
            [0xb0, 39, 17],
            [0xb0, 99, 2],
            [0xb0, 98, 44],
            [0xb0, 6, 3],
        ],
    );
    assert!(matches!(edits.as_slice(),[Command::SetPan{track:t,..}] if *t==track));
    project.apply_manual(project.stamp(), &edits).unwrap();
    let edits = poll(&mut c, &project, &[[0xb0, 6, 109], [0xb0, 38, 1]]);
    assert!(matches!(edits.as_slice(),[Command::SetVolume{track:t,..}] if *t==track));
    project.apply_manual(project.stamp(), &edits).unwrap();
    poll(&mut c, &project, &[]);
    assert_eq!(
        std::mem::take(&mut output(&mut c).packets),
        [[0xb3, 16, 109], [0xe1, 17, 2]]
    );
    let bind = |number| {
        super::super::song::bind(
            &project,
            Control {
                kind: Kind::Cc,
                channel: 0,
                number,
            },
            LearnTarget::Fixed(
                track,
                if number == 39 {
                    Parameter::Mute
                } else {
                    Parameter::Solo
                },
            ),
        )
        .unwrap()
    };
    project
        .apply_manual(project.stamp(), &[bind(39), bind(38)])
        .unwrap();
    let edits = poll(
        &mut c,
        &project,
        &[
            [0xb0, 7, 80],
            [0xb0, 39, 127],
            [0xb0, 99, 2],
            [0xb0, 98, 44],
            [0xb0, 6, 100],
            [0xb0, 38, 127],
        ],
    );
    assert_eq!(edits.len(), 2);
    assert!(edits.contains(&Command::SetMute { track, value: true }));
    assert!(edits.contains(&Command::SetSolo { track, value: true }));
    assert!(output(&mut c).packets.iter().all(|p| p[0] == 0xb0));
    project.undo(project.stamp()).unwrap();
    let edits = poll(&mut c, &project, &[[0xb0, 7, 33], [0xb0, 39, 11]]);
    assert!(matches!(edits.as_slice(), [Command::SetPan { .. }]));
}

#[test]
fn relative_pin_accumulates_each_step_at_the_pinned_track() {
    use ndms_session::{ControllerOverride, ControllerTarget};
    let mut project = session();
    let track = project.track_id(0).unwrap();
    project
        .apply_manual(
            project.stamp(),
            &[Command::SetControllerOverride {
                target: ControllerTarget::Pan(track),
                change: ControllerOverride::Pin {
                    profile: "test.ring".into(),
                    control: "cc:1:40".into(),
                    label: "Relative".into(),
                },
            }],
        )
        .unwrap();
    let mut c = controller("Ring input", "Output", None);
    c.rematch_profile(&ring_profile(serde_json::json!({
        "role":"knob","index":2,"message":"cc","channel":1,"number":40,"encoder":"relative-twos"
    })));
    let ctx = Context::default();
    c.poll(
        &ctx,
        Some(&project),
        Some(track),
        true,
        &mut |_, _, _, _| {},
    );
    for steps in [4, 2, 127] {
        let word = u32::from_be_bytes([0x20, 0xb0, 40, steps]);
        c.input_for_test()
            .queue_packet_for_test(MidiEvent::new(midi_host_time(), &[word]).unwrap());
    }
    let edits = c.poll(
        &ctx,
        Some(&project),
        Some(track),
        true,
        &mut |_, _, _, _| {},
    );
    assert_eq!(
        edits,
        [Command::SetPan {
            track,
            value: 5. / 64.
        }]
    );
}
