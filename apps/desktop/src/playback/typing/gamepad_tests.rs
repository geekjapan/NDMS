// SPDX-License-Identifier: AGPL-3.0-only

use ndms_io::gamepad::{Gamepad, Sample};

use super::super::held_keys::HeldKeys;
use super::{LOCAL, gamepad, stamp, tests::setup};

fn sample(token: usize, buttons: [bool; 12]) -> Sample<'static> {
    Sample {
        token,
        buttons,
        name: c"Software controller",
        axes: [0.; 6],
    }
}

#[test]
fn gamepad_scale_plays_only_armed_tracks_and_overflow_releases_only_the_gamepad_holds() {
    let (mut typing, session, mut control, mut audio) = setup();
    let graph = stamp(&session);
    let mut pad = Gamepad::default();
    let mut octave = 0;
    let mut held = HeldKeys::default();
    let route = || {
        Some(gamepad::Route {
            project: graph,
            live: Some(graph),
            tracks: vec![1],
            take: None,
        })
    };
    let mut drive =
        |typing: &mut super::Typing, held: &mut HeldKeys, control: &mut _, pad: &Gamepad, now| {
            let mut output = gamepad::Output {
                live: Some(held.on(control)),
                take: None,
                notes: Vec::new(),
                error: None,
            };
            let poll = pad.poll();
            let active = typing.gamepad_bind(&mut output, route(), &poll, now);
            typing.gamepad_events(
                &mut output,
                active,
                &mut octave,
                poll,
                Default::default(),
                now,
            );
            assert!(output.error.is_none());
        };

    drive(&mut typing, &mut held, &mut control, &pad, 1);
    typing
        .key(Some(&mut held.on(&mut control)), LOCAL, 0, true)
        .unwrap();
    pad.sample(&[sample(1, std::array::from_fn(|button| button < 8))], 2);
    drive(&mut typing, &mut held, &mut control, &pad, 2);
    let mut frames = [[0.0; 2]; 128];
    audio.process(&mut frames);
    let scale = [60, 62, 64, 65, 67, 69, 71, 72]
        .into_iter()
        .fold(0u128, |mask, pitch| mask | (1 << pitch));
    assert_eq!(control.pressed_pitches(graph, 0), 0);
    assert_eq!(control.pressed_pitches(graph, 1), scale);
    assert!(frames.iter().flatten().any(|sample| sample.abs() > 0.001));

    for step in 3..300 {
        let held = std::array::from_fn(|button| step % 2 == 1 && button < 8);
        pad.sample(&[sample(1, held)], step);
    }
    drive(&mut typing, &mut held, &mut control, &pad, 300);
    audio.process(&mut frames);
    assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
    typing
        .key(Some(&mut held.on(&mut control)), LOCAL, 0, false)
        .unwrap();
    audio.process(&mut frames);
    assert_eq!(control.pressed_pitches(graph, 1), 0);
}

