// SPDX-License-Identifier: AGPL-3.0-only

use eframe::Storage as _;
use ndms_io::gamepad::{AXES, Gamepad, STICK_AXES, Sample};

use super::*;

pub(super) fn pad(token: usize, pressed: &[usize], axes: [f32; AXES]) -> Sample<'static> {
    let mut buttons = [false; 12];
    for &button in pressed {
        buttons[button] = true;
    }
    Sample {
        token,
        name: c"Software pad",
        buttons,
        axes,
    }
}

pub(super) struct Input {
    pub(super) source: Gamepad,
    ticks_per_ms: u64,
    now: u64,
}

impl Input {
    pub(super) fn new() -> Self {
        let ns_per_thousand_ticks = midi_host_delta_frames(0, 1_000, 1_000_000_000).unwrap() as u64;
        Self {
            source: Gamepad::default(),
            ticks_per_ms: 1_000_000_000u64.div_ceil(ns_per_thousand_ticks),
            now: midi_host_time(),
        }
    }

    /// Learn from this input's clock. The host clock runs on while a test draws or saves, and
    /// would then put the next movement before the click on Learn.
    pub(super) fn learn(&self, controller: &mut Controller, target: LearnTarget) {
        controller.learn_target(target);
        controller.learn_since = self.now;
    }

    pub(super) fn sample(&mut self, elapsed_ms: u64, samples: &[Sample<'_>]) {
        self.now += elapsed_ms * self.ticks_per_ms;
        self.source.sample(samples, self.now);
    }

    pub(super) fn apply(
        &self,
        controller: &mut Controller,
        session: &mut ProjectSession,
        (editing, receiving): (bool, bool),
    ) -> GamepadActivity {
        let (activity, edits) = controller.gamepad_frame(
            &self.source.poll(),
            gamepad::Routing {
                session: Some(session),
                selected: session.track_id(0),
                surface: None,
                editing,
                writing_parameters: false,
                receiving,
            },
            &[],
        );
        let commands = edits.commands();
        if !commands.is_empty() {
            session.apply(session.stamp(), &commands).unwrap();
        }
        activity
    }

    pub(super) fn drive(
        &mut self,
        controller: &mut Controller,
        session: &mut ProjectSession,
        ms: u64,
        samples: &[Sample<'_>],
    ) -> GamepadActivity {
        self.sample(ms, samples);
        self.apply(controller, session, (true, true))
    }
}

fn gain(session: &ProjectSession) -> f64 {
    session.document().manifest()["tracks"][0]["volume"]
        .as_f64()
        .unwrap_or(1.0)
}

fn muted(session: &ProjectSession) -> bool {
    session.document().manifest()["tracks"][0]["mute"]
        .as_bool()
        .unwrap_or(false)
}

#[test]
fn f0824_all_six_axes_learn_on_motion_while_held_and_use_full_travel() {
    let temp = tempfile::tempdir().unwrap();
    for axis in 0..AXES {
        let mut session = session(&temp.path().join(format!("axis-{axis}.nota")), "Track");
        let track = session.track_id(0).unwrap();
        let mut controller = Controller::default();
        let mut input = Input::new();
        let sample = |value| {
            let mut axes = [0.0; AXES];
            axes[axis] = value;
            [pad(1, &[], axes)]
        };
        input.drive(&mut controller, &mut session, 1000, &sample(0.65));
        input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Gain));
        input.drive(&mut controller, &mut session, 1, &sample(0.65));
        assert!(
            controller.pending.is_some(),
            "axis {axis} learned without motion"
        );
        let activity = input.drive(&mut controller, &mut session, 1, &sample(0.70));
        assert!(controller.pending.is_none(), "axis {axis} failed to learn");
        assert_eq!(activity.axes.values().collect::<Vec<_>>(), ["Track · Gain"]);
        assert_eq!(gain(&session), 1.0);

        let mut storage = Storage::default();
        controller.save(&mut storage);
        let mut loaded = Controller::load(Some(&storage));
        input.drive(&mut loaded, &mut session, 16, &sample(0.70));
        input.drive(&mut loaded, &mut session, 16, &sample(1.0));
        assert_eq!(gain(&session), 1.5);
        let minimum = if axis < STICK_AXES { -1.0 } else { 0.0 };
        input.drive(&mut loaded, &mut session, 16, &sample(minimum));
        assert_eq!(gain(&session), 0.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(gain(&session), 1.5);
        session.redo(session.stamp()).unwrap();
        assert_eq!(gain(&session), 0.0);
    }
}

#[test]
fn f0824_axis_learn_uses_the_first_changed_control_24_steps_from_rest() {
    let temp = tempfile::tempdir().unwrap();
    for (axis, near, threshold, expected) in [
        (0, 0.43, 0.45, 88),
        (1, -0.42, -0.43, 40),
        (4, 23. / 127., 24. / 127., 24),
    ] {
        let mut session = session(&temp.path().join(format!("axis-{axis}.nota")), "Track");
        let track = session.track_id(0).unwrap();
        let mut controller = Controller::default();
        let mut input = Input::new();
        let sample = |value, other| {
            let mut axes = [0.0; AXES];
            axes[axis] = value;
            axes[5] = other;
            [pad(1, &[], axes)]
        };
        input.drive(&mut controller, &mut session, 1000, &sample(0., 0.));
        input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Gain));
        input.drive(&mut controller, &mut session, 1, &sample(near, 0.));
        assert!(controller.pending.is_some());
        input.drive(&mut controller, &mut session, 1, &sample(threshold, 1.));
        assert_eq!(input.source.poll().devices[0].axes[axis], expected);
        assert!(controller.pending.is_none());
        assert_eq!(gain(&session), 1.0);
        input.drive(&mut controller, &mut session, 1, &sample(1., 1.));
        assert_eq!(gain(&session), 1.5);
    }
}

