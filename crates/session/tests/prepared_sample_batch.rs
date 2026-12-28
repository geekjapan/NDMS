// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{Command, ProjectSession, SampleInstrumentKind, SessionError};
use serde_json::json;

fn audio(frames: usize) -> PreparedAudio {
    PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 44_100,
            frames: vec![[0.125; 2]; frames],
        }),
        1,
    )
    .unwrap()
}

#[test]
fn sample_commands_share_one_undo_and_save_only_final_audio() {
    for kind in [SampleInstrumentKind::Sampler, SampleInstrumentKind::Grain] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let stamp = session.stamp();
        let reservation = session.reserve_track();
        let track = reservation.id();
        let original = audio(1024);
        let intermediate = audio(2048);
        let last = audio(4096);
        let preview = session
            .command_snapshot()
            .preview(&[
                Command::create_reserved_sample_track(
                    reservation,
                    kind,
                    original.clone(),
                    48,
                    "Sample 1".into(),
                ),
                Command::load_instrument_sample(
                    track,
                    kind,
                    intermediate.clone(),
                    55,
                    "Sample 2".into(),
                ),
                Command::load_instrument_sample(track, kind, last.clone(), 62, "Sample 3".into()),
                Command::SetVolume { track, value: 0.5 },
            ])
            .unwrap();
        assert_eq!(session.stamp(), stamp);
        assert!(session.track_id(0).is_none());

        session.commit_preview(preview).unwrap();
        assert_eq!(session.track_id(0), Some(track));
        let info = session
            .sample_instrument_info(track, kind)
            .unwrap()
            .unwrap();
        assert_eq!(
            (info.name.as_str(), info.root, info.frames),
            ("Sample 3", 62, 4096)
        );
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.5);
        assert_eq!(
            session
                .document()
                .sample_files()
                .map(|(_, path)| path)
                .collect::<Vec<_>>(),
            [last.path()],
        );

        session.undo(session.stamp()).unwrap();
        assert!(session.track_id(0).is_none());
        assert_eq!(session.document().sample_files().count(), 0);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.track_id(0), Some(track));
        assert_eq!(
            session.sample_instrument_info(track, kind).unwrap(),
            Some(info.clone())
        );
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.5);

        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Samples.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        assert_eq!(
            reopened
                .sample_instrument_info(reopened.track_id(0).unwrap(), kind)
                .unwrap(),
            Some(info),
        );
        let document = reopened.document();
        let reference = document.manifest()["tracks"][0]["instrument"]["sampler"]["sample"]
            .as_str()
            .unwrap();
        assert!(reference.starts_with("samples/"));
        let (saved, channels) =
            Audio::read_with_channels(&document.resolve_sample(reference).unwrap()).unwrap();
        assert_eq!(channels, last.channels());
        assert_eq!(saved.frames, last.audio().frames);
        assert_eq!(
            std::fs::read_dir(bundle.join("samples")).unwrap().count(),
            1
        );
    }
}

#[test]
fn replacing_then_deleting_a_sampler_releases_its_audio_and_rewritten_state() {
    let mut state = vec![0; 24];
    state[..4].copy_from_slice(b"SLC1");
    state[16..24].copy_from_slice(&120_f64.to_le_bytes());
    let document = ProjectDocument::new();
    let (document, reference) = document.with_plugin_state(&state).unwrap();
    let original = audio(1024);
    let document = document
        .with_prepared_audio_asset(original.clone())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1, "instrument":{
        "kind":1, "state":reference, "sampler":{"sample":original.path(), "rootNote":60}
    }}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let kind = SampleInstrumentKind::Sampler;
    let replacement = audio(2048);

    let preview = session
        .preview(
            session.stamp(),
            &[Command::load_instrument_sample(
                track,
                kind,
                replacement.clone(),
                62,
                "Sample 2".into(),
            )],
        )
        .unwrap();
    let rewritten = preview.document().manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    assert_ne!(rewritten, reference);
    assert!(
        preview
            .document()
            .staged_plugin_state(rewritten)
            .unwrap()
            .is_some()
    );

    session
        .apply(
            session.stamp(),
            &[
                Command::load_instrument_sample(track, kind, replacement, 62, "Sample 2".into()),
                Command::DeleteTrack { track },
            ],
        )
        .unwrap();
    assert!(session.track_id(0).is_none());
    assert_eq!(session.document().sample_files().count(), 0);
    assert_eq!(session.document().staged_plugin_states().count(), 0);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert!(session.document().prepared_audio(original.path()).is_some());
    let original_state = session
        .document()
        .staged_plugin_state(&reference)
        .unwrap()
        .unwrap();
    assert_eq!(std::fs::read(original_state).unwrap(), state);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().sample_files().count(), 0);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
}

#[test]
fn invalid_sample_commands_leave_the_whole_batch_uncommitted() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let stamp = session.stamp();
    let reservation = session.reserve_track();
    let track = reservation.id();
    let kind = SampleInstrumentKind::Sampler;
    let source = audio(1024);
    let create = Command::create_reserved_sample_track(
        reservation,
        kind,
        source.clone(),
        60,
        "Sample 1".into(),
    );
    assert!(serde_json::to_string(&create).is_err());
    assert!(
        serde_json::from_value::<Command>(json!({
            "op":"load_instrument_sample", "track":track, "kind":"sampler", "path":"any.wav"
        }))
        .is_err()
    );

    let load = |kind, root, name: &str| {
        Command::load_instrument_sample(track, kind, audio(2048), root, name.into())
    };
    let local_load = load(kind, 62, "Sample 2");
    assert!(serde_json::to_string(&local_load).is_err());
    for invalid in [
        create.clone(),
        load(SampleInstrumentKind::Grain, 60, "Sample 2"),
        load(kind, 128, "Sample 2"),
        load(kind, 60, "private.wav"),
    ] {
        assert!(session.apply(stamp, &[create.clone(), invalid]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
        assert_eq!(session.document().sample_files().count(), 0);
    }

    let preview = session
        .preview(stamp, std::slice::from_ref(&create))
        .unwrap();
    std::fs::remove_file(source.path()).unwrap();
    assert!(session.commit_preview(preview).is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());

    session
        .apply(stamp, &[Command::SetTempo { bpm: 140.0 }])
        .unwrap();
    let newer = session.stamp();
    assert!(matches!(
        session.apply(newer, &[create]),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.stamp(), newer);
    assert!(session.track_id(0).is_none());
}

#[test]
fn prepared_session_audio_saves_only_final_slot_assets() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Audio"}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let discarded = audio(1024);
    let retained = audio(4096);
    session
        .apply(
            session.stamp(),
            &[
                Command::add_prepared_session_audio(track, 0, discarded, 1.0),
                Command::ClearSessionSlot { track, scene: 0 },
                Command::add_prepared_session_audio(track, 1, retained.clone(), 2.0),
            ],
        )
        .unwrap();
    assert_eq!(
        session
            .document()
            .sample_files()
            .map(|(_, path)| path)
            .collect::<Vec<_>>(),
        [retained.path()]
    );

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Slots.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let rows = reopened.manifest()["tracks"][0]["sessionSlots"]
        .as_array()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["scene"], 1);
    assert_eq!(rows[0]["lengthBeats"], 2.0);
    let reference = rows[0]["audio"]["sample"].as_str().unwrap();
    assert!(reference.starts_with("samples/"));
    let (saved, channels) =
        Audio::read_with_channels(&reopened.resolve_sample(reference).unwrap()).unwrap();
    assert_eq!(channels, retained.channels());
    assert_eq!(saved.frames, retained.audio().frames);
}
