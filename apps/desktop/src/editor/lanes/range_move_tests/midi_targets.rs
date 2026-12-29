// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn editing_an_unnamed_cc_preserves_the_other_lanes_on_save_and_undo() {
    let before = json!([
        {"target":7,"paramIndex":3,"points":[
            {"beat":0.0,"value":0.0,"curve":0.5},
            {"beat":4.0,"value":1.0,"curve":0.0}
        ]},
        {"target":7,"paramIndex":6,"points":[{"beat":0.0,"value":0.5}],"extra":{"keep":true}},
        {"target":0,"points":[{"beat":0.0,"value":0.5}]},
        {"target":42,"points":[{"beat":0.0,"value":0.3}],"extra":{"keep":"opaque"}}
    ]);
    let mut harness = Harness::new(before.clone(), 0);
    let rect = choose_controller(&mut harness, "CC 3");
    let pos = pos2(rect.center().x, rect.bottom() - rect.height() * 0.75);
    let stamp = harness.stamp();
    assert!(!harness.session.can_undo());
    assert!(harness.pointer(pos, true, Modifiers::NONE).1.is_empty());
    let (_, commands) = harness.pointer(pos, false, Modifiers::NONE);
    harness.session.apply(stamp, &commands).unwrap();

    let manifest =
        |document: &ProjectDocument| document.manifest()["tracks"][0]["automation"].clone();
    let edited = manifest(harness.session.document());
    assert_eq!(edited[0]["points"][0], before[0]["points"][0]);
    assert_eq!(edited[0]["points"][1]["beat"], 2.0);
    assert!((edited[0]["points"][1]["value"].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(edited[0]["points"][2], before[0]["points"][1]);
    assert_eq!(&array(&edited)[1..], &array(&before)[1..]);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("controller.nota");
    ndms_storage::save_as(harness.session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(manifest(&reopened), edited);
    let timeline = MidiTimeline::prepare(
        &reopened,
        &harness.session.playback_tempo().unwrap(),
        32_768,
    )
    .unwrap();
    let mut cc = Vec::new();
    timeline.arrangement_events(0, 65_537, |event| {
        if let MidiEventKind::Controller {
            controller, value, ..
        } = event.kind
        {
            assert_eq!(controller, 3);
            cc.push((event.frame_offset, value));
        }
    });
    assert_eq!(cc.first(), Some(&(0, 0.0)));
    assert!(
        cc.iter()
            .any(|&(frame, value)| frame == 32_768 && (value - 0.75).abs() < 1e-6)
    );
    assert_eq!(cc.last(), Some(&(65_536, 1.0)));
    assert!(
        cc.iter()
            .any(|&(frame, value)| frame < 32_768 && value > 0.0 && value < 0.75)
    );

    harness.session.undo(harness.stamp()).unwrap();
    assert_eq!(manifest(harness.session.document()), before);
    assert!(!harness.session.can_undo());
}

#[test]
fn channel_pressure_creates_a_track_lane_and_schedules_pressure() {
    let mut harness = Harness::new(json!([]), 0);
    let rect = choose_controller(&mut harness, "Channel pressure");
    let pos = pos2(rect.center().x, rect.bottom() - rect.height() * 0.25);
    assert!(harness.pointer(pos, true, Modifiers::NONE).1.is_empty());
    let (_, commands) = harness.pointer(pos, false, Modifiers::NONE);
    harness.session.apply(harness.stamp(), &commands).unwrap();
    let timeline = MidiTimeline::prepare(
        harness.session.document(),
        &harness.session.playback_tempo().unwrap(),
        32_768,
    )
    .unwrap();
    let mut pressure = Vec::new();
    timeline.arrangement_events(0, 32_769, |event| {
        if let MidiEventKind::Controller {
            controller: 129,
            value,
            ..
        } = event.kind
        {
            pressure.push((event.frame_offset, value));
        }
    });
    let [(0, start), (32_768, end)] = pressure[..] else {
        panic!("{pressure:?}");
    };
    assert!(start == end && (start - 0.25).abs() < 1e-6, "{pressure:?}");
}

#[test]
fn pitch_wheel_range_drag_auditions_the_bipolar_lane_through_the_synth() {
    let mut harness = Harness::new(
        json!([{"target":7,"paramIndex":128,"points":[
            {"beat":0.0,"value":-1.0,"curve":0.0},{"beat":4.0,"value":-1.0,"curve":0.0}
        ]}]),
        0,
    );
    let rate = 32_768.0;
    let renderer = Renderer::prepare(harness.session.document(), rate).unwrap();
    let mut player = PreviewPlayer::new(&harness, renderer);
    let rect = choose_controller(&mut harness, "Pitch wheel");
    harness.select(rect);

    let powers = |player: &mut PreviewPlayer, harness: &Harness| {
        for _ in 0..12 {
            player.block(harness);
        }
        let mut sums = [(0.0, 0.0); 2];
        let mut sample = 0;
        for _ in 0..16 {
            for frame in player.block(harness) {
                for (sum, frequency) in sums.iter_mut().zip([233.08, 293.66]) {
                    let angle = std::f64::consts::TAU * frequency * f64::from(sample) / rate;
                    let (sin, cos) = angle.sin_cos();
                    sum.0 += f64::from(frame[0]) * cos;
                    sum.1 += f64::from(frame[0]) * sin;
                }
                sample += 1;
            }
        }
        sums.map(|(re, im)| re.hypot(im))
    };
    let [low, high] = powers(&mut player, &harness);
    assert!(
        low > 0.1 && low > high * 3.0,
        "pitch before drag: {low}, {high}"
    );

    let press = rect.center();
    let high = press - vec2(0.0, rect.height());
    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    harness.drag(high, Modifiers::NONE);
    let before = harness.lane(0).clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        player.control.seek_beat(2.0);
        let [low, high] = powers(&mut player, &harness);
        if high > 0.1 && high > low * 3.0 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "pitch during drag: {low}, {high}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());

    harness.escape();
    player.control.seek_beat(2.0);
    let [low, high_power] = powers(&mut player, &harness);
    assert!(
        low > 0.1 && low > high_power * 3.0,
        "pitch after cancel: {low}, {high_power}"
    );
    assert!(harness.pointer(high, false, Modifiers::NONE).1.is_empty());
    assert_eq!(harness.lane(0), &before);
}
