// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::{Program, ProgramDigest, SavedState, compiler, inspect_bytes};
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, ScriptAsset, ScriptAssetKind, TrackId, TrackKind,
};
use serde_json::{Value, json};

const AUDIO: &str = "export default device({params:{old:percent(25),gain:percent(50)},process(l,r){return [l*gain,r*gain];}});";
const NEW_AUDIO: &str = "export default device({params:{gain:percent(20),newGain:percent(75)},process(l,r){return [l*gain,r*gain];}});";
const MIDI: &str = "export default device({kind:'midi',onNote(n){send({...n,pitch:n.pitch+7});}});";
const INSTRUMENT: &str = "const sampleA=sample(); export default device({kind:'instrument',voice:{process(){return [0,0];}}});";
const ID: &str = "0d683091-381c-444d-8f0c-b08a90bacf3a";

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn new_session() -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: TrackKind::Instrument,
            name: "Custom".into(),
        }],
    );
    session
}

fn insert(session: &mut ProjectSession, kind: DeviceKind, builtin_kind: i32) -> DeviceId {
    let track = session.track_id(0).unwrap();
    apply(
        session,
        &[Command::InsertDevice {
            track,
            kind,
            builtin_kind,
            index: 0,
        }],
    );
    session.device_id(track, kind, 0).unwrap()
}

fn authored_state(document: &ProjectDocument, row: &Value) -> SavedState {
    let reference = row["state"].as_str().unwrap();
    let path = document.resolve_bundle_file(reference).unwrap();
    SavedState::from_bytes(&fs::read(path).unwrap()).unwrap()
}

fn raw_sidecar(document: &ProjectDocument, reference: &str) -> String {
    fs::read_to_string(document.resolve_bundle_file(reference).unwrap()).unwrap()
}

#[test]
fn custom_source_parameters_and_slots_use_one_atomic_history_entry() {
    let mut session = new_session();
    let audio = insert(&mut session, DeviceKind::Audio, 28);
    let midi = insert(&mut session, DeviceKind::Midi, 7);
    let instrument = insert(&mut session, DeviceKind::Instrument, 20);
    let before = session.stamp();
    let bytes = compiler::compile(AUDIO).unwrap();
    let gain = inspect_bytes(&bytes).unwrap().parameters[1].id;
    assert!(matches!(
        Program::load(&bytes, None),
        Err(ndms_custom::Error::Unapproved)
    ));
    let edits = [
        Command::SetCustomDeviceSource {
            device: audio,
            source: AUDIO.into(),
        },
        Command::SetCustomDeviceSource {
            device: midi,
            source: MIDI.into(),
        },
        Command::SetCustomDeviceSource {
            device: instrument,
            source: INSTRUMENT.into(),
        },
        Command::SetCustomDeviceParameter {
            device: audio,
            parameter_id: gain,
            normalized: 0.82,
        },
    ];
    let preview = session.preview(before, &edits).unwrap();
    assert_eq!(session.stamp(), before);
    drop(preview);
    assert!(session.document().manifest()["scripting"].is_null());
    let mut invalid = edits.to_vec();
    invalid.push(Command::SetCustomDeviceSource {
        device: midi,
        source: AUDIO.into(),
    });
    assert!(session.apply(before, &invalid).is_err());
    assert_eq!(session.stamp(), before);
    let stale = session.preview(before, &edits).unwrap();
    apply(&mut session, &edits);
    assert_eq!(session.stamp().revision, before.revision + 1);
    assert!(session.commit_preview(stale).is_err());
    session.undo(session.stamp()).unwrap();
    assert!(session.document().manifest()["scripting"].is_null());
    session.redo(session.stamp()).unwrap();

    apply(
        &mut session,
        &[Command::SetCustomDeviceSource {
            device: audio,
            source: NEW_AUDIO.into(),
        }],
    );
    let document = session.document();
    let row = &document.manifest()["tracks"][0]["devices"][0];
    let state = authored_state(document, row);
    assert_eq!(
        state.values().iter().find(|(id, _)| *id == gain).unwrap().1,
        0.82
    );
    let fingerprint = ProgramDigest::from_bytes(*state.source_fingerprint());
    let text = raw_sidecar(document, &format!("custom/{fingerprint}.js"));
    let slots: Vec<u32> = text
        .split_once("\n// nota:automation-slots ")
        .unwrap()
        .1
        .split(',')
        .map(|slot| slot.parse().unwrap())
        .collect();
    assert_eq!(slots.len(), 3);
    assert_eq!(slots[1], gain);
    let checked = inspect_bytes(&compiler::compile_with_slots(NEW_AUDIO, &slots).unwrap()).unwrap();
    assert_eq!(checked.source_fingerprint, *state.source_fingerprint());
    assert_eq!(checked.parameters[0].slot, 1);
    assert_eq!(checked.parameters[1].slot, 2);
}