#[test]
fn mapped_axis_toggles_on_half_travel_and_rearms_without_a_reconnect_spike() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = session(temp.path(), "Track");
    let track = session.track_id(0).unwrap();
    let mut controller = Controller::default();
    let mut input = Input::new();
    let trigger = |token, right| [pad(token, &[], [0., 0., 0., 0., 0., right])];
    input.drive(&mut controller, &mut session, 1, &trigger(1, 0.0));
    input.drive(&mut controller, &mut session, 50, &trigger(1, 0.0));
    input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Mute));
    input.drive(&mut controller, &mut session, 16, &trigger(1, 0.25));

    for position in [0.40, 0.49] {
        input.drive(&mut controller, &mut session, 16, &trigger(1, position));
        assert!(!muted(&session));
    }
    for position in [0.50, 0.78, 1.0] {
        input.drive(&mut controller, &mut session, 16, &trigger(1, position));
        assert!(muted(&session));
    }
    input.drive(&mut controller, &mut session, 16, &[]);
    input.drive(&mut controller, &mut session, 16, &trigger(2, 0.9));
    input.drive(&mut controller, &mut session, 16, &trigger(2, 1.0));
    assert!(muted(&session));
    input.drive(&mut controller, &mut session, 16, &trigger(2, 0.45));
    assert!(muted(&session));
    input.drive(&mut controller, &mut session, 16, &trigger(2, 0.50));
    assert!(!muted(&session));
}

#[test]
fn gamepad_learn_ignores_old_and_connecting_buttons_and_releases_only_the_last_hold() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = session(temp.path(), "Track");
    let track = session.track_id(0).unwrap();
    let mut controller = Controller::default();
    let mut input = Input::new();
    let sample = |token, pressed| pad(token, if pressed { &[0] } else { &[] }, [0.; AXES]);

    input.drive(&mut controller, &mut session, 1, &[sample(1, false)]);
    // Two milliseconds later, so that the press below is old and still follows the last one.
    input.now += 2 * input.ticks_per_ms;
    input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Gain));
    input
        .source
        .sample(&[sample(1, true)], controller.learn_since - 1);
    input.apply(&mut controller, &mut session, (true, true));
    assert!(controller.pending.is_some());
    input.drive(
        &mut controller,
        &mut session,
        16,
        &[sample(1, false), sample(2, true)],
    );
    assert!(
        controller.pending.is_some(),
        "a button held when connecting is not a new press"
    );
    input.drive(
        &mut controller,
        &mut session,
        16,
        &[sample(1, true), sample(2, false)],
    );
    assert!(controller.pending.is_none());
    input.drive(
        &mut controller,
        &mut session,
        16,
        &[sample(1, false), sample(2, false)],
    );
    assert_eq!(
        gain(&session),
        1.0,
        "the learning gesture did not drive gain"
    );

    input.drive(
        &mut controller,
        &mut session,
        16,
        &[sample(1, true), sample(2, true)],
    );
    assert_eq!(gain(&session), 1.5);
    input.drive(&mut controller, &mut session, 16, &[sample(2, true)]);
    assert_eq!(
        gain(&session),
        1.5,
        "pad 2 still holds the same control in its new slot"
    );
    input.drive(&mut controller, &mut session, 16, &[sample(3, true)]);
    assert_eq!(
        gain(&session),
        0.0,
        "disconnect releases the last hold; a replacement cannot inherit it"
    );
    input.drive(&mut controller, &mut session, 16, &[sample(3, false)]);
    assert_eq!(gain(&session), 0.0);
    input.drive(&mut controller, &mut session, 16, &[sample(3, true)]);
    assert_eq!(
        gain(&session),
        1.5,
        "a fresh press works after reconnect, independent of slot"
    );
    input.sample(16, &[sample(3, true)]);
    input.apply(&mut controller, &mut session, (false, false));
    assert_eq!(
        gain(&session),
        1.5,
        "modal editing restrictions are honored"
    );
    input.apply(&mut controller, &mut session, (true, true));
    assert_eq!(
        gain(&session),
        0.0,
        "the release is applied when editing resumes"
    );
}

