// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Instant;

use ndms_realtime::AudioEndpoint;
use ndms_session::{Command, DeviceKind, Stamp};
use serde_json::json;

use crate::custom_devices::{Action, Device, Review};
use crate::{Desktop, Workspace};

use super::*;

const RATE: u32 = 48_000;
const EFFECT_OLD: &str = "export default device({ process(l, r) { return [l * 2, r * 2]; } });";
const EFFECT_NEW: &str = "export default device({ process(l, r) { return [l * 4, r * 4]; } });";
const VOICE_OLD: &str = "export default device({ kind: 'instrument', voice: { process() { return [0.125, 0.125]; } } });";
const VOICE_NEW: &str =
    "export default device({ kind: 'instrument', voice: { process() { return [0.25, 0.25]; } } });";

const MIDI_OLD: &str =
    "export default device({ kind: 'midi', onNote(n) { send({ ...n, pitch: n.pitch + 4 }); } });";
const TRANSPOSE: &str =
    "export default device({ kind: 'midi', onNote(n) { send({ ...n, pitch: n.pitch + 12 }); } });";
const PITCH_VOICE: &str = "export default device({ kind: 'instrument', voice: { process() { return [note.pitch / 128 * note.gate, note.pitch / 128 * note.gate]; } } });";

struct Player {
    ctx: Context,
    app: Desktop,
    audio: AudioEndpoint,
    device: Device,
}

impl Player {
    fn new(stage: DeviceKind) -> Self {
        Self::with_earlier_effect(stage, false)
    }

    fn with_earlier_effect(stage: DeviceKind, earlier_effect: bool) -> Self {
        Self::with_voice(stage, earlier_effect, VOICE_OLD)
    }

    fn with_voice(stage: DeviceKind, earlier_effect: bool, voice: &str) -> Self {
        let approved = [DeviceKind::Instrument, stage];
        Self::with_devices(stage, earlier_effect, voice, &approved)
    }

    /// One held note, a voice that reports its pitch and a MIDI effect.
    fn with_midi_effect(approved: &[DeviceKind]) -> Self {
        Self::with_devices(DeviceKind::Midi, false, PITCH_VOICE, approved)
    }

