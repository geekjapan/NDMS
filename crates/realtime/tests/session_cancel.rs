// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, SessionEventKind, SessionOutcome, connect};
use serde_json::json;

#[test]
fn canceling_one_frame_before_the_bar_preserves_the_clip_tempo_and_follow() {
    const RATE: u32 = 48_000;
    const BAR: u64 = 96_000;
    // The candidate scene's 90 BPM puts the bar on beat 3 (Transport.h 47-59). The follow stays due
    // on beat 8 (EngineSessionScenes.cpp 423).
    const FOLLOW: u64 = BAR + 5 * 32_000;
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 3,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 4, "scenes": [
                {"index": 0},
                {"index": 1, "tempo": 90, "follow": true, "followBeats": 4},
                {"index": 2, "tempo": 150}
            ]},
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 1, "notes": [{"pitch": 48, "length": 0.5}]},
                {"scene": 1, "lengthBeats": 1, "notes": [{"pitch": 60, "length": 0.5}]},
                {"scene": 2, "lengthBeats": 1, "notes": [{"pitch": 72, "length": 0.5}]}
            ]}]
        }))
        .unwrap();
    let start = || {
        let (mut control, mut audio) = connect(Renderer::prepare(&document, RATE).unwrap(), stamp);
        control.play();
        control.queue_scene(stamp, 0).unwrap();
        audio.process(&mut [[0.0; 2]; 1]);
        assert_eq!(control.snapshot().active_scene, Some(0));
        assert_eq!(control.snapshot().session_bpm, 120.0);
        control.poll_session_receipt().unwrap();
        while control.poll_session_event().is_some() {}
        (control, audio)
    };
    let (mut canceled, mut canceled_audio) = start();
    let (untouched, mut untouched_audio) = start();
    let (mut queued, mut queued_audio) = start();
    for control in [&mut canceled, &mut queued] {
        control.queue_scene(stamp, 1).unwrap();
    }

    let mut actual = [[0.0; 2]; 512];
    let mut expected = actual;
    let mut witness = actual;
    let mut frame = 1;
    while frame < BAR - 1 {
        let count = actual.len().min((BAR - 1 - frame) as usize);
        canceled_audio.process(&mut actual[..count]);
        untouched_audio.process(&mut expected[..count]);
        queued_audio.process(&mut witness[..count]);
        assert_eq!(actual[..count], expected[..count]);
        assert_eq!(witness[..count], expected[..count]);
        frame += count as u64;
    }
    let pending = canceled.snapshot();
    assert_eq!(pending.position, BAR - 1);
    assert_eq!(pending.pending_scene, Some(1));
    assert_eq!(pending.pending_scene_frame, Some(BAR));
    assert_eq!(
        canceled.poll_session_receipt().unwrap().outcome,
        SessionOutcome::Queued {
            scene: 1,
            frame: BAR
        },
    );
    let request = canceled.cancel_scene_if_pending(stamp, 1).unwrap();

    let mut heard_clip = false;
    while frame < FOLLOW + 512 {
        let count = actual.len().min((FOLLOW + 512 - frame) as usize);
        canceled_audio.process(&mut actual[..count]);
        untouched_audio.process(&mut expected[..count]);
        queued_audio.process(&mut witness[..count]);
        assert_eq!(actual[..count], expected[..count]);
        heard_clip |= actual[..count]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-4);
        let snapshot = canceled.snapshot();
        assert_eq!(snapshot.pending_scene, None);
        assert_eq!(snapshot.active_scene, Some(0));
        assert_eq!(snapshot.session_bpm, 120.0);
        frame += count as u64;
    }
    let receipt = canceled.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Canceled { was_pending: true }
    );
    assert!(canceled.poll_session_event().is_none());
    assert!(heard_clip);
    assert_eq!(untouched.snapshot().active_scene, Some(0));
    assert_eq!(queued.snapshot().active_scene, Some(2));
    assert_eq!(queued.snapshot().session_bpm, 150.0);
    let witnessed_launches =
        std::iter::from_fn(|| queued.poll_session_event()).filter_map(|event| match event.kind {
            SessionEventKind::Transition(transition) if transition.started => {
                Some((transition.scene, transition.frame))
            }
            _ => None,
        });
    assert!(witnessed_launches.eq([(1, BAR), (2, FOLLOW)]));
}