#[test]
fn v38_script_bytes_draft_and_history_survive_save_as() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("Open.nota");
    let reference = format!("scripting/{ID}.js");
    let original = "throw new Error('inert');\r\n";
    let updated = "throw new Error('inert');\n";
    fs::create_dir_all(source.join("scripting")).unwrap();
    fs::write(source.join(&reference), original).unwrap();
    let fingerprint = ProgramDigest::of(updated.as_bytes()).to_string();
    fs::write(
        source.join("project.json"),
        json!({"formatVersion":38,"tracks":[],"scripting":{"items":[{
            "id":ID,"kind":"tool","name":"Script","file":reference,"fingerprint":fingerprint,
            "enabled":true,"version":1,"author":null,"description":null,"opaque":[7],
            "draft":{"source":"draft","by":"editor","request":"preserve"}
        }]}})
        .to_string(),
    )
    .unwrap();
    let document = ProjectDocument::open(&source).unwrap();
    assert_eq!(document.original_version(), 38);
    let mut session = ProjectSession::new(document);
    let unchanged_manifest = session.document().manifest().clone();
    apply(
        &mut session,
        &[Command::PutScript {
            asset: ScriptAsset {
                id: ID.into(),
                kind: ScriptAssetKind::Tool,
                name: "Script".into(),
                source: updated.into(),
                version: 1,
                enabled: true,
                author: None,
                description: None,
            },
        }],
    );
    assert!(session.is_dirty());
    assert_eq!(session.document().manifest(), &unchanged_manifest);
    assert_eq!(raw_sidecar(session.document(), &reference), updated);
    assert_eq!(
        fs::read_to_string(source.join(&reference)).unwrap(),
        original
    );

    let output = root.path().join("Saved.nota");
    let saved = ndms_storage::save_as(session.document(), &output).unwrap();
    assert_eq!(raw_sidecar(&saved, &reference), updated);
    session.mark_saved_as(saved).unwrap();
    assert!(!session.is_dirty());
    session.undo(session.stamp()).unwrap();
    assert!(session.is_dirty());
    assert_eq!(raw_sidecar(session.document(), &reference), original);
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    assert_eq!(raw_sidecar(session.document(), &reference), updated);
    assert_eq!(
        session.document().manifest()["scripting"]["items"][0]["opaque"],
        json!([7])
    );
    assert_eq!(
        session.document().manifest()["scripting"]["items"][0]["draft"]["source"],
        "draft"
    );

    apply(&mut session, &[Command::RemoveScript { id: ID.into() }]);
    assert_eq!(
        session.document().manifest()["scripting"]["items"],
        json!([])
    );
    let deleted = root.path().join("Removed.nota");
    let saved = ndms_storage::save_as(session.document(), &deleted).unwrap();
    assert!(!deleted.join(&reference).exists());
    assert_eq!(
        fs::read_to_string(output.join(&reference)).unwrap(),
        updated
    );
    session.mark_saved_as(saved).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(raw_sidecar(session.document(), &reference), updated);
}

