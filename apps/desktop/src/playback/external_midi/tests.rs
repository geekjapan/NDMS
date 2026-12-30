// SPDX-License-Identifier: AGPL-3.0-only

use super::super::stamp;
use super::*;
use eframe::egui::Context;
use ndms_engine::{LiveMidiEvent, MidiEventKind, MidiWireEvent, NodeId};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ExternalMidiDestination};
use serde_json::json;
use std::{
    thread,
    time::{Duration, Instant},
};

fn session() -> ProjectSession {
    let track = |uid: &str, channel: u8, pitch: u8| {
        json!({
            "type":1, "armed":true, "name":"Virtual",
            "instrument":{"kind":19, "externalMidi":{"outputUid":uid,"channel":channel}},
            "midiClips":[{"startBeat":0,"lengthBeats":16,"notes":[
                {"pitch":pitch,"start":0,"length":15,"velocity":1.0}]}],
            "sessionSlots":[{"scene":0,"lengthBeats":8,"notes":[
                {"pitch":pitch+1,"start":0,"length":7,"velocity":1.0}]}]
        })
    };
    let mut role = track("2", 16, 62);
    role["instrument"]["externalMidi"]["roleId"] = json!("r");
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},"sceneCount":2,"session":{"launchQuant":0},
            "midiOutputRoles":[{"id":"r","name":"Stage","outputUid":"-7","outputName":"Twin"}],
            "tracks":[track("2",3,60),role,track("21",6,64)]
        }))
        .unwrap();
    ProjectSession::new(doc)
}

fn inventory() -> MidiInventory {
    MidiInventory {
        backend: None,
        inputs: vec![],
        outputs: [2, -7, 21, 21, 0]
            .map(|id| MidiPortInfo {
                id,
                name: "Twin".into(),
            })
            .into(),
        error: None,
    }
}

fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_graph(playback: &mut Playback, ctx: &Context, session: &mut ProjectSession) {
    let tempo = session.playback_tempo().unwrap();
    until(|| {
        playback.tick(ctx, session, &tempo, 16., Default::default(), |_| {});
        assert!(playback.error.is_none(), "{:?}", playback.error);
        !playback.preparing
            && playback
                .snapshot
                .is_some_and(|s| s.stamp == stamp(session) && s.playing == playback.playing)
    });
}

#[test]
fn local_outputs_play_and_record_without_mcp_and_remain_silent_during_export() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    for id in [2, -7, 21, 0] {
        playback.set_midi_output_enabled(&session, Some(&inventory()), id, true);
    }
    assert!(!playback.midi_output_status(&session, 21, 2).enabled);
    playback
        .prepare_test_output(&ctx, &session, Some(0.))
        .unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    until(|| log.lock().unwrap().len() >= 2);
    let mut first = log.lock().unwrap().clone();
    first.sort_unstable();
    assert_eq!(first, [(-7, 0x209f_3e7f), (2, 0x2092_3c7f)]);
    let plan = playback.plan_arrangement_rolling(&session, None).unwrap();
    let mut take = playback
        .arm_arrangement_rolling(&plan, Some(NodeId::Master), false)
        .unwrap()
        .bus
        .unwrap();
    until(|| plan.clock.rolling_anchor().is_some() && take.available_frames() > 0);
    let live = LiveMidiEvent::new(MidiWireEvent {
        track: 0,
        role: 0,
        channel: 0,
        frame_offset: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 999,
            pitch: 68,
            velocity: 1.,
        },
    });
    playback
        .output
        .as_mut()
        .unwrap()
        .control()
        .enqueue_live_midi(stamp(&session), &[live])
        .unwrap();
    until(|| log.lock().unwrap().contains(&(2, 0x2092_447f)));
    assert!(take.read(&mut [[0.; 2]; 128]) > 0);
    assert_eq!(take.dropped_frames(), 0);
    take.seal();
    drop(take);
    playback.finish_arrangement_rolling();
    // Leave both destinations live while the offline graph renders the same onsets.
    assert!(playback.playing);
    let before = log.lock().unwrap().clone();
    assert_eq!(before.len(), 3);
    let folder = tempfile::tempdir().unwrap();
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let report = ndms_export::export_mix(
        session.document(),
        &folder.path().join("export.wav"),
        &ndms_export::ExportOptions {
            range: Some(0..1024),
            ..Default::default()
        },
        &cancelled,
    )
    .unwrap();
    assert_eq!(report.frames, 1024);
    assert!(ndms_export::freeze_track(session.document(), 0, 1024, 48_000, &cancelled).is_err());
    assert_eq!(*log.lock().unwrap(), before);
    playback.stop();
    until(|| log.lock().unwrap().len() >= 6);
    playback.replace_project();
    let sent = log.lock().unwrap().clone();
    assert_eq!(sent.len(), 6);
    for release in [(2, 0x2082_3c00), (2, 0x2082_4400), (-7, 0x208f_3e00)] {
        assert!(sent.contains(&release), "{sent:x?}");
    }
    assert!(!playback.midi_output_status(&session, 2, 0).enabled);
}

