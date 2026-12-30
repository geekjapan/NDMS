// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::Kind;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId, TrackKind};

use crate::browser::device_drop::{Request, Source, Target};
use crate::custom_devices::{
    self, Review,
    bundle::PACKAGE_SAMPLE_BYTES,
    export::Destination,
    library::{Card, Entry, Library},
};

use super::{DeviceKind, Editor, ProgramDigest, device, mono_wav, project};

const FIRST: &str = "export default device({name:'Fixture',process(l,r){return [l,r];}});";
const SECOND: &str = "/* name:'unrelated' */ export default device({ 'name': ('Fixture'), process(l,r){return [r,l];}});";

/// What a drop of a saved device, or a double-click on it, asks for.
fn request(library: &Library, session: &ProjectSession, target: Target, entry: &Entry) -> Request {
    let ctx = eframe::egui::Context::default();
    let drag = library.drag(entry, session.stamp()).unwrap();
    Source::Saved(drag).queue(&ctx, session.stamp(), target);
    Request::take(&ctx).unwrap()
}

/// The commands that add a saved device to `track`, or to a new track.
fn add(
    library: &Library,
    session: &ProjectSession,
    track: Option<TrackId>,
    entry: &Entry,
) -> Result<Vec<Command>, String> {
    let new = Target::NewTrack {
        beat: 0.0,
        after: None,
    };
    let target = track.map_or(new, Target::track);
    let plan = request(library, session, target, entry).plan(session)?;
    Ok(plan.commands)
}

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
    let commands = add(&reopened, &destination, Some(track), &first_entry).unwrap();
    let before = destination.stamp();
    destination.apply_manual(before, &commands).unwrap();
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