#[test]
fn exchanged_save_restores_script_bytes_and_removals_across_history() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().join("Working.nota");
    let reference = format!("scripting/{ID}.js");
    let original = "throw new Error('inert');\r\n";
    let updated = "throw new Error('inert');\n";
    let put = |source: &str| Command::PutScript {
        asset: ScriptAsset {
            id: ID.into(),
            kind: ScriptAssetKind::Tool,
            name: "Script".into(),
            source: source.into(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        },
    };
    let mut initial = ProjectSession::new(ProjectDocument::new());
    apply(&mut initial, &[put(original)]);
    let original_document = ndms_storage::save_as(initial.document(), &root).unwrap();
    let mut session = ProjectSession::new(original_document);

    let save = |session: &mut ProjectSession, generation: usize| {
        let staged = scratch.path().join("prepared.nota");
        let previous = scratch.path().join(format!("previous-{generation}.nota"));
        ndms_storage::save_as(session.document(), &staged).unwrap();
        fs::rename(&root, &previous).unwrap();
        fs::rename(&staged, &root).unwrap();
        session
            .mark_saved_after_exchange(ProjectDocument::open(&root).unwrap(), &previous)
            .unwrap();
        assert!(!session.is_dirty());
    };
    let body = |session: &ProjectSession| raw_sidecar(session.document(), &reference);

    apply(&mut session, &[put(updated)]);
    save(&mut session, 1);
    assert_eq!(fs::read_to_string(root.join(&reference)).unwrap(), updated);
    session.undo(session.stamp()).unwrap();
    assert_eq!(body(&session), original);
    assert!(session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert_eq!(body(&session), updated);
    assert!(!session.is_dirty());

    apply(&mut session, &[Command::RemoveScript { id: ID.into() }]);
    save(&mut session, 2);
    assert!(!root.join(&reference).exists());
    session.undo(session.stamp()).unwrap();
    assert_eq!(body(&session), updated);
    session.undo(session.stamp()).unwrap();
    assert_eq!(body(&session), original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(body(&session), updated);

    save(&mut session, 3);
    assert_eq!(fs::read_to_string(root.join(&reference)).unwrap(), updated);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["scripting"]["items"],
        json!([])
    );
    assert!(session.is_dirty());
    save(&mut session, 4);
    assert!(!root.join(&reference).exists());
    session.undo(session.stamp()).unwrap();
    assert_eq!(body(&session), updated);
    session.undo(session.stamp()).unwrap();
    assert_eq!(body(&session), original);
}

#[test]
fn picked_samples_are_revision_bound_and_retire_only_unshared_unsaved_sidecars() {
    let mut session = new_session();
    let device = insert(&mut session, DeviceKind::Instrument, 20);
    apply(
        &mut session,
        &[Command::SetCustomDeviceSource {
            device,
            source: INSTRUMENT.into(),
        }],
    );
    let frames = 8_000u32 * 31;
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + frames * 4).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([3, 0, 1, 0]);
    wav.extend(8_000u32.to_le_bytes());
    wav.extend(32_000u32.to_le_bytes());
    wav.extend([4, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend((frames * 4).to_le_bytes());
    wav.resize(44 + frames as usize * 4, 0);
    let before = session.stamp();
    assert!(
        session
            .apply(
                before,
                &[Command::SetCustomDeviceSample {
                    device,
                    slot: 2,
                    wav: Some(wav.clone())
                }]
            )
            .is_err()
    );
    for other in [2, 8] {
        let invalid = Command::SetCustomDeviceSamples {
            device,
            samples: vec![(2, wav.clone()), (other, wav.clone())].into(),
        };
        assert!(serde_json::to_value(&invalid).is_err());
        assert!(session.apply(before, &[invalid]).is_err());
        assert_eq!(session.stamp(), before);
    }
    let stale = session
        .command_snapshot()
        .preview_custom_sample(device, 5, &wav)
        .unwrap();
    assert_eq!(session.stamp(), before);
    let shared = format!("custom/samples/{}.wav", ProgramDigest::of(&wav));
    for slot in [2, 3] {
        let edit = session
            .command_snapshot()
            .preview_custom_sample(device, slot, &wav)
            .unwrap();
        session.commit_preview(edit).unwrap();
    }
    let both = session.stamp();
    assert!(session.commit_preview(stale).is_err());
    assert_eq!(session.stamp(), both);

    wav[44..48].copy_from_slice(&0.75f32.to_le_bytes());
    let replacement = format!("custom/samples/{}.wav", ProgramDigest::of(&wav));
    let edit = session
        .command_snapshot()
        .preview_custom_sample(device, 2, &wav)
        .unwrap();
    session.commit_preview(edit).unwrap();
    assert!(session.document().staged_script_sidecar(&shared).is_some());
    apply(
        &mut session,
        &[Command::SetCustomDeviceSample {
            device,
            slot: 3,
            wav: None,
        }],
    );
    assert!(session.document().staged_script_sidecar(&shared).is_none());
    assert!(
        session
            .document()
            .staged_script_sidecar(&replacement)
            .is_some()
    );
    let files = &session.document().manifest()["scripting"]["samples"];
    assert_eq!(files.as_array().unwrap().len(), 1);
    assert_eq!(files[0]["file"], replacement);
    session.undo(session.stamp()).unwrap();
    assert!(session.document().staged_script_sidecar(&shared).is_some());
    session.redo(session.stamp()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("Picked.nota");
    session
        .mark_saved_as(ndms_storage::save_as(session.document(), &destination).unwrap())
        .unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(
        fs::read(reopened.resolve_bundle_file(&replacement).unwrap()).unwrap(),
        wav
    );
    assert!(!destination.join(&shared).exists());
    apply(
        &mut session,
        &[Command::SetCustomDeviceSample {
            device,
            slot: 2,
            wav: None,
        }],
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        fs::read(
            session
                .document()
                .resolve_bundle_file(&replacement)
                .unwrap()
        )
        .unwrap(),
        wav
    );
}

#[test]
fn sample_sidecar_and_state_survive_save_and_undo() {
    let mut session = new_session();
    let device = insert(&mut session, DeviceKind::Instrument, 20);
    let mut wav = Vec::from(*b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x03\x00\x01\x00\x80\xbb\x00\x00\x00\xee\x02\x00\x04\x00\x20\x00data\x04\x00\x00\x00");
    wav.extend_from_slice(&0.25f32.to_le_bytes());
    apply(
        &mut session,
        &[
            Command::SetCustomDeviceSource {
                device,
                source: INSTRUMENT.into(),
            },
            Command::SetCustomDeviceSample {
                device,
                slot: 3,
                wav: Some(wav.clone()),
            },
        ],
    );
    let scratch = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &scratch.path().join("Instrument.nota")).unwrap();
    session.mark_saved_as(saved).unwrap();
    let document = session.document();
    let row = &document.manifest()["tracks"][0]["instrument"];
    let digest = ProgramDigest::of(&wav);
    assert_eq!(
        authored_state(document, row).sample_fingerprints().unwrap()[3],
        *digest.as_bytes()
    );
    let path = document
        .resolve_bundle_file(&format!("custom/samples/{digest}.wav"))
        .unwrap();
    assert_eq!(fs::read(path).unwrap(), wav);
    apply(
        &mut session,
        &[Command::SetCustomDeviceSource {
            device,
            source: INSTRUMENT.replace("return [0,0]", "return [1,1]"),
        }],
    );
    let doc = session.document();
    assert_eq!(
        authored_state(doc, &doc.manifest()["tracks"][0]["instrument"])
            .sample_fingerprints()
            .unwrap()[3],
        *digest.as_bytes()
    );
    let mut malformed = wav.clone();
    malformed[44..].copy_from_slice(&f32::NAN.to_le_bytes());
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetCustomDeviceSample {
                    device,
                    slot: 3,
                    wav: Some(malformed)
                }]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    apply(
        &mut session,
        &[Command::SetCustomDeviceSample {
            device,
            slot: 3,
            wav: None,
        }],
    );
    let doc = session.document();
    assert_eq!(
        authored_state(doc, &doc.manifest()["tracks"][0]["instrument"])
            .sample_fingerprints()
            .unwrap()[3],
        [0; 32]
    );
    session.undo(session.stamp()).unwrap();
    let doc = session.document();
    assert_eq!(
        authored_state(doc, &doc.manifest()["tracks"][0]["instrument"])
            .sample_fingerprints()
            .unwrap()[3],
        *digest.as_bytes()
    );
}

#[test]
fn saved_sample_rebase_keeps_undo_redo_bytes_after_bundle_exchange() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("Source.nota");
    let destination = scratch.path().join("Destination.nota");
    let prepared = scratch.path().join("Prepared.nota");
    let previous = scratch.path().join("Previous.nota");
    let wav = |value: f32| {
        let mut bytes = Vec::from(*b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x03\x00\x01\x00\x80\xbb\x00\x00\x00\xee\x02\x00\x04\x00\x20\x00data\x04\x00\x00\x00");
        bytes.extend_from_slice(&value.to_le_bytes());
        bytes
    };
    let original = wav(0.25);
    let updated = wav(0.5);
    let original_ref = format!("custom/samples/{}.wav", ProgramDigest::of(&original));
    let updated_ref = format!("custom/samples/{}.wav", ProgramDigest::of(&updated));
    let sample = |device, bytes: &[u8]| Command::SetCustomDeviceSample {
        device,
        slot: 3,
        wav: Some(bytes.into()),
    };
    let mut session = new_session();
    let device = insert(&mut session, DeviceKind::Instrument, 20);
    apply(
        &mut session,
        &[
            Command::SetCustomDeviceSource {
                device,
                source: INSTRUMENT.into(),
            },
            sample(device, &original),
        ],
    );
    let mut session =
        ProjectSession::new(ndms_storage::save_as(session.document(), &source).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let rename = |name: &str| Command::RenameTrack {
        track,
        name: name.into(),
    };
    apply(&mut session, &[rename("First")]);
    apply(&mut session, &[rename("Second")]);
    apply(&mut session, &[sample(device, &updated)]);
    apply(&mut session, &[rename("Future")]);
    session.undo(session.stamp()).unwrap();

    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert!(!session.is_dirty());
    let check = |session: &ProjectSession, name: &str, reference: &str, expected: &[u8]| {
        let document = session.document();
        assert_eq!(document.root(), destination.canonicalize().unwrap());
        assert_eq!(session.track_id(0), Some(track));
        assert_eq!(document.manifest()["tracks"][0]["name"], name);
        let state = authored_state(document, &document.manifest()["tracks"][0]["instrument"]);
        assert_eq!(
            state.sample_fingerprints().unwrap()[3],
            *ProgramDigest::of(expected).as_bytes()
        );
        assert!(
            document.manifest()["scripting"]["samples"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["file"] == reference)
        );
        let path = document.resolve_bundle_file(reference).unwrap();
        assert_eq!(fs::read(&path).unwrap(), expected);
        path
    };

    session.redo(session.stamp()).unwrap();
    check(&session, "Future", &updated_ref, &updated);
    session.undo(session.stamp()).unwrap();
    check(&session, "Second", &updated_ref, &updated);
    session.undo(session.stamp()).unwrap();
    let retained = check(&session, "Second", &original_ref, &original);
    session.undo(session.stamp()).unwrap();
    assert_eq!(check(&session, "First", &original_ref, &original), retained);
    session.redo(session.stamp()).unwrap();

    ndms_storage::save_as(session.document(), &prepared).unwrap();
    fs::rename(&destination, &previous).unwrap();
    fs::rename(&prepared, &destination).unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    session.mark_saved_after_exchange(saved, &previous).unwrap();
    assert!(!session.is_dirty());
    fs::remove_dir_all(&previous).unwrap();

    let on_disk = check(&session, "Second", &original_ref, &original);
    session.undo(session.stamp()).unwrap();
    assert_eq!(check(&session, "First", &original_ref, &original), on_disk);
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    session.redo(session.stamp()).unwrap();
    let retained = check(&session, "Second", &updated_ref, &updated);
    session.redo(session.stamp()).unwrap();
    assert_eq!(check(&session, "Future", &updated_ref, &updated), retained);
    assert_eq!(fs::read(destination.join(&original_ref)).unwrap(), original);
    assert_eq!(fs::read(destination.join(&updated_ref)).unwrap(), updated);
    assert_eq!(fs::read(source.join(&original_ref)).unwrap(), original);
}

#[test]
fn f2372_record_take_over_resume_and_save_custom_slots() {
    use ndms_session::{
        AutomationBreakpoint, AutomationLaneKey, AutomationTarget, BuiltinAutomationEdit,
    };

    let point = |beat, value| AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    };
    for (stage, kind, key, source) in [
        (
            DeviceKind::Midi,
            7,
            AutomationLaneKey(4, 0, 1),
            "export default device({kind:'midi',params:{old:percent(0),gain:percent(50)},onNote(n){send(n);}});",
        ),
        (
            DeviceKind::Instrument,
            20,
            AutomationLaneKey(2, -1, 1),
            "export default device({kind:'instrument',params:{old:percent(0),gain:percent(50)},voice:{process(){return [gain,0];}}});",
        ),
        (DeviceKind::Audio, 28, AutomationLaneKey(2, 0, 1), AUDIO),
    ] {
        let mut session = new_session();
        let track = session.track_id(0).unwrap();
        let device = insert(&mut session, stage, kind);
        let source_edit = |source: &str| Command::SetCustomDeviceSource {
            device,
            source: source.into(),
        };
        apply(
            &mut session,
            &[
                source_edit(source),
                source_edit(
                    &source
                        .replace("old:percent(0),", "")
                        .replace("old:percent(25),", ""),
                ),
            ],
        );
        let parameter_id = inspect_bytes(&compiler::compile(source).unwrap())
            .unwrap()
            .parameters[1]
            .id;
        let change = |normalized| Command::SetCustomDeviceParameter {
            device,
            parameter_id,
            normalized,
        };
        let edit = |action| Command::EditBuiltinAutomation {
            track: Some(track),
            expected: key,
            action,
        };
        let target = AutomationTarget::Device { device, param: 1 };
        assert_eq!(
            session.recordable_parameter(&change(0.25)),
            Some((target, 0.25)),
            "{stage:?}"
        );
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::AddAutomationLane {
                        target: AutomationTarget::Device { device, param: 0 }
                    }]
                )
                .is_err()
        );
        apply(&mut session, &[edit(BuiltinAutomationEdit::Add { key })]);
        session
            .check_parameter_recording_start(target, 0.5, false)
            .unwrap();
        let writes = vec![(change(0.75), vec![point(0.5, 0.25), point(1., 0.75)])];
        let before = session.document().manifest().clone();
        let checkpoint = session
            .command_snapshot()
            .checkpoint_parameters(&[(0, writes.clone())].into())
            .unwrap();
        assert!(
            checkpoint
                .prepare(&session, session.stamp(), 0)
                .unwrap()
                .is_some()
        );
        session
            .apply_recorded_parameters(session.stamp(), &writes)
            .unwrap();
        let recorded = session.document().manifest().clone();
        let lane = &recorded["tracks"][0]["automation"][0];
        if stage == DeviceKind::Instrument {
            assert_eq!(lane["target"], 3);
            assert_eq!(lane["pluginParamId"], "gain");
            assert_eq!(lane["paramIndex"], -1);
        } else {
            assert_eq!(lane["target"], key.0);
            assert_eq!(lane["paramIndex"], 1);
        }
        assert_eq!(lane["deviceIndex"], key.1);
        assert_eq!(lane["points"][0]["value"], 0.5);
        assert_eq!(
            lane["points"].as_array().unwrap().last().unwrap()["value"],
            0.75
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &recorded);
        session
            .apply_manual(session.stamp(), &[change(0.125)])
            .unwrap();
        assert_eq!(
            session.playback_document().unwrap().manifest()["tracks"][0]["automation"][0]["points"],
            json!([])
        );
        apply(
            &mut session,
            &[Command::ReenableBuiltinAutomation {
                track: Some(track),
                index: Some(0),
            }],
        );
        assert!(!session.has_automation_overrides());
        apply(
            &mut session,
            &[edit(BuiltinAutomationEdit::Replace {
                index: 0,
                points: vec![point(0., 0.375)],
            })],
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automation.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["automation"][0]["points"][0]["value"],
            0.375
        );
        let row = &reopened.manifest()["tracks"][0];
        let node = match stage {
            DeviceKind::Audio => &row["devices"][0],
            DeviceKind::Midi => &row["midiEffects"][0],
            DeviceKind::Instrument => &row["instrument"],
        };
        assert_eq!(
            authored_state(&reopened, node).values(),
            &[(parameter_id, 0.125)]
        );
        apply(
            &mut session,
            &[edit(BuiltinAutomationEdit::Remove { index: 0 })],
        );
        assert_eq!(
            session.document().manifest()["tracks"][0]["automation"],
            json!([])
        );
    }
}

