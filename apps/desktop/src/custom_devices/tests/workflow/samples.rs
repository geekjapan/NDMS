// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{DeviceKind, Editor, ProgramDigest, device, mono_wav, project};
use crate::custom_devices::Review;

fn sparse_wav(path: &Path, rate: u32, frames: u32) {
    let mut wav = mono_wav();
    wav[4..8].copy_from_slice(&(36 + frames * 4).to_le_bytes());
    wav[24..28].copy_from_slice(&rate.to_le_bytes());
    wav[28..32].copy_from_slice(&(rate * 4).to_le_bytes());
    wav[40..44].copy_from_slice(&(frames * 4).to_le_bytes());
    let mut file = std::fs::File::create_new(path).unwrap();
    file.write_all(&wav).unwrap();
    file.set_len(44 + u64::from(frames) * 4).unwrap();
    let last = frames.min(rate * 600) - 1;
    file.seek(SeekFrom::Start(44 + u64::from(last) * 4))
        .unwrap();
    file.write_all(&0.625f32.to_le_bytes()).unwrap();
}

fn finish(editor: &mut Editor) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while editor.app.card_job.is_some() {
        editor.app.tick_card_job(&editor.ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn pick(editor: &mut Editor, path: &Path) {
    editor.click("Load sample…");
    editor.picked_file = Some(path.into());
    editor.frame(vec![]);
    assert!(editor.app.card_job.is_some());
}

#[test]
fn f2392_reinspection_distinguishes_an_empty_slot_from_a_returned_wav() {
    use super::super::{Action, Approvals, inspect};
    use std::fs;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap().join("source.nota");
    let (session, _) = project(&root);
    let wav = mono_wav();
    let file = root.join(format!("custom/samples/{}.wav", ProgramDigest::of(&wav)));
    let stamp = session.stamp();
    let stage = DeviceKind::Instrument;
    let mut approvals = Approvals::default();
    let approve = |a: &mut Approvals, review| a.apply(&session, Action::Approve { stamp, review });

    fs::remove_file(&file).unwrap();
    let partial = inspect(&mut approvals, &session, stage);
    fs::write(&file, &wav).unwrap();
    assert!(approve(&mut approvals, partial.clone()).is_err());
    assert!(approvals.telemetry(&partial, stamp).is_none());
    fs::remove_file(&file).unwrap();
    approve(&mut approvals, partial.clone()).unwrap();
    let old = approvals.telemetry(&partial, stamp).unwrap().clone();

    // Files may return without a project edit or a change in the saved state.
    fs::write(&file, &wav).unwrap();
    let restored = inspect(&mut approvals, &session, stage);
    assert_eq!(partial.state.to_bytes(), restored.state.to_bytes());
    assert!(approvals.telemetry(&restored, stamp).is_none());
    fs::write(&file, b"invalid").unwrap();
    assert!(approve(&mut approvals, restored.clone()).is_err());
    assert!(Arc::ptr_eq(
        approvals.telemetry(&partial, stamp).unwrap(),
        &old
    ));
    fs::write(&file, wav).unwrap();
    approve(&mut approvals, restored.clone()).unwrap();
    assert!(!Arc::ptr_eq(
        approvals.telemetry(&restored, stamp).unwrap(),
        &old
    ));
}

#[test]
fn f2392_missing_wav_keeps_the_other_slot_audible_and_can_be_repaired() {
    use crate::custom_devices::Review;
    use ndms_session::Command;
    use std::fs;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (mut session, _) = project(&root.join("input.nota"));
    let stage = DeviceKind::Instrument;
    let id = device(&session, stage).id;
    let mut wav = mono_wav();
    wav[44..48].copy_from_slice(&0.25_f32.to_le_bytes());
    let restore = |device| Command::SetCustomDeviceSample {
        device,
        slot: 1,
        wav: Some(wav.clone()),
    };
    session
        .apply(
            session.stamp(),
            &[
                Command::SetCustomDeviceSource {
                    device: id,
                    source: "const a=sample(); const b=sample();
                export default device({kind:'instrument',voice:{process(){
                    return [a.read(0), b.read(0)];
                }}});"
                        .into(),
                },
                restore(id),
            ],
        )
        .unwrap();
    let path = root.join("pair.nota");
    crate::files::save_copy(session.document(), &path, false).unwrap();
    let file = format!("custom/samples/{}.wav", ProgramDigest::of(&wav));
    let manifest = fs::read(path.join("project.json")).unwrap();
    let read = |e: &Editor| Review::read(e.session(), device(e.session(), stage)).unwrap();
    let approve = |e: &mut Editor| {
        e.click("Custom Instrument");
        e.click("Inspect saved source");
        e.click("Approve this version");
        e.frame(vec![]);
        assert!(e.approved(stage, 0));
    };
    let mut full = Editor::open(&path);
    let saved = read(&full).state.to_bytes();
    approve(&mut full);
    let pan = std::f32::consts::FRAC_1_SQRT_2;
    let expected = [[pan, pan * 0.25]; 128];
    assert_eq!(full.render(), expected);
    fs::rename(path.join(&file), root.join("detached.wav")).unwrap();
    // The running grant still owns the PCM that was verified at approval.
    assert_eq!(full.render(), expected);
    let mut editor = Editor::open(&path);
    assert_eq!(editor.render(), [[0.0; 2]; 128]);
    approve(&mut editor);
    editor.click("Sample slots");
    let shapes = editor.frame(vec![]);
    assert!(
        super::text_positions(&shapes, "b · Missing WAV")
            .next()
            .is_some()
    );
    assert_eq!(editor.render(), [[pan, 0.0]; 128]);
    assert_eq!(read(&editor).state.to_bytes(), saved);
    let incomplete = root.join("incomplete.nota");
    assert!(crate::files::save_copy(editor.session().document(), &incomplete, false).is_err());
    assert!(!incomplete.exists());
    assert_eq!(fs::read(path.join("project.json")).unwrap(), manifest);
    let target = device(editor.session(), stage);
    editor.app.dispatch(
        crate::Action::Commands(vec![restore(target.id)]),
        &editor.ctx,
    );
    assert!(!editor.approved(stage, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(read(&editor).state.to_bytes(), saved);
    assert!(read(&editor).sample_labels[1].contains("Missing WAV"));
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(read(&editor).state.to_bytes(), saved);
    assert_eq!(read(&editor).sample_labels[1], "b · 0.00 s");
    assert!(!editor.approved(stage, 0));
    let recovered = root.join("recovered.nota");
    assert!(editor.app.save_to(&editor.ctx, &recovered, false));
    assert_eq!(fs::read(path.join("project.json")).unwrap(), manifest);
    assert!(!path.join(&file).exists());
    assert_eq!(fs::read(recovered.join(file)).unwrap(), wav);
    let mut reopened = Editor::open(&recovered);
    assert!(!reopened.approved(stage, 0));
    assert_eq!(read(&reopened).state.to_bytes(), saved);
    approve(&mut reopened);
    assert_eq!(reopened.render(), expected);
}

/// Nota leaves a slot silent when its WAV cannot be read (CustomDeviceService.cs:385-405).
#[test]
fn f2392_a_damaged_wav_silences_only_its_own_slot() {
    use ndms_session::Command;
    use std::fs;

    let kind = DeviceKind::Instrument;
    let wav = level_wav(0.25);
    let mut other = wav.clone();
    other[44..48].copy_from_slice(&0.75_f32.to_le_bytes());
    for damaged in [&b"invalid"[..], &wav[..48], &other] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (mut session, _) = project(&root.join("input.nota"));
        let device = device(&session, kind).id;
        let source = "const a=sample(); const b=sample();
            export default device({kind:'instrument',voice:{process(){
                return [a.read(0), b.read(0)];
            }}});";
        let commands = [
            Command::SetCustomDeviceSource {
                device,
                source: source.into(),
            },
            Command::SetCustomDeviceSample {
                device,
                slot: 1,
                wav: Some(wav.clone()),
            },
        ];
        session.apply(session.stamp(), &commands).unwrap();
        let path = root.join("pair.nota");
        crate::files::save_copy(session.document(), &path, false).unwrap();
        let file = path.join(format!("custom/samples/{}.wav", ProgramDigest::of(&wav)));
        fs::write(&file, damaged).unwrap();

        let mut editor = Editor::open(&path);
        let warning = "Sample slot 2 is silent. Its WAV is missing or damaged.";
        let warned = |editor: &mut Editor| {
            let shapes = editor.frame(vec![]);
            super::text_positions(&shapes, warning).next().is_some()
        };
        let approve = |editor: &mut Editor| {
            editor.click("Inspect saved source");
            assert!(!editor.approved(kind, 0));
            editor.click("Approve this version");
            editor.frame(vec![]);
            assert!(editor.approved(kind, 0));
        };
        editor.click("Custom Instrument");
        approve(&mut editor);
        let pan = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(editor.render(), [[pan, 0.0]; 128]);
        assert!(warned(&mut editor));

        // The user's edit of the other slot keeps the approval and the silent slot.
        let half = root.join("half.wav");
        fs::write(&half, level_wav(0.5)).unwrap();
        editor.click("Sample slots");
        pick(&mut editor, &half);
        finish(&mut editor);
        assert!(editor.approved(kind, 0));
        assert_eq!(editor.render(), [[pan * 0.5, 0.0]; 128]);
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
        assert_eq!(fs::read(&file).unwrap(), damaged);

        // Once the file is repaired, a new approval loads it.
        fs::write(&file, &wav).unwrap();
        editor.frame(vec![]);
        editor.frame(vec![]);
        editor.click("Sample slots");
        approve(&mut editor);
        assert_eq!(editor.render(), [[pan, pan * 0.25]; 128]);
        assert!(!warned(&mut editor));
    }
}

fn level_wav(level: f32) -> Vec<u8> {
    let mut wav = mono_wav();
    for frame in [44, 48] {
        wav[frame..frame + 4].copy_from_slice(&level.to_le_bytes());
    }
    wav
}

/// Nota trusts a source, so its samples come and go without a new approval
/// (CustomDeviceService.cs:408-450). NDMS keeps the approval only for the edit
/// that the user makes on the device itself.
#[test]
fn f2392_loading_and_removing_a_sample_keeps_the_approval() {
    let kind = DeviceKind::Instrument;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let wav = root.join("half.wav");
    std::fs::write(&wav, level_wav(0.5)).unwrap();
    let mut editor = Editor::open(&path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let full = editor.render();
    assert_ne!(full, [[0.0; 2]; 128]);
    let half = full.map(|frame| frame.map(|v| v * 0.5));
    let silent = [[0.0; 2]; 128];
    editor.click("Sample slots");
    pick(&mut editor, &wav);
    finish(&mut editor);
    assert!(editor.approved(kind, 0), "loading a sample");
    assert_eq!(editor.render(), half);
    editor.frame(vec![]);
    editor.frame(vec![]);
    let shapes = editor.frame(vec![]);
    let bound = super::text_positions(&shapes, "Slot 1 · Bound")
        .next()
        .unwrap();
    // The key wraps under the name of the slot in the narrow card.
    let remove = super::text_positions(&shapes, "Remove")
        .filter(|pos| pos.y > bound.y - 5.0)
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .filter(|pos| pos.y - bound.y < 60.0)
        .unwrap();
    editor.click_at(remove);
    editor.frame(vec![]);
    assert!(editor.approved(kind, 0), "removing a sample");
    assert_eq!(editor.render(), silent);
    // Undo and redo move between versions that this approval already covered.
    for (action, sound) in [
        (crate::Action::Undo, half),
        (crate::Action::Undo, full),
        (crate::Action::Redo, half),
        (crate::Action::Redo, silent),
    ] {
        editor.app.dispatch(action, &editor.ctx);
        assert!(editor.approved(kind, 0));
        assert_eq!(editor.render(), sound);
    }
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    editor.frame(vec![]);
    editor.click("Revoke approval");
    editor.frame(vec![]);
    assert!(!editor.approved(kind, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert!(
        !editor.approved(kind, 0),
        "a revoked approval stays revoked"
    );
    assert_eq!(editor.render(), silent);
}

#[test]
fn f2392_a_sample_edit_never_creates_an_approval() {
    let kind = DeviceKind::Instrument;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let wav = root.join("half.wav");
    std::fs::write(&wav, level_wav(0.5)).unwrap();
    let store = super::MemoryStorage::default();

    // A source that nobody has approved stays silent with its new sample.
    let mut unknown = Editor::open_with_storage(&path, Some(&store));
    unknown.click("Custom Instrument");
    unknown.click("Inspect saved source");
    unknown.click("Sample slots");
    pick(&mut unknown, &wav);
    finish(&mut unknown);
    assert!(!unknown.approved(kind, 0));
    assert_eq!(unknown.render(), [[0.0; 2]; 128]);

    // An edit that comes from elsewhere is not the user's edit on this device.
    let mut editor = Editor::open_with_storage(&path, Some(&store));
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve and remember on this computer");
    editor.frame(vec![]);
    let id = device(editor.session(), kind).id;
    let outside = |wav| {
        crate::Action::Commands(vec![ndms_session::Command::SetCustomDeviceSample {
            device: id,
            slot: 0,
            wav,
        }])
    };
    editor
        .app
        .dispatch(outside(Some(level_wav(0.25))), &editor.ctx);
    assert!(!editor.approved(kind, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert!(editor.approved(kind, 0), "the remembered version");

    // The kept approval covers this open project only. Another session asks again,
    // and so does a bundle whose files were rewritten after it was saved.
    editor.frame(vec![]);
    editor.click("Sample slots");
    pick(&mut editor, &wav);
    finish(&mut editor);
    assert!(editor.approved(kind, 0));
    let mut store = store;
    eframe::App::save(&mut editor.app, &mut store);
    let saved = root.join("saved.nota");
    assert!(editor.app.save_to(&editor.ctx, &saved, false));
    assert!(editor.approved(kind, 0));
    let mut reopened = Editor::open_with_storage(&saved, Some(&store));
    assert!(!reopened.approved(kind, 0));
    assert_eq!(reopened.render(), [[0.0; 2]; 128]);
    let sample = format!("custom/samples/{}.wav", ProgramDigest::of(&level_wav(0.5)));
    std::fs::write(saved.join(sample), level_wav(0.75)).unwrap();
    let mut rewritten = Editor::open_with_storage(&saved, Some(&store));
    assert!(!rewritten.approved(kind, 0));
    assert_eq!(rewritten.render(), [[0.0; 2]; 128]);
}

#[test]
fn f2392_named_sample_row_accepts_file_library_and_factory_drops() {
    use crate::browser::{BrowserAudio, ClipSample, kit_samples};
    use eframe::egui::{self, Event};
    use ndms_session::ClipKind;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let wav = root.join("named.wav");
    sparse_wav(&wav, 8_000, 8_000 * 2);
    std::fs::create_dir_all(path.join("samples")).unwrap();
    sparse_wav(&path.join("samples/song.wav"), 8_000, 8_000 * 3);
    let manifest = path.join("project.json");
    let mut song: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    song["tracks"].as_array_mut().unwrap().push(serde_json::json!({"type":0, "audioClips":[
        {"sample":"samples/song.wav","startBeat":4,"sourceOffsetFrames":4000,"lengthFrames":16_000}
    ]}));
    std::fs::write(&manifest, song.to_string()).unwrap();
    for kind in ["file", "library", "clip", "factory"] {
        let mut editor = Editor::open(&path);
        editor.click("Custom Instrument");
        editor.click("Inspect saved source");
        editor.click("Sample slots");
        let display = editor.frame(vec![]);
        let point = super::text_positions(&display, "sampleA · 0.00 s")
            .next()
            .unwrap();
        assert_eq!(super::text_positions(&display, "Load sample…").count(), 1);
        let stamp = editor.session().stamp();
        let mut files = vec![];
        match kind {
            "file" => files.push(egui::DroppedFile {
                path: Some(wav.clone()),
                ..Default::default()
            }),
            "library" => egui::DragAndDrop::set_payload(&editor.ctx, BrowserAudio(wav.clone())),
            // CustomSampleRows.cs:104 takes a clip's exported file like any other sample.
            "clip" => {
                let session = editor.session();
                let clip = session
                    .clip_id(session.track_id(1).unwrap(), ClipKind::Audio, 0)
                    .unwrap();
                egui::DragAndDrop::set_payload(&editor.ctx, ClipSample { stamp, clip });
            }
            _ => {
                let sound =
                    kit_samples::Sound::find(Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
                egui::DragAndDrop::set_payload(&editor.ctx, kit_samples::Drag { sound, stamp });
            }
        }
        editor.frame_with_files(
            vec![
                Event::PointerMoved(point),
                Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            files,
        );
        editor.frame(vec![]);
        assert!(editor.app.card_job.is_some(), "{kind}");
        finish(&mut editor);
        assert_eq!(
            editor.session().stamp().revision,
            stamp.revision + 1,
            "{kind}"
        );
        editor.frame(vec![]);
        let display = editor.frame(vec![]);
        if kind != "factory" {
            assert!(
                super::text_positions(&display, "Sample PCM · 0.06 MiB")
                    .next()
                    .is_some()
            );
            assert!(
                super::text_positions(&display, "sampleA · 2.00 s")
                    .next()
                    .is_some()
            );
        }
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
        assert!(!editor.app.dirty());
    }
}

#[test]
fn f2392_a_rejected_file_does_not_change_the_approved_sample() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    editor.click("Sample slots");
    let stamp = editor.session().stamp();
    let original = editor.session().document().manifest().clone();
    let sound = editor.render();
    let wav = root.join("too-slow.wav");
    sparse_wav(&wav, 7_999, 16);
    pick(&mut editor, &wav);
    finish(&mut editor);
    assert_eq!(editor.session().stamp(), stamp);
    assert_eq!(editor.session().document().manifest(), &original);
    assert!(!editor.session().can_undo());
    assert!(editor.approved(DeviceKind::Instrument, 0));
    assert_eq!(editor.render(), sound);
    let error = &editor.app.notice.as_ref().unwrap().message;
    assert!(error.contains("sample rate"), "{error}");
}

/// Nota limits the length of each slot and never their sum (CustomInstrument.cpp:100-105).
#[test]
fn f2392_the_slots_of_an_instrument_have_no_common_size_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let instrument = device(editor.session(), DeviceKind::Instrument);
    let wav = root.join("long.wav");
    sparse_wav(&wav, 48_000, 90 * 48_000);
    let data = std::fs::read(wav).unwrap();
    let session = &mut editor.app.workspace.as_mut().unwrap().session;
    for slot in 1..8 {
        let preview = session
            .command_snapshot()
            .preview_custom_sample(instrument.id, slot, &data)
            .unwrap();
        session.commit_preview(preview).unwrap();
    }
    // The command that scripts use has a limit for its own WAV only.
    let command = ndms_session::Command::SetCustomDeviceSample {
        device: instrument.id,
        slot: 7,
        wav: Some(mono_wav()),
    };
    session.apply_manual(session.stamp(), &[command]).unwrap();
    session.undo(session.stamp()).unwrap();
    let preview = session
        .command_snapshot()
        .preview_custom_sample(instrument.id, 0, &data)
        .unwrap();
    session.commit_preview(preview).unwrap();
    let review = Review::read(session, instrument).unwrap();
    assert!(review.sample_pcm_bytes.unwrap() > 128 << 20);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    assert!(editor.approved(DeviceKind::Instrument, 0));
    editor.render();
}

#[test]
#[ignore = "loads ten minutes of audio at 96 kHz and twice at 48 kHz"]
fn f2392_ten_minutes_fit_in_every_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let instrument = device(editor.session(), DeviceKind::Instrument);
    for (slot, rate) in [(0, 96_000), (1, 48_000), (2, 48_000)] {
        let wav = root.join(format!("{slot}.wav"));
        // Nota keeps the first ten minutes of a longer file.
        sparse_wav(&wav, rate, 610 * rate);
        let data = crate::custom_devices::import::sample(&wav).unwrap();
        assert_eq!(data.len(), 600 * rate as usize * 4 + 44);
        let session = &mut editor.app.workspace.as_mut().unwrap().session;
        let preview = session
            .command_snapshot()
            .preview_custom_sample(instrument.id, slot, &data)
            .unwrap();
        session.commit_preview(preview).unwrap();
    }
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    assert!(editor.approved(DeviceKind::Instrument, 0));
    editor.render();
}

#[test]
fn f2392_pcm_display_counts_undeclared_and_repeated_slots_and_reports_missing_audio() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let instrument = device(editor.session(), DeviceKind::Instrument);
    let wav = root.join("two.wav");
    sparse_wav(&wav, 8_000, 16_000);
    let data = std::fs::read(wav).unwrap();
    let edit = |slot| ndms_session::Command::SetCustomDeviceSample {
        device: instrument.id,
        slot,
        wav: Some(data.clone()),
    };
    editor
        .app
        .dispatch(crate::Action::Commands(vec![edit(1), edit(7)]), &editor.ctx);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Sample slots");
    let display = editor.frame(vec![]);
    assert!(
        super::text_positions(&display, "Sample PCM · 0.12 MiB")
            .next()
            .is_some()
    );
    assert_eq!(super::text_positions(&display, "Unused slot").count(), 2);
    let digest = ProgramDigest::of(&mono_wav());
    std::fs::rename(
        path.join(format!("custom/samples/{digest}.wav")),
        root.join("missing.wav"),
    )
    .unwrap();
    editor.click("Inspect saved source");
    let display = editor.frame(vec![]);
    assert!(
        super::text_positions(
            &display,
            "Sample PCM unavailable. Check the bound WAV files."
        )
        .next()
        .is_some()
    );
}

#[test]
fn f2392_picking_a_long_wav_is_one_edit_and_a_stale_job_cannot_replace_the_newer_slot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    assert!(editor.approved(DeviceKind::Instrument, 0));
    editor.click("Sample slots");
    let expected = editor.session().stamp();
    let original = editor.session().document().manifest().clone();
    let wav = root.join("long.wav");
    sparse_wav(&wav, 8000, 8000 * 31);
    pick(&mut editor, &wav);
    assert_eq!(editor.session().stamp(), expected);
    finish(&mut editor);
    assert_eq!(editor.session().stamp().revision, expected.revision + 1);
    // Nota trusts the source whatever its samples are (CustomDeviceService.cs:408-450).
    assert!(editor.approved(DeviceKind::Instrument, 0));
    let kind = DeviceKind::Instrument;
    let source =
        crate::custom_devices::Review::read(editor.session(), device(editor.session(), kind))
            .unwrap();
    let package = root.join("long.notadevice");
    editor
        .app
        .browser
        .saved_devices
        .export_device(
            editor.session(),
            editor.session().stamp(),
            device(editor.session(), kind),
            Some(&source),
            &crate::custom_devices::export::Destination::new(&package),
        )
        .unwrap();
    let other = root.join("other.nota");
    project(&other);
    let mut imported = Editor::open(&other);
    let previous = imported.session().document().manifest().clone();
    imported.click("Custom Instrument");
    imported.click("Inspect saved source");
    imported.click("Edit source");
    imported.click("Load DSP file into draft…");
    imported.picked_file = Some(package);
    imported.frame(vec![]);
    imported.click("Validate draft");
    let stamp = imported.session().stamp();
    imported.click("Save source");
    assert_eq!(imported.session().stamp().revision, stamp.revision + 1);
    let review =
        crate::custom_devices::Review::read(imported.session(), device(imported.session(), kind))
            .unwrap();
    assert_eq!(review.samples, source.samples);
    assert!(!imported.approved(kind, 0));
    imported.app.dispatch(crate::Action::Undo, &imported.ctx);
    assert_eq!(imported.session().document().manifest(), &previous);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(editor.session().document().manifest(), &original);
    let session = editor.session();
    let stamp = session.stamp();
    let target = device(session, DeviceKind::Instrument).id;
    editor
        .app
        .begin_custom_sample(
            &editor.ctx,
            stamp,
            target,
            0,
            crate::browser::AudioDrop::File(wav),
        )
        .unwrap();
    editor.app.dispatch(
        crate::Action::Commands(vec![ndms_session::Command::SetCustomDeviceSample {
            device: target,
            slot: 0,
            wav: None,
        }]),
        &editor.ctx,
    );
    let cleared = editor.session().stamp();
    assert_ne!(stamp, cleared);
    finish(&mut editor);
    assert_eq!(editor.session().stamp(), cleared);
    assert!(
        editor
            .app
            .notice
            .as_ref()
            .is_some_and(|notice| notice.message.contains("changed"))
    );
}

#[test]
#[ignore = "writes and checks a ten-minute custom sample, history and checkout"]
fn f2392_ten_minutes_of_48k_pcm_survive_save_approval_and_history() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let wav = root.join("ten-minutes-plus.wav");
    sparse_wav(&wav, 48_000, 48_000 * 601);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Sample slots");
    pick(&mut editor, &wav);
    finish(&mut editor);
    let destination = root.join("saved.nota");
    assert!(
        editor.app.save_to(&editor.ctx, &destination, false),
        "{:?}",
        editor.app.notice.as_ref().map(|n| &n.message)
    );
    let history = ndms_history::read_history(&destination).unwrap();
    let restored = root.join("restored.nota");
    ndms_history::checkout_version(&destination, &history.head.unwrap(), &restored).unwrap();
    let mut reopened = Editor::open(&restored);
    assert!(!reopened.approved(DeviceKind::Instrument, 0));
    let doc = reopened.session().document();
    let row = doc.manifest()["scripting"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["fingerprint"] != ProgramDigest::of(&mono_wav()).to_string())
        .unwrap();
    let file = doc
        .resolve_bundle_file(row["file"].as_str().unwrap())
        .unwrap();
    let mut input = std::fs::File::open(file).unwrap();
    assert_eq!(input.metadata().unwrap().len(), 115_200_044);
    input.seek(SeekFrom::End(-4)).unwrap();
    let mut last = [0; 4];
    std::io::Read::read_exact(&mut input, &mut last).unwrap();
    assert_eq!(f32::from_le_bytes(last), 0.625);
    reopened.approve_all();
    assert!(reopened.approved(DeviceKind::Instrument, 0));
    assert!(reopened.render()[0][0].abs() > 0.0);
}