/// CustomDeviceService.Library.cs:69-88: the new name keeps the permission of the text
/// it came from, and text that was not allowed still waits.
#[test]
fn f2402_save_as_keeps_the_sound_of_an_approved_device_only() {
    let audio = DeviceKind::Audio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Source.nota");
    super::super::project_with_effect(&path, FIRST);
    for approve in [true, false] {
        let shelf = root.join(format!("library-{approve}"));
        fs::create_dir(&shelf).unwrap();
        let mut editor = Editor::open(&path);
        editor
            .app
            .browser
            .saved_devices
            .configure(Some(&shelf))
            .unwrap();
        editor.click("Custom Audio Effect");
        editor.click("Inspect saved source");
        if approve {
            editor.click("Approve this version");
            editor.frame(vec![]);
        }
        editor.click("Save as…");
        editor.replace_text("Renamed");
        editor.click("Save copy");
        editor.frame(vec![]);
        let source = Review::read(editor.session(), device(editor.session(), audio))
            .unwrap()
            .source
            .clone();
        assert!(source.contains("Renamed"));
        assert_eq!(editor.approved(audio, 0), approve);
        // The same text from anywhere else needs its own approval.
        let reopened = root.join(format!("Reopened-{approve}.nota"));
        assert!(editor.app.save_to(&editor.ctx, &reopened, false));
        assert!(!Editor::open(&reopened).approved(audio, 0));
        // The saved copy goes back to the text that was approved here.
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
        assert_eq!(editor.approved(audio, 0), approve);
    }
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
    assert!(add(&library, &session, None, &saved).is_err());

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
    let commands = add(&reopened, &receiver, None, &reopened.entries()[0]).unwrap();
    receiver.apply_manual(receiver.stamp(), &commands).unwrap();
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
            .any(|target| target.location == inserted.into())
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
    roundtrip_large_sample(96_000, PACKAGE_SAMPLE_BYTES as u32, Card::Save);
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
    let commands = add(&imported, &receiver, None, &imported.entries()[0]).unwrap();
    receiver.apply_manual(receiver.stamp(), &commands).unwrap();
    let received = Review::read(&receiver, device(&receiver, DeviceKind::Instrument)).unwrap();
    assert_eq!(received.source, review.source);
    assert_eq!(received.samples[0], *digest.as_bytes());
    let inserted = device(&receiver, DeviceKind::Instrument);
    assert!(
        crate::custom_devices::Approvals::default()
            .reviews(&receiver)
            .pending
            .iter()
            .any(|target| target.location == inserted.into())
    );
    receiver.undo(receiver.stamp()).unwrap();
    assert!(receiver.track_id(0).is_none());

    // A short edit coexists with the large WAV. The slots have no common limit.
    let edit = Command::SetCustomDeviceSample {
        device: instrument.id,
        slot: 1,
        wav: Some(mono_wav()),
    };
    session.apply_manual(session.stamp(), &[edit]).unwrap();
    let changed = Review::read(&session, instrument).unwrap();
    if pcm_bytes as usize == PACKAGE_SAMPLE_BYTES {
        // A device file has one.
        let stamp = session.stamp();
        let saved = reopened.apply_card(&session, stamp, instrument, &changed, None, Card::Save);
        assert!(saved.err().unwrap().contains("128 MiB"));
    } else {
        // Use Saved restores both slots at once.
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
        add(&reopened, &receiver, None, &restored)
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

#[test]
fn f2402_only_remembered_content_runs_when_a_saved_device_is_added_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Local.nota");
    project(&path);
    let mut storage = super::MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&path, Some(&storage));
    editor
        .app
        .browser
        .saved_devices
        .configure(Some(&root))
        .unwrap();
    let audio = DeviceKind::Audio;
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.click("Save");
    editor.frame(vec![]);
    let once = editor.render();
    assert!(once[0][0] > 0.0);

    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let entry = &library.entries()[0];
    let add = |editor: &mut Editor| {
        let session = editor.session();
        let commands = add(&library, session, session.track_id(0), entry).unwrap();
        editor
            .app
            .dispatch(crate::Action::Commands(commands), &editor.ctx);
    };
    add(&mut editor);
    assert!(!editor.approved(audio, 1));
    assert_eq!(editor.render(), once);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    editor.frame(vec![]);
    editor.click("Approve and remember on this computer");
    editor.frame(vec![]);
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    add(&mut editor);
    assert!(editor.approved(audio, 1));
    let twice = editor.render();
    for (first, second) in once.into_iter().flatten().zip(twice.into_iter().flatten()) {
        assert!((second - 0.5 * first).abs() < 1e-6);
    }
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(editor.render(), once);
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(editor.render(), twice);
    assert!(!editor.app.playback.save_custom_approvals(&mut storage));

    let mut editor = Editor::open_with_storage(&path, Some(&storage));
    add(&mut editor);
    assert!(editor.approved(audio, 1));
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Revoke approval");
    editor.frame(vec![]);
    assert!(!editor.approved(audio, 0));
    assert!(!editor.approved(audio, 1));
    add(&mut editor);
    assert!(!editor.approved(audio, 2));
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    let mut reopened = Editor::open_with_storage(&path, Some(&storage));
    add(&mut reopened);
    assert!(!reopened.approved(audio, 1));
}

