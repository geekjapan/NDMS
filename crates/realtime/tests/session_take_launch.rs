// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{Renderer, SceneError};
use ndms_project::ProjectDocument;
use ndms_realtime::{GraphStamp, PublishError, SessionEventKind, SessionOutcome, connect};
use serde_json::json;

#[test]
fn newly_recorded_slot_relaunches_now_and_follows_at_its_own_quantum() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm":120},
            "session": {"launchQuant":4},
            "tracks": [{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
            },{
                "type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":1,"lengthBeats":4,"notes":[]}]
            }]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    let mut block = [[0.0; 2]; 128];
    control.play();
    audio.process(&mut block);

    let launch = control.queue_slot_immediate(stamp, 0, 0).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, launch);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            frame: 128
        }
    );

    let follow = control.queue_landing_scene(stamp, 1, Some(8.0)).unwrap();
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, follow);
    assert_eq!(
        receipt.outcome,
        SessionOutcome::Queued {
            scene: 1,
            frame: 192_000
        }
    );
    while control.snapshot().position < 192_000 {
        audio.process(&mut block);
    }
    assert_eq!(control.snapshot().pending_scene, Some(1));
    audio.process(&mut block);
    assert_eq!(control.snapshot().active_scene, Some(1));
    assert_eq!(control.snapshot().pending_scene, None);
}

#[test]
fn retake_boundary_stops_at_the_next_quantum_that_the_callback_reaches() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "transport": {"bpm":120},
            "session": {"launchQuant":4},
            "tracks": [{
                "type":1,"armed":true,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]
            }]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    // A request that arrives after a quantum waits for the next one and is never refused
    // (Nota ea4778c2, SessionPlayer.cpp 41-73).
    for (name, callback_frame, boundary) in [
        ("on time", 95_992, 96_000),
        ("cancel", 95_992, 96_000),
        ("late", 96_008, 192_000),
    ] {
        let (mut control, mut callback) =
            connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
        control.seek(callback_frame - 8);
        control.play();
        callback.process(&mut []);
        control.queue_slot_immediate(stamp, 0, 0).unwrap();
        callback.process(&mut [[0.0; 2]; 8]);
        assert_eq!(control.snapshot().position, callback_frame);
        assert!(control.snapshot().session_slots_active);
        while control.poll_session_receipt().is_some() {}
        while control.poll_session_event().is_some() {}

        let request = control.queue_recording_boundary(stamp, 0, 1, true).unwrap();
        if name == "cancel" {
            control.cancel_slot_if_pending(stamp, 0, 1).unwrap();
        }
        assert!(control.recording_boundary_outcome(request).is_none());
        callback.process(&mut [[0.0; 2]; 16]);
        assert_eq!(control.poll_session_receipt().unwrap().id, request);
        let outcome = SessionOutcome::SlotQueued {
            track: 0,
            scene: 1,
            frame: boundary,
        };
        assert_eq!(
            control.recording_boundary_outcome(request),
            Some(outcome),
            "{name}"
        );
        while control.snapshot().position < boundary {
            callback.process(&mut [[0.0; 2]; 128]);
        }
        callback.process(&mut [[0.0; 2]; 128]);
        let audible_stop = std::iter::from_fn(|| control.poll_session_event()).find_map(|event| {
            match event.kind {
                SessionEventKind::Transition(change) if !change.started && change.scene == 0 => {
                    Some(change.frame)
                }
                _ => None,
            }
        });
        assert_eq!(
            audible_stop,
            (name != "cancel").then_some(boundary),
            "{name}"
        );
        assert_eq!(
            control.snapshot().session_slots_active,
            name == "cancel",
            "{name}"
        );
    }
}

#[test]
fn f0152_armed_audio_tracks_can_retry_before_the_first_clip_is_recorded() {
    let project = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "sceneCount":2, "transport":{"bpm":120}, "session":{"launchQuant":1},
        "tracks":[{"type":0,"armed":true},{"type":0,"armed":true}]
    })).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut callback) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    control.play();
    callback.process(&mut [[0.; 2]; 128]);
    let request = control
        .queue_recording_boundaries(stamp, &[(0, 0), (1, 1)], true)
        .unwrap();
    callback.process(&mut [[0.; 2]; 128]);
    assert_eq!(control.poll_session_receipt().unwrap().id, request);
    assert_eq!(
        control.recording_boundary_outcome(request),
        Some(SessionOutcome::SlotGroupQueued { frame: 24_000 })
    );
}

