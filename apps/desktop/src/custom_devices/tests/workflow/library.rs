// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::Kind;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};

use crate::custom_devices::{
    Review,
    export::Destination,
    library::{Card, Library},
};

use super::{DeviceKind, Editor, ProgramDigest, device, mono_wav, project};

const FIRST: &str = "export default device({name:'Fixture',process(l,r){return [l,r];}});";
const SECOND: &str = "/* name:'unrelated' */ export default device({ 'name': ('Fixture'), process(l,r){return [r,l];}});";

#[test]
fn f2402_card_saves_renames_uses_saved_version_and_preserves_undo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Card.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    editor
        .app
        .browser
        .saved_devices
        .configure(Some(&root))
        .unwrap();
    let audio = device(editor.session(), DeviceKind::Audio);
    let project_source = |editor: &Editor| {
        Review::read(editor.session(), audio)
            .unwrap()
            .source
            .clone()
    };
    let edit = |editor: &mut Editor, source: &str| {
        editor.app.dispatch(
            crate::Action::Commands(vec![Command::SetCustomDeviceSource {
                device: audio.id,
                source: source.into(),
            }]),
            &editor.ctx,
        );
    };

    edit(&mut editor, FIRST);
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    let stamp_before_save = editor.session().stamp();
    editor.click("Save");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp(), stamp_before_save);
    assert_eq!(editor.app.browser.saved_devices.entries().len(), 1);
    let first_entry = editor.app.browser.saved_devices.entries()[0].clone();

    edit(&mut editor, SECOND);
    editor.frame(vec![]);
    editor.click("Use the saved version");
    editor.frame(vec![]);
    assert_eq!(project_source(&editor), FIRST);
    assert!(!editor.approved(DeviceKind::Audio, 0));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(project_source(&editor), SECOND);

    editor.frame(vec![]);
    editor.click("Save as…");
    editor.replace_text("Fixture");
    editor.click("Save copy");
    editor.frame(vec![]);
    let renamed = project_source(&editor);
    assert!(renamed.contains(r#"/* name:'unrelated' */"#));
    assert_eq!(
        ndms_custom::compiler::device_name(&renamed)
            .unwrap()
            .as_deref(),
        Some("Fixture 2")
    );
    assert!(!editor.approved(DeviceKind::Audio, 0));
    let mut reopened = Library::default();
    reopened.configure(Some(&root)).unwrap();
    assert_eq!(
        reopened
            .entries()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        ["Fixture", "Fixture 2"]
    );
    let mut destination = ProjectSession::new(ProjectDocument::new());
    destination
        .apply(
            destination.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Receiver".into(),
            }],
        )
        .unwrap();
    let track = destination.track_id(0).unwrap();
    let command = reopened
        .activate(&destination, Some(track), &first_entry)
        .unwrap();
    let before = destination.stamp();
    destination.apply_manual(before, &[command]).unwrap();
    let inserted = crate::custom_devices::Device {
        track,
        id: destination.device_id(track, DeviceKind::Audio, 0).unwrap(),
        stage: DeviceKind::Audio,
    };
    assert_eq!(Review::read(&destination, inserted).unwrap().source, FIRST);
    assert_eq!(destination.stamp().revision, before.revision + 1);
    destination.undo(destination.stamp()).unwrap();
    assert!(destination.device_id(track, DeviceKind::Audio, 0).is_none());
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(project_source(&editor), SECOND);
}