    fn with_devices(
        stage: DeviceKind,
        earlier_effect: bool,
        voice: &str,
        approved: &[DeviceKind],
    ) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        let mut notes = vec![json!({"pitch": 60, "start": 0.0, "length": 0.5, "velocity": 1.0})];
        if stage == DeviceKind::Midi {
            notes.push(json!({"pitch": 72, "start": 0.75, "length": 0.25, "velocity": 1.0}));
        }
        if stage == DeviceKind::Instrument {
            notes.push(json!({"pitch": 62, "start": 0.016, "length": 0.5, "velocity": 1.0}));
        }
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{
                    "type": 1, "volume": 1.0, "pan": 0.0,
                    "midiClips": [{
                        "startBeat": 0.0, "lengthBeats": 1.0, "notes": notes
                    }]
                }]
            }))
            .unwrap();
        let mut workspace = Workspace::new(document, &ctx, false);
        let session = &mut workspace.session;
        let track = session.track_id(0).unwrap();
        let insert = |kind, source: &str| Command::InsertCustomDevice {
            track: Some(track),
            kind,
            index: 0,
            source: source.into(),
            samples: Vec::new(),
        };
        let mut commands = vec![insert(DeviceKind::Instrument, voice)];
        if stage == DeviceKind::Midi {
            commands.push(insert(DeviceKind::Midi, MIDI_OLD));
        }
        if stage == DeviceKind::Audio {
            if earlier_effect {
                commands.push(insert(
                    DeviceKind::Audio,
                    "export default device({ process(l, r) { return [l, r]; } });",
                ));
            }
            commands.push(insert(DeviceKind::Audio, EFFECT_OLD));
        }
        session.apply(session.stamp(), &commands).unwrap();
        let device = Device {
            stage,
            track,
            id: session.device_id(track, stage, 0).unwrap(),
        };
        app.workspace = Some(workspace);
        for &kind in approved {
            let session = &app.workspace.as_ref().unwrap().session;
            let device = Device {
                track,
                stage: kind,
                id: session.device_id(track, kind, 0).unwrap(),
            };
            let review = Review::read(session, device).unwrap();
            let stamp = session.stamp();
            assert!(matches!(
                app.apply_custom_device_action(Action::Approve { stamp, review }, &ctx),
                Ok(Some(Notice::Approved { .. }))
            ));
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let renderer = app
            .playback
            .hosted_plan(session)
            .unwrap()
            .prepare_live(
                session.document(),
                RATE,
                Some(128),
                Vec::new(),
                &AtomicBool::new(false),
            )
            .unwrap()
            .renderer;
        let target = stamp(session);
        let (control, audio) = ndms_realtime::connect(renderer, target);
        let mut output = Output::negotiate_silent()
            .open_prepared(
                Renderer::prepare(&ProjectDocument::new(), RATE).unwrap(),
                target,
            )
            .unwrap();
        // Drive the production control and callback deterministically, without a hardware clock.
        *output.control() = control;
        app.playback.output = Some(output);
        app.playback.graph_target = Some(target);
        app.playback.play_recording_test_clock();
        Self {
            app,
            ctx,
            audio,
            device,
        }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn review(&mut self, source: &str) -> Box<ReplacementReview> {
        self.review_with_samples(source, None)
    }

    fn review_with_samples(
        &mut self,
        source: &str,
        samples: Option<custom_devices::SampleSlots>,
    ) -> Box<ReplacementReview> {
        let stamp = self.session().stamp();
        let Some(Notice::ReplacementReviewed(review)) = self
            .app
            .apply_custom_device_action(
                Action::ReviewReplacement {
                    stamp,
                    device: self.device,
                    source: source.into(),
                    samples,
                },
                &self.ctx,
            )
            .unwrap()
        else {
            panic!("expected a replacement review")
        };
        assert_eq!(review.successor.source, source);
        review
    }

    fn queue(&mut self, review: Box<ReplacementReview>) {
        let notice = self
            .app
            .apply_custom_device_action(Action::ApplyReviewed(review), &self.ctx)
            .expect("replacement confirmation");
        assert!(matches!(notice, Some(Notice::ReplacementQueued(_))));
    }

    fn wait_for_publication(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while self.app.playback.hosted_install.is_none() {
            assert!(Instant::now() < deadline, "{:?}", self.app.playback.error);
            self.app.tick(&self.ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn raw_source(&self) -> String {
        Review::read(self.session(), self.device)
            .unwrap()
            .source
            .clone()
    }
}

fn frame_at(frame: [f32; 2], expected: f32) {
    assert!(
        frame
            .into_iter()
            .all(|value| (value - expected).abs() < 1e-6),
        "{frame:?} expected {expected}"
    );
}

#[test]
fn f2356_desktop_live_replacement_reviews_and_crossfades_effect_as_one_undo() {
    let mut player = Player::new(DeviceKind::Audio);
    let mut first = [[0.0; 2]; 128];
    player.audio.process(&mut first);
    let old_level = first[0][0];
    assert!(old_level > 0.0);
    let original = player.session().stamp();
    let outgoing = player
        .app
        .playback
        .reviewed_custom_source(player.session(), player.device.id)
        .unwrap()
        .snapshot();
    let obsolete_plan = player.app.playback.hosted_plan(player.session()).unwrap();
    let obsolete_document = player.session().document().clone();

    let reviewed = player.review(EFFECT_NEW);
    assert_eq!(player.raw_source(), EFFECT_OLD);
    assert_eq!(player.session().stamp(), original);
    player.queue(reviewed);
    player.wait_for_publication();
    assert_eq!(player.session().stamp(), original);
    assert!(outgoing.1.upgrade().is_some());

    let mut output = [[0.0; 2]; 512];
    player.audio.process(&mut output[..64]);
    player.app.tick(&player.ctx);
    assert_eq!(
        player.session().stamp(),
        Stamp {
            revision: original.revision + 1,
            ..original
        }
    );
    assert_eq!(player.raw_source(), EFFECT_NEW);
    assert!(outgoing.1.upgrade().is_none());
    let new_source = player
        .app
        .playback
        .reviewed_custom_source(player.session(), player.device.id)
        .unwrap()
        .snapshot();
    assert_eq!(new_source.0.source.as_deref(), Some(EFFECT_NEW));
    assert!(
        obsolete_plan
            .prepare_custom_offline(&obsolete_document, RATE)
            .is_err()
    );

    for block in output[64..].chunks_mut(64) {
        player.audio.process(block);
    }
    for (i, frame) in output.into_iter().enumerate() {
        frame_at(frame, old_level * (1.0 + i.min(480) as f32 / 480.0));
    }
    let live = player.app.playback.output.as_ref().unwrap().snapshot();
    assert!(live.playing);
    assert_eq!(live.position, 640);
    assert_eq!(live.stamp, stamp(player.session()));
    player.app.dispatch(crate::Action::Undo, &player.ctx);
    assert_eq!(player.raw_source(), EFFECT_OLD);
    assert!(new_source.1.upgrade().is_none());
    assert!(
        player
            .app
            .playback
            .reviewed_custom_source(player.session(), player.device.id)
            .is_none()
    );
    player.app.dispatch(crate::Action::Redo, &player.ctx);
    assert_eq!(player.raw_source(), EFFECT_NEW);
    assert!(
        player
            .app
            .playback
            .reviewed_custom_source(player.session(), player.device.id)
            .is_none()
    );
}

/// The transport keeps running and only the old notes end (CustomMidiEffectDsp.cpp:32-41).
#[test]
fn f2372_a_midi_effect_is_approved_or_applied_while_the_track_plays() {
    const VOICE: DeviceKind = DeviceKind::Instrument;
    const MIDI: DeviceKind = DeviceKind::Midi;
    // Approve the saved source, apply a first draft at once, or switch an approved device.
    for (approved, draft, old, new) in [
        ([VOICE].as_slice(), None, 60, 76),
        ([VOICE].as_slice(), Some(TRANSPOSE), 60, 84),
        ([VOICE, MIDI].as_slice(), Some(TRANSPOSE), 64, 84),
    ] {
        let mut player = Player::with_midi_effect(approved);
        let mut block = [[0.0; 2]; 128];
        player.audio.process(&mut block);
        let level = block[0][0] / old as f32;
        assert!(level > 0.0);
        frame_at(block[127], level * old as f32);

        let revision = player.session().stamp().revision;
        if let Some(source) = draft {
            let review = player.review(source);
            let live = approved.contains(&MIDI);
            assert_eq!(review.live(), live);
            let notice = player
                .app
                .apply_custom_device_action(Action::ApplyReviewed(review), &player.ctx)
                .unwrap();
            assert_eq!(matches!(notice, Some(Notice::ReplacementQueued(_))), live);
        } else {
            let review = Review::read(player.session(), player.device).unwrap();
            let stamp = player.session().stamp();
            player
                .app
                .apply_custom_device_action(Action::Approve { stamp, review }, &player.ctx)
                .unwrap();
        }
        assert!(player.app.playback.output.is_some() && player.app.playback.playing);

        let mut heard: Vec<f32> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut attached = false;
        let mut frames = 128;
        while !attached || frames < RATE as usize * 7 / 16 {
            player.app.tick(&player.ctx);
            let waiting = player.app.playback.pending.is_some()
                || player.app.playback.hosted_install.is_some();
            attached |= !waiting
                && !player
                    .app
                    .playback
                    .custom_permissions
                    .has_deferred_live_audio()
                && player.app.playback.custom_replacement.is_none();
            if player.app.playback.pending.is_some() {
                std::thread::sleep(Duration::from_millis(1));
                assert!(Instant::now() < deadline, "{:?}", player.app.playback.error);
                continue;
            }
            player.audio.process(&mut block);
            frames += block.len();
            for [left, _] in block {
                let pitch = (left / level).round();
                if heard.last() != Some(&pitch) {
                    heard.push(pitch);
                }
            }
        }
        assert!(player.app.playback.error.is_none());
        let snapshot = player.app.playback.output.as_ref().unwrap().snapshot();
        assert!(snapshot.playing);
        assert_eq!(snapshot.position, frames as u64);
        // The held note ends at the switch. The next one plays through the approved program.
        if heard[0] == old as f32 {
            heard.remove(0);
        }
        assert_eq!(heard, [0.0, new as f32]);
        assert_eq!(
            player.session().stamp().revision,
            revision + u64::from(draft.is_some())
        );
        assert_eq!(player.raw_source(), draft.unwrap_or(MIDI_OLD));
    }
}

#[test]
fn f2392_playback_waits_for_a_release_longer_than_ten_seconds() {
    // Nota ends a released voice only after 50 ms of silence (CustomInstrumentDsp.cpp:278-286).
    let mut player = Player::with_voice(
        DeviceKind::Instrument,
        false,
        "export default device({ kind: 'instrument', voice: { process() {
            const y = adsr(note.gate, 1, 1, 1, 24000) * 0.5;
            return [y, y];
        } } });",
    );
    let mut block = vec![[0.0; 2]; 4096];
    let mut loud = 0;
    let mut position = 0;
    loop {
        block.fill([0.0; 2]);
        player.audio.process(&mut block);
        if let Some(last) = block.iter().rposition(|frame| frame[0].abs() >= 1e-5) {
            loud = position + last;
        }
        position += block.len();
        player.app.tick(&player.ctx);
        assert!(player.app.playback.playing);
        if loud > 0 && position - loud >= RATE as usize / 4 {
            break;
        }
        assert!(position < 40 * RATE as usize, "release never finished");
    }
    assert!(
        loud > 12 * RATE as usize,
        "the release was cut after {loud} frames"
    );
}