#[test]
fn f2402_use_saved_restores_only_reviewed_source_and_sample_slots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Instrument.nota");
    project(&path);
    let mut storage = super::MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&path, Some(&storage));
    editor
        .app
        .browser
        .saved_devices
        .configure(Some(&root))
        .unwrap();
    let stage = DeviceKind::Instrument;
    let instrument = device(editor.session(), stage);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve and remember on this computer");
    editor.click("Save");
    editor.frame(vec![]);
    let original = editor.render();
    assert!(original[0][0] > 0.0);
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    // A trailing comment leaves the program fingerprint unchanged. The stored
    // source at that address must stay intact, including for other instances.
    let stamp = editor.session().stamp();
    editor.app.dispatch(
        crate::Action::Commands(vec![Command::SetCustomDeviceSource {
            device: instrument.id,
            source: format!("{}\n// external revision", super::super::INSTRUMENT),
        }]),
        &editor.ctx,
    );
    assert_eq!(editor.session().stamp(), stamp);
    assert!(editor.approved(stage, 0));
    assert_eq!(editor.render(), original);
    let mut other = mono_wav();
    other[44..48].copy_from_slice(&0.125_f32.to_le_bytes());
    for edit in [
        Command::SetCustomDeviceSample {
            device: instrument.id,
            slot: 0,
            wav: Some(other),
        },
        Command::SetCustomDeviceSource {
            device: instrument.id,
            source: super::super::INSTRUMENT.replace("/ 127", "/ 254"),
        },
    ] {
        let before = editor.session().stamp();
        editor
            .app
            .dispatch(crate::Action::Commands(vec![edit]), &editor.ctx);
        editor.frame(vec![]);
        assert_ne!(editor.session().stamp(), before);
        assert!(!editor.approved(stage, 0));
        assert_eq!(editor.render(), [[0.0; 2]; 128]);
        editor.click("Use the saved version");
        editor.frame(vec![]);
        assert!(editor.approved(stage, 0));
        assert_eq!(editor.render(), original);
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
        assert!(!editor.approved(stage, 0));
        editor.app.dispatch(crate::Action::Redo, &editor.ctx);
        assert_eq!(editor.render(), original);
    }
    assert!(!editor.app.playback.save_custom_approvals(&mut storage));
}

#[test]
fn f2402_matching_names_and_ids_never_grant_changed_imported_code() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("Local.nota");
    super::super::project_with_effect(&path, FIRST);
    let mut store = super::MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&path, Some(&store));
    editor
        .app
        .browser
        .saved_devices
        .configure(Some(&root))
        .unwrap();
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve and remember on this computer");
    editor.click("Save");
    editor.frame(vec![]);
    assert!(editor.app.playback.save_custom_approvals(&mut store));
    let saved = &editor.app.browser.saved_devices;
    let external = root.join("External.notadevice");
    saved
        .export(&Destination::new(&external), &saved.entries()[0])
        .unwrap();
    let mut package: serde_json::Value =
        serde_json::from_slice(&fs::read(&external).unwrap()).unwrap();
    package["source"] = SECOND.into();
    package["approved"] = true.into();
    fs::write(&external, package.to_string()).unwrap();
    let mut imported = Library::default();
    imported.configure(Some(&root.join("Incoming"))).unwrap();
    imported.import(&external).unwrap();
    imported.refresh().unwrap();
    let session = editor.session();
    let entry = &imported.entries()[0];
    let commands = add(&imported, session, session.track_id(0), entry).unwrap();
    editor
        .app
        .dispatch(crate::Action::Commands(commands), &editor.ctx);
    assert!(editor.approved(DeviceKind::Audio, 0));
    assert!(!editor.approved(DeviceKind::Audio, 1));
    let copy = root.join("Reopened.nota");
    assert!(editor.app.save_to(&editor.ctx, &copy, false));
    let mut reopened = Editor::open_with_storage(&copy, Some(&store));
    assert!(reopened.approved(DeviceKind::Audio, 0));
    assert!(!reopened.approved(DeviceKind::Audio, 1));
    assert!(!reopened.app.playback.save_custom_approvals(&mut store));
}