#[test]
fn f2402_device_library_rejects_stale_entries_and_roundtrips_samples() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (session, _) = project(&root.join("Origin.nota"));
    let instrument = device(&session, DeviceKind::Instrument);
    let review = Review::read(&session, instrument).unwrap();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            None,
            Card::Save,
        )
        .unwrap();
    let saved = library.entries()[0].clone();
    let share = root.join("Shared.notadevice");
    library.export(&Destination::new(&share), &saved).unwrap();
    assert!(library.export(&Destination::new(&share), &saved).is_err());
    let raw = fs::read_to_string(&share).unwrap();
    let mut original: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let id = original["id"].as_str().unwrap().to_owned();
    assert_eq!(original["kind"], "instrument");
    assert_eq!(
        original["samples"][0],
        ProgramDigest::of(&mono_wav()).to_string()
    );

    let path = root
        .join("scripting/devices/library")
        .join(format!("{id}.notadevice"));
    original["author"] = "External edit".into();
    let changed = serde_json::to_string(&original).unwrap();
    fs::write(&path, &changed).unwrap();
    assert!(
        library
            .apply_card(
                &session,
                session.stamp(),
                instrument,
                &review,
                Some(&saved),
                Card::Save
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    assert!(library.activate(&session, None, &saved).is_err());

    library.refresh().unwrap();
    let current = library.entries()[0].clone();
    library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            Some(&current),
            Card::Save,
        )
        .unwrap();
    let saved_text: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(saved_text["author"], "External edit");
    assert_eq!(saved_text["id"], id);

    let other = root.join("OtherPrivateRoot");
    let mut reopened = Library::default();
    reopened.configure(Some(&other)).unwrap();
    reopened.import(&share).unwrap();
    reopened.import(&share).unwrap();
    reopened.refresh().unwrap();
    assert_eq!(reopened.entries().len(), 2);
    let mismatch = root.join("Mismatched.notadevice");
    original["kind"] = "audioEffect".into();
    fs::write(&mismatch, serde_json::to_string(&original).unwrap()).unwrap();
    assert!(
        reopened
            .import(&mismatch)
            .unwrap_err()
            .contains("kind does not match")
    );
    assert_eq!(reopened.entries().len(), 2);

    let mut receiver = ProjectSession::new(ProjectDocument::new());
    let command = reopened
        .activate(&receiver, None, &reopened.entries()[0])
        .unwrap();
    receiver.apply_manual(receiver.stamp(), &[command]).unwrap();
    let inserted = device(&receiver, DeviceKind::Instrument);
    let imported = Review::read(&receiver, inserted).unwrap();
    assert_eq!(imported.validation.as_ref().unwrap().kind, Kind::Instrument);
    assert_eq!(imported.source, review.source);
    assert_eq!(imported.samples, review.samples);
    assert!(
        crate::custom_devices::Approvals::default()
            .reviews(&receiver)
            .pending
            .iter()
            .any(|target| target.location.approvable() == Some(inserted.into()))
    );
    receiver.undo(receiver.stamp()).unwrap();
    assert!(receiver.track_id(0).is_none());
}

#[test]
fn f2392_large_sample_roundtrips_through_saved_device_library() {
    roundtrip_large_sample(48_000, 90 * 48_000 * 4, Card::Save);
}

#[test]
#[ignore = "writes and verifies ten minutes of 48 kHz PCM and its portable package"]
fn f2392_ten_minute_sample_roundtrips_through_saved_device_library() {
    roundtrip_large_sample(48_000, 600 * 48_000 * 4, Card::SaveAs("Long Take".into()));
}

#[test]
#[ignore = "writes and verifies two 128 MiB PCM payloads at 96 kHz"]
fn f2392_exact_pcm_limit_is_not_charged_for_the_wav_header() {
    roundtrip_large_sample(96_000, ndms_custom::MAX_SAMPLE_PCM_BYTES as u32, Card::Save);
}