#[test]
fn f2392_desktop_live_replacement_fades_held_voices_and_starts_new_notes() {
    let mut player = Player::new(DeviceKind::Instrument);
    let mut first = [[0.0; 2]; 128];
    player.audio.process(&mut first);
    let old_level = first[0][0];
    assert!(old_level > 0.0);
    let original = player.session().stamp();
    let reviewed = player.review(VOICE_NEW);
    player.queue(reviewed);
    player.wait_for_publication();
    let mut output = [[0.0; 2]; 512];
    player.audio.process(&mut output[..64]);
    player.app.tick(&player.ctx);
    assert_eq!(player.session().stamp().revision, original.revision + 1);
    assert_eq!(player.raw_source(), VOICE_NEW);

    for block in output[64..].chunks_mut(64) {
        player.audio.process(block);
    }
    for (i, frame) in output.into_iter().enumerate() {
        let new = if i >= 256 { 2.0 * old_level } else { 0.0 };
        frame_at(frame, new + old_level * (1.0 - i.min(480) as f32 / 480.0));
    }
    let successor = Review::read(player.session(), player.device).unwrap();
    let telemetry = player
        .app
        .playback
        .custom_review_telemetry(&successor, player.session().stamp())
        .unwrap();
    assert_eq!(telemetry.active_voices(), 1);
}