#[test]
fn gamepad_overrun_releases_the_mapping_without_learning_from_dropped_edges() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = session(temp.path(), "Track");
    let track = session.track_id(0).unwrap();
    let mut controller = Controller::default();
    let mut input = Input::new();
    let sample = |pressed| [pad(1, if pressed { &[0] } else { &[] }, [0.; AXES])];

    input.drive(&mut controller, &mut session, 1, &sample(false));
    input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Gain));
    input.drive(&mut controller, &mut session, 16, &sample(true));
    input.drive(&mut controller, &mut session, 16, &sample(false));
    input.drive(&mut controller, &mut session, 16, &sample(true));
    assert_eq!(gain(&session), 1.5);

    input.learn(&mut controller, LearnTarget::Fixed(track, Parameter::Pan));
    for step in 0..300 {
        input.sample(4, &sample(step % 2 == 1));
    }
    input.apply(&mut controller, &mut session, (true, true));
    assert_eq!(gain(&session), 0.0);
    assert!(controller.pending.is_some());
    input.drive(&mut controller, &mut session, 16, &sample(false));
    input.drive(&mut controller, &mut session, 16, &sample(true));
    assert!(controller.pending.is_none());
}

#[test]
fn gamepad_and_legacy_midi_mappings_round_trip_without_sharing_port_identity() {
    #[derive(serde::Deserialize)]
    struct OldPreferences {
        source: Option<Port>,
        bindings: Vec<OldBinding>,
    }

    #[derive(serde::Deserialize)]
    struct OldBinding {
        port: Port,
        control: Control,
    }

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("original.nota");
    let mut project = session(&path, "Track");
    let old_track = project.track_id(0).unwrap();
    let mut storage = Storage::default();
    storage.set_string(
        STORAGE_KEY,
        r#"(source:Some((id:1,name:"Synthetic controller")),bindings:[
            (port:(id:1,name:"Synthetic controller"),control:(kind:Cc,channel:0,number:7),
             parameter:Gain,scope:Selected,range:(min:0.1,max:0.6,invert:true))])"#
            .into(),
    );
    let mut controller = Controller::load(Some(&storage));
    let mut input = Input::new();
    let sample = |token, pressed| [pad(token, if pressed { &[8] } else { &[] }, [0.; AXES])];
    input.drive(&mut controller, &mut project, 1, &sample(1, false));
    input.learn(
        &mut controller,
        LearnTarget::Fixed(old_track, Parameter::Gain),
    );
    input.drive(&mut controller, &mut project, 16, &sample(1, true));
    controller.save(&mut storage);

    let legacy: OldPreferences = eframe::get_value(&storage, STORAGE_KEY).unwrap();
    assert_eq!(legacy.source, Some(source()));
    assert_eq!(legacy.bindings.len(), 1);
    assert_eq!(legacy.bindings[0].port, source());
    assert_eq!(legacy.bindings[0].control, decode(&[0x20B0_077F]).control);

    let mut loaded = Controller::load(Some(&storage));
    let mut other = session(&temp.path().join("other.nota"), "Track");
    input.drive(&mut loaded, &mut other, 16, &sample(2, false));
    assert!(
        input
            .drive(&mut loaded, &mut other, 16, &sample(2, true))
            .buttons
            .is_empty()
    );
    assert_eq!(gain(&other), 1.0);

    let mut reopened = ProjectSession::new(ndms_project::ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    assert_ne!(track, old_track);
    input.drive(&mut loaded, &mut reopened, 16, &sample(3, false));
    input.drive(&mut loaded, &mut reopened, 16, &sample(3, true));
    assert_eq!(gain(&reopened), 1.5);

    loaded.test = Some(TestPort::default());
    loaded
        .test
        .as_mut()
        .unwrap()
        .queued
        .push_back([0xB0, 7, 127]);
    let commands = loaded.poll(
        &Context::default(),
        Some(&reopened),
        Some(track),
        true,
        &mut |_, _, _, _| {},
    );
    reopened.apply(reopened.stamp(), &commands).unwrap();
    assert!((gain(&reopened) - 0.15).abs() < 1e-12);
}

