// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    ClipKind, Command, DeviceKind, PadName, PadSample, PreparedSampleTarget, ProjectSession,
    RackEdit, RhythmEdit, SampleInstrumentKind,
};
use serde_json::json;

fn audio() -> PreparedAudio {
    PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 44_100,
            frames: (0..2400)
                .map(|index| [((index % 64) as f32 - 32.) / 128.; 2])
                .collect(),
        }),
        1,
    )
    .unwrap()
}

#[test]
fn sampler_takes_the_unwarped_source_frames_without_rendering_clip_pitch_or_fades() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("trim.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    let source = Audio {
        sample_rate: 24_000,
        frames: (0..2048)
            .map(|i| [(i % 128) as f32 / 128., -(i as f32) / 2048.])
            .collect(),
    };
    source.write_wav(&root.join("samples/trim.wav")).unwrap();
    for reversed in [true, false] {
        let manifest = json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"audioClips":[{"sample":"samples/trim.wav","startBeat":1,
                    "sourceOffsetFrames":17,"lengthFrames":1600,"reversed":reversed,
                    "pitchSemitones":12,"gain":0.25}]},
                {"type":1,"instrument":{"kind":1}}
            ]
        });
        std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&root).unwrap());
        let before = session.document().manifest().clone();
        let clip = session
            .clip_id(
                session.track_id(0).unwrap(),
                ndms_session::ClipKind::Audio,
                0,
            )
            .unwrap();
        let target = PreparedSampleTarget::Instrument {
            track: session.track_id(1).unwrap(),
            kind: SampleInstrumentKind::Sampler,
        };
        let job = session
            .prepare_clip_sample(session.stamp(), clip, target)
            .unwrap();
        session.commit_preview(job().unwrap()).unwrap();
        let mut expected = source.frames[17..1617].to_vec();
        if reversed {
            expected.reverse();
        }
        let check = |document: &ProjectDocument| {
            assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
            let path = document.manifest()["tracks"][1]["instrument"]["sampler"]["sample"]
                .as_str()
                .unwrap();
            let audio = Audio::read(&document.resolve_sample(path).unwrap()).unwrap();
            assert_eq!(audio.sample_rate, source.sample_rate);
            assert_eq!(audio.frames.len(), expected.len());
            assert!(audio.frames == expected);
        };
        check(session.document());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        check(session.document());
    }
}

// EngineDevices.cpp:474 reads the whole file. NDMS once stopped at 16,000,000 frames.
#[test]
fn f1149_grain_keeps_a_long_sample_through_save_and_reopening() {
    let doc = ProjectDocument::new();
    let mut raw = doc.manifest().clone();
    raw["tracks"] = json!([{"type":1,"instrument":{"kind":10}}]);
    let mut session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let (track, kind) = (session.track_id(0).unwrap(), SampleInstrumentKind::Grain);
    let mut frames = vec![[0.; 2]; 16_000_001];
    frames[16_000_000] = [0.5; 2];
    let sample_rate = 48_000;
    let source = Audio {
        sample_rate,
        frames,
    };
    let source = PreparedAudio::stage(Arc::new(source), 1).unwrap();
    let target = PreparedSampleTarget::Instrument { track, kind };
    let (preview, _) = session
        .preview_assign_prepared_sample(session.stamp(), target, source, 60, "Sample 1")
        .unwrap();
    session.commit_preview(preview).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("long.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    let info = reopened.sample_instrument_info(track, kind).unwrap();
    assert_eq!(info.unwrap().frames, 16_000_001);
}

// ClipAudioExport.cs:27-60
#[test]
fn f0897_a_dragged_clip_hands_over_the_source_under_its_play_window() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("drag.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    let source = Audio {
        sample_rate: 24_000,
        frames: (0..2048)
            .map(|i| [(i % 128) as f32 / 128., -(i as f32) / 2048.])
            .collect(),
    };
    source.write_wav(&root.join("samples/drag.wav")).unwrap();
    let manifest = json!({"formatVersion":39,"tracks":[
        {"type":0,"audioClips":[
            {"sample":"samples/drag.wav","startBeat":0,"sourceOffsetFrames":17,
             "lengthFrames":1600,"reversed":true,"pitchSemitones":7,"gain":0.25},
            {"sample":"samples/drag.wav","startBeat":8,"sourceOffsetFrames":48,
             "lengthFrames":2000,"warpEnabled":1,"warpMode":3,"warpBeats":4,
             "warpPlayStart":1,"warpPlayEnd":3}
        ]},
        {"type":1,"midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[]}]}
    ]});
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&root).unwrap());
    let clip = |track, kind, index| {
        let track = session.track_id(track).unwrap();
        session.clip_id(track, kind, index).unwrap()
    };
    let mut reversed = source.frames[17..1617].to_vec();
    reversed.reverse();
    let windows = [reversed, source.frames[548..1548].to_vec()];
    for (index, expected) in windows.into_iter().enumerate() {
        let read = session
            .prepare_clip_audio(session.stamp(), clip(0, ClipKind::Audio, index))
            .unwrap();
        let sample = read().unwrap();
        assert_eq!(sample.channels(), 2);
        assert_eq!(sample.audio().sample_rate, 24_000);
        assert!(sample.audio().frames == expected, "clip {index}");
        assert!(Audio::read(sample.path()).unwrap().frames == expected);
    }
    let notes = clip(1, ClipKind::Midi, 0);
    assert!(session.prepare_clip_audio(session.stamp(), notes).is_err());
}