#[test]
fn session_clip_stop_and_mcp_revocation_leave_the_local_destination_independent() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    playback.set_midi_output_enabled(&session, Some(&inventory()), 2, true);
    playback.allow_external_midi(Some((session.stamp().generation, 2)));
    playback.prepare_test_output(&ctx, &session, None).unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    playback.allow_external_midi(None);
    let track = session.track_id(0).unwrap();
    playback
        .studio_action(
            &session,
            crate::studio::StudioPlayback::LaunchSlot { track, scene: 0 },
        )
        .unwrap();
    until(|| log.lock().unwrap().contains(&(2, 0x2092_3d7f)));
    playback
        .studio_action(&session, crate::studio::StudioPlayback::StopSlot(track))
        .unwrap();
    until(|| log.lock().unwrap().contains(&(2, 0x2082_3d00)));
    playback.stop();
    assert!(log.lock().unwrap().iter().all(|(port, _)| *port == 2));
}

#[test]
fn switching_and_undo_release_only_on_the_previous_port_and_saved_routes_require_consent() {
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    let route = |p: &mut Playback, s: &ProjectSession| {
        let mut graph = Renderer::prepare(s.document(), 48_000).unwrap();
        p.external_midi
            .attach(s, &mut graph, None, Duration::ZERO)
            .unwrap();
        p.external_midi.playing(true);
        graph.process(&mut [[0.; 2]; 128]);
        graph
    };
    drop(route(&mut playback, &session));
    assert!(log.lock().unwrap().is_empty());
    for id in [2, -7] {
        playback.set_midi_output_enabled(&session, Some(&inventory()), id, true);
    }
    drop(route(&mut playback, &session));
    until(|| log.lock().unwrap().len() == 2);
    let track = session.track_id(0).unwrap();
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetExternalMidi {
                track,
                destination: ExternalMidiDestination::Port {
                    uid: "-7".into(),
                    name: "Twin".into(),
                    channel: 4,
                },
            }],
        )
        .unwrap();
    drop(route(&mut playback, &session));
    until(|| {
        let words = log.lock().unwrap();
        words.contains(&(2, 0x2082_3c00)) && words.contains(&(-7, 0x2093_3c7f))
    });
    session.undo(session.stamp()).unwrap();
    drop(route(&mut playback, &session));
    until(|| log.lock().unwrap().contains(&(-7, 0x2083_3c00)));
    playback.set_midi_output_enabled(&session, None, -7, false);
    let before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(id, _)| *id == -7)
        .count();
    session.redo(session.stamp()).unwrap();
    drop(route(&mut playback, &session));
    playback.replace_project();
    let words = log.lock().unwrap();
    assert_eq!(words.iter().filter(|(id, _)| *id == -7).count(), before);
    assert!(!words.contains(&(2, 0x2083_3c00)));
}

#[test]
fn mcp_external_midi_routes_only_the_exact_selected_output() {
    let manifest = json!({
        "tracks": [
            {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"synth", "outputUid":"4","channel":0}}},
            {"type":1, "instrument":{"kind":19, "externalMidi":{"outputUid":"15", "channel":4}}},
            {"type":1, "instrument":{"kind":19, "externalMidi":{"outputUid":"4", "outputName":"Same name"}}},
            {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"missing", "outputUid":"15"}}},
            {"type":1, "instrument":{"kind":19, "bypassed":true, "externalMidi":{"outputUid":"15"}}},
            {"type":1, "instrument":{"kind":19, "externalMidi":{"roleId":"duplicate", "outputUid":"15"}}}
        ],
        "midiOutputRoles":[{"id":"synth","outputUid":"15", "outputName":"Same name"},
            {"id":"duplicate","outputUid":"15"},{"id":"Duplicate","outputUid":"15"}],
    });
    assert_eq!(
        selected_routes(&manifest, 15).collect::<Vec<_>>(),
        [(0, 0), (1, 4)]
    );
}

