// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::Kind;
use ndms_session::Command;
use serde_json::{Value, json};

use super::{CASES, DeviceKind, Editor, MemoryStorage, ProgramDigest, device, mono_wav, project};
use crate::custom_devices::{Approvals, Device, export::Destination, import, library::Library};

#[test]
fn f2402_custom_card_writes_saved_device_packages_that_import_as_untrusted_drafts() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let original = root.join("BeforeSave.nota");
    project(&original);
    let patch = r#"{
        "format":"nota.patch", "formatVersion":1, "kind":"audioEffect",
        "meta":{"name":"Synthetic patch"},
        "blocks":[{"id":"in","type":"audio.in"},{"id":"out","type":"audio.out"}],
        "wires":[{"from":"in.out","to":"out.in"}]
    }"#;
    let mut editor = Editor::open(&original);
    let mut programs = Vec::new();
    let wav = mono_wav();
    let fingerprint = ProgramDigest::of(&wav).to_string();
    for (stage, label, _, dsp) in CASES {
        let (kind, wire, source, name) = match stage {
            DeviceKind::Audio => (
                Kind::Audio,
                "audioEffect",
                patch.to_owned(),
                "Synthetic patch",
            ),
            DeviceKind::Midi => (Kind::Midi, "midiEffect", dsp.to_owned(), "Untitled device"),
            DeviceKind::Instrument => (
                Kind::Instrument,
                "instrument",
                dsp.replace("device({", "device({name:'  Tone\\t Bank  ',"),
                "Tone  Bank",
            ),
        };
        let id = device(editor.session(), stage).id;
        let mut commands = vec![Command::SetCustomDeviceSource {
            device: id,
            source: source.clone(),
        }];
        if stage == DeviceKind::Instrument {
            commands.push(Command::SetCustomDeviceSample {
                device: id,
                slot: 2,
                wav: Some(wav.clone()),
            });
        }
        editor
            .app
            .dispatch(crate::Action::Commands(commands), &editor.ctx);
        programs.push((stage, label, kind, wire, source, name));
    }
    let saved = root.join("OnDisk.nota");
    assert!(editor.app.save_to(&editor.ctx, &saved, false));
    let saved_manifest = fs::read(saved.join("project.json")).unwrap();
    let original_history = ndms_history::read_history(&saved).unwrap();
    assert_eq!(original_history.versions.len(), 1);
    let mut storage = MemoryStorage::default();
    let mut editor = Editor::open_with_storage(&saved, Some(&storage));
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Approve and remember on this computer");
    editor.frame(vec![]);
    assert!(editor.approved(DeviceKind::Audio, 0));
    let trust_key = crate::custom_devices::remembered::STORAGE_KEY;
    assert!(editor.app.playback.save_custom_approvals(&mut storage));
    let saved_trust = storage.0[trust_key].clone();

    let track = editor.session().track_id(0).unwrap();
    for color_index in [1, 2] {
        editor.app.dispatch(
            crate::Action::Commands(vec![Command::SetTrackColor { track, color_index }]),
            &editor.ctx,
        );
    }
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    let stamp = editor.session().stamp();
    assert!(
        editor.session().can_undo() && editor.session().can_redo() && editor.session().is_dirty()
    );

    let target = root.join("Import.nota");
    project(&target);
    let mut imported = Editor::open(&target);
    let mut package_ids = std::collections::BTreeSet::new();
    for (stage, label, kind, wire, source, name) in programs {
        let path = root.join(format!("{wire}.notadevice"));
        assert!(!path.exists());
        editor.click(label);
        editor.click("Export device…");
        assert!(!path.exists());
        editor.picked_file = Some(path.clone());
        let shapes = editor.frame(vec![]);
        assert!(
            super::text_positions(&shapes, "Custom device exported.")
                .next()
                .is_some()
        );
        assert_eq!(editor.session().stamp(), stamp);
        assert_eq!(editor.approved(stage, 0), stage == DeviceKind::Audio);
        assert!(
            editor.session().can_undo()
                && editor.session().can_redo()
                && editor.session().is_dirty()
        );

        let contents = fs::read(&path).unwrap();
        let json: Value = serde_json::from_slice(&contents).unwrap();
        let id = json["id"].as_str().unwrap();
        assert!(package_ids.insert(id.to_owned()));
        let mut expected = json!({
            "format":"nota.device", "formatVersion":1, "id":id, "kind":wire,
            "source":source, "name":name, "version":"1", "author":"", "description":"",
        });
        let package = import::draft(&path, kind).unwrap();
        assert_eq!(package.source, source);
        if stage == DeviceKind::Instrument {
            use base64::{Engine, engine::general_purpose::STANDARD};
            expected["samples"] = json!([fingerprint, "", fingerprint]);
            expected["sampleData"] = json!({ (&fingerprint): STANDARD.encode(&wav) });
            assert_eq!(
                package.samples.unwrap(),
                [(0, wav.clone()), (2, wav.clone())]
            );
        } else {
            assert!(package.samples.is_none());
        }
        assert_eq!(json, expected);
        imported.click(label);
        imported.click("Inspect saved source");
        imported.click("Edit source");
        imported.click("Load DSP file into draft…");
        imported.picked_file = Some(path);
        imported.frame(vec![]);
        if stage == DeviceKind::Audio {
            imported.click("Patch JSON");
        }
        imported.click("Validate draft");
        let validated = imported.frame(vec![]);
        assert!(
            super::text_positions(
                &validated,
                "Draft validated. Review and apply it now, or save without approval.",
            )
            .next()
            .is_some()
        );
        let before_import = imported.session().stamp();
        imported.click("Save source");
        assert_eq!(
            imported.session().stamp().revision,
            before_import.revision + 1
        );
        imported.frame(vec![]);
        imported.frame(vec![]);
        assert!(!imported.approved(stage, 0));
        let review = super::super::inspect(&mut Approvals::default(), imported.session(), stage);
        assert_eq!(review.source, source);
        if stage == DeviceKind::Instrument {
            let expected = *ProgramDigest::of(&wav).as_bytes();
            assert_eq!(review.samples[..3], [expected, [0; 32], expected]);
        }
    }
    assert!(!imported.app.playback.has_remembered_custom_approvals());
    assert_eq!(editor.session().stamp(), stamp);
    assert!(editor.approved(DeviceKind::Audio, 0));
    assert!(!editor.app.playback.save_custom_approvals(&mut storage));
    assert_eq!(storage.0[trust_key], saved_trust);
    assert!(editor.app.playback.has_remembered_custom_approvals());
    assert_eq!(
        fs::read(saved.join("project.json")).unwrap(),
        saved_manifest
    );
    let history = ndms_history::read_history(&saved).unwrap();
    assert_eq!(history.head, original_history.head);
    assert_eq!(history.versions.len(), original_history.versions.len());
}