#[test]
fn a_clip_dropped_on_grain_takes_its_root_from_the_clip_name() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("roots.nota");
    std::fs::create_dir_all(folder.join("samples")).unwrap();
    let wave = folder.join("samples/clip.wav");
    audio().audio().write_wav(&wave).unwrap();
    for (name, root) in [("Pad F#3", 54), ("Str Eb3 v1.5", 51), ("Pad", 60)] {
        let manifest = json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"audioClips":[{"sample":"samples/clip.wav","name":name,"startBeat":0}]},
                {"type":1,"instrument":{"kind":10}}
            ]
        });
        std::fs::write(folder.join("project.json"), manifest.to_string()).unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&folder).unwrap());
        let before = session.document().manifest().clone();
        let source = session.track_id(0).unwrap();
        let clip = session.clip_id(source, ndms_session::ClipKind::Audio, 0);
        let track = session.track_id(1).unwrap();
        let target = PreparedSampleTarget::Instrument {
            track,
            kind: SampleInstrumentKind::Grain,
        };
        let job = session.prepare_clip_sample(session.stamp(), clip.unwrap(), target);
        session.commit_preview(job.unwrap()().unwrap()).unwrap();
        let info = session.sample_instrument_info(track, SampleInstrumentKind::Grain);
        assert_eq!(info.unwrap().unwrap().root, root, "{name}");
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn redo_plays_only_approved_pcm_and_save_rejects_a_replaced_wave() {
    for (kind, code) in [
        (SampleInstrumentKind::Sampler, 1),
        (SampleInstrumentKind::Grain, 10),
    ] {
        let source = audio();
        let doc = ProjectDocument::new();
        let mut raw = doc.manifest().clone();
        raw["tracks"] = json!([{"type":1,"instrument":{"kind":code},"midiClips":[{
            "startBeat":0,"lengthBeats":2,"notes":[{"pitch":60,"start":0,"length":1.5,"velocity":0.9}]
        }]}]);
        let mut session = ProjectSession::new(doc.with_manifest(raw).unwrap());
        let target = PreparedSampleTarget::Instrument {
            track: session.track_id(0).unwrap(),
            kind,
        };
        let (preview, _) = session
            .preview_assign_prepared_sample(session.stamp(), target, source.clone(), 60, "Sample 1")
            .unwrap();
        session.commit_preview(preview).unwrap();
        let render = |doc: &ProjectDocument| {
            ndms_engine::Renderer::prepare(doc, 48_000)
                .unwrap()
                .render(16_384, 128)
                .unwrap()
                .frames
        };
        let approved = render(session.document());
        assert!(approved.iter().flatten().any(|v| v.abs() > 0.001));
        session.undo(session.stamp()).unwrap();
        std::fs::remove_file(source.path()).unwrap();
        Audio {
            sample_rate: source.audio().sample_rate,
            frames: vec![[0.; 2]; source.audio().frames.len()],
        }
        .write_wav_with_channels(source.path(), 1)
        .unwrap();
        session.redo(session.stamp()).unwrap();
        assert_eq!(render(session.document()), approved);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("copy.nota");
        assert!(matches!(ndms_storage::save_as(session.document(), &path),
            Err(ndms_storage::SaveError::InputChanged(changed)) if changed == source.path()));
        assert!(!path.exists());
    }
}