#[test]
fn f2402_same_name_saves_only_the_selected_copy_and_rejects_external_edits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Duplicates.nota");
    super::super::project_with_effect(&path, SECOND);
    let mut editor = Editor::open(&path);
    let library = &mut editor.app.browser.saved_devices;
    library.configure(Some(&root)).unwrap();
    let mut files = Vec::new();
    let input = root.join("Input.notadevice");
    for index in [1, 2] {
        let id = format!("00000000-0000-4000-8000-{index:012}");
        let item = serde_json::json!({
            "format":"nota.device", "formatVersion":1, "id":id, "kind":"audioEffect",
            "name":"Fixture", "source":FIRST, "author":format!("Author {index}"),
            "description":format!("Version {index}")
        });
        fs::write(&input, item.to_string()).unwrap();
        library.import(&input).unwrap();
        files.push(library.path().unwrap().join(format!("{id}.notadevice")));
    }
    let first = fs::read(&files[0]).unwrap();
    let second = fs::read(&files[1]).unwrap();
    let before = editor.session().stamp();
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Save");
    editor.frame(vec![]);
    assert_eq!(fs::read(&files[0]).unwrap(), first);
    assert_eq!(fs::read(&files[1]).unwrap(), second);
    let choose = |editor: &mut Editor, i: usize| {
        editor.click("Choose saved copy…");
        editor.click(files[i].file_name().unwrap().to_str().unwrap());
    };
    choose(&mut editor, 1);
    editor.click("Save");
    editor.frame(vec![]);
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&files[1]).unwrap()).unwrap();
    assert_eq!(updated["source"], SECOND);
    assert_eq!(updated["author"], "Author 2");
    assert_eq!(
        updated["id"],
        files[1].file_stem().unwrap().to_str().unwrap()
    );
    assert_eq!(fs::read(&files[0]).unwrap(), first);
    choose(&mut editor, 0);
    fs::write(&files[0], b"edited elsewhere").unwrap();
    editor.click("Save");
    editor.frame(vec![]);
    assert_eq!(fs::read(&files[0]).unwrap(), b"edited elsewhere");
    assert_eq!(editor.session().stamp(), before);
}

#[test]
fn f2402_library_roundtrips_inactive_source_and_unresolved_slots_without_running_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let input = root.join("Draft.notadevice");
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply_manual(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Fixture".into(),
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    let hash = ProgramDigest::of(&mono_wav()).to_string();
    for (i, (kind, source)) in [
        (
            "audioEffect",
            "export default device({name:'Unfinished',process(l,r){return unknown(l);}});",
        ),
        ("instrument", super::super::INSTRUMENT),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("00000000-0000-4000-8000-{:012}", i + 1);
        let mut item = serde_json::json!({
            "format":"nota.device","formatVersion":1,"id":id,"kind":kind,
            "name":format!("Incomplete {i}"),"author":"Fixture","source":source
        });
        if i == 1 {
            item["samples"] = serde_json::json!(["", hash]);
        }
        fs::write(&input, item.to_string()).unwrap();
        library.import(&input).unwrap();
        library.refresh().unwrap();
        let entry = library.entries()[i].clone();
        library.move_to_trash(&entry).unwrap();
        let trash = library.trash_page(None).unwrap();
        library.restore_from_trash(&trash.entries[0]).unwrap();
        let output = root.join(format!("Copy{i}.notadevice"));
        library
            .export(&Destination::new(&output), &library.entries()[i])
            .unwrap();
        let exported: serde_json::Value =
            serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        for field in [
            "id",
            "kind",
            "name",
            "author",
            "source",
            "samples",
            "sampleData",
        ] {
            assert_eq!(exported[field], item[field], "{field}");
        }
        let track = session.track_id(0).filter(|_| i == 0);
        let commands = add(&library, &session, track, &library.entries()[i]).unwrap();
        if i == 0 {
            let error = session.apply_manual(stamp, &commands).unwrap_err();
            assert!(error.to_string().contains("unknown"), "{error}");
        } else {
            // The slot without its WAV stays empty (CustomDeviceService.Library.cs:93-99).
            assert!(commands.iter().any(|command| {
                matches!(command, Command::InsertCustomDevice { samples, .. } if samples.is_empty())
            }));
        }
        assert_eq!(session.stamp(), stamp);
        item["kind"] = "midiEffect".into();
        fs::write(&input, item.to_string()).unwrap();
        assert!(library.import(&input).is_err());
        assert_eq!(library.entries().len(), i + 1);
    }
}