fn roundtrip_large_sample(rate: u32, pcm_bytes: u32, first_save: Card) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (mut session, _) = project(&root.join("Origin.nota"));
    let instrument = device(&session, DeviceKind::Instrument);
    let mut wav = mono_wav();
    wav[24..28].copy_from_slice(&rate.to_le_bytes());
    wav[28..32].copy_from_slice(&(rate * 4).to_le_bytes());
    wav[4..8].copy_from_slice(&(pcm_bytes + 36).to_le_bytes());
    wav[40..44].copy_from_slice(&pcm_bytes.to_le_bytes());
    wav.resize(pcm_bytes as usize + 44, 0);
    let preview = session
        .command_snapshot()
        .preview_custom_sample(instrument.id, 0, &wav)
        .unwrap();
    session.commit_preview(preview).unwrap();
    let review = Review::read(&session, instrument).unwrap();

    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let rename = library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            None,
            first_save,
        )
        .unwrap();
    if let Some(rename) = rename {
        session.commit_preview(rename).unwrap();
        let renamed = Review::read(&session, instrument).unwrap();
        assert!(renamed.source.contains("Long Take"));
        assert_eq!(renamed.samples, review.samples);
    }
    let review = Review::read(&session, instrument).unwrap();
    let saved = library.entries()[0].clone();
    let key = saved.key();
    let file = library
        .path()
        .unwrap()
        .join(key.strip_prefix("patch:").unwrap());
    let portable = crate::custom_devices::import::draft(&file, Kind::Instrument).unwrap();
    assert_eq!(portable.samples.as_ref().unwrap()[0].1, wav);
    drop(portable);
    assert!(!library.path().unwrap().join(".samples").exists());
    wav[44..48].copy_from_slice(&0.75_f32.to_le_bytes());
    let digest = ProgramDigest::of(&wav);
    assert_ne!(review.samples[0], *digest.as_bytes());
    let preview = session
        .command_snapshot()
        .preview_custom_sample(instrument.id, 0, &wav)
        .unwrap();
    drop(wav);
    session.commit_preview(preview).unwrap();
    let review = Review::read(&session, instrument).unwrap();
    library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            Some(&saved),
            Card::Save,
        )
        .unwrap();
    let saved = library.entries()[0].clone();
    assert_eq!(saved.key(), key);
    assert_eq!(library.entries().len(), 1);

    library.move_to_trash(&saved).unwrap();
    assert!(library.entries().is_empty());
    let mut reopened = Library::default();
    reopened.configure(Some(&root)).unwrap();
    let removed = reopened.trash_page(None).unwrap().entries.pop().unwrap();
    reopened.restore_from_trash(&removed).unwrap();
    let restored = reopened.entries()[0].clone();

    let exported = root.join("TenMinute.notadevice");
    reopened
        .export(&Destination::new(&exported), &restored)
        .unwrap();
    let encoded = fs::metadata(&exported).unwrap().len();
    assert!(encoded > u64::from(pcm_bytes) * 4 / 3);
    if pcm_bytes >= 600 * 48_000 * 4 {
        assert!(encoded > 128 * 1024 * 1024);
    }
    let mut imported = Library::default();
    imported
        .configure(Some(&root.join("OtherLibrary")))
        .unwrap();
    imported.import(&exported).unwrap();
    imported.refresh().unwrap();

    let mut receiver = ProjectSession::new(ProjectDocument::new());
    let command = imported
        .activate(&receiver, None, &imported.entries()[0])
        .unwrap();
    receiver.apply_manual(receiver.stamp(), &[command]).unwrap();
    let received = Review::read(&receiver, device(&receiver, DeviceKind::Instrument)).unwrap();
    assert_eq!(received.source, review.source);
    assert_eq!(received.samples[0], *digest.as_bytes());
    let inserted = device(&receiver, DeviceKind::Instrument);
    assert!(
        crate::custom_devices::Approvals::default()
            .reviews(&receiver)
            .pending
            .iter()
            .any(|target| target.location.approvable() == Some(inserted.into()))
    );
    receiver.undo(receiver.stamp()).unwrap();
    assert!(receiver.track_id(0).is_none());

    if pcm_bytes as usize == ndms_custom::MAX_SAMPLE_PCM_BYTES {
        assert!(
            session
                .command_snapshot()
                .preview_custom_sample(instrument.id, 1, &mono_wav())
                .is_err()
        );
    } else {
        let stamp = session.stamp();
        assert!(
            session
                .apply_manual(
                    stamp,
                    &[Command::SetCustomDeviceSample {
                        device: instrument.id,
                        slot: 1,
                        wav: Some(mono_wav()),
                    }]
                )
                .is_err()
        );
        assert_eq!(stamp, session.stamp());
        // A short local edit coexists with the large WAV. Use Saved restores both slots at once.
        let preview = session
            .command_snapshot()
            .preview_custom_sample(instrument.id, 1, &mono_wav())
            .unwrap();
        session.commit_preview(preview).unwrap();
        let changed = Review::read(&session, instrument).unwrap();
        let stamp = session.stamp();
        let preview = reopened
            .apply_card(
                &session,
                stamp,
                instrument,
                &changed,
                Some(&restored),
                Card::UseSaved,
            )
            .unwrap()
            .unwrap();
        session.commit_preview(preview).unwrap();
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert_eq!(
            Review::read(&session, instrument).unwrap().samples,
            review.samples
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            Review::read(&session, instrument).unwrap().samples,
            changed.samples
        );
    }
    use std::io::{Seek, SeekFrom, Write};
    let mut corrupt = fs::OpenOptions::new().write(true).open(&file).unwrap();
    corrupt.seek(SeekFrom::End(-64)).unwrap();
    corrupt.write_all(b"B").unwrap();
    drop(corrupt);
    assert!(
        reopened
            .activate(&receiver, None, &restored)
            .err()
            .unwrap()
            .contains("fingerprint")
    );
    let corrupt_export = root.join("Corrupt.notadevice");
    assert!(
        reopened
            .export(&Destination::new(&corrupt_export), &restored)
            .unwrap_err()
            .contains("fingerprint")
    );
    assert!(!corrupt_export.exists());
    reopened.move_to_trash(&restored).unwrap();
    let broken = reopened.trash_page(None).unwrap().entries.pop().unwrap();
    assert!(reopened.restore_from_trash(&broken).is_err());
    assert!(reopened.entries().is_empty());
    assert!(!file.exists());
    assert_eq!(reopened.trash_page(None).unwrap().entries.len(), 1);
}