#[test]
fn new_sampler_preserves_identity_and_receipt_through_save_and_history() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let source = audio();
    let (preview, track) = session
        .preview_assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::NewTrack {
                kind: SampleInstrumentKind::Sampler,
                name: "My Sampler".into(),
            },
            source.clone(),
            37,
            "Sample 1",
        )
        .unwrap();
    assert!(session.track_id(0).is_none());
    let expected = preview
        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
        .unwrap()
        .unwrap();
    assert_eq!(expected.name, "Sample 1");
    assert_eq!(expected.root, 37);
    assert_eq!(
        (expected.channels, expected.frames, expected.sample_rate),
        (1, 2400, 44_100)
    );

    session.commit_preview(preview).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.document().sample_files().count(), 1);
    let output = tempfile::tempdir().unwrap();
    let bundle = output.path().join("Sample.nota");
    let saved = ndms_storage::save_as(session.document(), &bundle).unwrap();
    session.mark_saved_as(saved).unwrap();

    let document = ProjectDocument::open(&bundle).unwrap();
    let reference = document.manifest()["tracks"][0]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    assert!(reference.starts_with("samples/"));
    let (saved_audio, channels) =
        Audio::read_with_channels(&document.resolve_sample(reference).unwrap()).unwrap();
    assert_eq!(channels, source.channels());
    assert_eq!(saved_audio.frames, source.audio().frames);
    let reopened = ProjectSession::new(document);
    assert_eq!(
        reopened
            .sample_instrument_info(reopened.track_id(0).unwrap(), SampleInstrumentKind::Sampler)
            .unwrap(),
        Some(expected.clone()),
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(0).is_none());
    assert_eq!(session.document().sample_files().count(), 0);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(
        session
            .sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap(),
        Some(expected),
    );
}

#[test]
fn revoked_or_stale_previews_cannot_change_history() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = PreparedSampleTarget::NewTrack {
        kind: SampleInstrumentKind::Grain,
        name: "Grain".into(),
    };
    let prior = session.stamp();
    let source = audio();
    let (preview, _) = session
        .preview_assign_prepared_sample(prior, target.clone(), source.clone(), 60, "Sample 2")
        .unwrap();
    std::fs::remove_file(source.path()).unwrap();
    assert!(session.commit_preview(preview).is_err());
    assert_eq!(session.stamp(), prior);
    assert!(!session.can_undo());
    assert!(session.track_id(0).is_none());

    let source = audio();
    let work = session
        .prepare_sample_assignment(prior, target.clone(), 60, "Sample 2")
        .unwrap();
    let copy = source.clone();
    let (preview, _) = std::thread::spawn(move || work.prepare(copy))
        .join()
        .unwrap()
        .unwrap();
    let mut opposite = source.audio().as_ref().clone();
    opposite.frames[7][0] = 0.9;
    std::fs::remove_file(source.path()).unwrap();
    opposite.write_wav_with_channels(source.path(), 1).unwrap();
    assert!(session.commit_preview(preview).is_err());
    assert_eq!(session.stamp(), prior);
    assert!(!session.can_undo());

    for (root, name) in [
        (128, "Sample 1"),
        (60, "private file.wav"),
        (60, "Sample +1"),
    ] {
        assert!(
            session
                .assign_prepared_sample(prior, target.clone(), audio(), root, name)
                .is_err()
        );
        assert_eq!(session.stamp(), prior);
    }
    let (stale, _) = session
        .preview_assign_prepared_sample(prior, target.clone(), audio(), 60, "Sample 3")
        .unwrap();
    session
        .assign_prepared_sample(prior, target, audio(), 60, "Sample 4")
        .unwrap();
    assert!(session.commit_preview(stale).is_err());
    let track = session.track_id(0).unwrap();
    assert_eq!(
        session
            .sample_instrument_info(track, SampleInstrumentKind::Grain)
            .unwrap()
            .unwrap()
            .name,
        "Sample 4"
    );
}

fn slc2() -> Vec<u8> {
    let mut bytes = vec![0; 48];
    bytes[..4].copy_from_slice(b"SLC2");
    bytes[8..12].copy_from_slice(&36_u32.to_le_bytes());
    bytes[12..16].copy_from_slice(&1_u32.to_le_bytes());
    bytes[16..24].copy_from_slice(&120_f64.to_le_bytes());
    bytes[28..32].copy_from_slice(&1_u32.to_le_bytes());
    bytes[32..36].copy_from_slice(&0.01_f32.to_le_bytes());
    bytes.extend(60_u64.to_le_bytes());
    bytes.extend(0_u64.to_le_bytes());
    bytes.extend(0_f64.to_le_bytes());
    bytes.extend(0.25_f32.to_le_bytes());
    bytes
}

