// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, ProjectSession,
    preset::{PresetTarget, factory_catalog},
};
use serde_json::json;

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 48_000)
        .unwrap()
        .render(9_600, 128)
        .unwrap()
        .frames
}

#[test]
fn original_and_volt_factory_presets_keep_kind_and_sound_after_reopening() {
    let folder = tempfile::tempdir().unwrap();
    for (id, kind, category) in [
        ("synth/Warm Pad", 0, "Pads"),
        ("bass/Reese Bass", 7, "Growl & Wobble"),
        ("volt/Velvet Pad", 6, "Pads"),
        ("volt/Deep Reese", 6, "Growl & Wobble"),
    ] {
        let saved = folder.path().join(format!("{}.nota", id.replace('/', "-")));
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":kind},"midiClips":[{
                    "startBeat":0,"lengthBeats":1,"notes":[{
                        "pitch":48,"start":0,"length":1,"velocity":0.8
                    }]
                }]}]
            }))
            .unwrap();
        let original = render(&document);
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let preset = factory_catalog()
            .iter()
            .find(|preset| preset.id == id)
            .unwrap();
        assert_eq!(
            (preset.builtin_kind, preset.category.as_str()),
            (kind, category)
        );
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: preset.patch(true).unwrap(),
                    tag: Some((id.into(), preset.name().into())),
                }],
            )
            .unwrap();

        let played = render(session.document());
        assert!(
            played.iter().flatten().all(|sample| sample.is_finite()),
            "{id}"
        );
        assert!(
            played.iter().flatten().any(|sample| sample.abs() > 0.001),
            "{id}"
        );
        assert_ne!(played, original, "{id}");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        assert_eq!(reopened.manifest()["tracks"][0]["instrument"]["kind"], kind);
        assert_eq!(render(&reopened), played, "{id}");
    }
}