#[test]
fn f1022_gamepad_axis_return_to_rest_records_until_stop() {
    use crate::{Action, Desktop, Workspace};

    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":0,"name":"Track","volume":0.0}]
        }))
        .unwrap();
    let ctx = Context::default();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(doc, &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let stamp = session.stamp();
    app.midi_monitor.controller.sync_project(Some(session));
    app.midi_monitor
        .controller
        .preferences
        .bind_gamepad(
            gamepad::PadControl::Axis(STICK_AXES as u8),
            LearnTarget::Fixed(track, Parameter::Gain),
            session,
            None,
        )
        .unwrap();
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;

    let mut input = Input::new();
    for (beat, value) in [(1.0, 0.0), (2.0, 1.0), (4.0, 0.0)] {
        app.playback.beat = beat;
        let mut axes = [0.0; AXES];
        axes[STICK_AXES] = value;
        input.sample(16, &[pad(1, &[], axes)]);
        app.publish_parameter_latches(&ctx);
        let (_, commands, _, _) = app.midi_monitor.map_gamepads(
            &ctx,
            &input.source.poll(),
            app.workspace.as_ref().map(|workspace| &workspace.session),
            Some(track),
            (true, false, true, &[]),
            &mut app.device_editor,
        );
        if beat == 1.0 {
            assert!(commands.is_empty());
        } else {
            assert_eq!(
                commands,
                [Command::SetVolume {
                    track,
                    value: f64::from(value) * 1.5
                }]
            );
        }
        assert!(app.controller_parameter_commands(commands).is_empty());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
    app.playback.beat = 8.0;
    app.dispatch(Action::Stop, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let points = &session.document().manifest()["tracks"][0]["automation"][0]["points"];
    assert_eq!(points[1], serde_json::json!({"beat":2.0,"value":1.5}));
    assert_eq!(points[2], serde_json::json!({"beat":4.0,"value":0.0}));
    assert_eq!(points[3], serde_json::json!({"beat":8.0,"value":0.0}));
}

#[test]
fn rack_midi_learn_gamepad_button_press_toggles_drum_pad_once() {
    use crate::midi_monitor::rack_learn::Target;
    use ndms_session::{DeviceKind, RackEdit};

    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("gamepad.nota"), "Other");
    let (_, rack) = super::rack_learn::rack(&mut project, DeviceKind::Instrument, 4);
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
    let mut controller = Controller::default();
    let mut input = Input::new();
    let sample = |buttons: &[usize]| [pad(1, buttons, [0.0; AXES])];
    input.drive(&mut controller, &mut project, 1, &sample(&[]));
    controller.learn_rack = true;
    let ctx = Context::default();
    super::rack_learn::pick(
        &ctx,
        &project,
        Target {
            rack,
            chain: 0,
            solo: false,
        },
        "Mute pad",
    );
    assert!(
        controller
            .poll(&ctx, Some(&project), None, true, &mut |_, _, _, _| {})
            .is_empty()
    );

    input.drive(&mut controller, &mut project, 50, &sample(&[0]));
    assert_eq!(project.rack_midi_mappings().count(), 1);
    assert!(!project.rack_state(rack).unwrap().chains[0].mute);
    input.drive(&mut controller, &mut project, 1, &sample(&[]));
    input.drive(&mut controller, &mut project, 1, &sample(&[0]));
    assert!(project.rack_state(rack).unwrap().chains[0].mute);
    input.drive(&mut controller, &mut project, 1, &sample(&[0]));
    input.drive(&mut controller, &mut project, 1, &sample(&[]));
    assert!(project.rack_state(rack).unwrap().chains[0].mute);
}

#[test]
fn f2315_script_rack_learn_accepts_selected_midi_and_ignores_gamepad_buttons() {
    use crate::midi_monitor::{Monitor, rack_learn as rack_mapping};
    use ndms_scripts::MidiControllerAction;
    use ndms_session::{DeviceKind, LaunchSource, RackEdit};

    let scratch = tempfile::tempdir().unwrap();
    let mut project = session(&scratch.path().join("controller.nota"), "Track");
    let (track, rack) = super::rack_learn::rack(&mut project, DeviceKind::Audio, 5);
    project
        .apply(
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
    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    controller.queue_timed_for_test(&project, [], true);
    let lease = std::sync::Arc::new(());
    controller.script_learn = Some(ScriptLearn {
        lease: Arc::downgrade(&lease),
        arm: Arc::new(()),
        pending: None,
    });
    let mode = controller.rack_learn_mode().expect("script rack Learn");

    let mut input = Input::new();
    input.drive(
        &mut controller,
        &mut project,
        1,
        &[pad(1, &[], [0.0; AXES])],
    );
    let target = rack_mapping::Target {
        rack,
        chain: 0,
        solo: false,
    };
    rack_mapping::queue_pick_for_test(&ctx, project.stamp(), target, mode);
    controller.learn_rack = true;
    assert!(
        controller
            .poll(
                &ctx,
                Some(&project),
                Some(track),
                true,
                &mut |_, _, _, _| {}
            )
            .is_empty()
    );
    input.drive(
        &mut controller,
        &mut project,
        20,
        &[pad(1, &[0], [0.0; AXES])],
    );
    assert!(project.rack_midi_mappings().next().is_none());

    controller.input_for_test().queue_packet_for_test(
        MidiEvent::new(
            midi_host_time(),
            &[u32::from_be_bytes([0x20, 0xb0, 12, 127])],
        )
        .unwrap(),
    );
    let edits = controller.poll(
        &ctx,
        Some(&project),
        Some(track),
        true,
        &mut |_, _, _, _| {},
    );
    assert_eq!(edits.len(), 1);
    project.apply(project.stamp(), &edits).unwrap();
    assert_eq!(
        project.rack_midi_mappings().next().unwrap().4.source,
        LaunchSource::Cc {
            channel: 0,
            number: 12
        }
    );

    let mut monitor = Monitor {
        controller,
        ..Monitor::default()
    };
    monitor
        .controller
        .learn_target(LearnTarget::Fixed(track, Parameter::Mute));
    monitor.controller.verify_profile_port(&[MidiPortInfo {
        id: source().id,
        name: source().name,
    }]);
    let uid = monitor.mcp_input(&project).unwrap();
    for action in [
        MidiControllerAction::SetLearn(false),
        MidiControllerAction::SetDeviceEnabled {
            uid,
            enabled: false,
        },
    ] {
        let snapshot = monitor.script_controller_snapshot(&project).unwrap();
        monitor
            .apply_script_controller(&action, &project, &snapshot, &lease)
            .unwrap();
    }
    assert!(project.document().manifest()["tracks"][1]["mute"] != true);
    input.drive(
        &mut monitor.controller,
        &mut project,
        20,
        &[pad(1, &[], [0.0; AXES])],
    );
    input.drive(
        &mut monitor.controller,
        &mut project,
        20,
        &[pad(1, &[1], [0.0; AXES])],
    );
    assert!(project.document().manifest()["tracks"][1]["mute"] != true);
    input.drive(
        &mut monitor.controller,
        &mut project,
        20,
        &[pad(1, &[], [0.0; AXES])],
    );
    input.drive(
        &mut monitor.controller,
        &mut project,
        20,
        &[pad(1, &[1], [0.0; AXES])],
    );
    assert_eq!(project.document().manifest()["tracks"][1]["mute"], true);
}

#[test]
fn one_button_holds_all_learned_targets_until_the_last_pad_releases() {
    let dir = tempfile::tempdir().unwrap();
    let mut project = session(dir.path(), "Track");
    let track = project.track_id(0).unwrap();
    let mut c = Controller::default();
    let mut input = Input::new();
    let sample = |token, pressed| pad(token, if pressed { &[0] } else { &[] }, [0.; AXES]);
    input.drive(
        &mut c,
        &mut project,
        1,
        &[sample(1, false), sample(2, false)],
    );
    for param in [Parameter::Gain, Parameter::Mute, Parameter::Pan] {
        input.learn(&mut c, LearnTarget::Fixed(track, param));
        input.drive(
            &mut c,
            &mut project,
            16,
            &[sample(1, true), sample(2, false)],
        );
        input.drive(
            &mut c,
            &mut project,
            16,
            &[sample(1, false), sample(2, false)],
        );
    }
    assert_eq!(gain(&project), 1.0);
    assert!(!muted(&project));
    input.drive(
        &mut c,
        &mut project,
        16,
        &[sample(1, true), sample(2, true)],
    );
    assert_eq!(gain(&project), 1.5);
    assert!(muted(&project));
    input.drive(&mut c, &mut project, 16, &[sample(2, true)]);
    assert_eq!(gain(&project), 1.5);
    input.drive(&mut c, &mut project, 16, &[sample(2, false)]);
    assert_eq!(gain(&project), 0.0);
    assert_eq!(project.document().manifest()["tracks"][0]["pan"], -1.0);
    assert!(muted(&project));
}

/// MainWindow.Gamepad.cs:107, 139: a gamepad button or axis mapped to a rack chain/pad mute or
/// solo drives only that target and reports "→ <target>" in gamepad activity.
#[test]
fn f2073_gamepad_rack_mute_solo_reports_activity_and_suppresses_default_layout() {
    use crate::midi_monitor::rack_learn::Target;
    use crate::record::stepped::{SteppedClock, host_time};
    use crate::{Desktop, Workspace};
    use eframe::egui::{CentralPanel, RawInput};
    use ndms_session::{DeviceKind, LaunchMapping, LaunchSource, RackEdit};

    let temp = tempfile::tempdir().unwrap();
    let mut project = session(&temp.path().join("f2073-rack.nota"), "Drums");
    let (track, rack) = super::rack_learn::rack(&mut project, DeviceKind::Instrument, 4);
    project
        .apply_manual(
            project.stamp(),
            &[
                Command::SetArmed { track, value: true },
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: None,
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainMidiMapping {
                        chain: 0,
                        solo: false,
                        mapping: Some(LaunchMapping::new(LaunchSource::Gamepad(-2004))),
                    },
                },
            ],
        )
        .unwrap();

    // Verify an axis mapped to rack chain mute reports activity when leaving rest.
    let mut controller = Controller::default();
    let mut input = Input::new();
    let trigger = |value| [pad(1, &[], [0.0, 0.0, 0.0, 0.0, value, 0.0])];
    input.drive(&mut controller, &mut project, 1, &trigger(0.0));
    input.drive(&mut controller, &mut project, 16, &trigger(0.0));
    let axis_activity = input.drive(&mut controller, &mut project, 16, &trigger(0.8));
    assert!(project.rack_state(rack).unwrap().chains[0].mute);
    let expected_mute = Target {
        rack,
        chain: 0,
        solo: false,
    }
    .label(&project, track);
    assert_eq!(
        axis_activity.axes.values().collect::<Vec<_>>(),
        [&expected_mute]
    );

    // Rebind button 1 (normally C4) to mute and D-pad Up (normally Octave +1) to solo.
    project
        .apply_manual(
            project.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainMix {
                        chain: 0,
                        volume: None,
                        pan: None,
                        mute: Some(false),
                        solo: Some(false),
                        transpose: None,
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainMidiMapping {
                        chain: 0,
                        solo: false,
                        mapping: Some(LaunchMapping::new(LaunchSource::Gamepad(1))),
                    },
                },
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainMidiMapping {
                        chain: 0,
                        solo: true,
                        mapping: Some(LaunchMapping::new(LaunchSource::Gamepad(
                            ndms_io::gamepad::DPAD_UP,
                        ))),
                    },
                },
            ],
        )
        .unwrap();

    // Full Desktop path: button 1 and D-pad Up are mapped to rack mute/solo. Neither plays a
    // note or shifts octave, and the readout shows "→ <target>".
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.settings.current.synthetic_gamepads = true;
    app.settings.current.gamepad_enabled = true;
    app.workspace = Some(Workspace::new(project.document().clone(), &ctx, false));
    let (track, rack) = {
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(1).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        (track, rack)
    };
    let expected_mute = Target {
        rack,
        chain: 0,
        solo: false,
    }
    .label(&app.workspace.as_ref().unwrap().session, track);
    let expected_solo = Target {
        rack,
        chain: 0,
        solo: true,
    }
    .label(&app.workspace.as_ref().unwrap().session, track);
    let mut clock = SteppedClock::connect(&mut app);

    let mut tick = |app: &mut Desktop, buttons: &[usize]| {
        clock.step();
        app.playback
            .sample_gamepads(&[pad(1, buttons, [0.0; AXES])], host_time());
        let output = ctx.run(RawInput::default(), |ctx| {
            app.tick(ctx);
            app.typing_input(ctx);
            CentralPanel::default().show(ctx, |ui| {
                app.playback
                    .show_gamepads(ui, app.settings.preview().language);
            });
        });
        output
            .platform_output
            .accesskit_update
            .into_iter()
            .flat_map(|update| update.nodes)
            .filter_map(|(_, node)| node.value().map(str::to_owned))
            .collect::<Vec<_>>()
    };

    tick(&mut app, &[]);
    tick(&mut app, &[]);
    let labels = tick(&mut app, &[0]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.rack_state(rack).unwrap().chains[0].mute);
    assert_eq!(app.playback.keyboard_pitches(), 0);
    assert!(
        labels
            .iter()
            .any(|text| text == &format!("→ {expected_mute}")),
        "expected '→ {expected_mute}' in {labels:?}"
    );

    tick(&mut app, &[]);
    // D-pad Up is button index 8 (button id DPAD_UP = 9).
    let labels = tick(&mut app, &[8]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert!(session.rack_state(rack).unwrap().chains[0].solo);
    assert_eq!(app.settings.current.gamepad_octave, 0);
    assert!(
        labels
            .iter()
            .any(|text| text == &format!("→ {expected_solo}")),
        "expected '→ {expected_solo}' in {labels:?}"
    );
}