#[test]
fn f2402_incomplete_devices_still_require_matching_kinds_and_valid_sample_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let input = root.join("Unfinished.notadevice");
    let mut library = Library::default();
    library.configure(Some(&root)).unwrap();
    let hash = ProgramDigest::of(&mono_wav()).to_string();
    let mut item = serde_json::json!({
        "format":"nota.device","formatVersion":1,"id":"00000000-0000-4000-8000-000000000009",
        "kind":"instrument","source": "export default device({kind : \"instrument\",",
        "samples":[hash],
    });
    let import = |library: &mut Library, candidate: &serde_json::Value| {
        fs::write(&input, candidate.to_string()).unwrap();
        library.import(&input)
    };
    item["sampleData"] = serde_json::json!({(&hash):"malformed"});
    assert!(import(&mut library, &item).unwrap_err().contains("base64"));
    item["sampleData"] = serde_json::json!({(&hash):"AA=="});
    assert!(
        import(&mut library, &item)
            .unwrap_err()
            .contains("fingerprint")
    );
    item["sampleData"] = serde_json::json!({});
    item["samples"] = serde_json::json!(["short"]);
    assert!(import(&mut library, &item).unwrap_err().contains("slots"));
    item["samples"] = serde_json::json!([]);
    for source in [
        "export default device({kind:'midi',",
        "export default device({otherkind:'instrument',",
        r#"{"format":"nota.patch","formatVersion":1,"kind":"audioEffect"}"#,
    ] {
        let mut wrong = item.clone();
        wrong["source"] = source.into();
        assert!(import(&mut library, &wrong).unwrap_err().contains("kind"));
    }
    library.refresh().unwrap();
    assert!(library.entries().is_empty());
    import(&mut library, &item).unwrap();
    assert_eq!(library.entries()[0].kind, Kind::Instrument);
}

#[test]
fn f2402_save_as_keeps_approvals_separate_across_undo_redo_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Source.nota");
    super::super::project_with_effect(&path, FIRST);
    let audio = DeviceKind::Audio;
    let mut storage = super::MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&path, Some(&storage));
    editor
        .app
        .browser
        .saved_devices
        .configure(Some(&root))
        .unwrap();
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve and remember on this computer");
    editor.click("Save");
    editor.frame(vec![]);
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    editor.click("Save as…");
    editor.replace_text("Copy");
    editor.click("Save copy");
    editor.frame(vec![]);
    // Nota allows the renamed text when the old text was allowed
    // (CustomDeviceService.Library.cs:69-88).
    assert!(editor.approved(audio, 0));
    assert!(!editor.app.playback.save_custom_approvals(&mut storage));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert!(editor.approved(audio, 0));
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert!(editor.approved(audio, 0));
    let unremembered = root.join("Unremembered.nota");
    assert!(editor.app.save_to(&editor.ctx, &unremembered, false));
    assert!(!Editor::open_with_storage(&unremembered, Some(&storage)).approved(audio, 0));
    editor.frame(vec![]);
    editor.click("Approve and remember on this computer");
    editor.frame(vec![]);
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    let copy = root.join("Copy.nota");
    assert!(editor.app.save_to(&editor.ctx, &copy, false));
    let mut reopened = Editor::open_with_storage(&copy, Some(&storage));
    assert!(reopened.approved(audio, 0));
    let target = device(reopened.session(), audio);
    let source = Review::read(reopened.session(), target)
        .unwrap()
        .source
        .clone();
    let mut saved = Library::default();
    saved.configure(Some(&root)).unwrap();
    assert_eq!(saved.entries().len(), 2);
    let output = root.join("Copy.notadevice");
    saved
        .export(&Destination::new(&output), &saved.entries()[0])
        .unwrap();
    let package: serde_json::Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
    assert_eq!(package["name"], "Copy");
    assert_eq!(package["source"], source);
    reopened.click("Custom Audio Effect");
    reopened.click("Inspect saved source");
    reopened.click("Revoke approval");
    reopened.frame(vec![]);
    assert!(reopened.app.playback.save_custom_approvals(&mut storage));
    assert!(!Editor::open_with_storage(&copy, Some(&storage)).approved(audio, 0));
    assert!(Editor::open_with_storage(&path, Some(&storage)).approved(audio, 0));
}