#[test]
fn f2372_master_edits_preserve_rack_lane_ids_and_external_state_on_disk() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::{AutomationPoint, AutomationTarget};

    let mut session = new_session();
    let id = insert(&mut session, DeviceKind::Audio, 28);
    apply(
        &mut session,
        &[Command::SetCustomDeviceSource {
            device: id,
            source: AUDIO.into(),
        }],
    );
    let mut manifest = session.document().manifest().clone();
    let device = manifest["tracks"][0]["devices"][0].clone();
    let bytes = authored_state(session.document(), &device).to_bytes();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: 28,
            payload: Payload::Bytes(bytes.clone()),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let blob = rack.encode().unwrap();
    let (doc, path) = session.document().with_plugin_state(&blob).unwrap();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":5,"state":path}]);
    let lanes = json!([{"target":2,"deviceIndex":0,"chain":0,"slot":0,"chainUid":1234,
        "paramIndex":1,"points":[{"beat":0,"value":0.125}],"future":{"keep":42}}]);
    manifest["tracks"][0]["automation"] = lanes.clone();
    manifest["master"]["devices"] = json!([device]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        &[Command::SetAutomationPoint {
            target: AutomationTarget::MasterDevice { index: 0, param: 1 },
            beat: 1.,
            point: Some(AutomationPoint {
                value: 0.625,
                curve: 0.,
            }),
        }],
    );
    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("master.nota");
    ndms_storage::save_as(session.document(), &out).unwrap();
    let saved = ProjectDocument::open(&out).unwrap();
    let root = saved.manifest();
    let master = &root["master"];
    let lane = &master["automation"][0];
    assert_eq!(lane["target"], 2);
    assert_eq!(lane["deviceIndex"], 0);
    assert_eq!(lane["paramIndex"], 1);
    assert_eq!(lane["points"][0]["value"], 0.625);
    assert_eq!(
        authored_state(&saved, &master["devices"][0]).to_bytes(),
        bytes
    );
    let owner = &root["tracks"][0];
    assert_eq!(owner["automation"], lanes);
    let state = owner["devices"][0]["state"].as_str().unwrap();
    assert_eq!(
        fs::read(saved.resolve_bundle_file(state).unwrap()).unwrap(),
        blob
    );
}