#[test]
fn f2402_library_trash_refuses_replaced_files_and_collisions_and_keeps_embedded_samples() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (session, _) = project(&root.join("Origin.nota"));
    let instrument = device(&session, DeviceKind::Instrument);
    let review = Review::read(&session, instrument).unwrap();
    let stamp = session.stamp();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    library
        .apply_card(&session, stamp, instrument, &review, None, Card::Save)
        .unwrap();
    let entry = library.entries()[0].clone();
    let shared = root.join("Export.notadevice");
    library.export(&Destination::new(&shared), &entry).unwrap();
    let bytes = fs::read(&shared).unwrap();
    let package: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let filename = format!("{}.notadevice", package["id"].as_str().unwrap());
    let live = root.join("scripting/devices/library").join(&filename);
    let trash = library.trash_path().unwrap().join(&filename);

    fs::rename(&live, root.join("Displaced.notadevice")).unwrap();
    fs::write(&live, &bytes).unwrap();
    assert!(library.move_to_trash(&entry).is_err());
    assert_eq!(fs::read(&live).unwrap(), bytes);
    assert!(!trash.exists());

    library.refresh().unwrap();
    library
        .move_to_trash(&library.entries()[0].clone())
        .unwrap();
    assert!(library.entries().is_empty());
    assert!(!live.exists());
    assert_eq!(fs::read(&trash).unwrap(), bytes);
    let mut reopened = Library::default();
    reopened.configure(Some(&root)).unwrap();
    let removed = reopened.trash_page(None).unwrap().entries.pop().unwrap();
    reopened.import(&shared).unwrap();
    assert_ne!(reopened.entries()[0].key(), removed.key());
    assert!(!live.exists());
    reopened.restore_from_trash(&removed).unwrap();
    assert_eq!(reopened.entries().len(), 2);
    reopened
        .move_to_trash(&entry_for(&reopened, &removed.key()))
        .unwrap();
    fs::write(&live, &bytes).unwrap();
    reopened.refresh().unwrap();
    assert!(reopened.restore_from_trash(&removed).is_err());
    assert!(
        reopened
            .move_to_trash(&entry_for(&reopened, &removed.key()))
            .is_err()
    );
    assert_eq!(fs::read(&live).unwrap(), bytes);
    assert_eq!(fs::read(&trash).unwrap(), bytes);

    fs::rename(&live, root.join("Reimported.notadevice")).unwrap();
    reopened.restore_from_trash(&removed).unwrap();
    assert!(!trash.exists());
    assert_eq!(fs::read(&live).unwrap(), bytes);
    assert_eq!(session.stamp(), stamp);
    let embedded = Review::read(&session, instrument).unwrap();
    assert_eq!(embedded.source, review.source);
    assert_eq!(embedded.samples, review.samples);
}