#[test]
fn existing_sampler_keeps_program_and_json_outside_sample_timing() {
    let mut original = slc2();
    original[4] = 2 << 3; // Sync depends on the old sample timing.
    let base = ProjectDocument::new();
    let (base, reference) = base.with_plugin_state(&original).unwrap();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1,"instrument":{"kind":1,"state":reference,
            "sampler":{"loop":true,"future":{"keep":22}},"future":[5,8]}
    }]);
    let base = base.with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(base);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let target = PreparedSampleTarget::Instrument {
        track,
        kind: SampleInstrumentKind::Sampler,
    };
    let source = audio();
    session
        .assign_prepared_sample(session.stamp(), target, source, 54, "Sample 5")
        .unwrap();

    let document = session.document();
    let instrument = &document.manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument["sampler"]["future"]["keep"], 22);
    assert_eq!(instrument["future"], json!([5, 8]));
    assert_eq!(instrument["sampler"]["loop"], true);
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(device)
    );
    let current = std::fs::read(
        document
            .resolve_bundle_file(instrument["state"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let mut intended = original.clone();
    intended[4] = 1 << 3; // Stretch
    intended[12..24].fill(0);
    intended[28..32].fill(0);
    intended.drain(48..72);
    assert_eq!(current, intended);
    session.undo(session.stamp()).unwrap();
    let document = session.document();
    let bytes = std::fs::read(document.resolve_bundle_file(&reference).unwrap()).unwrap();
    assert_eq!(bytes, original);
    assert_eq!(
        session
            .sample_instrument_info(track, SampleInstrumentKind::Sampler)
            .unwrap(),
        None
    );
}

#[test]
fn sampler_chain_keeps_independent_rack_state_and_embedded_pcm() {
    let mut program = slc2();
    program.extend([0; 6 * 4]);
    program.extend(0.5_f32.to_le_bytes());
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        name: "Selected chain".into(),
        instrument: Child {
            kind: 1,
            payload: Payload::Bytes(program.clone()),
            ..Default::default()
        },
        effects: vec![Child {
            kind: 4,
            preview: vec![7, 8, 9],
            ..Default::default()
        }],
        ..Default::default()
    });
    rack.chains.push(Chain {
        name: "Other chain".into(),
        ..Default::default()
    });
    let base = ProjectDocument::new();
    let (base, state) = base.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state,"future":42}}]);
    let mut session = ProjectSession::new(base.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let original = session.rack_state(device).unwrap();
    let source = audio();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::RackChain {
                rack: device,
                chain: 0,
            },
            source.clone(),
            73,
            "Sample 6",
        )
        .unwrap();

    let updated = session.rack_state(device).unwrap();
    assert_eq!(updated.chains[1], rack.chains[1]);
    assert_eq!(updated.chains[0].effects, rack.chains[0].effects);
    let mut expected_program = program;
    expected_program[12..24].fill(0);
    expected_program[28..32].fill(0);
    expected_program.drain(48..72);
    expected_program[48 + 7 * 4..48 + 8 * 4].fill(0);
    assert_eq!(
        updated.chains[0].instrument.payload,
        Payload::Bytes(expected_program)
    );
    let sample = updated.chains[0].sampler.as_ref().unwrap();
    assert!(!sample.loop_enabled);
    assert_eq!(
        (
            sample.channels,
            sample.frames,
            sample.sample_rate,
            sample.root
        ),
        (1, 2400, 44_100., 73)
    );
    assert!(
        sample
            .samples
            .iter()
            .copied()
            .eq(source.audio().frames.iter().map(|f| f[0]))
    );
    assert_eq!(session.document().sample_files().count(), 0);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), updated);
    let output = tempfile::tempdir().unwrap();
    let bundle = output.path().join("Rack.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = reopened.track_id(0).unwrap();
    let device = reopened
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(device).unwrap(), updated);
}

