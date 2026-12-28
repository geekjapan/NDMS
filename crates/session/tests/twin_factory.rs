// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_instruments::{REGISTRATIONS, read_parameter_values};
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession,
    preset::{PresetTarget, factory_catalog, state},
    twin::{TwinEdit, TwinPattern, TwinStep},
};
use serde_json::json;

const TWIN: i32 = 18;

fn control(id: &str) -> usize {
    REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == TWIN)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == id)
        .unwrap()
}

fn snapshot(session: &ProjectSession) -> (Vec<f32>, TwinPattern) {
    let document = session.document();
    let instrument = &document.manifest()["tracks"][0]["instrument"];
    (
        read_parameter_values(document, instrument).unwrap(),
        session
            .twin_pattern(session.track_id(0).unwrap(), 3)
            .unwrap(),
    )
}

fn audition(session: &ProjectSession) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.; 2]; 12_288];
    assert!(Renderer::render_audition(session.document(), 48_000, &mut pcm, || false).unwrap());
    assert!(pcm.iter().flatten().all(|sample| sample.is_finite()));
    pcm
}

#[test]
fn twin_factory_split_recalls_both_parts_preserves_pattern_and_reopens_audibly() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":TWIN},"midiClips":[{
                "startBeat":0,"lengthBeats":1,"notes":[{
                    "pitch":55,"start":0,"length":1,"velocity":0.8
                }]
            }]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditTwin {
                    track,
                    edit: TwinEdit::ReplacePattern {
                        pattern: 3,
                        steps: vec![TwinStep {
                            notes: vec![61],
                            velocity: 83,
                            gate: 42,
                        }],
                        play: true,
                    },
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("lo.a.mmres"),
                    value: 0.21,
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("padx"),
                    value: 0.75,
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("view"),
                    value: 1.0,
                },
            ],
        )
        .unwrap();
    let before = snapshot(&session);
    for (id, edited) in [("lo.a.mmres", 0.21), ("padx", 0.75), ("view", 1.0)] {
        assert_eq!(before.0[control(id)], edited, "{id}");
    }
    assert!(before.1.sequencer_on);
    assert_eq!(before.1.steps[0].notes, [61]);
    let original_pcm = audition(&session);

    let preset = factory_catalog()
        .iter()
        .find(|row| row.id == "twin/Bass + Pad Split")
        .unwrap();
    assert_eq!(
        (preset.kind, preset.builtin_kind, preset.category.as_str()),
        (DeviceKind::Instrument, TWIN, "Split & Layer")
    );
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(true).unwrap(),
                tag: Some((preset.id.clone(), preset.name().into())),
            }],
        )
        .unwrap();
    let recalled = snapshot(&session);
    // Nota ea4778c2, FactoryPresetCatalog.cs: TwParts("Bass + Pad Split").
    for (id, expected) in [
        ("mode", 1.0),
        ("splitkey", 48.0 / 127.0),
        ("share", 0.25),
        ("lo.a.mmres", 0.5),
        ("lo.b.mmres", 0.7),
        ("up.a.ldcut", 0.6),
        ("up.b.ldcut", 0.78),
        ("up.a.o2level", 0.8),
        ("up.b.o2level", 0.8),
        ("padx", 0.5),
        ("view", 1.0),
    ] {
        assert_eq!(recalled.0[control(id)], expected, "{id}");
    }
    assert_eq!(recalled.1.steps, before.1.steps);
    assert!(!recalled.1.sequencer_on);
    let pcm = audition(&session);
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert_ne!(pcm, original_pcm);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("twin.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(snapshot(&reopened), recalled);
    let tag = state(
        &reopened,
        reopened.track_id(0).unwrap(),
        DeviceKind::Instrument,
        0,
    );
    assert_eq!(
        (tag.id.as_str(), tag.name.as_str(), tag.modified),
        (preset.id.as_str(), preset.name(), false)
    );
    assert_eq!(audition(&reopened), pcm);

    session.undo(session.stamp()).unwrap();
    assert_eq!(snapshot(&session), before);
    assert!(
        state(&session, track, DeviceKind::Instrument, 0)
            .id
            .is_empty()
    );
    assert_eq!(audition(&session), original_pcm);
    session.redo(session.stamp()).unwrap();
    assert_eq!(snapshot(&session), recalled);
}
