// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_engine::Renderer;
use ndms_instruments::read_parameter_values;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::ProjectSession;
use serde_json::json;

#[test]
fn mosaic_program_install_requires_prepared_files_and_survives_reopen() {
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: (0..4800)
                .map(|i| [((i % 96) as f32 - 48.0) * 0.005; 2])
                .collect(),
        }),
        1,
    )
    .unwrap();
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let settings = &[("volume", 0.75)];
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    for rejected in [
        program.replace("bundleSample:0", "/tmp/ambient.wav"),
        program.replace("bundleSample:0", "bundleSample:1"),
        program.replace("file bundleSample:0", "file bundleSample:0 sf2=3"),
    ] {
        assert!(
            session
                .preview_mosaic_program(
                    session.stamp(),
                    Some(track),
                    "Synthetic",
                    &rejected,
                    vec![sample.clone()],
                    settings,
                )
                .is_err()
        );
    }
    let (preview, affected) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Synthetic",
            program,
            vec![sample],
            settings,
        )
        .unwrap();
    assert_eq!(affected, track);
    assert!(session.document().manifest()["tracks"][0]["instrument"]["state"].is_null());
    session.commit_preview(preview).unwrap();
    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let instrument = &reopened.manifest()["tracks"][0]["instrument"];
    let reference = instrument["mosaicSamples"][0]["sample"].as_str().unwrap();
    assert!(reference.starts_with("samples/") && reference.ends_with(".wav"));
    assert_eq!(
        read_parameter_values(&reopened, instrument).unwrap()[0],
        0.75
    );
    assert_eq!(render(&reopened), pcm);
    session.mark_saved_as(reopened).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"].is_null());
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(render(session.document()), pcm);
}

#[test]
fn mosaic_batch_keeps_only_referenced_candidate_states_and_preserves_undo() {
    use std::collections::BTreeSet;

    use ndms_instruments::{mosaic_program_text, with_mosaic_program};
    use ndms_session::{Command, DeviceKind, MosaicEdit, MosaicGroupEdit};

    // Exercise both retained bytes and the existing large-state disk fallback.
    for name_size in [20, 64 * 1024] {
        let program = format!(
            "mosaic 1\nname {}\ngroup name=Original\n",
            "a".repeat(name_size)
        );
        let original = with_mosaic_program(None, &program).unwrap();
        let with_gain = |gain: i32| {
            with_mosaic_program(
                None,
                &program.replace(
                    "group name=Original",
                    &format!("group name=Original gain={gain}"),
                ),
            )
            .unwrap()
        };
        let reference_for =
            |bytes: &[u8]| ProjectDocument::new().with_plugin_state(bytes).unwrap().1;
        let nested_value = reference_for(&with_gain(-6));
        let nested_key = reference_for(&with_gain(-5));

        let (document, original_ref) = ProjectDocument::new().with_plugin_state(&original).unwrap();
        let (document, preexisting) = document
            .with_plugin_state(b"pre-existing staged bytes")
            .unwrap();
        let original_path = document.resolve_bundle_file(&original_ref).unwrap();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"type":1,"instrument":{"kind":17,"state":original_ref}},
            {"type":1,"instrument":{"kind":17,"state":original_ref}}
        ]);
        manifest["unknownExtension"] =
            json!([{"state":nested_value}, {(nested_key.clone()): true}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let before = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let group_gain = |gain_db| Command::EditMosaic {
            track,
            edit: MosaicEdit::Group {
                index: Some(0),
                changes: MosaicGroupEdit {
                    gain_db: Some(gain_db),
                    ..MosaicGroupEdit::default()
                },
            },
        };
        let edit_volume = |value| Command::SetBuiltinDeviceParameters {
            track,
            chain: DeviceKind::Instrument,
            device_index: 0,
            values: vec![(0, value)],
        };
        let bad = Command::EditMosaic {
            track,
            edit: MosaicEdit::Zone {
                index: 0,
                changes: None,
            },
        };
        assert!(
            session
                .preview(stamp, &[group_gain(-1.), edit_volume(0.25), bad])
                .is_err()
        );
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            2
        );

        let mut commands = vec![group_gain(-6.), group_gain(-5.)];
        for step in 1..=20 {
            commands.push(group_gain(f64::from(step)));
            commands.push(edit_volume(f64::from(step) / 32.));
        }
        let next = session.apply(stamp, &commands).unwrap();
        let document = session.document();
        let files_after_commit = if name_size == 20 { 2 } else { 5 };
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            files_after_commit
        );
        let current_ref = document.manifest()["tracks"][0]["instrument"]["state"]
            .as_str()
            .unwrap();
        assert_eq!(
            document.manifest()["tracks"][1]["instrument"]["state"],
            original_ref
        );
        assert_eq!(
            document.manifest()["unknownExtension"],
            before["unknownExtension"]
        );
        let current = std::fs::read(document.resolve_bundle_file(current_ref).unwrap()).unwrap();
        assert!(
            mosaic_program_text(Some(&current))
                .unwrap()
                .contains("group name=Original gain=20")
        );
        assert_eq!(
            read_parameter_values(document, &document.manifest()["tracks"][0]["instrument"])
                .unwrap()[0],
            0.625
        );
        let staged = document
            .staged_plugin_states()
            .map(|entry| entry.unwrap().0)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            staged,
            [
                original_ref.as_str(),
                preexisting.as_str(),
                nested_value.as_str(),
                nested_key.as_str(),
                current_ref
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(
            std::fs::read_dir(original_path.parent().unwrap())
                .unwrap()
                .count(),
            staged.len()
        );

        session.undo(next).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(std::fs::read(&original_path).unwrap(), original);
        let redo = session.redo(session.stamp()).unwrap();
        assert_eq!(session.stamp(), redo);
        assert_eq!(
            session.document().manifest()["unknownExtension"],
            before["unknownExtension"]
        );
    }
}