/// MainWindow.Gamepad.cs:77 and F2327-4: gamepad play/mapping and controller launch stay active
/// while Settings is open on another page.
#[test]
fn f2073_and_f2327_gamepad_and_controller_launch_work_while_other_settings_page_is_open() {
    use crate::midi_monitor::gamepad::PadControl;
    use crate::record::stepped::{SteppedClock, host_time};
    use crate::{Desktop, Workspace};
    use eframe::egui::RawInput;

    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{"type": 1, "name": "Lead", "armed": true, "instrument": {"kind": 0}}]
        }))
        .unwrap();
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.settings.current.synthetic_gamepads = true;
    app.settings.current.gamepad_enabled = true;
    app.workspace = Some(Workspace::new(document, &ctx, false));
    let mut clock = SteppedClock::connect(&mut app);

    // Open Settings on a page other than Gamepads.
    app.settings.open();
    assert!(app.settings.is_open());
    assert!(!app.settings.showing_gamepads());
    assert!(app.controller_launch_available());

    let mut tick = |app: &mut Desktop, buttons: &[usize]| {
        clock.step();
        app.playback
            .sample_gamepads(&[pad(1, buttons, [0.0; AXES])], host_time());
        let _ = ctx.run(RawInput::default(), |ctx| {
            app.tick(ctx);
            app.typing_input(ctx);
        });
    };

    tick(&mut app, &[]);
    tick(&mut app, &[]);
    {
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        app.midi_monitor
            .controller
            .preferences
            .bind_gamepad(
                PadControl::Button(2),
                LearnTarget::Fixed(track, Parameter::Mute),
                session,
                None,
            )
            .unwrap();
    }
    // Unmapped face button 1 plays C4 while Settings is open on another page.
    tick(&mut app, &[0]);
    assert_ne!(app.playback.keyboard_pitches() & (1 << 60), 0);
    tick(&mut app, &[]);
    // Mapped button 2 toggles track mute while Settings is open on another page.
    tick(&mut app, &[1]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["tracks"][0]["mute"], true);
}