#[test]
fn f0152_recording_lanes_share_one_receipt_and_never_stop_a_partial_group() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":3,"transport":{"bpm":120},"session":{"launchQuant":1},
            "tracks":vec![json!({"type":1,"instrument":{"kind":0},
                "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]} ); 17]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    for mode in ["quantized", "immediate", "invalid", "cancel"] {
        let (mut control, mut callback) =
            connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
        control.seek(23_984);
        control.play();
        control.queue_scene(stamp, 0).unwrap();
        callback.process(&mut [[0.; 2]; 24]);
        assert!(control.snapshot().session_slots_active);
        while control.poll_session_receipt().is_some() {}
        while control.poll_session_event().is_some() {}
        let mut slots: Vec<_> = (0..16).map(|i| (i, 1 + i % 2)).collect();
        if mode == "invalid" {
            slots[15].1 = 3;
        }
        // The callback plays from 24,008, just past the quantum at 24,000. Nota ea4778c2,
        // SessionPlayer.cpp 41-73, launches such a request on the next one and never refuses it.
        let quantized = mode != "immediate";
        let frame = if quantized { 48_000 } else { 24_008 };
        let request = control
            .queue_recording_boundaries(stamp, &slots, quantized)
            .unwrap();
        if mode == "cancel" {
            control.cancel_recording_boundaries(stamp, &slots).unwrap();
        }
        while control.snapshot().position < 48_008 {
            callback.process(&mut [[0.; 2]; 128]);
        }
        assert_eq!(control.poll_session_receipt().unwrap().id, request);
        let outcome = control.recording_boundary_outcome(request).unwrap();
        let mut stops: Vec<_> = std::iter::from_fn(|| control.poll_session_event())
            .filter_map(|event| match event.kind {
                SessionEventKind::Transition(change) if !change.started => {
                    Some((change.track, change.frame))
                }
                _ => None,
            })
            .collect();
        stops.sort_unstable();
        if mode == "invalid" {
            assert!(
                matches!(outcome, SessionOutcome::Rejected(_)),
                "{mode}: {outcome:?}"
            );
        } else {
            assert_eq!(outcome, SessionOutcome::SlotGroupQueued { frame });
        }
        if matches!(mode, "immediate" | "quantized") {
            assert_eq!(stops, (0..16).map(|i| (i, frame)).collect::<Vec<_>>());
        } else {
            assert!(stops.is_empty(), "{mode}: {stops:?}");
        }
        assert!(control.snapshot().session_slots_active);
    }
}

#[test]
fn f0885_lanes_that_join_together_each_get_their_own_launch_outcome() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"transport":{"bpm":120},"session":{"launchQuant":1},
            "tracks":vec![json!({"type":1,"armed":true,"instrument":{"kind":0}}); 3]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut callback) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    control.play();
    callback.process(&mut [[0.; 2]; 128]);
    let requests: Vec<_> = (0..3)
        .map(|track| {
            control
                .queue_recording_boundary(stamp, track, 1, track != 1)
                .unwrap()
        })
        .collect();
    assert!(
        requests
            .iter()
            .all(|id| control.recording_boundary_outcome(*id).is_none())
    );
    assert!(control.recording_blocks_hosted_attach());
    callback.process(&mut [[0.; 2]; 128]);
    while control.poll_session_receipt().is_some() {}
    assert!(!control.recording_blocks_hosted_attach());
    let outcomes = requests
        .iter()
        .map(|id| control.recording_boundary_outcome(*id).unwrap());
    assert_eq!(
        outcomes.collect::<Vec<_>>(),
        [24_000, 128, 24_000]
            .into_iter()
            .enumerate()
            .map(|(track, frame)| SessionOutcome::SlotQueued {
                track,
                scene: 1,
                frame
            })
            .collect::<Vec<_>>()
    );
}

