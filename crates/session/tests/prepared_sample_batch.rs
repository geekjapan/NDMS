// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{
    Command, DeviceKind, PreparedSampleTarget, ProjectSession, SampleInstrumentKind, SessionError,
};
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
fn chamber_quad_cannot_be_attached_as_session_or_arrangement_audio() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"name":"Audio"}]);
    let document = document.with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(document.clone());
    let track = session.track_id(0).unwrap();
    let stereo = |frame| {
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![frame; 64],
        })
    };
    let three = PreparedAudio::stage_chamber_ir(stereo([0.25, -0.5]), 3, None).unwrap();
    assert!(document.with_prepared_audio_asset(three.clone()).is_err());
    assert!(three.streamed().is_err());
    let quad =
        PreparedAudio::stage_chamber_ir(stereo([0.25, -0.5]), 4, Some(stereo([-0.25, 0.75])))
            .unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::add_prepared_session_audio(track, 0, three, 1.0)],
            )
            .is_err()
    );
    let rejected = session.apply(
        stamp,
        &[
            Command::SetTempo { bpm: 132.0 },
            Command::add_prepared_session_audio(track, 0, quad.clone(), 1.0),
        ],
    );
    assert!(rejected.is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), document.manifest());
    assert_eq!(session.document().sample_files().count(), 0);
    assert!(!session.can_undo());
    assert!(document.with_prepared_audio_asset(quad.clone()).is_err());
    assert!(
        document
            .with_prepared_audio_clip(0, quad.clone(), 0.0)
            .is_err()
    );
    assert!(quad.streamed().is_err());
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

#[test]
fn chamber_replacements_prune_only_unreferenced_ir_and_preserve_undo() {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":20},{"builtinKind":20}]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let assign = |session: &mut ProjectSession, index, frames, name| {
        let device = session.device_id(track, DeviceKind::Audio, index).unwrap();
        session
            .assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::Chamber { device },
                audio(frames),
                60,
                name,
            )
            .unwrap();
        session.document().manifest()["tracks"][0]["devices"][index]["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let states = |session: &ProjectSession| {
        session
            .document()
            .staged_plugin_states()
            .map(|entry| {
                let (reference, path) = entry.unwrap();
                (reference.to_owned(), std::fs::read(path).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };

    let shared = assign(&mut session, 0, 96, "Sample 1");
    assert_eq!(assign(&mut session, 1, 96, "Sample 1"), shared);
    let shared_states = states(&session);
    assert_eq!(shared_states.len(), 1);

    let intermediate = assign(&mut session, 0, 128, "Sample 2");
    let intermediate_states = states(&session);
    assert_ne!(intermediate, shared);
    assert_eq!(intermediate_states.len(), 2);
    assert_eq!(intermediate_states[&shared], shared_states[&shared]);

    let latest = assign(&mut session, 0, 160, "Sample 3");
    let latest_states = states(&session);
    assert_ne!(latest, intermediate);
    assert_eq!(latest_states.len(), 2);
    assert_eq!(latest_states[&shared], shared_states[&shared]);
    assert!(latest_states.contains_key(&latest));
    assert!(!latest_states.contains_key(&intermediate));

    assert_eq!(assign(&mut session, 1, 160, "Sample 3"), latest);
    assert_eq!(states(&session).into_keys().collect::<Vec<_>>(), [latest]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(states(&session), latest_states);
    session.undo(session.stamp()).unwrap();
    assert_eq!(states(&session), intermediate_states);
    session.undo(session.stamp()).unwrap();
    assert_eq!(states(&session), shared_states);
}

#[test]
fn prepared_master_chamber_is_bound_to_its_session_and_saved_bundle() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::AppendMasterBuiltinEffect {
                kind: 20,
                preset: None,
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    let device = session.master_audio_device_id(0).unwrap();
    let target = PreparedSampleTarget::Chamber { device };
    let (committed, track) = session
        .assign_prepared_sample(stamp, target.clone(), audio(96), 60, "Sample 1")
        .unwrap();
    assert_eq!(track, ndms_session::TrackId::MASTER);
    assert_eq!(session.master_audio_device_id(0), Some(device));
    let (pending, _) = session
        .preview_assign_prepared_sample(committed, target, audio(128), 60, "Sample 2")
        .unwrap();
    let reference = session.document().manifest()["master"]["devices"][0]["state"]
        .as_str()
        .unwrap()
        .to_owned();

    let directory = tempfile::tempdir().unwrap();
    let bundle = directory.path().join("Master.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(
        reopened.manifest()["master"]["devices"][0]["params"][6],
        1.0
    );
    let state = std::fs::read(reopened.resolve_bundle_file(&reference).unwrap()).unwrap();
    assert_eq!(&state[..4], b"CHMB");

    session.replace(reopened);
    assert_ne!(session.master_audio_device_id(0), Some(device));
    assert!(matches!(
        session.commit_preview(pending),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(
        session.document().manifest()["master"]["devices"][0]["state"],
        reference
    );
    assert!(!session.can_undo());
}
