// SPDX-License-Identifier: AGPL-3.0-only

use eframe::Storage as _;
use ndms_io::gamepad::{AXES, Gamepad, STICK_AXES, Sample};

use super::*;

fn pad(token: usize, pressed: &[usize], axes: [f32; AXES]) -> Sample<'static> {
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

struct Input {
    source: Gamepad,
    ticks_per_ms: u64,
    now: u64,
}

impl Input {
    fn new() -> Self {
        let ns_per_thousand_ticks = midi_host_delta_frames(0, 1_000, 1_000_000_000).unwrap() as u64;
        Self {
            source: Gamepad::default(),
            ticks_per_ms: 1_000_000_000u64.div_ceil(ns_per_thousand_ticks),
            now: midi_host_time(),
        }
    }

    fn sample(&mut self, elapsed_ms: u64, samples: &[Sample<'_>]) {
        self.now += elapsed_ms * self.ticks_per_ms;
        self.source.sample(samples, self.now);
    }

    fn apply(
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
                receiving,
            },
            None,
        );
        let commands = edits.commands();
        if !commands.is_empty() {
            session.apply(session.stamp(), &commands).unwrap();
        }
        activity
    }

    fn drive(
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
fn all_six_gamepad_axes_learn_only_after_settling_and_use_full_travel() {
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
        input.drive(&mut controller, &mut session, 1, &sample(0.95));
        controller.learn_target(LearnTarget::Fixed(track, Parameter::Gain));
        input.drive(&mut controller, &mut session, 50, &sample(0.70));
        input.drive(&mut controller, &mut session, 5, &sample(0.0));
        let bounce = if axis < STICK_AXES { -0.62 } else { 0.62 };
        input.drive(&mut controller, &mut session, 8, &sample(bounce));
        assert!(
            controller.pending.is_some(),
            "axis {axis} learned a rebound"
        );
        assert_eq!(gain(&session), 1.0);

        let jitter = if axis < STICK_AXES { 0.11 } else { 0.02 };
        input.drive(&mut controller, &mut session, 5, &sample(jitter));
        input.drive(&mut controller, &mut session, 16, &sample(0.0));
        input.drive(&mut controller, &mut session, 30, &sample(jitter));
        input.drive(&mut controller, &mut session, 16, &sample(0.12));
        assert!(
            controller.pending.is_some(),
            "axis {axis} learned below threshold"
        );
        let activity = input.drive(&mut controller, &mut session, 16, &sample(0.55));
        assert!(controller.pending.is_none(), "axis {axis} failed to learn");
        assert_eq!(activity.axes.values().collect::<Vec<_>>(), ["Track · Gain"]);
        assert_eq!(gain(&session), 1.0);

        input.drive(&mut controller, &mut session, 16, &sample(1.0));
        assert_eq!(gain(&session), 1.5);
        let minimum = if axis < STICK_AXES { -1.0 } else { 0.0 };
        input.drive(&mut controller, &mut session, 16, &sample(minimum));
        assert_eq!(gain(&session), 0.0);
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
    controller.learn_target(LearnTarget::Fixed(track, Parameter::Mute));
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
    controller.learn_target(LearnTarget::Fixed(track, Parameter::Gain));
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
    controller.learn_target(LearnTarget::Fixed(track, Parameter::Gain));
    input.drive(&mut controller, &mut session, 16, &sample(true));
    input.drive(&mut controller, &mut session, 16, &sample(false));
    input.drive(&mut controller, &mut session, 16, &sample(true));
    assert_eq!(gain(&session), 1.5);

    controller.learn_target(LearnTarget::Fixed(track, Parameter::Pan));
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
    controller.learn_target(LearnTarget::Fixed(old_track, Parameter::Gain));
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
