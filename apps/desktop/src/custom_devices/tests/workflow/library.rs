// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::Kind;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};

use crate::custom_devices::{
    Review,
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
    library.export(&share, &saved).unwrap();
    assert!(library.export(&share, &saved).is_err());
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