#[test]
fn rebasing_after_replacement_retains_the_older_approved_asset() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let first = audio();
    let first_path = first.path().to_owned();
    let (_, track) = session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::NewTrack {
                kind: SampleInstrumentKind::Sampler,
                name: "Sampler".into(),
            },
            first,
            45,
            "Sample 7",
        )
        .unwrap();
    let source = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.04, 0.25]; 1500],
        }),
        2,
    )
    .unwrap();
    let replacement = PreparedSampleTarget::Instrument {
        track,
        kind: SampleInstrumentKind::Sampler,
    };
    session
        .assign_prepared_sample(session.stamp(), replacement, source, 74, "Sample 8")
        .unwrap();
    let output = tempfile::tempdir().unwrap();
    let bundle = output.path().join("Replacement.nota");
    session
        .mark_saved_as(ndms_storage::save_as(session.document(), &bundle).unwrap())
        .unwrap();

    session.undo(session.stamp()).unwrap();
    let first = session
        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
        .unwrap()
        .unwrap();
    assert_eq!((first.name.as_str(), first.root), ("Sample 7", 45));
    let document = session.document();
    assert!(document.prepared_audio(&first_path).is_some());
    assert_eq!(
        document
            .resolve_sample(first_path.to_str().unwrap())
            .unwrap(),
        first_path
    );
    session.redo(session.stamp()).unwrap();
    let second = session
        .sample_instrument_info(track, SampleInstrumentKind::Sampler)
        .unwrap()
        .unwrap();
    assert_eq!((second.name.as_str(), second.root), ("Sample 8", 74));
    assert_ne!(first.sample_id, second.sample_id);
}

#[test]
fn chain_sample_command_resolves_ordered_edits_and_is_atomic() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        name: "Original".into(),
        instrument: Child {
            kind: 1,
            bypassed: true,
            ..Default::default()
        },
        ..Default::default()
    });
    rack.chains.push(Chain {
        name: "Neighbor".into(),
        ..Default::default()
    });
    let base = ProjectDocument::new();
    let (base, state) = base.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state}}, {"type":1,"instrument":{"kind":12}}]);
    let mut session = ProjectSession::new(base.with_manifest(manifest.clone()).unwrap());
    let start = session.stamp();
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let original = session.rack_state(device).unwrap();
    let source = audio();
    let command = Command::load_chain_sample(track, 1, source.clone(), 43, "Sample 1".into());
    assert!(serde_json::to_value(&command).is_err());
    let mut batch = vec![
        Command::MoveTrack { track, index: 1 },
        Command::EditTrackRack {
            track,
            edit: RackEdit::MoveChain { chain: 0, index: 1 },
        },
        command,
    ];
    let wrong_track = session.track_id(1).unwrap();
    batch.push(Command::load_chain_sample(
        wrong_track,
        0,
        source.clone(),
        43,
        "Sample 1".into(),
    ));
    assert!(session.apply(start, &batch).is_err());
    assert_eq!(session.stamp(), start);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());

    batch.pop();
    let preview = session.command_snapshot().preview(&batch).unwrap();
    assert_eq!(session.rack_state(device).unwrap(), original);
    let updated = preview.rack_state(device).unwrap();
    assert_eq!(updated.chains[0], original.chains[1]);
    assert_eq!(updated.chains[1].instrument, original.chains[0].instrument);
    let sample = updated.chains[1].sampler.as_ref().unwrap();
    assert_eq!((sample.root, sample.channels, sample.frames), (43, 1, 2400));
    assert!(
        sample
            .samples
            .iter()
            .copied()
            .eq(source.audio().frames.iter().map(|f| f[0]))
    );

    session.commit_preview(preview).unwrap();
    assert_eq!(session.track_id(1), Some(track));
    assert_eq!(session.rack_state(device).unwrap(), updated);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.rack_state(device).unwrap(), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.track_id(1), Some(track));
    assert_eq!(session.rack_state(device).unwrap(), updated);
}