#[test]
fn f2356_desktop_live_replacement_withdraws_when_project_changes_or_approval_is_revoked() {
    for revoke in [false, true] {
        let mut player = Player::new(DeviceKind::Audio);
        let mut block = [[0.0; 2]; 64];
        player.audio.process(&mut block);
        let old_level = block[0][0];
        let reviewed = player.review(EFFECT_NEW);
        let before = player.session().stamp();
        player.queue(reviewed);
        player.wait_for_publication();
        if revoke {
            assert!(matches!(
                player.app.apply_custom_device_action(
                    Action::Revoke {
                        stamp: before,
                        device: player.device.into()
                    },
                    &player.ctx,
                ),
                Ok(Some(Notice::Revoked(_)))
            ));
        } else {
            player.app.dispatch(
                crate::Action::Commands(vec![Command::RenameTrack {
                    track: player.device.track,
                    name: "Changed".into(),
                }]),
                &player.ctx,
            );
        }
        player.audio.process(&mut block);
        assert_eq!(player.raw_source(), EFFECT_OLD);
        for frame in block {
            frame_at(frame, if revoke { 0.0 } else { old_level });
        }
        assert!(player.app.playback.custom_replacement.is_none());
        assert_eq!(
            player
                .app
                .playback
                .reviewed_custom_source(player.session(), player.device.id)
                .is_none(),
            revoke,
        );
    }
}

