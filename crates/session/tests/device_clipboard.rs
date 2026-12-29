// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceClipboardDestination as Destination, DeviceClipboardSource as Source,
    DeviceKind, DeviceSnapshot, ProjectSession, TrackId,
};
use serde_json::json;

fn paste(track: TrackId, index: usize, snapshot: DeviceSnapshot) -> Command {
    Command::PasteDeviceClipboard {
        destination: Destination::Track { track, index },
        snapshot,
    }
}

fn reopen(session: &ProjectSession, directory: &std::path::Path) -> ProjectSession {
    let bundle = directory.join("Clipboard.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    ProjectSession::new(ProjectDocument::open(&bundle).unwrap())
}

#[test]
fn unapproved_instrument_and_effect_survive_cut_repeated_paste_history_and_save() {
    let bytes = [0, 255, 4, 1, 0, 18];
    let jpeg = [0xff, 0xd8, 0xff, 0x15, 0xff, 0xd9];
    let (document, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
    let (document, preview) = document.with_plugin_preview(&jpeg).unwrap();
    let plugin = "vst3:00112233445566778899aabbccddeeff";
    let instrument =
        json!({"kind":-1,"pluginId":plugin,"pluginName":"Lead","state":state,"bypassed":true});
    let effect = json!({"builtinKind":-1,"pluginId":plugin,"pluginName":"Insert","state":state,
        "bypassed":true,"preview":preview,"folded":true,"params":[0.75]});
    let original = json!({"formatVersion":39,"tracks":[
        {"type":1,"instrument":instrument,"devices":[effect]},
        {"type":1,"instrument":{"kind":-2},"devices":[{"builtinKind":1}],
         "automation":[{"target":3,"deviceIndex":0,"param":0}]}]});
    let mut session = ProjectSession::new(document.with_manifest(original).unwrap());
    let original = session.document().manifest().clone();
    let src = session.track_id(0).unwrap();
    let dst = session.track_id(1).unwrap();
    let inst = session.device_id(src, DeviceKind::Instrument, 0).unwrap();
    let fx = session.device_id(src, DeviceKind::Audio, 0).unwrap();
    let other = session.device_id(dst, DeviceKind::Audio, 0).unwrap();
    let clips = session.snapshot_track_devices([inst, fx]).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device: inst },
                Command::RemoveDevice { device: fx },
            ],
        )
        .unwrap();
    let cut = session.document().manifest().clone();
    let edits = [
        paste(dst, 0, clips[0].clone()),
        paste(dst, 0, clips[1].clone()),
        paste(dst, 1, clips[1].clone()),
    ];
    session.apply(session.stamp(), &edits).unwrap();
    let pasted = session.document().manifest().clone();
    let row = &pasted["tracks"][1];
    assert_eq!(row["instrument"], instrument);
    assert_eq!(row["devices"][0], effect);
    assert_eq!(row["devices"][1], effect);
    assert_eq!(row["automation"][0]["deviceIndex"], 2);
    let first = session.device_id(dst, DeviceKind::Audio, 0).unwrap();
    let second = session.device_id(dst, DeviceKind::Audio, 1).unwrap();
    assert_ne!(first, second);
    assert_ne!(first, fx);
    assert_ne!(
        session.device_id(dst, DeviceKind::Instrument, 0),
        Some(inst)
    );
    assert_eq!(session.device_id(dst, DeviceKind::Audio, 2), Some(other));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &cut);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.device_id(src, DeviceKind::Audio, 0), Some(fx));
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.device_id(dst, DeviceKind::Audio, 1), Some(second));
    let temp = tempfile::tempdir().unwrap();
    let mut reopened = reopen(&session, temp.path());
    let saved = reopened.document();
    assert_eq!(saved.manifest()["tracks"][1], *row);
    assert_eq!(
        std::fs::read(saved.resolve_bundle_file(&state).unwrap()).unwrap(),
        bytes
    );
    assert_eq!(saved.read_plugin_preview(&preview).unwrap(), jpeg);
    let target = reopened.track_id(1).unwrap();
    assert!(
        reopened
            .apply(reopened.stamp(), &[paste(target, 0, clips[1].clone())])
            .is_err()
    );
}

#[test]
fn custom_devices_retain_source_and_values_without_runtime_grants() {
    let kinds = [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio];
    let sources = [
        "export default device({kind:'midi',onNote(n){send(n);}});",
        "export default device({kind:'instrument',voice:{process(){return [0,0];}}});",
        "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});",
    ];
    let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"tracks":[
            {"type":1,"midiEffects":[{"kind":7}],"instrument":{"kind":20},"devices":[{"builtinKind":28}]},
            {"type":1,"instrument":{"kind":-2}}
        ]})).unwrap());
    let src = session.track_id(0).unwrap();
    for (kind, source) in kinds.into_iter().zip(sources) {
        let device = session.device_id(src, kind, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceSource {
                    device,
                    source: source.into(),
                }],
            )
            .unwrap();
    }
    let mut manifest = session.document().manifest().clone();
    let fx = &mut manifest["tracks"][0]["devices"][0];
    fx["ndmsCustomInstance"] = json!(17);
    fx["ndmsCustomProgram"] = json!("local");
    fx["params"] = json!([0.625]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    let src = session.track_id(0).unwrap();
    let dst = session.track_id(1).unwrap();
    let ids = kinds.map(|kind| session.device_id(src, kind, 0).unwrap());
    let clips = session.snapshot_track_devices(ids).unwrap();
    assert!(!clips[0].can_paste_in_rack());
    let commands = clips
        .into_iter()
        .map(|clip| paste(dst, 0, clip))
        .collect::<Vec<_>>();
    session.apply(session.stamp(), &commands).unwrap();
    for (kind, id) in kinds.into_iter().zip(ids) {
        assert_ne!(session.device_id(dst, kind, 0), Some(id));
    }
    let temp = tempfile::tempdir().unwrap();
    let reopened = reopen(&session, temp.path());
    let doc = reopened.document();
    let tracks = &doc.manifest()["tracks"];
    for row in [
        &tracks[1]["midiEffects"][0],
        &tracks[1]["instrument"],
        &tracks[1]["devices"][0],
    ] {
        let path = doc
            .resolve_bundle_file(row["state"].as_str().unwrap())
            .unwrap();
        ndms_custom::SavedState::from_bytes(&std::fs::read(path).unwrap()).unwrap();
        assert!(row["ndmsCustomInstance"].is_null() && row["ndmsCustomProgram"].is_null());
    }
    assert_eq!(tracks[0]["devices"][0]["ndmsCustomInstance"], 17);
    assert_eq!(tracks[1]["devices"][0]["params"], json!([0.625]));
    for (i, source) in sources.iter().enumerate() {
        let file = doc.manifest()["scripting"]["devices"][i]["file"]
            .as_str()
            .unwrap();
        assert!(
            std::fs::read_to_string(doc.resolve_bundle_file(file).unwrap())
                .unwrap()
                .starts_with(source)
        );
    }
}

#[test]
fn conflicting_plugin_identity_and_missing_payload_cannot_be_cut() {
    let session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":0,"devices":[
                {"builtinKind":5,"pluginId":"opaque"},
                {"builtinKind":-1,"pluginId":"opaque","state":"plugin-states/missing.bin"}
            ]}]}))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    for index in 0..2 {
        let id = session.device_id(track, DeviceKind::Audio, index).unwrap();
        assert!(session.snapshot_device(Source::Track(id)).is_err());
    }
}