#[cfg(unix)]
#[test]
fn f2402_library_trash_rejects_linked_trash_and_replaced_library_paths() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (session, _) = project(&root.join("Origin.nota"));
    let instrument = device(&session, DeviceKind::Instrument);
    let review = Review::read(&session, instrument).unwrap();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            None,
            Card::Save,
        )
        .unwrap();
    let entry = library.entries()[0].clone();
    let filename = entry.key();
    let filename = filename.strip_prefix("patch:").unwrap();
    let live_dir = root.join("scripting/devices/library");
    let live = live_dir.join(filename);
    let outside = root.join("Outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, library.trash_path().unwrap()).unwrap();
    let bytes = fs::read(&live).unwrap();
    assert!(library.move_to_trash(&entry).is_err());
    assert_eq!(fs::read(&live).unwrap(), bytes);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    let displaced = root.join("Displaced");
    fs::rename(&live_dir, &displaced).unwrap();
    fs::create_dir(&live_dir).unwrap();
    fs::write(&live, &bytes).unwrap();
    assert!(library.move_to_trash(&entry).is_err());
    assert_eq!(fs::read(&live).unwrap(), bytes);
    assert_eq!(fs::read(displaced.join(filename)).unwrap(), bytes);
    assert!(!library.trash_path().unwrap().exists());
    assert!(!live_dir.join(".ndms-script-library.lock").exists());
}

#[test]
fn f2402_library_trash_stays_restorable_above_the_browser_scan_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let trash = library.trash_path().unwrap();
    fs::create_dir_all(&trash).unwrap();
    for index in 0..513 {
        let id = format!("cb188481-6179-457a-a53b-{index:012x}");
        let package = serde_json::json!({
            "format":"nota.device", "formatVersion":1, "id":id,
            "kind":"audioEffect", "name":format!("Fixture {index}"), "source":FIRST,
        });
        fs::write(trash.join(format!("{id}.notadevice")), package.to_string()).unwrap();
    }
    let batch = library.trash_page(None).unwrap();
    assert_eq!(batch.entries.len(), 512);
    let later = library.trash_page(batch.next.as_deref()).unwrap();
    assert_eq!(later.entries.len(), 1);
    assert!(later.next.is_none());
    assert_eq!(later.entries[0].name, "Fixture 512");
    library.restore_from_trash(&later.entries[0]).unwrap();
    assert_eq!(library.entries().len(), 1);
    assert_eq!(fs::read_dir(&trash).unwrap().count(), 512);
    assert!(library.trash_page(None).unwrap().next.is_none());

    for path in fs::read_dir(&trash).unwrap() {
        fs::write(path.unwrap().path(), "invalid package").unwrap();
    }
    let last = trash.join("cb188481-6179-457a-a53b-000000000200.notadevice");
    let live = trash.parent().unwrap().join(last.file_name().unwrap());
    fs::rename(live, &last).unwrap();
    let obstructed = library.trash_page(None).unwrap();
    assert!(obstructed.entries.is_empty());
    let next = obstructed.next.as_deref().unwrap();
    let later = library.trash_page(Some(next)).unwrap();
    assert_eq!(later.entries[0].name, "Fixture 512");
    library.restore_from_trash(&later.entries[0]).unwrap();
}

fn entry_for(library: &Library, key: &str) -> crate::custom_devices::library::Entry {
    library
        .entries()
        .iter()
        .find(|entry| entry.key() == key)
        .unwrap()
        .clone()
}

#[test]
fn f2402_live_file_capacity_blocks_writes_and_preserves_cache_and_trash() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let live = root.join("scripting/devices/library");
    let trash = live.join(".trash");
    fs::create_dir_all(&trash).unwrap();
    for index in 0..512 {
        write_library_fixture(&live, index, if index == 0 { "Fixture" } else { "Other" });
    }
    let candidate = write_library_fixture(&trash, 512, "Restore fixture");
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let (mut session, _) = project(&root.join("Origin.nota"));
    let audio = device(&session, DeviceKind::Audio);
    session
        .apply(
            session.stamp(),
            &[Command::SetCustomDeviceSource {
                device: audio.id,
                source: FIRST.into(),
            }],
        )
        .unwrap();
    let review = Review::read(&session, audio).unwrap();
    let saved = library
        .entries()
        .iter()
        .find(|entry| entry.name == "Fixture")
        .unwrap()
        .clone();
    library
        .apply_card(
            &session,
            session.stamp(),
            audio,
            &review,
            Some(&saved),
            Card::Save,
        )
        .unwrap();
    let cached = library.entries().to_vec();
    let source = fs::read(&candidate).unwrap();
    let entry = library.trash_page(None).unwrap().entries.pop().unwrap();
    assert!(
        library
            .restore_from_trash(&entry)
            .unwrap_err()
            .contains("512")
    );
    assert!(library.import(&candidate).unwrap_err().contains("512"));
    assert!(
        library
            .apply_card(
                &session,
                session.stamp(),
                audio,
                &review,
                None,
                Card::SaveAs("Too many".into())
            )
            .unwrap_err()
            .contains("512")
    );
    assert_eq!(library.entries(), cached);
    assert_eq!(fs::read(&candidate).unwrap(), source);
    assert!(!live.join(candidate.file_name().unwrap()).exists());
    write_library_fixture(&live, 513, "External addition");
    assert!(library.refresh().unwrap_err().contains("512"));
    assert_eq!(library.entries(), cached);
}