#[test]
fn f2356_desktop_live_replacement_rejects_a_late_worker_or_callback() {
    for published in [false, true] {
        let mut player = Player::new(DeviceKind::Audio);
        let mut block = [[0.0; 2]; 64];
        player.audio.process(&mut block);
        let level = block[0][0];
        let before = player.session().stamp();
        let review = player.review(EFFECT_NEW);
        player.queue(review);
        let queued = published.then(|| {
            player.wait_for_publication();
            player
                .app
                .playback
                .hosted_install
                .as_ref()
                .unwrap()
                .0
                .clone()
        });
        player
            .app
            .playback
            .custom_replacement
            .as_mut()
            .unwrap()
            .deadline = Instant::now();
        player.app.tick(&player.ctx);
        assert!(player.app.playback.custom_replacement.is_none());
        if let Some(receipt) = queued {
            assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Withdrawn));
        }
        player.audio.process(&mut block);
        player.app.tick(&player.ctx);
        assert_eq!(player.session().stamp(), before);
        assert_eq!(player.raw_source(), EFFECT_OLD);
        assert!(
            player
                .app
                .playback
                .reviewed_custom_source(player.session(), player.device.id)
                .is_some()
        );
        for frame in block {
            frame_at(frame, level);
        }
    }
}

#[test]
fn f2356_live_replacement_deadline_is_checked_by_the_callback_not_the_next_ui_frame() {
    for late_callback in [false, true] {
        let mut player = Player::new(DeviceKind::Audio);
        let mut block = [[0.0; 2]; 64];
        player.audio.process(&mut block);
        let before = player.session().stamp();
        let first = block[0];
        let review = player.review(EFFECT_NEW);
        player.queue(review);
        if late_callback {
            let request = &mut player.app.playback.pending.as_mut().unwrap().hosted_attach;
            *request = Some(request.take().unwrap().with_deadline(Instant::now()));
        }
        player.wait_for_publication();
        player.audio.process(&mut block);
        let outcome = player
            .app
            .playback
            .hosted_install
            .as_ref()
            .unwrap()
            .0
            .outcome();
        player
            .app
            .playback
            .custom_replacement
            .as_mut()
            .unwrap()
            .deadline = Instant::now();
        player.app.tick(&player.ctx);
        if late_callback {
            assert_eq!(outcome, Some(HostedAttachOutcome::Rejected));
            assert!(block.iter().all(|frame| *frame == first));
            assert_eq!(player.raw_source(), EFFECT_OLD);
            assert_eq!(player.session().stamp(), before);
        } else {
            assert_eq!(outcome, Some(HostedAttachOutcome::Applied));
            assert_eq!(player.raw_source(), EFFECT_NEW);
            assert_eq!(player.session().stamp().revision, before.revision + 1);
        }
        assert!(player.app.playback.custom_replacement.is_none());
    }
}

