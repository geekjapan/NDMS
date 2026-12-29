// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{AutomationPoint, AutomationTarget, Command, ProjectSession, SessionError};
use serde_json::json;

#[test]
fn unique_beats_can_be_edited_without_reordering_an_imported_jump() {
    let mut doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    let original = json!([
        {"beat":0,"value":0.25}, {"beat":2,"value":0.5,"curve":0.7,"tag":"incoming"},
        {"beat":2,"value":0.9,"curve":-0.6,"tag":"outgoing"}, {"beat":4,"value":0.75}
    ]);
    manifest["masterVolumeAutomation"] = original.clone();
    doc = doc.with_manifest(manifest).unwrap();
    let mut session = ProjectSession::new(doc);
    let stamp = session.stamp();
    let set = |beat, value: Option<f64>| Command::SetAutomationPoint {
        target: AutomationTarget::MasterVolume,
        beat,
        point: value.map(|value| AutomationPoint { value, curve: 0. }),
    };

    let changed = session
        .apply(stamp, &[set(0., None), set(3., Some(0.8))])
        .unwrap();
    let points = &session.document().manifest()["masterVolumeAutomation"];
    assert_eq!(points[0], original[1]);
    assert_eq!(points[1], original[2]);
    assert_eq!(points[2]["value"].as_f64(), Some(0.8));
    assert_eq!(points[3], original[3]);
    let points = points.clone();
    for edit in [set(2., None), set(2., Some(0.2))] {
        assert!(matches!(
            session.apply(changed, &[set(5., Some(1.)), edit]),
            Err(SessionError::InvalidEdit(_)),
        ));
        assert_eq!(session.stamp(), changed);
        assert_eq!(
            session.document().manifest()["masterVolumeAutomation"],
            points
        );
    }
    session.undo(changed).unwrap();
    assert_eq!(
        session.document().manifest()["masterVolumeAutomation"],
        original
    );
}

#[test]
fn unordered_or_malformed_points_prevent_edits() {
    for points in [
        json!([{"beat":2,"value":1}, {"beat":1,"value":0}]),
        json!([{"beat":1,"value":1}, {"beat":1,"value":"bad"}]),
        json!([{"beat":1,"value":1}, {"beat":1,"value":0,"curve":"bad"}]),
    ] {
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["masterVolumeAutomation"] = points.clone();
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let edit = Command::SetAutomationPoint {
            target: AutomationTarget::MasterVolume,
            beat: 3.,
            point: Some(AutomationPoint {
                value: 1.,
                curve: 0.,
            }),
        };
        assert!(session.apply(session.stamp(), &[edit]).is_err());
        assert_eq!(
            session.document().manifest()["masterVolumeAutomation"],
            points
        );
        assert!(!session.can_undo());
    }
}

#[test]
fn identical_envelope_rows_keep_their_own_extensions_once_through_save_and_history() {
    use ndms_session::{ClipEnvelopeLane, ClipEnvelopePoint, ClipKind};
    let dir = tempfile::tempdir().unwrap();
    let sample = dir.path().join("envelope.wav");
    ndms_media::Audio {
        sample_rate: 8000,
        frames: vec![[0.; 2]; 8000],
    }
    .write_wav_with_channels(&sample, 1)
    .unwrap();
    let doc = ProjectDocument::new()
        .with_sample_file(dir.path(), &sample)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    let rows = json!([
        {"beat":0, "value":0.25, "tag":"first"},
        {"beat":0, "value":0.25, "curve":0.5, "tag":"bend"},
        {"beat":0, "value":0.25, "curve":0, "tag":"second"}
    ]);
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "startBeat":0, "lengthFrames":8000, "sample":sample, "volumeEnvelope":rows
    }]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let clip = session
        .clip_id(session.track_id(0).unwrap(), ClipKind::Audio, 0)
        .unwrap();
    let point = ClipEnvelopePoint {
        beat: -0.,
        value: 0.25,
        curve: 0.,
    };
    let updated = session
        .apply(
            session.stamp(),
            &[Command::SetClipEnvelope {
                clip,
                lane: ClipEnvelopeLane::Volume,
                points: vec![
                    point,
                    ClipEnvelopePoint {
                        curve: 0.5,
                        ..point
                    },
                    point,
                    point,
                ],
            }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    let result = &after["tracks"][0]["audioClips"][0]["volumeEnvelope"];
    assert_eq!(&result.as_array().unwrap()[..3], rows.as_array().unwrap());
    assert!(result[3].get("tag").is_none());
    let undone = session.undo(updated).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let path = dir.path().join("envelope.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        &reopened.manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"],
        result
    );
}
