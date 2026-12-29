// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{DeviceKind, Editor, ProgramDigest, device, mono_wav, project};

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
fn f2392_named_sample_row_accepts_file_library_and_factory_drops() {
    use crate::browser::{BrowserAudio, kit_samples};
    use eframe::egui::{self, Event};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let path = root.join("source.nota");
    project(&path);
    let wav = root.join("named.wav");
    sparse_wav(&wav, 8_000, 8_000 * 2);
    for kind in ["file", "library", "factory"] {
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
                super::text_positions(&display, "Sample PCM · 0.06 / 128 MiB")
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
fn f2392_pcm_limit_rejects_one_extra_frame_without_changing_the_approved_sample() {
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
    let wav = root.join("too-long.wav");
    sparse_wav(
        &wav,
        96_000,
        (ndms_custom::MAX_SAMPLE_PCM_BYTES / 4 + 1) as u32,
    );
    pick(&mut editor, &wav);
    finish(&mut editor);
    assert_eq!(editor.session().stamp(), stamp);
    assert_eq!(editor.session().document().manifest(), &original);
    assert!(!editor.session().can_undo());
    assert!(editor.approved(DeviceKind::Instrument, 0));
    assert_eq!(editor.render(), sound);
    let error = &editor.app.notice.as_ref().unwrap().message;
    assert!(
        error.contains("128 MiB") && error.contains("sample rate"),
        "{error}"
    );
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
        super::text_positions(&display, "Sample PCM · 0.12 / 128 MiB")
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
    assert!(!editor.approved(DeviceKind::Instrument, 0));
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