#[test]
fn mosaic_group_exclusion_applies_to_attack_and_release_only_in_the_selected_group() {
    use ndms_session::{Command, MosaicEdit};
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "tracks": [{"type":1,"instrument":{"kind":17}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 4800],
        }),
        1,
    )
    .unwrap();
    let program = "mosaic 1\nfile bundleSample:0\ngroup name=Test%20layer seq=2 gain=-6\ngroup\ngroup\n\
        zone f=0 root=60 seq=2 off=7\nzone f=0 g=1 root=61 excl=5 off=3\nzone f=0 trig=1 root=62 off=8\n";
    let (preview, _) = session
        .preview_mosaic_program(
            session.stamp(),
            Some(track),
            "Test",
            program,
            vec![sample],
            &[],
        )
        .unwrap();
    session.commit_preview(preview).unwrap();
    let before = session.mosaic_layout(track).unwrap();
    assert_eq!(before.groups[0].name, "Test layer");
    assert_eq!(before.zones[0].step, 2);
    let command = |index, exclusive, off_by| Command::EditMosaic {
        track,
        edit: MosaicEdit::GroupExclusive {
            index,
            exclusive,
            off_by,
        },
    };
    let initial = session.stamp();
    for invalid in [
        command(0, Some(65), None),
        command(0, None, Some(65)),
        command(0, None, None),
        command(2, Some(1), None),
        command(3, None, Some(1)),
    ] {
        assert!(session.apply(initial, &[invalid]).is_err());
        assert_eq!(session.stamp(), initial);
    }
    session
        .apply(initial, &[command(0, Some(64), None)])
        .unwrap();
    let edited = session.mosaic_layout(track).unwrap();
    assert_eq!(edited.groups, before.groups);
    assert_eq!(edited.zones[1], before.zones[1]);
    for i in [0, 2] {
        assert_eq!(edited.zones[i].exclusive_group, 64);
        assert_eq!(edited.zones[i].off_by, before.zones[i].off_by);
    }
    session
        .apply(session.stamp(), &[command(0, Some(0), Some(13))])
        .unwrap();
    let changed = session.mosaic_layout(track).unwrap();
    for i in [0, 2] {
        assert_eq!(
            (changed.zones[i].exclusive_group, changed.zones[i].off_by),
            (0, 13)
        );
    }
    assert_eq!(changed.zones[1], before.zones[1]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("groups.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        reopened
            .mosaic_layout(reopened.track_id(0).unwrap())
            .unwrap(),
        changed
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.mosaic_layout(track).unwrap(), edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.mosaic_layout(track).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.mosaic_layout(track).unwrap(), edited);
}