#[test]
fn rhythm_voice_sample_command_matches_authorized_projection_and_redo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let reservation = session.reserve_track();
    let track = reservation.id();
    let voice = 7;
    let parameters = [(49, 0.1), (52, 0.2), (81, 0.3), (82, 0.4), (80, 0.6)];
    let set_parameters = RhythmEdit::SetParameters {
        values: parameters.to_vec(),
    };
    let mut controls = ndms_session::ScriptRhythmControls::for_new_instrument();
    controls.stage(&set_parameters).unwrap();
    assert!(controls.stage_voice_sample(8).is_err());
    assert!(
        controls
            .stage(&RhythmEdit::SetVoiceSource {
                voice,
                sample: true
            })
            .is_err()
    );
    assert!(!controls.is_sample(voice));
    controls.stage_voice_sample(voice).unwrap();
    let source = audio();
    let load = Command::load_rhythm_voice_sample(track, voice, source.clone(), "Sample 2".into());
    assert!(serde_json::to_value(&load).is_err());
    let commands = [
        Command::CreateReservedInstrumentTrack {
            reservation,
            kind: 12,
        },
        Command::EditRhythm {
            track,
            edit: set_parameters,
        },
        load,
    ];
    let preview = session.command_snapshot().preview(&commands).unwrap();
    let after = preview.rhythm_state(track).unwrap();
    assert!(session.track_id(0).is_none());
    assert!(controls.is_sample(voice));
    assert_eq!(
        after.sample_sources,
        [false, false, false, false, false, false, false, true]
    );
    assert_eq!(controls.parameters(), &after.parameters);
    for (index, value) in [(49, 0.5), (52, 1.), (81, 0.), (82, 1.), (80, 0.6)] {
        assert_eq!(after.parameters[index], value);
    }

    session.commit_preview(preview).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), after);
    assert!(session.document().prepared_audio(source.path()).is_some());
    let replaced = audio();
    let stamp = session.stamp();
    let replacement = session
        .preview(
            stamp,
            &[Command::load_rhythm_voice_sample(
                track,
                voice,
                replaced.clone(),
                "Sample 3".into(),
            )],
        )
        .unwrap();
    std::fs::remove_file(replaced.path()).unwrap();
    assert!(session.commit_preview(replacement).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().sample_files().count(), 1);
    session.undo(stamp).unwrap();
    assert!(session.track_id(0).is_none());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), after);
    assert!(session.document().prepared_audio(source.path()).is_some());
}

#[test]
fn rhythm_drop_selects_the_voice_and_keeps_its_approved_name_after_save() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":12,"voiceSamples":[
                {"voice":5,"sample":"","extra":6}
            ]}}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let before = session.rhythm_state(track).unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::RhythmVoice { track, voice: 5 },
            audio(),
            60,
            "Sample 9",
        )
        .unwrap();
    let after = session.rhythm_state(track).unwrap();
    assert_eq!(after.selected_voice, 5);
    assert!(after.sample_sources[5]);
    let dir = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(session.document(), &dir.path().join("drop.nota")).unwrap();
    let rows = &saved.manifest()["tracks"][0]["instrument"]["voiceSamples"];
    assert_eq!(rows[0], json!({"voice":5, "sample":"", "extra":6}));
    assert_eq!(rows[1]["name"], "Sample 9");
    let hit = ndms_instruments::render_rhythm_voice(&saved, &saved.manifest()["tracks"][0], 5, 0.8)
        .unwrap();
    assert!(hit.frames.iter().flatten().any(|value| value.abs() > 0.001));
    session.mark_saved_as(saved).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), after);
}

#[test]
fn f1621_sample_replaces_only_the_sound_on_an_occupied_drum_pad() {
    use ndms_racks::MacroMapping;
    for kind in [6, 17, -1, 1] {
        let mut rack = RackState::empty(RackKind::Drum);
        let mut child = Child {
            kind,
            ..Child::default()
        };
        if kind == 1 {
            let mut state = Vec::new();
            for (index, value) in [
                (2, 0.75),
                (4, 0.2),
                (5, 0.8),
                (6, 1.0),
                (8, 0.3),
                (9, 0.7),
                (10, 0.6),
                (15, 0.4),
                (18, 0.9),
            ] {
                state = ndms_instruments::sampler_control_state(
                    &serde_json::Value::Null,
                    &state,
                    index,
                    value,
                )
                .unwrap();
            }
            child.payload = Payload::Bytes(state);
        }
        rack.chains.push(Chain {
            instrument: child,
            name: "Previous".into(),
            trigger: 42,
            gain: 0.45,
            pan: -0.25,
            choke_group: 3,
            tune: 7,
            decay: 0.4,
            mute: true,
            solo: true,
            effects: vec![Child {
                kind: 4,
                bypassed: true,
                ..Default::default()
            }],
            ..Default::default()
        });
        rack.chains.push(Chain {
            trigger: 44,
            name: "Other".into(),
            ..Default::default()
        });
        for device in [-2, 0, -1] {
            if kind < 0 && device == -1 {
                continue;
            }
            rack.mappings.push(MacroMapping {
                macro_index: 0,
                device,
                chain: 0,
                parameter: 0,
                min: 0.0,
                max: 1.0,
                curve: 0,
            });
        }
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":1, "instrument":{"kind":4, "state":state},
                "automation":[{"target":3,"deviceIndex":-1,"chain":0,"slot":-1,"points":[]},
                {"target":3,"deviceIndex":-1,"chain":0,"slot":0,"points":[]}]}]
            }))
            .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let before = session.rack_state(id).unwrap();
        let stamp = session.stamp();
        let target = PreparedSampleTarget::RackInsert {
            rack: id,
            drum_pad: Some(42),
        };
        session
            .assign_prepared_sample(stamp, target, audio(), 60, "Sample 2")
            .unwrap();
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = session.rack_state(id).unwrap();
        let pad = &after.chains[0];
        assert_eq!(pad.instrument.kind, 1);
        let sample = pad.sampler.as_ref().unwrap();
        assert_eq!((sample.root, sample.frames, sample.channels), (42, 2400, 1));
        assert_eq!(sample.samples[0], -0.25);
        let mut expected = before.clone();
        expected.chains[0].name = "Sample 2".into();
        expected.chains[0].instrument = pad.instrument.clone();
        expected.chains[0].sampler = Some(sample.clone());
        if kind != 1 {
            expected.mappings.retain(|m| m.device != -1);
        }
        assert_eq!(after, expected);
        let lanes = session.document().manifest()["tracks"][0]["automation"]
            .as_array()
            .unwrap();
        assert_eq!(lanes.len(), if kind == 1 { 2 } else { 1 });
        assert_eq!(lanes.last().unwrap()["slot"], 0);
        if kind == 1 {
            let values = ndms_instruments::sampler_controls(
                &sample.editor_settings(),
                pad.instrument.payload.bytes(),
            )
            .unwrap();
            assert_eq!([values[2], values[10], values[15]], [0.75, 0.6, 0.4]);
            assert_eq!(&values[4..10], &[0., 1., 0., 0., 0., 1.]);
            assert_eq!(values[18], 0.1);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(id).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(id).unwrap(), after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replaced.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let id = reopened
            .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(id).unwrap(), after);
    }
}