#[test]
fn f2402_device_export_refuses_stale_mismatched_and_occupied_inputs() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project_path = root.join("Invalid.nota");
    let (mut session, source) = project(&project_path);
    let audio = device(&session, DeviceKind::Audio);
    let original_stamp = session.stamp();
    session
        .apply(
            original_stamp,
            &[Command::SetTrackColor {
                track: audio.track,
                color_index: 3,
            }],
        )
        .unwrap();
    let stamp = session.stamp();
    let destination = root.join("Refused.notadevice");
    let mut approvals = Approvals::default();
    let library = Library::default();
    let failure =
        |session: &ndms_session::ProjectSession, target: Device, stamp, path: &std::path::Path| {
            library
                .export_device(session, stamp, target, None, &Destination::new(path))
                .unwrap_err()
        };
    assert!(failure(&session, audio, original_stamp, &destination).contains("changed"));
    assert!(
        failure(
            &session,
            Device {
                stage: DeviceKind::Midi,
                ..audio
            },
            stamp,
            &destination
        )
        .contains("replaced")
    );
    assert!(failure(&session, audio, stamp, &root.join("wrong.txt")).contains("destination"));
    assert!(
        failure(
            &session,
            audio,
            stamp,
            std::path::Path::new("relative.notadevice")
        )
        .contains("destination")
    );

    let mut no_source = session.document().manifest().clone();
    no_source["tracks"][0]["devices"][0]
        .as_object_mut()
        .unwrap()
        .remove("state");
    let unsaved =
        ndms_session::ProjectSession::new(session.document().with_manifest(no_source).unwrap());
    assert!(
        failure(
            &unsaved,
            device(&unsaved, DeviceKind::Audio),
            unsaved.stamp(),
            &destination
        )
        .contains("no saved")
    );
    let source = project_path.join(source);
    let original = fs::read(&source).unwrap();
    fs::remove_file(&source).unwrap();
    failure(&session, audio, stamp, &destination);
    fs::write(
        &source,
        "export default device({kind:'midi', onNote(n) { send(n); }});",
    )
    .unwrap();
    assert!(failure(&session, audio, stamp, &destination).contains("declares Midi"));
    fs::write(
        &source,
        "export default device({process(l, r) { return [l, r]; }});",
    )
    .unwrap();
    assert!(failure(&session, audio, stamp, &destination).contains("does not match"));
    fs::File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_len(262_145)
        .unwrap();
    assert!(failure(&session, audio, stamp, &destination).contains("at most"));
    fs::write(&source, original).unwrap();

    let instrument = device(&session, DeviceKind::Instrument);
    let wav = mono_wav();
    let fingerprint = ProgramDigest::of(&wav).to_string();
    let sample = project_path.join(format!("custom/samples/{fingerprint}.wav"));
    // The file names a WAV that the project has lost, and leaves it out (DeviceLibrary.cs:99-107).
    let partial = |name: &str| {
        let path = root.join(name);
        library
            .export_device(&session, stamp, instrument, None, &Destination::new(&path))
            .unwrap();
        let package: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(package["samples"][0], fingerprint.as_str());
        assert!(package["sampleData"].get(&fingerprint).is_none());
    };
    fs::remove_file(&sample).unwrap();
    partial("Missing.notadevice");
    fs::write(&sample, b"mismatched").unwrap();
    partial("Mismatched.notadevice");
    fs::write(&sample, &wav).unwrap();
    let mut external = session.document().manifest().clone();
    let external_sample = root.join("External.wav");
    fs::write(&external_sample, &wav).unwrap();
    external["scripting"]["samples"][0]["file"] = json!(external_sample);
    let external =
        ndms_session::ProjectSession::new(session.document().with_manifest(external).unwrap());
    assert!(
        failure(
            &external,
            device(&external, DeviceKind::Instrument),
            external.stamp(),
            &destination
        )
        .contains("Unexpected bundle path")
    );
    let reviewed = super::super::inspect(&mut approvals, &session, DeviceKind::Audio);
    let original = fs::read_to_string(&source).unwrap();
    fs::write(
        &source,
        format!("{original}\n// Text changed after inspection"),
    )
    .unwrap();
    let changed = library
        .export_device(
            &session,
            stamp,
            audio,
            Some(&reviewed),
            &Destination::new(&destination),
        )
        .unwrap_err();
    assert!(changed.contains("saved inputs changed"));
    fs::write(&source, original).unwrap();
    assert!(!destination.exists());

    fs::write(&destination, b"existing file").unwrap();
    assert!(failure(&session, audio, stamp, &destination).contains("already exists"));
    assert_eq!(fs::read(&destination).unwrap(), b"existing file");
    assert_eq!(session.stamp(), stamp);
    assert!(session.can_undo());
    assert!(!approvals.has_remembered());
}

