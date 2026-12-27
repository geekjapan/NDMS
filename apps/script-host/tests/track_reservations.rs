// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(not(windows))]

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, SessionError, TrackKind};
use serde_json::json;

#[test]
fn reserved_tracks_use_their_identity_once_at_the_captured_stamp() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let reservation = session.reserve_track();
    let track = reservation.id();
    let create = Command::CreateReservedTrack {
        reservation,
        kind: TrackKind::Audio,
        name: "Reserved".into(),
    };
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    let mut other = ProjectSession::new(ProjectDocument::new());

    assert!(serde_json::to_value(&create).is_err());
    assert!(
        serde_json::from_value::<Command>(json!({
            "op":"create_reserved_track", "reservation":{"id":track,"stamp":stamp},
            "kind":"audio", "name":"Forged",
        }))
        .is_err()
    );
    assert!(matches!(
        other.apply(other.stamp(), std::slice::from_ref(&create)),
        Err(SessionError::Stale { .. })
    ));
    assert!(matches!(
        session.apply(
            stamp,
            &[
                create.clone(),
                Command::DeleteTrack { track },
                create.clone()
            ]
        ),
        Err(SessionError::InvalidEdit("duplicate track reservation"))
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let changed = session
        .apply(
            stamp,
            &[create.clone(), Command::SetMute { track, value: true }],
        )
        .unwrap();
    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.document().manifest()["tracks"][0]["mute"], true);
    let undone = session.undo(changed).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(matches!(
        session.apply(undone, std::slice::from_ref(&create)),
        Err(SessionError::Stale { .. })
    ));
    assert!(session.can_redo());
    let restored = session.redo(undone).unwrap();
    assert_eq!(session.track_id(0), Some(track));
    let deleted = session
        .apply(restored, &[Command::DeleteTrack { track }])
        .unwrap();
    assert!(matches!(
        session.apply(deleted, &[create]),
        Err(SessionError::Stale { .. })
    ));
    assert_eq!(session.track_id(0), None);
    assert_ne!(session.reserve_track().id(), track);
}

#[test]
fn reserved_instruments_share_the_stamp_and_identity_checks_for_reserved_tracks() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut other = ProjectSession::new(ProjectDocument::new());
    let reservation = session.reserve_track();
    let stamp = session.stamp();
    let instrument = Command::CreateReservedInstrumentTrack {
        reservation,
        kind: 6,
    };
    let duplicate = Command::CreateReservedTrack {
        reservation,
        kind: TrackKind::Audio,
        name: "Duplicate".into(),
    };

    assert!(serde_json::to_value(&instrument).is_err());
    assert!(matches!(
        other.apply(other.stamp(), std::slice::from_ref(&instrument)),
        Err(SessionError::Stale { .. })
    ));
    assert!(matches!(
        session.apply(stamp, &[instrument, duplicate]),
        Err(SessionError::InvalidEdit("duplicate track reservation"))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(session.track_id(0).is_none());
    assert!(!session.can_undo());
}