fn rack_project() -> (ProjectSession, DeviceId) {
    let mut session = new_session();
    let rack = insert(&mut session, DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    let add = edit(ndms_session::RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind: 28,
    });
    apply(
        &mut session,
        &[
            edit(ndms_session::RackEdit::AddChain {
                instrument_kind: None,
            }),
            add.clone(),
            add,
        ],
    );
    (session, rack)
}

fn rack_state(session: &ProjectSession, rack: DeviceId, slot: usize) -> SavedState {
    let root = session.rack_state(rack).unwrap();
    SavedState::from_bytes(root.chains[0].effects[slot].payload.bytes().unwrap()).unwrap()
}

#[test]
fn f2356_rack_source_keeps_sibling_state_and_rejects_stale_or_conflicting_edits() {
    use ndms_session::RackEdit;
    let (mut session, rack) = rack_project();
    let edit = |edit| Command::EditRack { rack, edit };
    let original = rack_state(&session, rack, 1);
    let replace = |source: &str| {
        edit(RackEdit::SetCustomSource {
            chain: 0,
            slot: 1,
            expected: Some(*original.source_fingerprint()),
            source: source.into(),
        })
    };
    apply(
        &mut session,
        &[edit(RackEdit::SetCustomParameter {
            chain: 0,
            slot: 1,
            parameter: 0,
            normalized: 0.375,
        })],
    );
    assert_eq!(rack_state(&session, rack, 1).values()[0].1, 0.375);
    let before = session.rack_state(rack).unwrap();
    assert!(session.apply(session.stamp(), &[replace(MIDI)]).is_err());
    apply(&mut session, &[replace(NEW_AUDIO)]);
    let changed = rack_state(&session, rack, 1);
    assert_ne!(changed.source_fingerprint(), original.source_fingerprint());
    assert!(changed.values().contains(&(original.values()[0].0, 0.375)));
    assert_eq!(rack_state(&session, rack, 0), original);
    assert!(session.apply(session.stamp(), &[replace(AUDIO)]).is_err());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(rack_state(&session, rack, 1), changed);
    let bytes = compiler::compile_with_slots(AUDIO, &[original.values()[0].0]).unwrap();
    let fingerprint =
        ProgramDigest::from_bytes(inspect_bytes(&bytes).unwrap().source_fingerprint).to_string();
    session.undo(session.stamp()).unwrap();
    let doc = session
        .document()
        .with_custom_source(&fingerprint, "preserve this source")
        .unwrap();
    let mut conflict = ProjectSession::new(doc);
    let rack = conflict
        .device_id(conflict.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let stamp = conflict.stamp();
    assert!(
        conflict
            .apply(
                stamp,
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::SetCustomSource {
                        chain: 0,
                        slot: 1,
                        expected: Some(*original.source_fingerprint()),
                        source: AUDIO.into()
                    }
                }]
            )
            .is_err()
    );
    assert_eq!(conflict.stamp(), stamp);
    assert_eq!(
        conflict
            .document()
            .read_custom_source(&fingerprint)
            .unwrap()
            .as_deref(),
        Some("preserve this source")
    );
    assert_eq!(conflict.rack_state(rack).unwrap(), before);
}

