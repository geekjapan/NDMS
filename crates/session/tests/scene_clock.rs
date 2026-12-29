// SPDX-License-Identifier: AGPL-3.0-only
//! A launched scene sets the project's own tempo and signature.
//! Nota ea4778c2: EngineSessionScenes.cpp 372-380 writes both into the transport,
//! MainWindow.axaml.cs 1018-1023 shows them, ProjectService.cs 125 and 131-132 save them.
//! Neither value is part of an undo step (EngineTransport.cpp 145-190, EngineHistory.cpp).

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackId};
use serde_json::{Value, json};

fn session(extra: Value) -> ProjectSession {
    let mut manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm": 120, "timeSigNumerator": 4, "timeSigDenominator": 4},
        "tracks": [{"type": 1, "instrument": {"kind": 0}}]
    });
    for (key, value) in extra.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap())
}

fn clock(session: &ProjectSession) -> (f64, u64, u64) {
    let transport = &session.document().manifest()["transport"];
    (
        transport["bpm"].as_f64().unwrap_or(120.0),
        transport["timeSigNumerator"].as_u64().unwrap_or(4),
        transport["timeSigDenominator"].as_u64().unwrap_or(4),
    )
}

fn rename(session: &mut ProjectSession, track: TrackId, name: &str) {
    let command = Command::RenameTrack {
        track,
        name: name.into(),
    };
    session.apply(session.stamp(), &[command]).unwrap();
}

#[test]
fn a_scene_clock_is_saved_without_an_undo_step() {
    let mut session = session(json!({}));
    let track = session.track_id(0).unwrap();
    rename(&mut session, track, "First");
    rename(&mut session, track, "Second");
    session.undo(session.stamp()).unwrap();
    let before = session.stamp();

    let kept = session
        .keep_scene_clock(before, Some(96.5), Some((7, 8)))
        .unwrap();

    assert_eq!(kept.revision, before.revision + 1);
    assert_eq!(clock(&session), (96.5, 7, 8));
    assert!(session.is_dirty());
    // Undo and Redo move the names only.
    session.undo(session.stamp()).unwrap();
    assert_eq!(clock(&session), (96.5, 7, 8));
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["name"], "Second");
    assert_eq!(clock(&session), (96.5, 7, 8));
    assert!(!session.can_redo());
}

#[test]
fn an_earlier_hand_edit_of_the_signature_still_undoes_to_its_own_value() {
    let mut session = session(json!({}));
    session
        .apply(
            session.stamp(),
            &[Command::SetTimeSignature {
                numerator: 3,
                denominator: 4,
            }],
        )
        .unwrap();
    session
        .keep_scene_clock(session.stamp(), None, Some((7, 8)))
        .unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(clock(&session), (120.0, 4, 4));
}

#[test]
fn a_leading_tempo_lane_keeps_its_tempo_and_takes_the_signature() {
    let lane = json!({"automation": [{"target": 6, "points": [
        {"beat": 0, "value": 100}, {"beat": 4, "value": 120}
    ]}]});
    let mut session = session(json!({"master": lane}));
    session
        .keep_scene_clock(session.stamp(), Some(90.0), Some((3, 4)))
        .unwrap();
    assert_eq!(clock(&session), (120.0, 3, 4));
    assert!(session.tempo_automated());
}

#[test]
fn a_tempo_held_over_its_lane_takes_the_scene_tempo() {
    let lane = json!({"automation": [{"target": 6, "points": [
        {"beat": 0, "value": 100}, {"beat": 4, "value": 120}
    ]}]});
    let mut session = session(json!({"master": lane}));
    session
        .apply_with_manual_tempo(session.stamp(), &[Command::SetTempo { bpm: 137.0 }])
        .unwrap();
    session
        .keep_scene_clock(session.stamp(), Some(90.0), None)
        .unwrap();
    assert_eq!(session.manual_tempo_bpm(), Some(90.0));
}

#[test]
fn time_signature_markers_stay_and_only_the_base_changes() {
    let markers = json!([
        {"bar": 0, "numerator": 6, "denominator": 8, "note": "kept"},
        {"bar": 4, "numerator": 3, "denominator": 4}
    ]);
    let mut session = session(json!({"transport": {"bpm": 120, "meterMarkers": markers}}));
    session
        .keep_scene_clock(session.stamp(), None, Some((5, 4)))
        .unwrap();
    assert_eq!(clock(&session), (120.0, 5, 4));
    assert_eq!(
        session.document().manifest()["transport"]["meterMarkers"],
        markers
    );
}

#[test]
fn a_scene_clock_that_changes_nothing_keeps_the_revision() {
    let mut session = session(json!({}));
    let before = session.stamp();
    let after = session
        .keep_scene_clock(before, Some(120.0), Some((4, 4)))
        .unwrap();
    assert_eq!(after, before);
    assert!(!session.is_dirty());
}

/// TransportViewModel.cs 115-120 rounds to the field's two decimals.
/// A scene may ask for up to 999 BPM, more than the tempo field accepts.
#[test]
fn a_scene_tempo_is_rounded_and_may_exceed_the_tempo_field() {
    let mut session = session(json!({}));
    session
        .keep_scene_clock(session.stamp(), Some(123.456), None)
        .unwrap();
    assert_eq!(clock(&session).0, 123.46);
    session
        .keep_scene_clock(session.stamp(), Some(640.0), None)
        .unwrap();
    assert_eq!(clock(&session).0, 640.0);
    for (bpm, meter) in [
        (Some(f64::NAN), None),
        (Some(1000.0), None),
        (None, Some((0, 4))),
        (None, Some((4, 33))),
    ] {
        let stamp = session.stamp();
        assert!(session.keep_scene_clock(stamp, bpm, meter).is_err());
        assert_eq!(session.stamp(), stamp);
    }
}