#[test]
fn hosted_attach_resumes_after_a_recording_boundary_receipt() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "tracks": [{"type": 1, "armed": true, "instrument": {"kind": 0}}]
        }))
        .unwrap();
    let renderer = || Renderer::prepare(&project, 48_000).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let mut block = [[0.0; 2]; 64];
    control.play();
    audio.process(&mut block);

    let request = control
        .queue_recording_boundary(stamp, 0, 0, false)
        .unwrap();
    assert!(matches!(
        control.request_hosted_attach(stamp),
        Err(PublishError::Recording)
    ));
    audio.process(&mut block);
    let receipt = control.poll_session_receipt().unwrap();
    assert_eq!(receipt.id, request);
    assert!(matches!(
        receipt.outcome,
        SessionOutcome::SlotQueued {
            track: 0,
            scene: 0,
            ..
        }
    ));

    let attach = control.request_hosted_attach(stamp).unwrap();
    control.publish_hosted_attach(attach, renderer()).unwrap();
    audio.process(&mut block);
    assert!(
        std::iter::from_fn(|| control.poll_session_event()).any(|event| {
            matches!(event.kind, SessionEventKind::GraphReplaced { next, .. } if next == stamp)
        })
    );
    assert_eq!(
        control.recording_boundary_outcome(request),
        Some(receipt.outcome)
    );
}

#[test]
fn hosted_attach_cannot_interrupt_a_session_pass() {
    let project = ProjectDocument::new();
    let renderer = || Renderer::prepare(&project, 48_000).unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let (mut control, mut audio) = connect(renderer(), stamp);
    let attach = control.request_hosted_attach(stamp).unwrap();
    let pass = control.start_session_pass(stamp).unwrap();

    assert!(matches!(
        control.request_hosted_attach(stamp),
        Err(PublishError::Recording)
    ));
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    assert_eq!(control.poll_session_receipt().unwrap().id, pass.id());
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::PassStarted { request, .. } if request == pass.id()
    ));
    assert!(matches!(
        control.publish_hosted_attach(attach, renderer()),
        Err(PublishError::Recording)
    ));
    audio.process(&mut block);
    assert!(control.poll_session_event().is_none());

    drop(pass);
    let attach = control.request_hosted_attach(stamp).unwrap();
    control.publish_hosted_attach(attach, renderer()).unwrap();
    audio.process(&mut block);
    assert!(matches!(
        control.poll_session_event().unwrap().kind,
        SessionEventKind::GraphReplaced { next, .. } if next == stamp
    ));
}

#[test]
fn the_snapshot_counts_the_frames_that_song_loops_take_off_the_transport() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "transport": {"bpm":120,"loopOn":true,"loopStart":0.01,"loopEnd":0.05},
            "tracks": [{"type":1,"instrument":{"kind":0}}]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    // One pass is 960 frames, from frame 240 to frame 1200.
    let (mut control, mut audio) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
    control.play();
    let mut played = 0;
    for frames in [1_000, 200, 1, 959, 3_000, 64] {
        audio.process(&mut vec![[0.0; 2]; frames]);
        played += frames as u64;
        let now = control.snapshot();
        assert_eq!(now.position + now.looped_frames, played);
        assert!(now.position <= 1_200, "{}", now.position);
        assert_eq!(now.looped_frames % 960, 0);
    }
    assert_eq!(control.snapshot().looped_frames, 5 * 960);
    // A stop moves the playhead only.
    control.stop();
    audio.process(&mut [[0.0; 2]; 64]);
    assert_eq!(control.snapshot().looped_frames, 5 * 960);
}

