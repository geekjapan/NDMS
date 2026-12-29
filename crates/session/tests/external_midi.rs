// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, ExternalMidiDestination as Destination, MidiOutputRoleEdit, ProjectSession,
};
use serde_json::json;

#[test]
fn external_midi_channels_and_role_rebind_survive_history_and_reopen() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"name":"First","instrument":{"kind":19,"externalMidi":{"custom":42}}},
                {"type":1,"name":"Second","instrument":{"kind":19}}
            ]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let id = session
        .create_midi_output_role(session.stamp(), "Stage")
        .unwrap();
    let first = session.track_id(0).unwrap();
    let second = session.track_id(1).unwrap();
    let set = |track, destination| Command::SetExternalMidi { track, destination };
    let assign = Destination::Role { id: id.clone() };
    let bind = |uid: &str| Command::EditMidiOutputRole {
        edit: MidiOutputRoleEdit::Rebind {
            id: id.clone(),
            uid: uid.into(),
            name: "Virtual".into(),
        },
    };
    session
        .apply_manual(
            session.stamp(),
            &[
                set(first, assign.clone()),
                set(first, Destination::Channel { channel: 0 }),
                set(second, Destination::Channel { channel: 16 }),
                set(second, assign),
                bind("-5"),
            ],
        )
        .unwrap();
    let before = session.document().manifest().clone();
    assert_eq!(
        before["tracks"][0]["instrument"]["externalMidi"],
        json!({
            "custom":42, "outputUid":"-5","outputName":"Virtual","roleId":id,"channel":0
        })
    );
    assert_eq!(
        before["tracks"][1]["instrument"]["externalMidi"]["channel"],
        16
    );
    assert!(
        session
            .apply_manual(
                session.stamp(),
                &[set(first, Destination::Channel { channel: 17 })]
            )
            .is_err()
    );
    assert!(
        session
            .apply_manual(
                session.stamp(),
                &[Command::EditMidiOutputRole {
                    edit: MidiOutputRoleEdit::Delete { id: id.clone() }
                }]
            )
            .is_err()
    );
    session
        .apply_manual(session.stamp(), &[bind("12")])
        .unwrap();
    let moved = session.document().manifest().clone();
    for (i, channel) in [0, 16].into_iter().enumerate() {
        let settings = &moved["tracks"][i]["instrument"]["externalMidi"];
        assert_eq!(settings["outputUid"], "12");
        assert_eq!(settings["roleId"], id);
        assert_eq!(settings["channel"], channel);
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &moved);
    session
        .apply_manual(session.stamp(), &[set(first, Destination::None)])
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("External.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    let saved = reopened.manifest();
    assert_eq!(
        saved["tracks"][0]["instrument"]["externalMidi"],
        json!({
            "custom":42,"outputUid":"","outputName":"","roleId":"","channel":0
        })
    );
    assert_eq!(
        saved["tracks"][1]["instrument"]["externalMidi"],
        moved["tracks"][1]["instrument"]["externalMidi"]
    );
    assert_eq!(saved["midiOutputRoles"], moved["midiOutputRoles"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &moved);
}

#[test]
fn external_midi_cannot_become_a_rack_chain_instrument() {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":19,"externalMidi":{"outputUid":"-7","channel":8}}}]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert!(
        session
            .group_devices(stamp, session.track_id(0), (-1, 0), true, (-1, 0))
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
}