#[test]
fn f2372_custom_rack_take_isolated_from_sibling_and_parent_survives_reopen() {
    use ndms_session::{
        AutomationBreakpoint, AutomationPoint, AutomationTarget, RackCustomParameter,
    };
    let (mut session, rack) = rack_project();
    let track = session.track_id(0).unwrap();
    let control = RackCustomParameter {
        outer_chain: None,
        chain: 0,
        slot: 1,
        parameter: 0,
    };
    let target = AutomationTarget::RackCustom { rack, control };
    let change = |v| control.command(rack, v);
    let sibling = AutomationTarget::RackCustom {
        rack,
        control: RackCustomParameter { slot: 0, ..control },
    };
    let point = |target| Command::SetAutomationPoint {
        target,
        beat: 0.,
        point: Some(AutomationPoint {
            value: 0.375,
            curve: 0.,
        }),
    };
    apply(
        &mut session,
        &[point(sibling), Command::AddAutomationLane { target }],
    );
    let old = session.document().manifest().clone();
    assert_eq!(
        session.recordable_parameter(&change(0.75)),
        Some((target, 0.75))
    );
    session
        .check_parameter_recording_start(target, 0.5, false)
        .unwrap();
    let writes = vec![(
        change(0.75),
        vec![
            AutomationBreakpoint {
                beat: 0.5,
                value: 0.25,
                curve: 0.,
            },
            AutomationBreakpoint {
                beat: 1.,
                value: 0.75,
                curve: 0.,
            },
        ],
    )];
    let checkpoint = session
        .command_snapshot()
        .checkpoint_parameters(&[(0, writes.clone())].into())
        .unwrap();
    let recovery = checkpoint
        .prepare(&session, session.stamp(), 0)
        .unwrap()
        .unwrap();
    session
        .apply_recorded_parameters(session.stamp(), &writes)
        .unwrap();
    let recorded = session.document().manifest().clone();
    let lanes = &recorded["tracks"][0]["automation"];
    assert_eq!(
        lanes,
        &recovery.document().manifest()["tracks"][0]["automation"]
    );
    assert_eq!(lanes[0], old["tracks"][0]["automation"][0]);
    for (key, v) in [
        ("chain", 0),
        ("slot", 1),
        ("deviceIndex", 0),
        ("target", 2),
        ("paramIndex", 0),
    ] {
        assert_eq!(lanes[1][key], v);
    }
    assert_eq!(lanes[1]["points"][0]["value"], 1.);
    assert_eq!(
        lanes[1]["points"].as_array().unwrap().last().unwrap()["value"],
        0.75
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &old);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &recorded);
    session
        .apply_manual(session.stamp(), &[change(0.125)])
        .unwrap();
    let active = session.playback_document().unwrap();
    let playing = &active.manifest()["tracks"][0]["automation"];
    assert_eq!(playing[0], lanes[0]);
    assert_eq!(playing[1]["points"], json!([]));
    apply(
        &mut session,
        &[Command::ReenableBuiltinAutomation {
            track: Some(track),
            index: Some(1),
        }],
    );
    assert!(!session.has_automation_overrides());
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("custom.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert_eq!(
        reopened.document().manifest()["tracks"][0]["automation"],
        *lanes
    );
    assert_eq!(rack_state(&reopened, rack, 1).values()[0].1, 0.125);
    assert_eq!(rack_state(&reopened, rack, 0).values()[0].1, 1.);
}

