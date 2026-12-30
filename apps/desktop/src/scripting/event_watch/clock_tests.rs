// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::Renderer;
use ndms_realtime::{GraphStamp, connect};

#[test]
fn listener_clock_follows_the_playing_scene_at_its_effective_phase() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 1,
                "transport": {"bpm": 120},
                "session": {"launchQuant": 0.5, "scenes": [
                    {"index": 0, "tempo": 90, "sigNum": 3, "sigDen": 8}
                ]},
                "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 4, "notes": []}
                ]}]
            }))
            .unwrap(),
    );
    let specs = ["bar", "beat", "tempo"].map(|event| ListenerSpec {
        event: event.into(),
        filter: Default::default(),
        on_stop: Default::default(),
    });
    let mut watch = Playback::new(&session, &specs).unwrap();
    let stamp = GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let rate = 48_000_u32;
    let (mut control, mut audio) =
        connect(Renderer::prepare(session.document(), rate).unwrap(), stamp);
    let mut poll = |snapshot: ndms_realtime::Snapshot| {
        let mut events = Vec::new();
        let session_clock = snapshot.active_scene.is_some().then_some(&snapshot);
        watch.tick(snapshot.playing, 2.0, session_clock, |event, payload| {
            events.push((event.to_owned(), payload));
        });
        events
    };

    control.seek(rate.into());
    control.play();
    audio.process(&mut []);
    poll(control.snapshot());
    control.queue_scene(stamp, 0).unwrap();
    audio.process(&mut [[0.0; 2]; 1]);
    let snapshot = control.snapshot();
    assert_eq!(snapshot.active_scene, Some(0));
    // The scene's 90 BPM puts one second on the fourth eighth: reference Transport.h 47-59.
    assert_eq!(
        poll(snapshot),
        [
            ("bar".into(), json!({"bar": 2, "beat": 1})),
            ("beat".into(), json!({"bar": 2, "beat": 1})),
            ("tempo".into(), json!({"bpm": 90.0})),
        ],
    );
    for beat in [2, 3] {
        audio.process(&mut [[0.0; 2]; 16_000]);
        assert_eq!(
            poll(control.snapshot()),
            [("beat".into(), json!({"bar": 2, "beat": beat}))],
        );
    }
    audio.process(&mut [[0.0; 2]; 16_000]);
    assert_eq!(
        poll(control.snapshot()),
        [
            ("bar".into(), json!({"bar": 3, "beat": 1})),
            ("beat".into(), json!({"bar": 3, "beat": 1})),
        ],
    );
}

#[test]
fn listener_clock_keeps_the_authored_meter_and_reports_manual_tempo() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "sceneCount": 1,
                "transport": {"bpm": 120, "meterMarkers": [
                    {"bar": 0, "numerator": 4, "denominator": 4},
                    {"bar": 1, "numerator": 3, "denominator": 8}
                ]},
                "master": {"automation": [{"target": 6, "points": [
                    {"beat": 0, "value": 100}, {"beat": 4, "value": 120}
                ]}]},
                "session": {"launchQuant": 0.01, "scenes": [
                    {"index": 0, "sigNum": 7, "sigDen": 4}
                ]},
                "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                    {"scene": 0, "lengthBeats": 8, "notes": []}
                ]}]
            }))
            .unwrap(),
    );
    let specs = ["bar", "beat", "tempo"].map(|event| ListenerSpec {
        event: event.into(),
        filter: Default::default(),
        on_stop: Default::default(),
    });
    let mut watch = Playback::new(&session, &specs).unwrap();
    let mut poll = |position, clock: Option<&Snapshot>| {
        let mut events = Vec::new();
        watch.tick(true, position, clock, |event, payload| {
            events.push((event.to_owned(), payload));
        });
        events
    };
    poll(0.0, None);
    let events = poll(2.0, None);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], ("beat".into(), json!({"bar": 1, "beat": 3})));
    assert_eq!(events[1].0, "tempo");
    // The tempo that plays: the table interval at beat 2 (TempoMap.h:195, EventHub.cs:107).
    assert!((events[1].1["bpm"].as_f64().unwrap() - 110.01953009423617).abs() < 1e-9);
    session
        .apply_with_manual_tempo(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 137.0 }],
        )
        .unwrap();
    let document = session.playback_document().unwrap();
    let stamp = GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let (mut control, mut audio) = connect(Renderer::prepare(&document, 48_000).unwrap(), stamp);
    control.play();
    control.queue_scene(stamp, 0).unwrap();
    let mut buffer = [[0.0; 2]; 1024];
    for _ in 0..93 {
        audio.process(&mut buffer);
    }
    let snapshot = control.snapshot();
    assert_eq!(snapshot.active_scene, Some(0));
    assert_eq!(snapshot.session_meter.unwrap().numerator, 7);
    assert!((4.5..5.0).contains(&snapshot.session_beat));
    assert_eq!(
        poll(0.0, Some(&snapshot)),
        [
            ("bar".into(), json!({"bar": 2, "beat": 2})),
            ("beat".into(), json!({"bar": 2, "beat": 2})),
            ("tempo".into(), json!({"bpm": 137.0})),
        ],
    );
}