/// An editor on `project` with the device library of `root`.
fn editor_with_library(project: &std::path::Path, root: &std::path::Path) -> Editor {
    let mut editor = Editor::open(project);
    let library = &mut editor.app.browser.saved_devices;
    library.configure(Some(root)).unwrap();
    editor
}

/// Drop the saved device with this name. The app does the rest.
fn drop_saved(editor: &mut Editor, name: &str, target: Target) {
    let library = &editor.app.browser.saved_devices;
    let entry = library.entries().iter().find(|entry| entry.name == name);
    let request = request(library, editor.session(), target, entry.unwrap());
    let ctx = editor.ctx.clone();
    editor.app.browser_device_drop(&ctx, request, false);
    editor.frame(vec![]);
}

fn inspect(editor: &mut Editor) {
    const INSPECT: &str = "Inspect saved source";
    let shapes = editor.frame(vec![]);
    if super::text_positions(&shapes, INSPECT).next().is_none() {
        editor.click("Custom Audio Effect");
    }
    editor.click(INSPECT);
}

fn save_approved(editor: &mut Editor) {
    inspect(editor);
    editor.click("Approve this version");
    editor.click("Save");
    editor.frame(vec![]);
}

/// Nota plays a device at once if its text was applied there (CustomDeviceService.cs:256,
/// CustomDeviceService.Library.cs:93). NDMS does so for the copies that the user saves from
/// an approved device, until the app closes.
#[test]
fn f2402_a_saved_copy_of_an_approved_device_plays_when_it_is_added_in_the_same_run() {
    let audio = DeviceKind::Audio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Local.nota");
    super::super::project_with_effect(&path, FIRST);
    let mut storage = super::MemoryStorage::default();
    let mut editor = editor_with_library(&path, &root);
    let track = Target::track(editor.session().track_id(0).unwrap());
    save_approved(&mut editor);
    drop_saved(&mut editor, "Fixture", track);
    assert!(editor.approved(audio, 1));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert!(editor.approved(audio, 1));

    // The Master takes it too, and keeps it approved when its inserts move.
    let on_master = |editor: &mut Editor, slot| {
        let session = &editor.app.workspace.as_ref().unwrap().session;
        let approvals = editor.app.playback.custom_approvals();
        approvals.approved_program(session, custom_devices::Target::Master(slot))
    };
    drop_saved(&mut editor, "Fixture", Target::Master);
    let program = on_master(&mut editor, 0).unwrap();
    let equalizer = Command::AppendMasterBuiltinEffect {
        kind: 1,
        preset: None,
    };
    let moved = vec![equalizer, Command::PlaceMasterEffect { index: 0 }];
    editor
        .app
        .dispatch(crate::Action::Commands(moved), &editor.ctx);
    assert!(on_master(&mut editor, 0).is_none());
    assert_eq!(on_master(&mut editor, 1), Some(program));

    // Save as gives a second copy. The new name has the same approval.
    inspect(&mut editor);
    editor.click("Save as…");
    editor.replace_text("Second");
    editor.click("Save copy");
    editor.frame(vec![]);
    drop_saved(&mut editor, "Second", track);
    assert!(editor.approved(audio, 2));

    // The saved version returns to a device whose source changed elsewhere.
    let first = device(editor.session(), audio).id;
    let edit = Command::SetCustomDeviceSource {
        device: first,
        source: FIRST.replace("Fixture", "Second").replace("[l,r]", "[r,l]"),
    };
    let edit = crate::Action::Commands(vec![edit]);
    editor.app.dispatch(edit, &editor.ctx);
    assert!(!editor.approved(audio, 0));
    inspect(&mut editor);
    editor.click("Use the saved version");
    editor.frame(vec![]);
    assert!(editor.approved(audio, 0));

    // Nothing is stored, so the next run asks again.
    assert!(!editor.app.playback.save_custom_approvals(&mut storage));
    let mut later = editor_with_library(&path, &root);
    let track = Target::track(later.session().track_id(0).unwrap());
    for (slot, name) in ["Fixture", "Second"].into_iter().enumerate() {
        drop_saved(&mut later, name, track);
        assert!(!later.approved(audio, slot + 1));
    }
}