// Nota drops a pathless file and a zone without a file when it reads the program
// (MosaicProgram.cs), so its edits and its zone numbers skip them.
#[test]
fn edits_and_scripts_number_only_the_zones_that_are_loaded() {
    use ndms_instruments::with_mosaic_program;
    use ndms_session::{MosaicEdit, MosaicZoneEdit};

    let program = "mosaic 2\nfile\nfile samples:a.wav\ngroup name=Main\nzone f=7 root=1\n\
                   zone f=0kept root=60\nsparkle x=1\nzone root=2\nzone f=0 root=62\n";
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&with_mosaic_program(None, program).unwrap())
        .unwrap();
    let document = document
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":17,"state":state}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let roots = |session: &ProjectSession| {
        session
            .mosaic_zone_layout(track)
            .unwrap()
            .iter()
            .map(|zone| (zone.file, zone.root))
            .collect::<Vec<_>>()
    };
    assert_eq!(roots(&session), [(0, 60), (0, 62)]);

    let change = MosaicZoneEdit {
        root: Some(72),
        ..Default::default()
    };
    let mut script = session.script_mosaic_snapshot(track, 128 * 1024).unwrap();
    let edit = MosaicEdit::Zone {
        index: 1,
        changes: Some(change),
    };
    edit.stage_script(&mut script).unwrap();
    let staged = ndms_instruments::mosaic_zone_layout(&script).unwrap();
    session
        .edit_mosaic_zone(session.stamp(), track, 1, Some(&change))
        .unwrap();
    assert_eq!(roots(&session), [(0, 60), (0, 72)]);
    assert_eq!(staged, session.mosaic_zone_layout(track).unwrap());
    session
        .edit_mosaic_zone(session.stamp(), track, 0, None)
        .unwrap();
    assert_eq!(roots(&session), [(0, 72)]);
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    let state = session
        .document()
        .resolve_bundle_file(instrument["state"].as_str().unwrap())
        .unwrap();
    let state = std::fs::read(state).unwrap();
    let text = ndms_instruments::mosaic_program_text(Some(&state)).unwrap();
    assert!(text.contains("sparkle x=1"), "{text}");
}

// Nota's card keeps a loop crossfade in seconds and its program reader stops at two
// (MosaicInstrumentCard.cs:499, MosaicProgram.cs:280).
#[test]
fn f1273_a_zone_edit_sets_the_loop_crossfade() {
    use ndms_instruments::with_mosaic_program;
    use ndms_session::{MosaicEdit, MosaicZoneEdit};

    let program = "mosaic 1\nfile samples:a.wav\ngroup name=Main\n\
                   zone f=0 g=0 root=60 lm=1 ls=100 le=900 xf=0.1\nzone f=0 g=0 root=62\n";
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&with_mosaic_program(None, program).unwrap())
        .unwrap();
    let document = document
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":17,"state":state}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let fades = |session: &ProjectSession| {
        session
            .mosaic_zone_layout(track)
            .unwrap()
            .iter()
            .map(|zone| zone.crossfade)
            .collect::<Vec<_>>()
    };
    assert_eq!(fades(&session), [0.1, 0.0]);

    let change = |crossfade| MosaicZoneEdit {
        crossfade: Some(crossfade),
        ..Default::default()
    };
    let mut script = session.script_mosaic_snapshot(track, 128 * 1024).unwrap();
    for (index, seconds, expected) in [(0, 0.25, [0.25, 0.0]), (1, 9.0, [0.25, 2.0])] {
        MosaicEdit::Zone {
            index,
            changes: Some(change(seconds)),
        }
        .stage_script(&mut script)
        .unwrap();
        session
            .edit_mosaic_zone(session.stamp(), track, index, Some(&change(seconds)))
            .unwrap();
        assert_eq!(fades(&session), expected);
        assert_eq!(
            ndms_instruments::mosaic_zone_layout(&script)
                .unwrap()
                .iter()
                .map(|zone| zone.crossfade)
                .collect::<Vec<_>>(),
            expected
        );
    }
    session
        .edit_mosaic_zone(session.stamp(), track, 0, Some(&change(-1.0)))
        .unwrap();
    assert_eq!(fades(&session), [0.0, 2.0]);
    let stamp = session.stamp();
    assert!(
        session
            .edit_mosaic_zone(stamp, track, 0, Some(&change(f64::NAN)))
            .is_err()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(fades(&session), [0.25, 2.0]);
}