#[test]
fn f2356_reviewed_preset_replacement_and_remove_then_insert_retire_child_approvals() {
    use ndms_session::RackEdit;
    let (mut session, rack) = rack_project();
    let track = session.track_id(0).unwrap();
    let initial = session.custom_rack_layout(rack);
    let preset = ndms_session::preset::capture_rack(&session, track, DeviceKind::Audio, 0).unwrap();
    let preview = session
        .preview_rack_replacement(session.stamp(), rack, DeviceKind::Audio, 5, &preset)
        .unwrap();
    session.commit_preview(preview).unwrap();
    assert_ne!(session.custom_rack_layout(rack), initial);
    session.undo(session.stamp()).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    let kind = DeviceKind::Audio;
    apply(
        &mut session,
        &[
            edit(RackEdit::RemoveChild {
                chain: 0,
                slot: 1,
                kind,
            }),
            edit(RackEdit::RemoveChild {
                chain: 0,
                slot: 0,
                kind,
            }),
            edit(RackEdit::AddChild {
                chain: 0,
                kind,
                builtin_kind: 28,
            }),
        ],
    );
    let single = session.custom_rack_layout(rack);
    apply(
        &mut session,
        &[
            edit(RackEdit::RemoveChild {
                chain: 0,
                slot: 0,
                kind,
            }),
            edit(RackEdit::AddChild {
                chain: 0,
                kind,
                builtin_kind: 28,
            }),
        ],
    );
    assert_ne!(session.custom_rack_layout(rack), single);
}

#[test]
fn f2356_ungroup_keeps_the_bypass_selected_inside_a_custom_rack() {
    use ndms_session::RackEdit;
    let mut session = new_session();
    let track = session.track_id(0).unwrap();
    let kind = DeviceKind::Audio;
    apply(&mut session,&[
        Command::InsertCustomDevice{track:Some(track),kind,index:0,
            source:"export default device({params:{g:percent(25)},process(l,r){return [l*g,r*g];}});".into(),samples:vec![]},
        Command::GroupDeviceCards{track,midi:(-1,0),instrument:false,effects:(0,1)}
    ]);
    let rack = session.device_id(track, kind, 0).unwrap();
    let bypass = |bypassed| Command::EditRack {
        rack,
        edit: RackEdit::SetChildBypass {
            chain: 0,
            kind,
            slot: 0,
            bypassed,
        },
    };
    assert!(session.rack_state(rack).unwrap().chains[0].effects[0].bypassed);
    apply(&mut session, &[bypass(false)]);
    assert!(!session.rack_state(rack).unwrap().chains[0].effects[0].bypassed);
    apply(
        &mut session,
        &[bypass(true), Command::UngroupDeviceCard { rack }],
    );
    let row = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(row["builtinKind"], 28);
    assert_eq!(row["bypassed"], true);
    session.undo(session.stamp()).unwrap();
    assert!(!session.rack_state(rack).unwrap().chains[0].effects[0].bypassed);
}