#[test]
fn f2402_only_the_unchanged_copy_of_an_approved_device_needs_no_review() {
    let audio = DeviceKind::Audio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("Local.nota");
    super::super::project_with_effect(&path, FIRST);

    // A copy of a device that nobody approved.
    let mut editor = editor_with_library(&path, &root);
    let track = Target::track(editor.session().track_id(0).unwrap());
    inspect(&mut editor);
    editor.click("Save");
    editor.frame(vec![]);
    drop_saved(&mut editor, "Fixture", track);
    assert!(!editor.approved(audio, 1));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);

    // The same text from a script or MCP, which edit the session themselves.
    save_approved(&mut editor);
    let add_outside = |editor: &mut Editor, source: &str| {
        let session = &mut editor.app.workspace.as_mut().unwrap().session;
        let track = session.track_id(0).unwrap();
        let insert = Command::InsertDevice {
            track,
            kind: audio,
            builtin_kind: 28,
            index: 1,
        };
        session.apply(session.stamp(), &[insert]).unwrap();
        let source = Command::SetCustomDeviceSource {
            device: session.device_id(track, audio, 1).unwrap(),
            source: source.into(),
        };
        session.apply(session.stamp(), &[source]).unwrap();
        editor.app.revision_changed(&editor.ctx);
    };
    add_outside(&mut editor, FIRST);
    assert!(!editor.approved(audio, 1));
    for _ in 0..2 {
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    }

    // Another program writes the library file, even if the source stays the same.
    let folder = root.join("scripting/devices/library");
    let library = &editor.app.browser.saved_devices;
    let file = folder.join(&library.entries()[0].file);
    let text = fs::read_to_string(&file).unwrap();
    let mut package: serde_json::Value = serde_json::from_str(&text).unwrap();
    package["author"] = "Elsewhere".into();
    fs::write(&file, package.to_string()).unwrap();
    editor.app.browser.saved_devices.refresh().unwrap();
    drop_saved(&mut editor, "Fixture", track);
    assert!(!editor.approved(audio, 1));
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);

    // A new save is trusted again, until the user revokes the program.
    save_again(&mut editor);
    drop_saved(&mut editor, "Fixture", track);
    assert!(editor.approved(audio, 1));
    inspect(&mut editor);
    editor.click("Revoke approval");
    editor.frame(vec![]);
    drop_saved(&mut editor, "Fixture", track);
    assert!(!editor.approved(audio, 2));
}

fn save_again(editor: &mut Editor) {
    inspect(editor);
    assert!(editor.approved(DeviceKind::Audio, 0));
    editor.click("Save");
    editor.frame(vec![]);
}