#[test]
fn f2402_package_replaces_all_sample_slots_but_source_edits_keep_them() {
    use crate::custom_devices::Review;
    use base64::{Engine, engine::general_purpose::STANDARD};

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Instrument.nota");
    project(&path);
    let file = temp.path().join("Import.notadevice");
    let js = temp.path().join("Source.js");
    let source = "const a = sample(); const b = sample(); export default device({kind:'instrument',voice:{process(){return [a.read(0), b.read(0)];}}});";
    fs::write(&js, source).unwrap();
    let wav = mono_wav();
    let digest = ProgramDigest::of(&wav);
    let original = *digest.as_bytes();
    let mut package = json!({
        "format":"nota.device","formatVersion":1,"id":"00000000-0000-4000-8000-000000000001",
        "kind":"instrument","source":source,
    });
    for (input, expected) in [
        (&js, [original, [0; 32]]),
        (&file, [[0; 32]; 2]),
        (&file, [[0; 32], original]),
    ] {
        let mut editor = Editor::open(&path);
        let stage = DeviceKind::Instrument;
        let target = device(editor.session(), stage);
        let read = |editor: &Editor| Review::read(editor.session(), target).unwrap();
        if expected[1] == original {
            package["samples"] = json!(["", digest.to_string()]);
            package["sampleData"] = json!({(digest.to_string()): STANDARD.encode(&wav)});
        }
        fs::write(&file, package.to_string()).unwrap();
        editor.click("Custom Instrument");
        editor.click("Inspect saved source");
        editor.click("Edit source");
        editor.click("Load DSP file into draft…");
        editor.picked_file = Some(input.clone());
        editor.frame(vec![]);
        editor.click("Validate draft");
        let before = editor.session().stamp();
        editor.click("Save source");
        assert_eq!(editor.session().stamp().revision, before.revision + 1);
        assert_eq!(read(&editor).samples[..2], expected);
        assert!(!editor.approved(stage, 0));
        editor.frame(vec![]);
        editor.frame(vec![]);
        editor.click("Approve this version");
        editor.frame(vec![]);
        let output = editor.render()[0];
        assert_eq!(output[0] > 0.0, expected[0] == original);
        assert_eq!(output[1] > 0.0, expected[1] == original);
        editor.app.dispatch(crate::Action::Undo, &editor.ctx);
        assert_eq!(read(&editor).samples[0], original);
        assert_eq!(read(&editor).source, super::super::INSTRUMENT);
        editor.app.dispatch(crate::Action::Redo, &editor.ctx);
        assert_eq!(read(&editor).samples[..2], expected);
        assert!(!editor.approved(stage, 0));
    }
}