#[test]
fn f1659_a_macro_drives_the_knobs_that_a_custom_effect_declares() {
    use ndms_session::{RackEdit, RackMappingTarget};
    // The knobs of a Custom effect are its slots, 0..1 (CustomAudioEffect.h:41-44).
    let (mut session, rack) = rack_project();
    let edit = |edit| Command::EditRack { rack, edit };
    let source = *rack_state(&session, rack, 1).source_fingerprint();
    let replace = edit(RackEdit::SetCustomSource {
        chain: 0,
        slot: 1,
        expected: Some(source),
        source: AUDIO.into(),
    });
    apply(&mut session, &[replace]);
    let authored = rack_state(&session, rack, 1);
    let sibling = rack_state(&session, rack, 0);
    let value = |session: &ProjectSession, id: u32| {
        let state = rack_state(session, rack, 1);
        let found = state.values().iter().find(|(key, _)| *key == id);
        found.map(|(_, value)| *value)
    };
    // Mappings name slots, and the saved state names ids.
    let [first, second] = [0, 1].map(|parameter| {
        let normalized = 0.125;
        let probe = edit(RackEdit::SetCustomParameter {
            chain: 0,
            slot: 1,
            parameter,
            normalized,
        });
        apply(&mut session, &[probe]);
        let state = rack_state(&session, rack, 1);
        session.undo(session.stamp()).unwrap();
        state.values().iter().find(|v| v.1 == normalized).unwrap().0
    });
    assert_ne!(first, second);
    let map = |parameter, min, max| {
        edit(RackEdit::AddMapping {
            macro_index: 0,
            target: RackMappingTarget::Audio {
                chain: 0,
                slot: 1,
                parameter,
            },
            min,
            max,
        })
    };
    let before = session.rack_state(rack).unwrap();
    let layout = session.custom_rack_layout(rack);
    for parameter in [2, 63, 64, usize::MAX] {
        let stamp = session.stamp();
        assert!(session.apply(stamp, &[map(parameter, 0., 1.)]).is_err());
        assert_eq!(session.stamp(), stamp);
    }

    let turn = |value| {
        edit(RackEdit::SetMacro {
            index: 0,
            value: Some(value),
            name: None,
        })
    };
    apply(&mut session, &[turn(0.25), map(0, 0., 1.), map(1, 1., 0.)]);
    let mapped = session.rack_state(rack).unwrap();
    assert_eq!(mapped.mappings.len(), 2);
    let knobs = |session: &ProjectSession| [first, second].map(|id| value(session, id).unwrap());
    assert_eq!(knobs(&session), [0.25, 0.75]);
    apply(&mut session, &[turn(0.75)]);
    assert_eq!(knobs(&session), [0.75, 0.25]);
    // Nothing else moves, and an approval of this source stays valid.
    assert_eq!(rack_state(&session, rack, 0), sibling);
    assert_eq!(
        rack_state(&session, rack, 1).source_fingerprint(),
        authored.source_fingerprint()
    );
    assert_eq!(session.custom_rack_layout(rack), layout);

    // An unmapped knob stays where the macro left it.
    apply(
        &mut session,
        &[edit(RackEdit::RemoveMapping { index: 0 }), turn(0.)],
    );
    assert_eq!(knobs(&session), [0.75, 1.]);
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn f1659_a_macro_keeps_working_beside_a_custom_effect_without_a_source() {
    use ndms_session::{RackEdit, RackMappingTarget};
    let (mut session, rack) = rack_project();
    let edit = |edit| Command::EditRack { rack, edit };
    let target = RackMappingTarget::Audio {
        chain: 0,
        slot: 0,
        parameter: 0,
    };
    let map = |target| {
        edit(RackEdit::AddMapping {
            macro_index: 0,
            target,
            min: 0.,
            max: 1.,
        })
    };
    apply(
        &mut session,
        &[map(target), map(RackMappingTarget::Selector)],
    );
    let mut state = session.rack_state(rack).unwrap();
    // As in a project whose program no longer decodes.
    state.chains[0].effects[0].payload = ndms_racks::Payload::Bytes(vec![1, 2, 3]);
    let (document, reference) = session
        .document()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["devices"][0]["state"] = json!(reference);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let edit = RackEdit::SetMacro {
        index: 0,
        value: Some(0.5),
        name: None,
    };
    apply(&mut session, &[Command::EditRack { rack, edit }]);
    let after = session.rack_state(rack).unwrap();
    assert_eq!((after.macro_values[0], after.selector), (0.5, 0.5));
    assert_eq!(after.chains[0].effects[0], state.chains[0].effects[0]);
}

/// Nota adds a saved effect to the Master like any other (DeviceInsertService.cs:437-456).
#[test]
fn f2402_a_custom_effect_with_its_source_goes_on_the_master() {
    let source = "export default device({name:'Wide',process(l,r){return [r,l];}});";
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[],
            "master":{"devices":[{"builtinKind":0},{"builtinKind":1}]}}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let before = session.document().manifest().clone();
    let insert = |kind, index, source: &str| Command::InsertCustomDevice {
        track: Some(TrackId::MASTER),
        kind,
        index,
        source: source.into(),
        samples: vec![],
    };
    for command in [
        insert(DeviceKind::Midi, 0, source),
        insert(DeviceKind::Instrument, 0, source),
        insert(DeviceKind::Audio, 3, source),
        insert(
            DeviceKind::Audio,
            0,
            "export default device({kind:'midi',onNote(n){send(n);}});",
        ),
    ] {
        let stamp = session.stamp();
        assert!(session.apply_manual(stamp, &[command]).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    session
        .apply_manual(session.stamp(), &[insert(DeviceKind::Audio, 1, source)])
        .unwrap();
    let after = session.document().manifest().clone();
    let kinds = after["master"]["devices"].as_array().unwrap().iter();
    let kinds: Vec<_> = kinds.map(|row| row["builtinKind"].as_i64()).collect();
    assert_eq!(kinds, [Some(0), Some(28), Some(1)]);
    assert!(
        session
            .device_id(TrackId::MASTER, DeviceKind::Audio, 2)
            .is_some()
    );
    let state = after["master"]["devices"][1]["state"].as_str().unwrap();
    let path = session.document().resolve_bundle_file(state).unwrap();
    let saved = SavedState::from_bytes(&std::fs::read(path).unwrap()).unwrap();
    let digest = ProgramDigest::from_bytes(*saved.source_fingerprint());
    assert_eq!(
        after["scripting"]["devices"][0]["fingerprint"],
        digest.to_string()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