#[test]
fn f2402_live_byte_capacity_blocks_restore_at_the_aggregate_limit() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let live = root.join("scripting/devices/library");
    let trash = live.join(".trash");
    fs::create_dir_all(&trash).unwrap();
    let visible = write_library_fixture(&live, 9, "Visible cache entry");
    let visible_size = fs::metadata(visible).unwrap().len();
    for index in 0..8 {
        let file = write_library_fixture(&live, index, "Counts towards byte budget");
        let size = 16 * 1024 * 1024 - if index == 0 { visible_size } else { 0 };
        fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_len(size)
            .unwrap();
    }
    let candidate = write_library_fixture(&trash, 8, "Restore fixture");
    let bytes = fs::read(&candidate).unwrap();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let restored = library.trash_page(None).unwrap().entries.pop().unwrap();
    assert!(
        library
            .restore_from_trash(&restored)
            .unwrap_err()
            .contains("128 MiB")
    );
    assert!(library.import(&candidate).unwrap_err().contains("128 MiB"));
    assert_eq!(fs::read(&candidate).unwrap(), bytes);
    assert!(!live.join(candidate.file_name().unwrap()).exists());
    library.refresh().unwrap();
    let cached = library.entries().to_vec();
    assert_eq!(cached.len(), 1);
    write_library_fixture(&live, 10, "External addition");
    assert!(library.refresh().unwrap_err().contains("128 MiB"));
    assert_eq!(library.entries(), cached);
}

#[test]
fn f2402_cold_overfull_library_exposes_patches_and_can_move_them_to_trash() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let live = root.join("scripting/devices/library");
    fs::create_dir_all(&live).unwrap();
    for index in 0..511 {
        let path = write_library_fixture(&live, index, "Unusable");
        fs::write(path, "invalid package").unwrap();
    }
    let first = write_library_fixture(&live, 511, "First recoverable");
    let later = write_library_fixture(&live, 512, "Later recoverable");
    write_library_fixture(&live, 513, "Last recoverable");
    let mut library = Library::default();
    assert!(library.configure(Some(&root)).unwrap_err().contains("512"));
    assert_eq!(library.entries().len(), 1);
    assert_eq!(library.entries()[0].name, "First recoverable");
    assert!(library.import(&later).unwrap_err().contains("512"));

    let next = library.recovery().unwrap().next.clone().unwrap();
    library.show_recovery_page(Some(&next)).unwrap();
    assert_eq!(library.entries().len(), 2);
    let entry = library
        .entries()
        .iter()
        .find(|entry| entry.name == "Later recoverable")
        .unwrap()
        .clone();
    let bytes = fs::read(&later).unwrap();
    library.move_to_trash(&entry).unwrap();
    let trashed = library
        .trash_path()
        .unwrap()
        .join(later.file_name().unwrap());
    assert!(!later.exists());
    assert_eq!(fs::read(&trashed).unwrap(), bytes);
    assert!(library.recovery().is_some());
    let restore = library.trash_page(None).unwrap().entries.pop().unwrap();
    assert!(
        library
            .restore_from_trash(&restore)
            .unwrap_err()
            .contains("512")
    );

    let entry = library.entries()[0].clone();
    library.move_to_trash(&entry).unwrap();
    assert!(!first.exists());
    assert!(library.recovery().is_none());
    assert_eq!(library.entries().len(), 1);
    assert_eq!(library.entries()[0].name, "Last recoverable");
    library.refresh().unwrap();
}

