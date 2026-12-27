// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    DeviceEditor,
    tests::{find_text_position, frame, frame_at_height, test_context, text_position},
};
use ndms_engine::Renderer;
use ndms_session::TrackKind;

fn click(
    ctx: &egui::Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    text: &str,
) -> Vec<Command> {
    let (shapes, commands) = frame(ctx, editor, session, track, None);
    assert!(commands.is_empty());
    let at = text_position(&shapes, text);
    frame(ctx, editor, session, track, Some(at)).1
}

fn load(editor: &mut DeviceEditor, session: &ProjectSession, track: TrackId) {
    editor.refresh(session, Some(track));
    if let Some((key, receiver)) = editor.racks.pending.take() {
        let result = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        editor.racks.loaded = Some((key, result));
    }
}

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    assert!(!commands.is_empty());
    let candidate = session.preview(session.stamp(), commands).unwrap();
    Renderer::prepare(candidate.document(), 48_000).unwrap();
    session.commit_preview(candidate).unwrap();
}

#[test]
fn creates_all_rack_kinds_and_edits_chains_in_egui() {
    for (kind, stage, picker, title) in [
        (
            RackKind::Audio,
            DeviceKind::Audio,
            "Add audio effect",
            "Audio Effect Rack",
        ),
        (
            RackKind::Midi,
            DeviceKind::Midi,
            "Add MIDI effect",
            "MIDI Effect Rack",
        ),
        (
            RackKind::Instrument,
            DeviceKind::Instrument,
            "Choose instrument",
            "Instrument Rack",
        ),
        (
            RackKind::Drum,
            DeviceKind::Instrument,
            "Choose instrument",
            "Drum Rack",
        ),
    ] {
        let ctx = test_context();
        let mut session = ProjectSession::new(ProjectDocument::new());
        apply(
            &mut session,
            &[Command::CreateTrack {
                kind: if kind == RackKind::Audio {
                    TrackKind::Audio
                } else {
                    TrackKind::Instrument
                },
                name: "Rack authoring".into(),
            }],
        );
        let track = session.track_id(0).unwrap();
        if stage == DeviceKind::Instrument {
            let device = session.device_id(track, stage, 0).unwrap();
            apply(&mut session, &[Command::RemoveDevice { device }]);
        }
        let mut editor = DeviceEditor::default();
        assert!(click(&ctx, &mut editor, &session, track, picker).is_empty());
        let create = click(&ctx, &mut editor, &session, track, title);
        assert!(matches!(&create[..], [Command::InsertDevice { kind, .. }] if *kind == stage));
        apply(&mut session, &create);
        let rack = session.device_id(track, stage, 0).unwrap();
        assert_eq!(session.rack_state(rack).unwrap().kind, kind);
        assert!(click(&ctx, &mut editor, &session, track, title).is_empty());
        load(&mut editor, &session, track);

        let add_label = if kind == RackKind::Drum {
            "Add pad"
        } else {
            "Add chain"
        };
        let add = click(&ctx, &mut editor, &session, track, add_label);
        apply(&mut session, &add);
        load(&mut editor, &session, track);

        let added = if kind == RackKind::Midi { 1 } else { 0 };
        let state = session.rack_state(rack).unwrap();
        assert_eq!(state.chains.len(), added + 1);
        if kind == RackKind::Drum {
            assert_eq!(state.chains[0].trigger, 36);
        }

        let chain = if kind == RackKind::Drum {
            "Pad 36"
        } else if kind == RackKind::Midi {
            "Chain 2"
        } else {
            "Chain 1"
        };
        assert!(click(&ctx, &mut editor, &session, track, chain).is_empty());
        let (insert, child) = match kind {
            RackKind::Instrument | RackKind::Drum => ("Add chain instrument", "Volt"),
            RackKind::Audio => ("Add chain audio effect", "Utility"),
            RackKind::Midi => ("Add chain MIDI effect", "Velocity"),
        };
        assert!(click(&ctx, &mut editor, &session, track, insert).is_empty());
        if matches!(kind, RackKind::Instrument | RackKind::Drum) {
            let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
            for legacy in ["Synth", "Bass"] {
                assert!(
                    find_text_position(&shapes, legacy).is_none(),
                    "{legacy} in {kind:?} picker"
                );
            }
        }
        let insert = click(&ctx, &mut editor, &session, track, child);
        apply(&mut session, &insert);
        load(&mut editor, &session, track);
        let state = session.rack_state(rack).unwrap();
        let authored = &state.chains[added];
        match kind {
            RackKind::Instrument | RackKind::Drum => assert_eq!(authored.instrument.kind, 6),
            RackKind::Audio => assert_eq!(authored.effects[0].kind, 4),
            RackKind::Midi => assert_eq!(authored.midi[0].kind, 4),
        }
        assert!(click(&ctx, &mut editor, &session, track, "Chain settings").is_empty());
        let changes = click(&ctx, &mut editor, &session, track, "Mute chain");
        apply(&mut session, &changes);
        assert!(session.rack_state(rack).unwrap().chains[added].mute);
        session.undo(session.stamp()).unwrap();
        let expected = session.rack_state(rack).unwrap();
        assert!(!expected.chains[added].mute);
        let output = tempfile::tempdir().unwrap();
        let bundle = output.path().join("rack.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let reopened = ProjectDocument::open(&bundle).unwrap();
        let reopened = ProjectSession::new(reopened);
        let actual = reopened
            .device_id(reopened.track_id(0).unwrap(), stage, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(actual).unwrap(), expected);
        Renderer::prepare(reopened.document(), 48_000).unwrap();
    }
}

#[test]
fn guarded_child_removal_cancel_confirm_undo_and_stale() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Confirm rack edit".into(),
        }],
    );
    let track = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 5,
            index: 0,
        }],
    );
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddChain {
                instrument_kind: None,
            },
        }],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    let ctx = test_context();
    assert!(click(&ctx, &mut editor, &session, track, "Chain 1").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Add chain audio effect").is_empty());
    let insert = click(&ctx, &mut editor, &session, track, "Utility");
    apply(&mut session, &insert);
    load(&mut editor, &session, track);
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0].effects[0].kind,
        4
    );
    assert!(click(&ctx, &mut editor, &session, track, "Utility").is_empty());

    assert!(click(&ctx, &mut editor, &session, track, "Remove device").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Cancel").is_empty());
    assert_eq!(session.rack_state(rack).unwrap().chains[0].effects.len(), 1);

    assert!(click(&ctx, &mut editor, &session, track, "Remove device").is_empty());
    let remove = click(&ctx, &mut editor, &session, track, "Confirm remove");
    assert!(
        matches!(&remove[..], [Command::EditRack { rack: target, edit: RackEdit::RemoveChild { .. } }] if *target == rack)
    );
    apply(&mut session, &remove);
    assert!(
        session.rack_state(rack).unwrap().chains[0]
            .effects
            .is_empty()
    );
    session.undo(session.stamp()).unwrap();
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Remove device").is_empty());

    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::SetRackGain { volume: 0.5 },
        }],
    );
    load(&mut editor, &session, track);
    let (_, edits) = frame(&ctx, &mut editor, &session, track, None);
    assert!(edits.is_empty());
    assert!(editor.racks.confirmation.is_none());
    assert_eq!(session.rack_state(rack).unwrap().chains[0].effects.len(), 1);
}