#[test]
fn f2356_desktop_live_replacement_leaves_project_and_approval_on_rejected_graph() {
    let mut player = Player::new(DeviceKind::Audio);
    let mut block = [[0.0; 2]; 64];
    player.audio.process(&mut block);
    let old_level = block[0][0];
    let reviewed = player.review(EFFECT_NEW);
    let before = player.session().stamp();
    player.queue(reviewed);
    let (sender, receiver) = mpsc::channel();
    player.app.playback.pending.as_mut().unwrap().result = receiver;
    sender
        .send((
            stamp(player.session()),
            Ok((
                PreparedGraph {
                    renderer: Renderer::prepare(&ProjectDocument::new(), RATE).unwrap(),
                    workers: Vec::new(),
                },
                None,
            )),
        ))
        .unwrap();
    player.wait_for_publication();
    player.audio.process(&mut block);
    let receipt = player
        .app
        .playback
        .hosted_install
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    player.app.tick(&player.ctx);
    assert_eq!(player.session().stamp(), before);
    assert_eq!(player.raw_source(), EFFECT_OLD);
    assert!(
        player
            .app
            .playback
            .reviewed_custom_source(player.session(), player.device.id)
            .is_some()
    );
    assert!(player.app.playback.custom_replacement.is_none());
    assert!(player.app.playback.hosted_install.is_none());
    for frame in block {
        frame_at(frame, old_level);
    }
}

#[test]
fn f2356_desktop_live_replacement_refuses_another_callback_approval_for_identical_source() {
    let mut player = Player::new(DeviceKind::Audio);
    let mut block = [[0.0; 2]; 64];
    player.audio.process(&mut block);
    let initial = block[0][0];
    let session = player.session();
    let target = stamp(session);
    let mut unrelated = Playback::default();
    for stage in [DeviceKind::Instrument, DeviceKind::Audio] {
        let device = Device {
            stage,
            id: session.device_id(player.device.track, stage, 0).unwrap(),
            ..player.device
        };
        let review = Review::read(session, device).unwrap();
        unrelated
            .apply_custom_action(
                session,
                Action::Approve {
                    stamp: session.stamp(),
                    review,
                },
            )
            .unwrap();
    }
    let renderer = unrelated
        .hosted_plan(session)
        .unwrap()
        .prepare_live(
            session.document(),
            RATE,
            Some(128),
            Vec::new(),
            &AtomicBool::new(false),
        )
        .unwrap()
        .renderer;
    let (control, audio) = ndms_realtime::connect(renderer, target);
    *player.app.playback.output.as_mut().unwrap().control() = control;
    player.audio = audio;
    player.app.playback.play_recording_test_clock();
    player.audio.process(&mut block);
    frame_at(block[0], initial);

    let reviewed = player.review(EFFECT_NEW);
    player.queue(reviewed);
    player.wait_for_publication();
    player.audio.process(&mut block);
    let receipt = player
        .app
        .playback
        .hosted_install
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    player.app.tick(&player.ctx);
    assert_eq!(stamp(player.session()), target);
    assert_eq!(player.raw_source(), EFFECT_OLD);
    for frame in block {
        frame_at(frame, initial);
    }
}

#[test]
fn f2356_desktop_live_replacement_cancels_stale_review_and_rolls_back_a_claimed_switch() {
    let mut player = Player::new(DeviceKind::Audio);
    let mut block = [[0.0; 2]; 64];
    player.audio.process(&mut block);
    let initial = block[0][0];
    let stale = player.review(EFFECT_NEW);
    let rename = |name: &str| {
        crate::Action::Commands(vec![Command::RenameTrack {
            track: player.device.track,
            name: name.into(),
        }])
    };
    let first_edit = crate::Action::Commands(vec![Command::SetDeviceFolded {
        device: player.device.id,
        folded: true,
    }]);
    let second_edit = rename("Second edit");
    player.app.dispatch(first_edit, &player.ctx);
    player.audio.process(&mut block);
    let before = player.session().stamp();
    assert!(
        player
            .app
            .apply_custom_device_action(Action::ApplyReviewed(stale), &player.ctx)
            .is_err()
    );
    assert_eq!(player.raw_source(), EFFECT_OLD);

    let reviewed = player.review(EFFECT_NEW);
    player.queue(reviewed);
    player.wait_for_publication();
    player.audio.process(&mut block);
    let receipt = player
        .app
        .playback
        .hosted_install
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    player.app.dispatch(second_edit, &player.ctx);
    player.app.tick(&player.ctx);

    assert_eq!(player.session().stamp().revision, before.revision + 1);
    assert_eq!(player.raw_source(), EFFECT_OLD);
    assert!(player.app.playback.output.is_none());
    let mut rollback = player
        .app
        .playback
        .hosted_plan(player.session())
        .unwrap()
        .prepare_custom_offline(player.session().document(), RATE)
        .unwrap();
    rollback.process(&mut block);
    frame_at(block[0], initial);
}