/// Nota skips a sample that it does not have: when it adds a saved device, and when it
/// writes one (CustomDeviceService.Library.cs:93-118, DeviceLibrary.cs:99-107).
#[test]
fn f2402_a_device_without_one_of_its_wavs_can_be_saved_exported_added_and_switched() {
    let stage = DeviceKind::Instrument;
    let source = "const a=sample(); const b=sample();
        export default device({name:'Pair',kind:'instrument',voice:{process(){
            return [a.read(0), b.read(0)];
        }}});";
    let mut other = mono_wav();
    other[44..48].copy_from_slice(&0.125_f32.to_le_bytes());
    let (kept, lost) = (ProgramDigest::of(&mono_wav()), ProgramDigest::of(&other));
    for damaged in [None, Some(&b"invalid"[..])] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (mut session, _) = project(&root.join("Origin.nota"));
        let instrument = device(&session, stage);
        let sample = |slot, wav| Command::SetCustomDeviceSample {
            device: instrument.id,
            slot,
            wav: Some(wav),
        };
        let write = |source: &str| Command::SetCustomDeviceSource {
            device: instrument.id,
            source: source.into(),
        };
        let setup = [
            write(source),
            sample(0, mono_wav()),
            sample(1, other.clone()),
        ];
        session.apply(session.stamp(), &setup).unwrap();
        let path = root.join("Pair.nota");
        crate::files::save_copy(session.document(), &path, false).unwrap();
        let file = path.join(format!("custom/samples/{lost}.wav"));
        let lose = || match damaged {
            Some(bytes) => fs::write(&file, bytes).unwrap(),
            None => fs::remove_file(&file).unwrap(),
        };
        let mut session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let instrument = device(&session, stage);
        let write = |source: &str| Command::SetCustomDeviceSource {
            device: instrument.id,
            source: source.into(),
        };
        let mut library = Library::default();
        library.configure(Some(&root)).unwrap();
        let card = |library: &mut Library, session: &ProjectSession, card| {
            let review = Review::read(session, instrument).unwrap();
            let entry = library.entries().first().cloned();
            let stamp = session.stamp();
            library
                .apply_card(session, stamp, instrument, &review, entry.as_ref(), card)
                .unwrap()
        };
        let exported = |library: &Library, name: &str| -> serde_json::Value {
            let output = root.join(name);
            library
                .export(&Destination::new(&output), &library.entries()[0])
                .unwrap();
            serde_json::from_slice(&fs::read(output).unwrap()).unwrap()
        };
        let names = serde_json::json!([kept.to_string(), lost.to_string()]);

        lose();
        card(&mut library, &session, Card::Save);
        let package = exported(&library, "Partial.notadevice");
        assert_eq!(package["samples"], names);
        let data = package["sampleData"].as_object().unwrap();
        assert_eq!(data.keys().collect::<Vec<_>>(), [&kept.to_string()]);
        let output = Destination::new(&root.join("Device.notadevice"));
        library
            .export_device(&session, session.stamp(), instrument, None, &output)
            .unwrap();

        // The new device has an empty slot there.
        let mut receiver = ProjectSession::new(ProjectDocument::new());
        let commands = add(&library, &receiver, None, &library.entries()[0]).unwrap();
        receiver.apply_manual(receiver.stamp(), &commands).unwrap();
        let added = Review::read(&receiver, device(&receiver, stage)).unwrap();
        assert_eq!(added.source, source);
        assert_eq!(added.samples[..2], [*kept.as_bytes(), [0; 32]]);

        // The device keeps what it has where the saved version has no WAV.
        let samples = Review::read(&session, instrument).unwrap().samples;
        let edit = write(&source.replace("a.read(0),", "0,"));
        session.apply(session.stamp(), &[edit]).unwrap();
        let used = card(&mut library, &session, Card::UseSaved).unwrap();
        session.commit_preview(used).unwrap();
        let used = Review::read(&session, instrument).unwrap();
        assert_eq!((used.source.as_str(), used.samples), (source, samples));

        // A copy that has the WAV keeps it when the project has lost it.
        fs::write(&file, &other).unwrap();
        card(&mut library, &session, Card::Save);
        lose();
        let edit = write(&source.replace("b.read(0)]", "b.read(1)]"));
        session.apply(session.stamp(), &[edit]).unwrap();
        card(&mut library, &session, Card::Save);
        let package = exported(&library, "Whole.notadevice");
        assert_eq!(package["samples"], names);
        assert_eq!(package["sampleData"].as_object().unwrap().len(), 2);
    }
}