#[test]
fn binds_two_macro_targets_and_changes_audio_rack_mode() {
    let ctx = test_context();
    let mut session = ProjectSession::new(ProjectDocument::new());
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Rack macro check".into(),
        }],
    );
    let track = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 5,
            index: 0,
        }],
    );
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddChain {
                instrument_kind: None,
            },
        }],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);

    assert!(click(&ctx, &mut editor, &session, track, "Rack settings").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Parallel").is_empty());
    let series = click(&ctx, &mut editor, &session, track, "Series");
    apply(&mut session, &series);
    load(&mut editor, &session, track);
    assert_eq!(session.rack_state(rack).unwrap().mode, 1);
    assert!(click(&ctx, &mut editor, &session, track, "Rack settings").is_empty());

    assert!(click(&ctx, &mut editor, &session, track, "Macros").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Macro 1").is_empty());
    for target in ["Chain 1 • Gain", "Chain 1 • Pan"] {
        assert!(click(&ctx, &mut editor, &session, track, "Map macro").is_empty());
        let change = click(&ctx, &mut editor, &session, track, target);
        assert!(matches!(
            &change[..],
            [Command::EditRack {
                edit: RackEdit::AddMapping { macro_index: 0, .. },
                ..
            }]
        ));
        apply(&mut session, &change);
        load(&mut editor, &session, track);
    }
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.mappings.len(), 2);
    assert!(
        state
            .mappings
            .iter()
            .all(|mapping| mapping.macro_index == 0)
    );
}

#[test]
fn creates_and_edits_nested_drum_pads_in_egui() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: TrackKind::Instrument,
            name: "Nested kit".into(),
        }],
    );
    let track = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: 3,
            index: 0,
        }],
    );
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddChain {
                instrument_kind: None,
            },
        }],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    let ctx = test_context();
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
        let (shapes, commands) = frame_at_height(&ctx, editor, session, track, None, 900.0);
        assert!(commands.is_empty());
        let at = text_position(&shapes, label);
        frame_at_height(&ctx, editor, session, track, Some(at), 900.0).1
    };
    assert!(click(&mut editor, &session, "Chain 1").is_empty());
    assert!(click(&mut editor, &session, "Add chain instrument").is_empty());
    let insert = click(&mut editor, &session, "Drum Rack");
    apply(&mut session, &insert);
    load(&mut editor, &session, track);

    assert!(click(&mut editor, &session, "Drum Rack").is_empty());
    let add_pad = click(&mut editor, &session, "Add pad");
    assert!(matches!(
        add_pad.as_slice(),
        [Command::EditNestedDrumRack { rack: parent, outer_chain: 0, edit: RackEdit::AddChain { .. } },
         Command::EditNestedDrumRack { rack: parent_again, outer_chain: 0, edit: RackEdit::SetChainTrigger { .. } }]
        if *parent == rack && *parent_again == rack
    ));
    session.apply_manual(session.stamp(), &add_pad).unwrap();
    load(&mut editor, &session, track);
    let with_pad = session.rack_state(rack).unwrap();
    let drum = with_pad.chains[0].instrument.payload.rack().unwrap();
    assert_eq!(drum.chains[0].trigger, 36);

    assert!(click(&mut editor, &session, "Pad 36").is_empty());
    let duplicate = click(&mut editor, &session, "Duplicate pad");
    session.apply_manual(session.stamp(), &duplicate).unwrap();
    Renderer::prepare(session.document(), 48_000).unwrap();
    let duplicated = session.rack_state(rack).unwrap();
    let drum = duplicated.chains[0].instrument.payload.rack().unwrap();
    assert_eq!(
        drum.chains
            .iter()
            .map(|pad| pad.trigger)
            .collect::<Vec<_>>(),
        [36, 37]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), with_pad);
}