#[test]
fn stopped_live_preview_uses_local_approval_but_never_a_playback_only_mcp_grant() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    playback.set_midi_output_enabled(&session, Some(&inventory()), 2, true);
    playback.allow_external_midi(Some((session.stamp().generation, -7)));
    playback.prepare_test_output(&ctx, &session, None).unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    let events = [0, 1].map(|track| {
        LiveMidiEvent::new(MidiWireEvent {
            track,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 100,
                pitch: 67,
                velocity: 1.,
            },
        })
    });
    playback
        .output
        .as_mut()
        .unwrap()
        .control()
        .enqueue_live_midi(stamp(&session), &events)
        .unwrap();
    until(|| !log.lock().unwrap().is_empty());
    assert!(!playback.playing);
    playback.stop();
    until(|| log.lock().unwrap().len() >= 2);
    assert_eq!(*log.lock().unwrap(), [(2, 0x2092_437f), (2, 0x2082_4300)]);
}

#[test]
fn muting_and_deleting_release_the_external_note_on_the_silent_clock() {
    for delete in [false, true] {
        let ctx = Context::default();
        let mut session = session();
        let mut playback = Playback::default();
        let log = playback.capture_external_midi();
        playback.set_midi_output_enabled(&session, Some(&inventory()), 2, true);
        playback
            .prepare_test_output(&ctx, &session, Some(0.))
            .unwrap();
        wait_for_graph(&mut playback, &ctx, &mut session);
        until(|| !log.lock().unwrap().is_empty());
        let track = session.track_id(0).unwrap();
        let edit = if delete {
            Command::DeleteTrack { track }
        } else {
            Command::SetMute { track, value: true }
        };
        session.apply_manual(session.stamp(), &[edit]).unwrap();
        playback.update_graph(&ctx, &session);
        wait_for_graph(&mut playback, &ctx, &mut session);
        until(|| log.lock().unwrap().len() >= 2);
        playback.stop();
        assert_eq!(*log.lock().unwrap(), [(2, 0x2092_3c7f), (2, 0x2082_3c00)]);
    }
}

#[test]
fn hosted_attachment_keeps_sending_after_the_previous_audio_span() {
    let session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    playback.set_midi_output_enabled(&session, Some(&inventory()), 2, true);
    let mut first = Renderer::prepare(session.document(), 48_000).unwrap();
    playback
        .external_midi
        .attach(&session, &mut first, None, Duration::ZERO)
        .unwrap();
    playback.external_midi.playing(true);
    first.process(&mut [[0.; 2]; 128]);
    until(|| !log.lock().unwrap().is_empty());

    let mut next = Renderer::prepare(session.document(), 48_000).unwrap();
    playback.external_midi.inherit_clock(&mut next);
    assert!(next.continue_hosted_attach_from(&mut first, true));
    next.process(&mut [[0.; 2]; 128]);
    next.queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
        track: 0,
        role: 0,
        channel: 0,
        frame_offset: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 80,
            pitch: 70,
            velocity: 1.,
        },
    })])
    .unwrap();
    next.process(&mut [[0.; 2]; 128]);
    until(|| log.lock().unwrap().contains(&(2, 0x2092_467f)));
    playback.stop();
    until(|| log.lock().unwrap().len() >= 4);
    assert_eq!(
        *log.lock().unwrap(),
        [
            (2, 0x2092_3c7f),
            (2, 0x2092_467f),
            (2, 0x2082_3c00),
            (2, 0x2082_4600)
        ]
    );
}

#[test]
fn routing_mute_keeps_the_other_port_playing_without_retriggering() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    for id in [2, -7] {
        playback.set_midi_output_enabled(&session, Some(&inventory()), id, true);
    }
    playback
        .prepare_test_output(&ctx, &session, Some(0.))
        .unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    until(|| log.lock().unwrap().len() == 2);
    let track = session.track_id(0).unwrap();
    session
        .apply_manual(session.stamp(), &[Command::SetMute { track, value: true }])
        .unwrap();
    playback.update_graph_for_change(&ctx, &session, super::super::GraphChange::Edit);
    wait_for_graph(&mut playback, &ctx, &mut session);
    until(|| log.lock().unwrap().contains(&(2, 0x2082_3c00)));
    let mut words = log.lock().unwrap().clone();
    words.sort_unstable();
    assert_eq!(
        words,
        [(-7, 0x209f_3e7f), (2, 0x2082_3c00), (2, 0x2092_3c7f)]
    );
    playback.stop();
    until(|| log.lock().unwrap().contains(&(-7, 0x208f_3e00)));
    assert_eq!(log.lock().unwrap().len(), 4);
}