// An SFZ can bring thousands of samples, so its files stay closed and undecoded until playback.
#[test]
fn file_backed_samples_play_save_and_leave_with_the_edit() {
    use ndms_project::{ProjectError, StagedWav, StreamedAudio};

    let staged = |level: f32| -> StagedWav {
        StreamedAudio::stage_wav_with::<ProjectError>(|out| {
            let audio = Audio {
                sample_rate: 48_000,
                frames: (0..4800)
                    .map(|i| [((i % 96) as f32 - 48.0) * level; 2])
                    .collect(),
            };
            audio.write_wav_to(out, 1).unwrap();
            Ok(())
        })
        .unwrap()
        .into()
    };
    let samples = vec![staged(0.005), staged(0.002)];
    let paths: Vec<_> = samples
        .iter()
        .map(|asset| asset.path().to_owned())
        .collect();
    #[cfg(target_os = "linux")]
    let open_files = || {
        std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| std::fs::read_link(entry.unwrap().path()).ok())
            .filter(|file| paths.contains(file))
            .count()
    };
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":17},"midiClips":[{
                "startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0,"length":1,"velocity":0.8},
                    {"pitch":61,"start":0,"length":1,"velocity":0.8}]
            }]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let program = "mosaic 1\nfile bundleSample:0\nfile bundleSample:1\ngroup\n\
                   zone f=0 root=60 klo=60 khi=60\nzone f=1 root=61 klo=61 khi=61\n";
    let (preview, _) = session
        .preview_mosaic_program(session.stamp(), Some(track), "", program, samples, &[])
        .unwrap();
    session.commit_preview(preview).unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(open_files(), 0);

    let render = |document: &ProjectDocument| {
        Renderer::prepare(document, 48_000)
            .unwrap()
            .render(2400, 120)
            .unwrap()
            .frames
    };
    let pcm = render(session.document());
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Files.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    session.undo(session.stamp()).unwrap();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::RenameTrack {
                track,
                name: "Later".into(),
            }],
        )
        .unwrap();
    drop(session);
    assert!(paths.iter().all(|path| !path.exists()));
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(render(&reopened), pcm);
}

#[test]
fn f1273_4096_zone_preview_commits_in_a_single_step() {
    use std::fmt::Write;
    use std::time::Instant;

    let mut session = ProjectSession::new(ProjectDocument::new());
    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.2; 2]; 64],
    });
    let sample = PreparedAudio::stage(audio, 1).unwrap();
    let samples = vec![sample; 4096];
    let mut program = String::from("mosaic 1\ngroup\n");
    for i in 0..4096usize {
        writeln!(program, "file bundleSample:{i}").unwrap();
        let note = 36 + (i / 64) as u8;
        writeln!(
            program,
            "zone f={i} root={note} klo={note} khi={note} seq={}",
            i % 64 + 1
        )
        .unwrap();
    }
    let preset =
        ndms_session::PreparedFactoryMosaicPreset::from_import(program, samples, Vec::new())
            .unwrap();
    let reservation = session.reserve_track();
    let track = reservation.id();
    let commands = vec![
        ndms_session::Command::CreateReservedTrack {
            reservation,
            kind: ndms_session::TrackKind::Instrument,
            name: ndms_session::TrackKind::DEFAULT_INSTRUMENT_NAME.to_owned(),
        },
        ndms_session::Command::InsertDevice {
            track,
            kind: ndms_session::DeviceKind::Instrument,
            builtin_kind: 17,
            index: 0,
        },
        ndms_session::Command::LoadFactoryMosaicPreset {
            track,
            chain: None,
            preset,
        },
        ndms_session::Command::CreateMidiClip {
            track,
            start_beat: 0.0,
            length_beats: 4.0,
        },
    ];
    let t0 = Instant::now();
    let preview = session.command_snapshot().preview(&commands).unwrap();
    let preview_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    session.commit_preview(preview).unwrap();
    let commit_ms = t1.elapsed().as_secs_f64() * 1000.0;
    eprintln!("4096-zone preview={preview_ms:.2}ms commit_preview={commit_ms:.2}ms");
    assert_eq!(session.mosaic_zone_layout(track).unwrap().len(), 4096);
}