#[test]
fn f2356_desktop_live_replacement_keeps_device_identity_when_an_earlier_effect_is_approved() {
    let mut player = Player::with_earlier_effect(DeviceKind::Audio, true);
    let mut block = [[0.0; 2]; 64];
    player.audio.process(&mut block);
    let original_level = block[0][0];
    let earlier = Device {
        id: player
            .session()
            .device_id(player.device.track, DeviceKind::Audio, 1)
            .unwrap(),
        ..player.device
    };
    assert!(earlier.id < player.device.id);
    let review = Review::read(player.session(), earlier).unwrap();
    let stamp = player.session().stamp();
    assert!(matches!(
        player
            .app
            .apply_custom_device_action(Action::Approve { stamp, review }, &player.ctx),
        Ok(Some(Notice::Approved { .. }))
    ));
    player.wait_for_publication();
    player.audio.process(&mut block);
    player.app.tick(&player.ctx);
    assert_eq!(player.session().stamp(), stamp);
    frame_at(block[0], original_level);

    let review = player.review(EFFECT_NEW);
    player.queue(review);
    player.wait_for_publication();
    player.audio.process(&mut block);
    let receipt = player
        .app
        .playback
        .hosted_install
        .as_ref()
        .unwrap()
        .0
        .clone();
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    player.app.tick(&player.ctx);
    assert_eq!(player.raw_source(), EFFECT_NEW);
    frame_at(block[0], original_level);
    let effect = &player.session().document().manifest()["tracks"][0]["devices"][0];
    assert!(effect[ndms_engine::custom::INSTANCE_FIELD].is_null());
    assert!(effect[ndms_engine::custom::DIGEST_FIELD].is_null());
}