#[test]
fn f1621_nested_drum_drop_adds_a_pad_and_replaces_mosaic_without_touching_siblings() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        instrument: Child {
            kind: 17,
            ..Default::default()
        },
        choke_group: 5,
        ..Default::default()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 6,
            ..Default::default()
        },
        ..Default::default()
    });
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "instrument":{"kind":3, "state":state}}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let pad = |outer_chain, note| PreparedSampleTarget::NestedDrumPad {
        rack,
        outer_chain,
        note,
    };
    for target in [pad(0, 36), pad(1, 100), pad(2, 42)] {
        assert!(
            session
                .assign_prepared_sample(session.stamp(), target, audio(), 60, "Sample 2")
                .is_err()
        );
        assert!(!session.can_undo());
    }
    for (note, slot) in [(99, 1), (36, 0)] {
        let before = session.rack_state(rack).unwrap();
        session
            .assign_prepared_sample(session.stamp(), pad(1, note), audio(), 60, "Sample 2")
            .unwrap();
        let after = session.rack_state(rack).unwrap();
        assert_eq!(after.chains[0], before.chains[0]);
        let pads = &after.chains[1].instrument.payload.rack().unwrap().chains;
        assert_eq!(pads.len(), 2);
        assert_eq!(pads[0].choke_group, 5);
        assert_eq!(pads[slot].trigger, i32::from(note));
        assert_eq!(pads[slot].sampler.as_ref().unwrap().root, i32::from(note));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), after);
    }
}