/// SessionPlayer.cpp:47 starts every waiting slot at the seam.
#[test]
fn a_waiting_take_starts_at_the_loop_seam_when_the_song_wraps_before_its_quantum() {
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    let playing = json!({"type":1,"armed":true,"instrument":{"kind":0},
        "sessionSlots":[{"scene":0,"lengthBeats":4,"notes":[]}]});
    // One pass is one beat at 120 BPM, or a fraction of a frame longer at 130 BPM.
    for (bpm, lap, seam) in [
        (120.0, 0, 24_000),
        (120.0, 2, 72_000),
        (130.0, 0, 22_154),
        (130.0, 2, 66_462),
    ] {
        let project = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "sceneCount": 2, "session": {"launchQuant":4},
                "transport": {"bpm":bpm,"loopOn":true,"loopStart":0,"loopEnd":1},
                "tracks": [playing, playing]
            }))
            .unwrap();
        let (mut control, mut audio) = connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
        control.play();
        for track in 0..2 {
            control.queue_slot_immediate(stamp, track, 0).unwrap();
        }
        audio.process(&mut vec![[0.0; 2]; 1_000 + lap * 24_000]);
        while control.poll_session_receipt().is_some() {}
        while control.poll_session_event().is_some() {}
        let id = control
            .queue_recording_boundaries(stamp, &[(0, 1), (1, 1)], true)
            .unwrap();
        audio.process(&mut [[0.0; 2]; 1]);
        let receipt = control.poll_session_receipt().unwrap();
        assert_eq!(
            (receipt.id, receipt.outcome),
            (id, SessionOutcome::SlotGroupQueued { frame: seam }),
            "{bpm} {lap}"
        );
        // The takes replace the playing slots on the frame that the receipt gave.
        let clock = control.snapshot();
        let wait = seam - clock.position - clock.looped_frames;
        audio.process(&mut vec![[0.0; 2]; wait as usize]);
        assert!(control.poll_session_event().is_none(), "{bpm} {lap}");
        audio.process(&mut [[0.0; 2]; 1]);
        let mut stopped = Vec::new();
        while let Some(event) = control.poll_session_event() {
            if let SessionEventKind::Transition(change) = event.kind {
                assert!(!change.started && change.scene == 0);
                stopped.push(change.track);
            }
        }
        assert_eq!(stopped, [0, 1], "{bpm} {lap}");
    }
}

/// EngineSession.cpp 538-600: the clip that a MIDI take adds to is launched on its own quantum.
#[test]
fn f2228_a_take_over_a_midi_clip_plays_it_from_the_boundary() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":2, "transport":{"bpm":120},
            "session":{"launchQuant":4},
            "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
                {"scene":1,"lengthBeats":1,"quant":0.5,"launchMode":1,"loop":true,
                 "notes":[{"pitch":60,"start":0,"length":0.5,"velocity":1}]}
            ]}]
        }))
        .unwrap();
    let stamp = GraphStamp {
        generation: 1,
        revision: 0,
    };
    // Beat 0.5 on the clip's quantum, beat 4 on the song's (when the clip uses default), or at once.
    for (clip_quant, quantized, start) in [
        (0.5, true, 12_000),
        (-1.0, true, 96_000),
        (0.5, false, 4_800),
    ] {
        let mut manifest = project.manifest().clone();
        manifest["tracks"][0]["sessionSlots"][0]["quant"] = json!(clip_quant);
        let project = project.with_manifest(manifest).unwrap();
        let (mut control, mut callback) =
            connect(Renderer::prepare(&project, 48_000).unwrap(), stamp);
        control.play();
        callback.process(&mut [[0.0; 2]; 4_800]);
        let request = control
            .queue_recording_boundary(stamp, 0, 1, quantized)
            .unwrap();
        callback.process(&mut [[0.0; 2]; 200]);
        assert_eq!(control.poll_session_receipt().unwrap().id, request);
        let outcome = control.recording_boundary_outcome(request).unwrap();
        assert_eq!(
            outcome,
            SessionOutcome::SlotQueued {
                track: 0,
                scene: 1,
                frame: start
            }
        );
        let mut heard = vec![[0.0; 2]; 110_000];
        for block in heard.chunks_mut(500) {
            callback.process(block);
        }
        let began = std::iter::from_fn(|| control.poll_session_event())
            .filter_map(|event| match event.kind {
                SessionEventKind::Transition(change) if change.started => Some(change.frame),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(began, [start]);
        assert!(control.snapshot().session_slots_active);
        // The clip's note sounds in the block after the start, and again one loop later.
        let first = (start.max(5_000) - 5_000) as usize;
        let loud = |from: usize| {
            heard[from..from + 2_000]
                .iter()
                .any(|frame| frame[0].abs() > 1e-3)
        };
        assert!(
            first < 2_000 || !loud(first - 2_000),
            "{clip_quant} {quantized}"
        );
        assert!(loud(first), "{clip_quant} {quantized}");
        if first + 26_000 < heard.len() {
            assert!(loud(first + 24_000), "{clip_quant} {quantized}");
        }
    }
}