#[test]
fn editing_a_destination_and_undoing_it_leave_the_other_track_sounding() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    for id in [2, -7] {
        playback.set_midi_output_enabled(&session, Some(&inventory()), id, true);
    }
    playback
        .prepare_test_output(&ctx, &session, Some(0.))
        .unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    until(|| log.lock().unwrap().len() == 2);
    let track = session.track_id(0).unwrap();
    let destination = ExternalMidiDestination::Port {
        uid: "-7".into(),
        name: "Twin".into(),
        channel: 4,
    };
    let mut expected_off = (2, 0x2082_3c00);
    for (step, (port, channel)) in [(-7, 3u32), (2, 2), (-7, 3)].into_iter().enumerate() {
        let before = super::super::RoutingEdit::before(&session);
        match step {
            0 => session
                .apply_manual(
                    session.stamp(),
                    &[Command::SetExternalMidi {
                        track,
                        destination: destination.clone(),
                    }],
                )
                .unwrap(),
            1 => session.undo(session.stamp()).unwrap(),
            _ => session.redo(session.stamp()).unwrap(),
        };
        let change = crate::Desktop::classify_edit(Some(before), &session);
        playback.update_graph_for_change(&ctx, &session, change);
        wait_for_graph(&mut playback, &ctx, &mut session);
        until(|| log.lock().unwrap().contains(&expected_off));
        let pitch = 72 + step as u8;
        let live = LiveMidiEvent::new(MidiWireEvent {
            track: 0,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 500 + step as u64,
                pitch,
                velocity: 1.,
            },
        });
        playback
            .output
            .as_mut()
            .unwrap()
            .control()
            .enqueue_live_midi(stamp(&session), &[live])
            .unwrap();
        let data = (channel << 16) | (u32::from(pitch) << 8);
        until(|| log.lock().unwrap().contains(&(port, 0x2090_007f | data)));
        expected_off = (port, 0x2080_0000 | data);
        let words = log.lock().unwrap().clone();
        assert!(
            !words.contains(&(-7, 0x208f_3e00)),
            "unexpected release {words:x?}"
        );
        assert_eq!(words.len(), 4 + 2 * step, "unexpected replay {words:x?}");
    }
    playback.stop();
    until(|| {
        let words = log.lock().unwrap();
        words.contains(&expected_off) && words.contains(&(-7, 0x208f_3e00))
    });
    assert_eq!(log.lock().unwrap().len(), 10);
}

#[test]
fn f2269_withdrawing_one_mcp_output_only_releases_its_own_notes() {
    let ctx = Context::default();
    let mut session = session();
    let generation = session.stamp().generation;
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    playback.allow_external_midi([(generation, 2), (generation, -7)]);
    playback
        .prepare_test_output(&ctx, &session, Some(0.))
        .unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    until(|| log.lock().unwrap().len() >= 2);
    let mut notes = log.lock().unwrap().clone();
    notes.sort_unstable();
    assert_eq!(notes, [(-7, 0x209f_3e7f), (2, 0x2092_3c7f)]);
    playback.allow_external_midi([(generation, -7)]);
    until(|| log.lock().unwrap().contains(&(2, 0x2082_3c00)));
    assert!(!playback.midi_output_status(&session, 2, 0).shared);
    assert!(playback.midi_output_status(&session, -7, 1).shared);
    assert!(!log.lock().unwrap().contains(&(-7, 0x208f_3e00)));
    playback.allow_external_midi(None);
    until(|| log.lock().unwrap().contains(&(-7, 0x208f_3e00)));
    playback.stop();
}

#[test]
fn enabling_an_external_midi_output_after_opening_audio_reconnects_without_a_stale_stamp() {
    let ctx = Context::default();
    let mut session = session();
    let mut playback = Playback::default();
    let log = playback.capture_external_midi();
    playback.prepare_test_output(&ctx, &session, None).unwrap();
    wait_for_graph(&mut playback, &ctx, &mut session);
    assert!(log.lock().unwrap().is_empty());

    playback.set_midi_output_enabled(&session, Some(&inventory()), 2, true);
    assert!(playback.external_midi.graph_dirty);
    wait_for_graph(&mut playback, &ctx, &mut session);
    assert!(!playback.external_midi.graph_dirty);

    let live = LiveMidiEvent::new(MidiWireEvent {
        track: 0,
        role: 0,
        channel: 0,
        frame_offset: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 700,
            pitch: 60,
            velocity: 1.0,
        },
    });
    playback
        .output
        .as_mut()
        .unwrap()
        .control()
        .enqueue_live_midi(stamp(&session), &[live])
        .unwrap();
    until(|| log.lock().unwrap().contains(&(2, 0x2092_3c7f)));
    playback.stop();
}