#[test]
fn f2402_card_export_keeps_matching_metadata_but_embeds_current_slots() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let project_path = root.join("Current.nota");
    project(&project_path);
    let mut editor = Editor::open(&project_path);
    let library = &mut editor.app.browser.saved_devices;
    library.configure(Some(&root)).unwrap();
    let source = "const hit=sample(); export default device({name:'Test pulse',kind:'instrument',voice:{process(){return hit.read(0);}}});";
    let original = json!({
        "format":"nota.device", "formatVersion":1, "id":"00000000-0000-4000-8000-000000000020",
        "kind":"instrument", "source":source, "name":"Test pulse", "version":"3",
        "description":"A short pulse", "author":"Fixture"
    });
    let input = root.join("Original.notadevice");
    fs::write(&input, original.to_string()).unwrap();
    library.import(&input).unwrap();
    let instrument = device(editor.session(), DeviceKind::Instrument);
    let digest = ProgramDigest::of(&mono_wav()).to_string();
    for (version, matches) in [("Same", true), ("Edited", false)] {
        editor.app.dispatch(
            crate::Action::Commands(vec![Command::SetCustomDeviceSource {
                device: instrument.id,
                source: if matches {
                    source.to_owned()
                } else {
                    source.replace("read(0)", "read(1)")
                },
            }]),
            &editor.ctx,
        );
        let output = root.join(format!("{version}.notadevice"));
        editor.click("Custom Instrument");
        editor.click("Export device…");
        editor.picked_file = Some(output.clone());
        editor.frame(vec![]);
        let package: Value = serde_json::from_slice(&fs::read(output).unwrap()).unwrap();
        assert_eq!(package["samples"], json!([digest]));
        assert!(package["sampleData"][&digest].is_string());
        for field in ["id", "version", "description", "author"] {
            assert_eq!(
                package[field] == original[field],
                matches,
                "{field}: {}",
                package[field]
            );
        }
        assert!(!editor.approved(DeviceKind::Instrument, 0));
    }
}