#[test]
fn f2356_desktop_live_replacement_locks_the_draft_until_callback_accepts_or_rejects() {
    use eframe::egui::{self, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

    fn frame(player: &mut Player, events: Vec<Event>) -> Vec<egui::epaint::ClippedShape> {
        if let Some(action) = player.app.device_editor.poll_custom_action() {
            let notice = player.app.apply_custom_device_action(action, &player.ctx);
            player.app.device_editor.receive_custom_notice(notice);
        }
        let track = player.device.track;
        let session = &player.app.workspace.as_ref().unwrap().session;
        let editor = &mut player.app.device_editor;
        editor.refresh(session, Some(track));
        let mut commands = Vec::new();
        let output = player.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 2400.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::right("pending-custom-replacement")
                    // The Inspector opens the selected card alone, so a label names one control.
                    .exact_width(270.0)
                    .show(ctx, |ui| {
                        editor.show(ui, session, Some(track), &mut commands)
                    });
            },
        );
        assert!(commands.is_empty());
        output.shapes
    }

    fn position(shapes: &[egui::epaint::ClippedShape], label: &str) -> Option<Pos2> {
        fn find(shape: &Shape, label: &str) -> Option<Pos2> {
            match shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.rows[0].size * 0.5)
                }
                Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        shapes.iter().find_map(|shape| find(&shape.shape, label))
    }

    fn click(player: &mut Player, label: &str) {
        let pos = position(&frame(player, Vec::new()), label)
            .unwrap_or_else(|| panic!("missing {label:?}"));
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }));
        frame(player, events);
    }

    fn paste(player: &mut Player, source: &str) {
        frame(
            player,
            vec![
                Event::Key {
                    key: Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                },
                Event::Paste(source.into()),
            ],
        );
    }

    let different_draft = "export default device({ process(l,r){return [l*8,r*8];} });";
    for reject in [true, false] {
        let mut player = Player::new(DeviceKind::Audio);
        player.ctx.style_mut(|style| style.animation_time = 0.0);
        let mut block = [[0.0; 2]; 64];
        player.audio.process(&mut block);
        let before = player.session().stamp();
        click(&mut player, "Custom Audio Effect");
        click(&mut player, "Inspect saved source");
        click(&mut player, "Edit source");
        click(&mut player, EFFECT_OLD);
        paste(&mut player, EFFECT_NEW);
        click(&mut player, "Validate draft");
        click(&mut player, "Review and apply…");
        click(&mut player, "Approve, save and switch");
        frame(&mut player, Vec::new());

        if reject {
            let (sender, receiver) = mpsc::channel();
            player.app.playback.pending.as_mut().unwrap().result = receiver;
            sender
                .send((
                    stamp(player.session()),
                    Ok((
                        PreparedGraph {
                            renderer: Renderer::prepare(&ProjectDocument::new(), RATE).unwrap(),
                            workers: Vec::new(),
                        },
                        None,
                    )),
                ))
                .unwrap();
        }
        player.wait_for_publication();
        let shapes = frame(&mut player, Vec::new());
        assert!(position(&shapes, "Preparing the reviewed replacement for playback…").is_some());
        assert!(position(&shapes, "Revoke approval").is_some());
        for mutation in ["Save source", "Discard draft", "Load DSP file into draft…"] {
            assert!(position(&shapes, mutation).is_none());
        }
        click(&mut player, EFFECT_NEW);
        paste(&mut player, different_draft);
        let shapes = frame(&mut player, Vec::new());
        assert!(position(&shapes, EFFECT_NEW).is_some());
        assert!(position(&shapes, different_draft).is_none());
        assert_eq!(player.session().stamp(), before);

        player.audio.process(&mut block);
        player.app.tick(&player.ctx);
        let shapes = frame(&mut player, Vec::new());
        assert!(position(&shapes, "Preparing the reviewed replacement for playback…").is_none());
        if reject {
            assert_eq!(player.session().stamp(), before);
            assert_eq!(player.raw_source(), EFFECT_OLD);
            assert!(position(&shapes, EFFECT_NEW).is_some());
            assert!(position(&shapes, "Save source").is_some());
            click(&mut player, EFFECT_NEW);
            paste(&mut player, different_draft);
            assert!(position(&frame(&mut player, Vec::new()), different_draft).is_some());
        } else {
            assert_eq!(player.session().stamp().revision, before.revision + 1);
            assert_eq!(player.raw_source(), EFFECT_NEW);
            assert!(position(&shapes, "Edit source").is_some());
        }
    }
}

#[test]
fn f2392_live_replacement_fades_old_voices_while_the_next_press_reads_a_sparse_slot() {
    let mut player = Player::new(DeviceKind::Instrument);
    let mut first = [[0.0; 2]; 128];
    player.audio.process(&mut first);
    let level = first[0][0];
    assert!(level > 0.0);
    let source =
        "const empty=sample(); const hit=sample(); export default device({kind:'instrument',voice:{
        noteOn(){gain=hit.read(0)*0.25;},process(){return [empty.read(0),gain];}
    }});";
    let wav = custom_devices::mono_wav();
    let digest = ndms_custom::ProgramDigest::of(&wav);
    let review = player.review_with_samples(source, Some(vec![(1, wav)].into()));
    assert_eq!(review.successor.samples[..2], [[0; 32], *digest.as_bytes()]);
    let before = player.session().stamp();
    player.queue(review);
    player.wait_for_publication();
    let mut frames = [[0.0; 2]; 512];
    for block in frames.chunks_mut(64) {
        player.audio.process(block);
        player.app.tick(&player.ctx);
    }
    assert_eq!(player.session().stamp().revision, before.revision + 1);
    assert_eq!(player.raw_source(), source);
    for (index, [left, right]) in frames.into_iter().enumerate() {
        let fading = level * (1.0 - index.min(480) as f32 / 480.0);
        let new = if index >= 256 { level * 2.0 } else { 0.0 };
        assert!((left - fading).abs() < 1e-6, "frame {index} left {left}");
        assert!(
            (right - fading - new).abs() < 1e-6,
            "frame {index} right {right}"
        );
    }
}
