// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_custom::{Program, ProgramDigest, SavedState, compiler, inspect_bytes};
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, ScriptAsset, ScriptAssetKind, TrackKind,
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