#[test]
fn f2392_apply_reviews_sample_removals_and_uses_only_the_inspected_package() {
    use crate::custom_devices::Review;
    use base64::{Engine, engine::general_purpose::STANDARD};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Review.nota");
    project(&path);
    let mut editor = Editor::open(&path);
    let stage = DeviceKind::Instrument;
    let target = device(editor.session(), stage);
    let before = editor.session().stamp();
    let wav = mono_wav();
    let digest = ProgramDigest::of(&wav);
    let package = temp.path().join("Slots.notadevice");
    let source = "const a=sample();const b=sample();export default device({kind:'instrument',voice:{process(){return [a.read(0),b.read(0)];}}});";
    fs::write(
        &package,
        json!({
            "format":"nota.device","formatVersion":1,"id":"00000000-0000-4000-8000-000000000019",
            "kind":"instrument","source":source,"samples":["",digest.to_string()],
            "sampleData":{(digest.to_string()): STANDARD.encode(wav)}
        })
        .to_string(),
    )
    .unwrap();
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Edit source");
    editor.click("Load DSP file into draft…");
    editor.picked_file = Some(package.clone());
    editor.frame(vec![]);
    editor.click("Validate draft");
    editor.click("Review and apply…");
    let review = editor.frame(vec![]);
    for label in [
        "Sample 1 will be cleared.".to_owned(),
        format!("Sample 2: {digest}"),
    ] {
        assert!(
            super::text_positions(&review, &label).next().is_some(),
            "{label}"
        );
    }
    // The draft is a snapshot. A subsequent edit to the file picker input is unrelated.
    fs::write(
        package,
        json!({
            "format":"nota.device","formatVersion":1,"id":"00000000-0000-4000-8000-000000000019",
            "kind":"instrument","source":super::super::INSTRUMENT
        })
        .to_string(),
    )
    .unwrap();
    editor.click("Approve and apply");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    let applied = Review::read(editor.session(), target).unwrap();
    assert_eq!(applied.source, source);
    assert_eq!(applied.samples[..2], [[0; 32], *digest.as_bytes()]);
    assert!(editor.approved(stage, 0));
    let frame = editor.render()[0];
    assert_eq!(frame[0], 0.0);
    assert!(frame[1] > 0.0);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(
        Review::read(editor.session(), target).unwrap().samples[..2],
        [*digest.as_bytes(), [0; 32]]
    );
    assert!(!editor.approved(stage, 0));
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(
        Review::read(editor.session(), target).unwrap().samples,
        applied.samples
    );
    assert!(!editor.approved(stage, 0));
}

#[test]
fn f2402_card_replaces_only_the_confirmed_file_and_keeps_history_and_slots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project_path = root.join("Fixture.nota");
    project(&project_path);
    let mut editor = Editor::open(&project_path);
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let before = editor.session().stamp();
    let path = root.join("音源 1.notadevice");
    fs::write(&path, b"old").unwrap();

    for choice in ["Cancel export", "Replace", "Replace"] {
        editor.click("Export device…");
        editor.picked_file = Some(path.clone());
        editor.frame(vec![]);
        let modal = editor.frame(vec![]);
        assert!(
            super::text_positions(&modal, &path.display().to_string())
                .next()
                .is_some()
        );
        let previous = fs::read(&path).unwrap();
        if previous == b"old" && choice == "Replace" {
            fs::write(&path, b"changed elsewhere").unwrap();
        }
        editor.click(choice);
        editor.frame(vec![]);
        assert_eq!(editor.session().stamp(), before);
        assert!(editor.approved(DeviceKind::Instrument, 0));
        if choice == "Cancel export" {
            assert_eq!(fs::read(&path).unwrap(), b"old");
        } else if previous == b"old" {
            assert_eq!(fs::read(&path).unwrap(), b"changed elsewhere");
        }
    }

    let loaded = import::draft(&path, Kind::Instrument).unwrap();
    assert_eq!(loaded.source, super::super::INSTRUMENT);
    assert_eq!(loaded.samples.unwrap(), [(0, mono_wav())]);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}