#[test]
fn f1621_several_samples_fill_the_following_pads_in_one_edit() {
    // RackCardView.Drum.cs:301-313 and 773-822.
    for nested in [false, true] {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            name: "Kept".into(),
            trigger: 37,
            choke_group: 3,
            instrument: Child {
                kind: 6,
                ..Default::default()
            },
            effects: vec![Child {
                kind: 4,
                ..Default::default()
            }],
            ..Default::default()
        });
        let (kind, state) = if nested {
            let mut root = RackState::empty(RackKind::Instrument);
            root.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Default::default()
                },
                ..Default::default()
            });
            (3, root)
        } else {
            (4, drum)
        };
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&state.encode().unwrap())
            .unwrap();
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":kind,"state":state}}]
            }))
            .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let pads = |session: &ProjectSession| {
            let mut root = session.rack_state(rack).unwrap();
            if nested {
                let Payload::Rack(drum) = root.chains.remove(0).instrument.payload else {
                    panic!("nested drum rack")
                };
                *drum
            } else {
                root
            }
        };
        let before = pads(&session);
        let stamp = session.stamp();
        let target = if nested {
            PreparedSampleTarget::NestedDrumPad {
                rack,
                outer_chain: 0,
                note: 36,
            }
        } else {
            PreparedSampleTarget::RackInsert {
                rack,
                drum_pad: Some(36),
            }
        };
        let sample = |note, name| PadSample {
            note,
            name,
            audio: audio(),
        };
        let edit = session
            .prepare_sample_assignment(stamp, target, 60, "Sample 1")
            .unwrap()
            .prepare_named_pads(vec![
                sample(36, PadName::Known("01 Kick".into())),
                sample(37, PadName::LocalFile("my snare".into())),
                sample(39, PadName::LocalFile(String::new())),
            ])
            .unwrap();
        session.commit_preview(edit).unwrap();
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = pads(&session);
        let filled: Vec<_> = after
            .chains
            .iter()
            .map(|pad| {
                let root = pad.sampler.as_ref().unwrap().root;
                (pad.trigger, root, pad.name.as_str())
            })
            .collect();
        assert_eq!(
            filled,
            [
                (37, 37, "my snare"),
                (36, 36, "01 Kick"),
                (39, 39, "Sample 4")
            ]
        );
        assert_eq!(after.chains[0].effects, before.chains[0].effects);
        assert_eq!(after.chains[0].choke_group, 3);

        // The song keeps the file's name for its window, and only a mark of it beside.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pads.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert!(
            !reopened
                .document()
                .manifest()
                .to_string()
                .contains("my snare")
        );
        let id = reopened
            .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        let mut layout =
            ndms_session::rack_layout::RackLayout::from(&reopened.rack_state(id).unwrap());
        layout.hide_local_names(reopened.document().manifest());
        let shared = match &layout.chains[0].nested_drum {
            Some(drum) => &drum.chains,
            None => &layout.chains,
        };
        let shared: Vec<_> = shared.iter().map(|pad| pad.name.as_str()).collect();
        assert_eq!(shared, ["Sample 2", "01 Kick", "Sample 4"]);

        // A preset leaves the song and has no marks, so it takes the numbered names.
        let track = reopened.track_id(0).unwrap();
        let preset =
            ndms_session::preset::capture_rack(&reopened, track, DeviceKind::Instrument, 0)
                .unwrap();
        let rack_kind = if nested {
            RackKind::Instrument
        } else {
            RackKind::Drum
        };
        let saved = RackState::decode(rack_kind, &preset.state).unwrap();
        let saved = match &saved.chains[0].instrument.payload {
            Payload::Rack(drum) => &drum.chains,
            _ => &saved.chains,
        };
        let saved: Vec<_> = saved.iter().map(|pad| pad.name.as_str()).collect();
        assert_eq!(saved, shared);

        session.undo(session.stamp()).unwrap();
        assert_eq!(pads(&session), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(pads(&session), after);
    }
}

#[test]
fn f1621_one_drop_fills_several_pads_of_a_nested_drum_rack_or_none() {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        instrument: Child {
            kind: 17,
            ..Default::default()
        },
        choke_group: 5,
        ..Default::default()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "instrument":{"kind":3, "state":state}}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    let load = |session: &ProjectSession, note, pads: &[u8]| {
        let target = PreparedSampleTarget::NestedDrumPad {
            rack,
            outer_chain: 0,
            note,
        };
        session
            .prepare_sample_assignment(session.stamp(), target, 60, "Sample 1")
            .unwrap()
            .prepare_pads(pads.iter().map(|above| (*above, audio())).collect())
    };
    // Pad 100 does not exist, so the first two stay as they were too.
    assert!(load(&session, 98, &[0, 1, 2]).is_err());
    assert!(load(&session, 36, &[]).is_err());
    let chain = PreparedSampleTarget::RackChain { rack, chain: 0 };
    assert!(
        session
            .prepare_sample_assignment(session.stamp(), chain, 60, "Sample 1")
            .unwrap()
            .prepare_pads(vec![(0, audio())])
            .is_err()
    );

    let (edit, owner) = load(&session, 36, &[0, 2]).unwrap();
    assert_eq!(owner, track);
    session.commit_preview(edit).unwrap();
    let after = session.rack_state(rack).unwrap();
    let pads = &after.chains[0].instrument.payload.rack().unwrap().chains;
    let roots: Vec<_> = pads
        .iter()
        .map(|pad| (pad.trigger, pad.sampler.as_ref().unwrap().root))
        .collect();
    assert_eq!(roots, [(36, 36), (38, 38)]);
    assert_eq!(pads[0].choke_group, 5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
}