#[test]
fn gamepad_recorded_hold_survives_a_graph_rebuild_and_a_new_take() {
    use std::path::Path;

    use ndms_engine::Renderer;
    use ndms_midi::MidiEventKind;
    use ndms_realtime::{AudioEndpoint, Control, GraphStamp};

    let (mut typing, session, mut control, mut audio) = setup();
    let initial = stamp(&session);
    let next = GraphStamp {
        revision: initial.revision + 1,
        ..initial
    };
    let mut pad = Gamepad::default();
    let mut octave = 0;
    let mut held = HeldKeys::default();
    let take = (Path::new("first-journal"), 10);
    let rebuilding = (next, None, take);
    let rebuilt = (next, Some(next), take);
    let changed_take = (next, Some(next), (Path::new("second-journal"), 60));
    let mut drive = |control: &mut Control,
                     audio: &mut AudioEndpoint,
                     (project, live, (journal, start)): (_, _, (&Path, u64)),
                     at,
                     buttons: &[usize]| {
        pad.sample(
            &[sample(1, std::array::from_fn(|i| buttons.contains(&i)))],
            at,
        );
        let mut output = gamepad::Output {
            live: Some(held.on(control)),
            take: Some((journal, start)),
            notes: Vec::new(),
            error: None,
        };
        let route = Some(gamepad::Route {
            project,
            live,
            tracks: vec![1],
            take: Some((journal.to_owned(), start)),
        });
        let poll = pad.poll();
        let active = typing.gamepad_bind(&mut output, route, &poll, at + 1);
        typing.gamepad_events(
            &mut output,
            active,
            &mut octave,
            poll,
            Default::default(),
            at + 1,
        );
        assert!(output.error.is_none());
        audio.process(&mut [[0.; 2]; 128]);
        output
            .notes
            .into_iter()
            .map(|(at, kind)| match kind {
                MidiEventKind::NoteOn { pitch, .. } => (at, pitch, true),
                MidiEventKind::NoteOff { pitch, .. } => (at, pitch, false),
                _ => panic!("expected a gamepad note"),
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(
        drive(
            &mut control,
            &mut audio,
            (initial, Some(initial), take),
            20,
            &[0, 1]
        ),
        [(20, 60, true), (20, 62, true)]
    );
    assert_eq!(control.pressed_pitches(initial, 1), (1 << 60) | (1 << 62));

    // Only the physical release is recorded while the new graph is being prepared.
    assert_eq!(
        drive(&mut control, &mut audio, rebuilding, 30, &[0]),
        [(30, 62, false)]
    );
    assert_eq!(control.pressed_pitches(initial, 1), 0);

    control
        .publish_edit(
            next,
            Renderer::prepare(session.document(), 48_000).unwrap(),
            ndms_engine::GraphMap::in_place(session.document(), session.document()),
        )
        .unwrap();
    audio.process(&mut [[0.; 2]; 128]);
    assert!(drive(&mut control, &mut audio, rebuilt, 35, &[0]).is_empty());
    assert_eq!(control.pressed_pitches(next, 1), 1 << 60);

    assert_eq!(
        drive(&mut control, &mut audio, rebuilt, 40, &[]),
        [(40, 60, false)]
    );
    assert_eq!(control.pressed_pitches(next, 1), 0);

    assert_eq!(
        drive(&mut control, &mut audio, rebuilt, 50, &[1]),
        [(50, 62, true)]
    );
    // A key that is down when a take starts keeps sounding and belongs to it, as in
    // Nota's RenderLiveMidi.cpp:645-672. `Capture::hold` puts its start in the take.
    assert!(drive(&mut control, &mut audio, changed_take, 61, &[1]).is_empty());
    assert_eq!(control.pressed_pitches(next, 1), 1 << 62);

    assert_eq!(
        drive(&mut control, &mut audio, changed_take, 70, &[]),
        [(70, 62, false)]
    );
    assert_eq!(control.pressed_pitches(next, 1), 0);
    assert_eq!(
        drive(&mut control, &mut audio, changed_take, 80, &[1]),
        [(80, 62, true)]
    );
    assert_eq!(
        drive(&mut control, &mut audio, changed_take, 90, &[]),
        [(90, 62, false)]
    );
    assert_eq!(control.pressed_pitches(next, 1), 0);
}

#[test]
fn a_changed_gamepad_route_ends_only_what_left_it() {
    use ndms_engine::Renderer;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;

    let track = serde_json::json!({"type":1, "armed":true, "instrument":{"kind":0}});
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({"formatVersion":39, "tracks":[track, track, track]}))
            .unwrap(),
    );
    let graph = stamp(&session);
    let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    let mut typing = super::Typing::default();
    let mut held = HeldKeys::default();
    let mut pad = Gamepad::default();
    let mut drive = |tracks: &[usize], at, buttons: &[usize]| {
        pad.sample(
            &[sample(1, std::array::from_fn(|i| buttons.contains(&i)))],
            at,
        );
        let mut output = gamepad::Output {
            live: Some(held.on(&mut control)),
            take: None,
            notes: Vec::new(),
            error: None,
        };
        let route = Some(gamepad::Route {
            project: graph,
            live: Some(graph),
            tracks: tracks.to_vec(),
            take: None,
        });
        let poll = pad.poll();
        let active = typing.gamepad_bind(&mut output, route, &poll, at);
        typing.gamepad_events(&mut output, active, &mut 0, poll, Default::default(), at);
        assert!(output.error.is_none());
        audio.process(&mut [[0.; 2]; 128]);
        [0, 1, 2].map(|track| control.pressed_pitches(graph, track))
    };
    const C: u128 = 1 << 60;
    const D: u128 = 1 << 62;
    drive(&[0, 1], 1, &[]);
    assert_eq!(drive(&[0, 1], 2, &[0]), [C, C, 0]);
    // The frame that changes the route also brings a new button.
    assert_eq!(drive(&[1, 2], 3, &[0, 1]), [0, C | D, D]);
    assert_eq!(drive(&[1, 2], 4, &[1]), [0, D, D]);
    assert_eq!(drive(&[1, 2], 5, &[]), [0, 0, 0]);
}

/// GamepadInput.cs: the D-pad's left and right step the velocity by ten.
#[test]
fn f2154_gamepad_left_and_right_change_the_velocity_by_ten() {
    let (mut typing, session, mut control, _audio) = setup();
    let graph = stamp(&session);
    let mut held = HeldKeys::default();
    let mut pad = Gamepad::default();
    let mut octave = 0;
    let mut now = 0;
    let mut press = |typing: &mut super::Typing, button: Option<usize>| {
        now += 1;
        pad.sample(
            &[sample(1, std::array::from_fn(|i| Some(i) == button))],
            now,
        );
        let mut output = gamepad::Output {
            live: Some(held.on(&mut control)),
            take: None,
            notes: Vec::new(),
            error: None,
        };
        let route = Some(gamepad::Route {
            project: graph,
            live: Some(graph),
            tracks: vec![1],
            take: None,
        });
        let poll = pad.poll();
        let active = typing.gamepad_bind(&mut output, route, &poll, now);
        typing.gamepad_events(
            &mut output,
            active,
            &mut octave,
            poll,
            Default::default(),
            now,
        );
        typing.velocity
    };
    assert_eq!(press(&mut typing, None), 100);
    let right = 11;
    let left = 10;
    for (button, velocity) in [(left, 90), (left, 80), (right, 90)] {
        assert_eq!(press(&mut typing, Some(button)), velocity);
        assert_eq!(press(&mut typing, None), velocity);
    }
    assert_eq!(octave, 0);
}
