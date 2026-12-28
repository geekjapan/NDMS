// SPDX-License-Identifier: AGPL-3.0-only

use ndms_io::gamepad::{Gamepad, Sample};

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
    let route = || {
        Some(gamepad::Route {
            project: graph,
            live: Some(gamepad::LiveRoute {
                graph,
                tracks: vec![1],
            }),
            take: None,
        })
    };
    let mut drive = |typing: &mut super::Typing, control: &mut _, pad: &Gamepad, now| {
        let mut output = gamepad::Output {
            control: Some(control),
            take: None,
            notes: Vec::new(),
            error: None,
        };
        let poll = pad.poll();
        let active = typing.gamepad_bind(&mut output, route(), false, &poll, now);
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

    drive(&mut typing, &mut control, &pad, 1);
    typing.key(Some(&mut control), LOCAL, 0, true).unwrap();
    pad.sample(&[sample(1, std::array::from_fn(|button| button < 8))], 2);
    drive(&mut typing, &mut control, &pad, 2);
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
    drive(&mut typing, &mut control, &pad, 300);
    audio.process(&mut frames);
    assert_eq!(control.pressed_pitches(graph, 1), 1 << 60);
    typing.key(Some(&mut control), LOCAL, 0, false).unwrap();
    audio.process(&mut frames);
    assert_eq!(control.pressed_pitches(graph, 1), 0);
}