#[test]
fn f2402_cold_overfull_byte_budget_exposes_patch_for_trash() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let live = root.join("scripting/devices/library");
    fs::create_dir_all(&live).unwrap();
    let path = write_library_fixture(&live, 0, "Recoverable");
    let bytes = fs::read(&path).unwrap();
    for index in 1..=8 {
        let path = write_library_fixture(&live, index, "Unusable");
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
    }
    let mut library = Library::default();
    assert!(
        library
            .configure(Some(&root))
            .unwrap_err()
            .contains("128 MiB")
    );
    assert_eq!(library.entries().len(), 1);
    assert!(library.recovery().unwrap().next.is_some());
    library
        .move_to_trash(&library.entries()[0].clone())
        .unwrap();
    assert!(library.recovery().is_none());
    assert!(!path.exists());
    let trashed = library
        .trash_path()
        .unwrap()
        .join(path.file_name().unwrap());
    assert_eq!(fs::read(&trashed).unwrap(), bytes);
    let restore = library.trash_page(None).unwrap().entries.pop().unwrap();
    assert!(
        library
            .restore_from_trash(&restore)
            .unwrap_err()
            .contains("128 MiB")
    );
    assert_eq!(fs::read(trashed).unwrap(), bytes);
}

fn write_library_fixture(
    directory: &std::path::Path,
    index: usize,
    name: &str,
) -> std::path::PathBuf {
    let id = format!("cb188481-6179-457a-a53b-{index:012x}");
    let package = serde_json::json!({
        "format":"nota.device", "formatVersion":1, "id":id,
        "kind":"audioEffect", "name":name, "source":FIRST,
    });
    let path = directory.join(format!("{id}.notadevice"));
    fs::write(&path, package.to_string()).unwrap();
    path
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn f2402_system_trash_refusal_returns_the_intact_instrument_to_the_library() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (session, _) = project(&root.join("Origin.nota"));
    let instrument = device(&session, DeviceKind::Instrument);
    let review = Review::read(&session, instrument).unwrap();
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    library
        .apply_card(
            &session,
            session.stamp(),
            instrument,
            &review,
            None,
            Card::Save,
        )
        .unwrap();
    let entry = library.entries()[0].clone();
    let shared = root.join("Before.notadevice");
    library.export(&Destination::new(&shared), &entry).unwrap();
    for success_without_move in [false, true] {
        library.mock_system_trash = Some(if success_without_move {
            |_| true
        } else {
            |_| false
        });
        let failure = library.move_to_system_trash(&entry).unwrap_err();
        assert!(failure.contains("returned to the library"));
        assert!(library.trash_page(None).unwrap().entries.is_empty());
        assert_eq!(library.entries(), std::slice::from_ref(&entry));
        let after = root.join(format!("After{success_without_move}.notadevice"));
        library.export(&Destination::new(&after), &entry).unwrap();
        assert_eq!(fs::read(&shared).unwrap(), fs::read(after).unwrap());
    }
    // An OS helper can move the file and then fail to report success. Recovery
    // starts in System Trash and must still restore the embedded sample.
    library.mock_system_trash = Some(|command| {
        let file = std::path::Path::new(command.get_args().last().unwrap());
        assert!(file.is_absolute());
        let trash = file.parent().unwrap();
        assert_eq!(trash.file_name().unwrap(), ".trash");
        let system = trash.parent().unwrap().join("mock-system-trash");
        fs::create_dir(&system).unwrap();
        fs::rename(file, system.join(file.file_name().unwrap())).unwrap();
        false
    });
    let failure = library.move_to_system_trash(&entry).unwrap_err();
    assert!(failure.contains("Check System Trash and Library Trash"));
    assert!(library.entries().is_empty());
    assert!(library.trash_page(None).unwrap().entries.is_empty());
    let system = library.path().unwrap().join("mock-system-trash");
    let file = fs::read_dir(system).unwrap().next().unwrap().unwrap();
    fs::rename(
        file.path(),
        library.trash_path().unwrap().join(file.file_name()),
    )
    .unwrap();
    let restored = library.trash_page(None).unwrap().entries.pop().unwrap();
    library.restore_from_trash(&restored).unwrap();
    let after = root.join("Restored.notadevice");
    library.export(&Destination::new(&after), &entry).unwrap();
    assert_eq!(fs::read(&shared).unwrap(), fs::read(after).unwrap());

    library.move_to_trash(&entry).unwrap();
    library.mock_system_trash = Some(|_| panic!("A stale row must not reach the OS"));
    assert!(library.move_to_system_trash(&entry).is_err());
    assert_eq!(library.trash_page(None).unwrap().entries.len(), 1);
}
