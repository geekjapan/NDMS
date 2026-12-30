// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::{
    DeviceEditor,
    tests::{find_text_position, frame, frame_at_height, test_context, text_position},
};
use ndms_engine::Renderer;
use ndms_session::TrackKind;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod focus;
mod kits;
mod macros;
mod pad_samples;
mod rows;
mod units;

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

#[track_caller]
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
        if kind == RackKind::Drum {
            assert!(click(&ctx, &mut editor, &session, track, "Chain").is_empty());
        }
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
        let mix_view = if kind == RackKind::Drum {
            "Mixer"
        } else {
            "Chain settings"
        };
        assert!(click(&ctx, &mut editor, &session, track, mix_view).is_empty());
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
    assert!(click(&mut editor, &session, "Chain").is_empty());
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

#[test]
fn f1659_a_duplicated_chain_follows_its_source() {
    // RackCore::duplicateChain inserts at source + 1 (RackCore.cpp:289), so Serial keeps its order.
    for (kind, code) in [
        (RackKind::Audio, 5),
        (RackKind::Midi, 6),
        (RackKind::Instrument, 3),
        (RackKind::Drum, 4),
    ] {
        let mut rack = RackState::empty(kind);
        let drum = kind == RackKind::Drum;
        rack.chains = [("First", 36), ("Second", 38), ("Third", 40)]
            .map(|(name, note)| ndms_racks::Chain {
                name: name.into(),
                trigger: if drum { note } else { -1 },
                ..Default::default()
            })
            .into();
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let (stage, track) = match kind {
            RackKind::Audio => (
                DeviceKind::Audio,
                json!({"type":0,"devices":[{"builtinKind":code,"state":state}]}),
            ),
            RackKind::Midi => (
                DeviceKind::Midi,
                json!({"type":1,"instrument":{"kind":-1},"midiEffects":[{"kind":code,"state":state}]}),
            ),
            _ => (
                DeviceKind::Instrument,
                json!({"type":1,"instrument":{"kind":code,"state":state}}),
            ),
        };
        let mut session = ProjectSession::new(
            doc.with_manifest(json!({"formatVersion":39,"tracks":[track]}))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, stage, 0).unwrap();
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..DeviceEditor::default()
        };
        let ctx = test_context();
        load(&mut editor, &session, track);
        assert!(click(&ctx, &mut editor, &session, track, "First").is_empty());
        let label = if drum {
            assert!(click(&ctx, &mut editor, &session, track, "Chain").is_empty());
            "Duplicate pad"
        } else {
            "Duplicate chain"
        };
        let edits = click(&ctx, &mut editor, &session, track, label);
        apply(&mut session, &edits);
        let after = session.rack_state(rack).unwrap();
        let rows: Vec<_> = after
            .chains
            .iter()
            .map(|chain| (chain.name.as_str(), chain.trigger))
            .collect();
        let notes = if drum { [36, 37, 38, 40] } else { [-1; 4] };
        let names = ["First", "First", "Second", "Third"];
        assert_eq!(rows, names.into_iter().zip(notes).collect::<Vec<_>>());
    }
}

fn graph_axis(shapes: &[egui::epaint::ClippedShape], label: &str) -> egui::Rect {
    let label = text_position(shapes, label);
    shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(shape)
                if shape.fill == theme::color(theme::WELL)
                    && (shape.rect.height() - 16.0).abs() < 0.01
                    && shape.rect.left() <= label.x
                    && shape.rect.right() >= label.x
                    && (0.0..30.0).contains(&(shape.rect.top() - label.y)) =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .next()
        .unwrap_or_else(|| panic!("missing graph below {label:?}"))
        .shrink2(egui::vec2(4.0, 0.0))
}

fn axis_position(axis: egui::Rect, value: f32) -> egui::Pos2 {
    egui::pos2(axis.left() + axis.width() * value, axis.center().y)
}

fn pointer_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    }
}

fn drag_graph(
    ctx: &egui::Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    track: TrackId,
    label: &str,
    from: f32,
    to: f32,
) -> Vec<Command> {
    use crate::devices_editor::tests::frame_with_events_at_height;

    let (shapes, _) = frame_at_height(ctx, editor, session, track, None, 900.0);
    let axis = graph_axis(&shapes, label);
    let start = axis_position(axis, from);
    let end = axis_position(axis, to);
    for events in [
        vec![
            egui::Event::PointerMoved(start),
            pointer_button(start, true),
        ],
        vec![egui::Event::PointerMoved(start.lerp(end, 0.5))],
        vec![egui::Event::PointerMoved(end)],
    ] {
        assert!(
            frame_with_events_at_height(ctx, editor, session, track, events, 900.0)
                .1
                .is_empty()
        );
    }
    frame_with_events_at_height(
        ctx,
        editor,
        session,
        track,
        vec![pointer_button(end, false)],
        900.0,
    )
    .1
}

fn graph_rack(stage: DeviceKind, builtin_kind: i32) -> (ProjectSession, TrackId, DeviceId) {
    let mut session = ProjectSession::new(ProjectDocument::new());
    apply(
        &mut session,
        &[Command::CreateTrack {
            kind: if stage == DeviceKind::Audio {
                TrackKind::Audio
            } else {
                TrackKind::Instrument
            },
            name: "Graph rack".into(),
        }],
    );
    let track = session.track_id(0).unwrap();
    apply(
        &mut session,
        &[Command::InsertDevice {
            track,
            kind: stage,
            builtin_kind,
            index: 0,
        }],
    );
    let rack = session.device_id(track, stage, 0).unwrap();
    if session.rack_state(rack).unwrap().chains.is_empty() {
        apply(
            &mut session,
            &[Command::EditRack {
                rack,
                edit: RackEdit::AddChain {
                    instrument_kind: None,
                },
            }],
        );
    }
    (session, track, rack)
}

#[test]
fn chain_headers_and_zone_hits_follow_mute_and_solo_without_disabling_edits() {
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::AddChain {
                instrument_kind: None,
            }),
            edit(RackEdit::SetRackMode { mode: 2 }),
        ],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Select ranges").is_empty());
    let check =
        |editor: &mut DeviceEditor, session: &ProjectSession, dimmed: [bool; 2], hits: &str| {
            load(editor, session, track);
            let (shapes, _) = frame(&ctx, editor, session, track, None);
            for (name, dim) in ["Chain 1", "Chain 2"].into_iter().zip(dimmed) {
                let colors: Vec<_> = shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.text() == name => {
                            Some(t.galley.job.sections[0].format.color)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(colors.len(), 2, "zone and chain header for {name}");
                for color in colors {
                    assert_eq!(
                        color == theme::color(theme::SUBTLE),
                        dim,
                        "{name} in {hits}"
                    );
                }
            }
            text_position(&shapes, &format!("Selector 64 · {hits}"));
        };
    check(&mut editor, &session, [false, false], "Chain 1, Chain 2");
    let mix = |chain, mute, solo| {
        edit(RackEdit::SetChainMix {
            chain,
            mute: Some(mute),
            solo: Some(solo),
            volume: None,
            pan: None,
            transpose: None,
        })
    };
    apply(&mut session, &[mix(0, false, true)]);
    check(&mut editor, &session, [false, true], "Chain 1");
    apply(&mut session, &[mix(0, true, true)]);
    check(&mut editor, &session, [true, true], "No chains");
    apply(&mut session, &[mix(1, false, true)]);
    check(&mut editor, &session, [true, false], "Chain 2");
    session.undo(session.stamp()).unwrap();
    check(&mut editor, &session, [true, true], "No chains");
    assert!(click(&ctx, &mut editor, &session, track, "Select ranges").is_empty());
    for label in ["Chain 1", "Chain settings"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let edits = click(&ctx, &mut editor, &session, track, "Mute chain");
    apply(&mut session, &edits);
    assert!(!session.rack_state(rack).unwrap().chains[0].mute);
}

#[test]
fn rack_graph_zone_edges_probe_and_undo() {
    use crate::devices_editor::tests::frame_with_events;

    for (stage, builtin_kind, labels, panel) in [
        (DeviceKind::Instrument, 3, &["Key", "Velocity"][..], "Zones"),
        (
            DeviceKind::Midi,
            6,
            &["Key", "Velocity", "Select"][..],
            "Zones",
        ),
        (DeviceKind::Audio, 5, &["Select"][..], "Select ranges"),
    ] {
        let ctx = test_context();
        let (mut session, track, rack) = graph_rack(stage, builtin_kind);
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..DeviceEditor::default()
        };
        load(&mut editor, &session, track);
        assert!(click(&ctx, &mut editor, &session, track, panel).is_empty());

        for label in labels {
            let before = session.rack_state(rack).unwrap();
            let bounds = |state: &RackState| {
                let c = &state.chains[0];
                match *label {
                    "Key" => c.key,
                    "Velocity" => c.velocity,
                    "Select" if stage == DeviceKind::Audio => c.velocity,
                    "Select" => c.select,
                    _ => unreachable!(),
                }
            };
            let [old_low, old_high] = bounds(&before);
            assert!(old_high > 110);
            let commands = drag_graph(
                &ctx,
                &mut editor,
                &session,
                track,
                label,
                old_low as f32 / 127.0,
                41.0 / 127.0,
            );
            assert_eq!(commands.len(), 1);
            apply(&mut session, &commands);
            assert_eq!(bounds(&session.rack_state(rack).unwrap()), [41, old_high]);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.rack_state(rack).unwrap(), before);
            session.redo(session.stamp()).unwrap();
            load(&mut editor, &session, track);
            let commands = drag_graph(
                &ctx,
                &mut editor,
                &session,
                track,
                label,
                old_high as f32 / 127.0,
                15.0 / 127.0,
            );
            assert_eq!(commands.len(), 1);
            apply(&mut session, &commands);
            assert_eq!(bounds(&session.rack_state(rack).unwrap()), [41, 41]);
            session.undo(session.stamp()).unwrap();
            load(&mut editor, &session, track);
        }

        if stage != DeviceKind::Audio {
            let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
            let key = graph_axis(&shapes, "Key");
            let y = shapes
                .iter()
                .find_map(|shape| match shape.shape {
                    egui::Shape::LineSegment { points, .. }
                        if (points[1].y - points[0].y - 17.0).abs() < 0.01
                            && (points[0].x - key.left()).abs() < 0.01
                            && (0.0..120.0).contains(&(key.top() - points[0].y)) =>
                    {
                        Some((points[0].y + points[1].y) * 0.5)
                    }
                    _ => None,
                })
                .expect("keyboard ruler");
            for (note, expected) in [
                (60.0, "C4 · velocity 100 · Chain 1"),
                (24.0, "C1 · velocity 100 · No chains"),
            ] {
                let input =
                    egui::Event::PointerMoved(egui::pos2(axis_position(key, note / 127.0).x, y));
                let (shapes, commands) =
                    frame_with_events(&ctx, &mut editor, &session, track, vec![input]);
                assert!(commands.is_empty());
                assert!(
                    find_text_position(&shapes, expected).is_some(),
                    "{stage:?}: {expected}"
                );
            }
        }

        assert_saved_rack(&session, track, stage, rack);
    }
}

fn assert_saved_rack(session: &ProjectSession, track: TrackId, stage: DeviceKind, rack: DeviceId) {
    let expected = session.rack_state(rack).unwrap();
    let output = tempfile::tempdir().unwrap();
    let bundle = output.path().join("graph-rack.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reopened_track = reopened
        .track_id(session.track_index(track).unwrap())
        .unwrap();
    let reopened_rack = reopened.device_id(reopened_track, stage, 0).unwrap();
    assert_eq!(reopened.rack_state(reopened_rack).unwrap(), expected);
}

#[test]
fn rack_graph_selector_and_reversed_macro_range_drive_saved_values() {
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::SetRackMode { mode: 2 },
        }],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Select ranges").is_empty());
    let edits = drag_graph(
        &ctx,
        &mut editor,
        &session,
        track,
        "Selector",
        0.0,
        64.0 / 127.0,
    );
    assert_eq!(edits.len(), 1);
    apply(&mut session, &edits);
    assert!((session.rack_state(rack).unwrap().selector - 64.0 / 127.0).abs() < 0.0001);
    load(&mut editor, &session, track);
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let pos = axis_position(graph_axis(&shapes, "Selector"), 64.0 / 127.0);
    let mut events = vec![egui::Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Secondary,
        modifiers: egui::Modifiers::NONE,
    }));
    let (_, commands) =
        crate::devices_editor::tests::frame_with_events(&ctx, &mut editor, &session, track, events);
    assert!(commands.is_empty());
    let edits = click(&ctx, &mut editor, &session, track, "Macro 1");
    apply(&mut session, &edits);
    load(&mut editor, &session, track);

    assert!(click(&ctx, &mut editor, &session, track, "Select ranges").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Macros").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Macro 1").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Rack selector").is_empty());

    // Moving the minimum past the maximum should invert the receiver range.
    let edits = drag_graph(
        &ctx,
        &mut editor,
        &session,
        track,
        "Mapping range",
        1.0,
        0.2,
    );
    apply(&mut session, &edits);
    load(&mut editor, &session, track);
    let edits = drag_graph(
        &ctx,
        &mut editor,
        &session,
        track,
        "Mapping range",
        0.0,
        0.8,
    );
    apply(&mut session, &edits);
    load(&mut editor, &session, track);
    let state = session.rack_state(rack).unwrap();
    assert!((state.mappings[0].min - 0.8).abs() < 0.0001);
    assert!((state.mappings[0].max - 0.2).abs() < 0.0001);

    let edits = drag_graph(&ctx, &mut editor, &session, track, "Macro level", 0.0, 0.75);
    assert_eq!(edits.len(), 1);
    apply(&mut session, &edits);
    let updated = session.rack_state(rack).unwrap();
    assert!((updated.macro_values[0] - 0.75).abs() < 0.0001);
    assert!((updated.selector - 0.35).abs() < 0.0001);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), state);
    session.redo(session.stamp()).unwrap();
    assert_saved_rack(&session, track, DeviceKind::Audio, rack);
}

#[test]
fn rack_graph_discards_drag_when_the_session_changes_or_escape_is_pressed() {
    use crate::devices_editor::tests::frame_with_events;

    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Select ranges").is_empty());
    for make_stale in [false, true] {
        let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
        let axis = graph_axis(&shapes, "Select");
        let start = axis_position(axis, 0.0);
        let end = axis_position(axis, 0.4);
        for events in [
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
            vec![egui::Event::PointerMoved(end)],
        ] {
            let (_, edits) = frame_with_events(&ctx, &mut editor, &session, track, events);
            assert!(edits.is_empty());
        }
        if make_stale {
            apply(
                &mut session,
                &[Command::EditRack {
                    rack,
                    edit: RackEdit::SetChainZone {
                        chain: 0,
                        key: [None; 2],
                        velocity: [None; 2],
                        select: [Some(20), None],
                    },
                }],
            );
            load(&mut editor, &session, track);
        } else {
            let escape = egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(
                frame_with_events(&ctx, &mut editor, &session, track, vec![escape])
                    .1
                    .is_empty()
            );
        }
        assert!(
            frame_with_events(
                &ctx,
                &mut editor,
                &session,
                track,
                vec![pointer_button(end, false)]
            )
            .1
            .is_empty()
        );
        assert_eq!(
            session.rack_state(rack).unwrap().chains[0].velocity[0],
            if make_stale { 20 } else { 0 }
        );
    }
}

fn drum_project() -> (ProjectSession, TrackId, DeviceId) {
    let mut rack = RackState::empty(RackKind::Drum);
    for (note, name) in [
        (36, "Low pad"),
        (84, "High pad"),
        (99, "Top pad"),
        (110, "Legacy pad"),
    ] {
        rack.chains.push(ndms_racks::Chain {
            trigger: note,
            name: name.into(),
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            sampler: Some(ndms_racks::EmbeddedSample {
                root: note,
                loop_enabled: false,
                channels: 1,
                frames: 512,
                sample_rate: 48_000.0,
                samples: [0.0, 0.2, 0.6, 0.15, -0.5, -0.3, 0.1, 0.0]
                    .into_iter()
                    .cycle()
                    .take(512)
                    .collect(),
            }),
            ..ndms_racks::Chain::default()
        });
    }
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "name": "Other track"},
        {"type": 1, "name": "Pad track", "instrument": {"kind": 4, "state": reference}},
    ]);
    let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    (session, track, id)
}

#[test]
fn drum_banks_mixer_chain_and_macro_preserve_pad_samples_and_undo() {
    let (mut session, track, rack) = drum_project();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    let ctx = test_context();
    load(&mut editor, &session, track);
    let before = session.rack_state(rack).unwrap();

    assert!(click(&ctx, &mut editor, &session, track, "C4").is_empty());
    let (shapes, commands) = frame(&ctx, &mut editor, &session, track, None);
    assert!(commands.is_empty());
    let high = text_position(&shapes, "High pad");
    let top = text_position(&shapes, "Top pad");
    assert!(top.y < high.y && top.x > high.x);
    assert!(find_text_position(&shapes, "Low pad").is_none());

    assert!(click(&ctx, &mut editor, &session, track, "Mixer").is_empty());
    let commands = click(&ctx, &mut editor, &session, track, "Mute chain");
    apply(&mut session, &commands);
    let state = session.rack_state(rack).unwrap();
    assert!(state.chains[1].mute);
    assert!(!state.chains[0].mute && !state.chains[2].mute);
    assert_eq!(state.chains[1].sampler, before.chains[1].sampler);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    load(&mut editor, &session, track);

    assert!(click(&ctx, &mut editor, &session, track, "Other notes").is_empty());
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    assert!(find_text_position(&shapes, "Legacy pad · D8").is_some());
    assert!(click(&ctx, &mut editor, &session, track, "Chain").is_empty());
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    assert!(find_text_position(&shapes, "Replace chain instrument").is_some());
    assert!(find_text_position(&shapes, "Add chain audio effect").is_some());

    assert!(click(&ctx, &mut editor, &session, track, "Macro").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Macro 8").is_empty());
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    assert!(find_text_position(&shapes, "Map macro").is_some());
}

#[test]
fn f1933_a_pads_menu_opens_with_its_name_and_ends_with_the_red_remove() {
    let (session, track, rack) = drum_project();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    let ctx = test_context();
    load(&mut editor, &session, track);
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let pad = text_position(&shapes, "Low pad");
    let mut events = vec![egui::Event::PointerMoved(pad)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos: pad,
        pressed,
        button: egui::PointerButton::Secondary,
        modifiers: egui::Modifiers::NONE,
    }));
    crate::devices_editor::tests::frame_with_events(&ctx, &mut editor, &session, track, events);
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let rows = [
        "Pad",
        "Rename pad",
        "Choke group",
        "Open chain",
        "Remove pad",
    ];
    for pair in rows.windows(2) {
        let [above, below] = [pair[0], pair[1]].map(|row| text_position(&shapes, row).y);
        assert!(above < below, "{pair:?}");
    }
    let ink = shapes.iter().rev().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text() == "Remove pad" => {
            Some(text.galley.job.sections[0].format.color)
        }
        _ => None,
    });
    assert_eq!(ink, Some(crate::theme::color(crate::theme::DANGER)));
}

#[test]
fn f1933_a_chains_menu_renames_duplicates_and_deletes_it() {
    use crate::devices_editor::tests::frame_with_events;

    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    let ctx = test_context();
    let open = |editor: &mut DeviceEditor, session: &ProjectSession, chain: &str| {
        load(editor, session, track);
        let (shapes, _) = frame(&ctx, editor, session, track, None);
        let pos = text_position(&shapes, chain);
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        }));
        frame_with_events(&ctx, editor, session, track, events);
        frame(&ctx, editor, session, track, None).0
    };
    let shapes = open(&mut editor, &session, "Chain 1");
    assert!(find_text_position(&shapes, "Rename").is_some());
    assert!(find_text_position(&shapes, "Delete chain").is_none());
    let edits = click(&ctx, &mut editor, &session, track, "Duplicate");
    assert!(
        matches!(
            edits[..],
            [Command::DuplicateRackChain {
                chain: 0,
                index: 1,
                ..
            }]
        ),
        "{edits:?}"
    );
    apply(&mut session, &edits);
    let names = [(0, "Lead"), (1, "Pad")];
    let names = names.map(|(chain, name)| {
        edit(RackEdit::SetChainName {
            chain,
            name: name.into(),
        })
    });
    apply(&mut session, &names);

    let shapes = open(&mut editor, &session, "Pad");
    let rows = ["Chain 2", "Rename", "Duplicate", "Paste", "Delete chain"];
    for pair in rows.windows(2) {
        let [above, below] = [pair[0], pair[1]].map(|row| text_position(&shapes, row).y);
        assert!(above < below, "{pair:?}");
    }
    assert!(click(&ctx, &mut editor, &session, track, "Rename").is_empty());
    let (mut shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    // The field is painted over the chain's own row.
    shapes.reverse();
    let field = text_position(&shapes, "Pad");
    frame(&ctx, &mut editor, &session, track, Some(field));
    let enter = [true, false].map(|pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    let typed = vec![egui::Event::Text("Low ".into())];
    frame_with_events(&ctx, &mut editor, &session, track, typed);
    let (_, edits) = frame_with_events(&ctx, &mut editor, &session, track, enter.into());
    apply(&mut session, &edits);
    let name = |session: &ProjectSession| session.rack_state(rack).unwrap().chains[1].name.clone();
    assert!(name(&session).contains("Low "), "{}", name(&session));

    open(&mut editor, &session, "Lead");
    assert!(click(&ctx, &mut editor, &session, track, "Delete chain").is_empty());
    let edits = click(&ctx, &mut editor, &session, track, "Confirm remove");
    apply(&mut session, &edits);
    let chains = session.rack_state(rack).unwrap().chains;
    assert_eq!(chains.len(), 1);
    assert!(chains[0].name.contains("Low "));
}

#[test]
fn drum_pointer_audition_releases_when_hidden_or_focus_is_lost() {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

    let (mut session, track, rack) = drum_project();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    let ctx = test_context();
    load(&mut editor, &session, track);
    let mut paint = |session: &ProjectSession, events, visible| {
        let mut audition = None;
        let mut commands = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 840.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                if visible {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, session, Some(track), &mut commands)
                    });
                }
                audition = take_drum_audition(ctx, session).or(audition);
            },
        );
        assert!(commands.is_empty());
        (output.shapes, audition)
    };
    let (shapes, _) = paint(&session, vec![], true);
    let at = text_position(&shapes, "Low pad");
    let pointer = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };

    assert_eq!(
        paint(&session, vec![Event::PointerMoved(at), pointer(true)], true).1,
        Some((1, 36))
    );
    assert_eq!(paint(&session, vec![], true).1, Some((1, 36)));
    assert_eq!(paint(&session, vec![], false).1, None);
    assert_eq!(paint(&session, vec![], true).1, None);
    assert_eq!(paint(&session, vec![pointer(false)], true).1, None);
    assert_eq!(paint(&session, vec![pointer(true)], true).1, Some((1, 36)));
    assert_eq!(
        paint(&session, vec![Event::WindowFocused(false)], true).1,
        None
    );
    assert_eq!(paint(&session, vec![pointer(false)], true).1, None);
    assert_eq!(paint(&session, vec![pointer(true)], true).1, Some((1, 36)));

    assert_eq!(paint(&session, vec![pointer(false)], true).1, None);
    let enter = |pressed| Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    assert_eq!(paint(&session, vec![enter(true)], true).1, Some((1, 36)));
    assert_eq!(paint(&session, vec![enter(false)], true).1, None);
    assert_eq!(paint(&session, vec![pointer(true)], true).1, Some((1, 36)));

    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::SetRackGain { volume: 0.5 },
        }],
    );
    assert_eq!(paint(&session, vec![], true).1, None);
    assert_eq!(paint(&session, vec![pointer(false)], true).1, None);
}

#[test]
fn drum_waveform_playhead_uses_only_the_current_rack_observer() {
    use egui::{Pos2, RawInput, Rect, Shape};
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    fn cursor(shapes: &[egui::epaint::ClippedShape]) -> bool {
        fn matches_cursor(shape: &Shape) -> bool {
            match shape {
                Shape::LineSegment {
                    points: [start, end],
                    stroke,
                } => {
                    // PadWave.cs:20
                    stroke.color == theme::role("AccentBright")
                        && start.x == end.x
                        && (end.y - start.y - 42.0).abs() < 0.01
                }
                Shape::Vec(group) => group.iter().any(matches_cursor),
                _ => false,
            }
        }
        shapes.iter().any(|shape| matches_cursor(&shape.shape))
    }

    let (mut session, track, rack) = drum_project();
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let Stamp {
        generation,
        revision,
    } = session.stamp();
    let meters = crate::playback::DeviceMeters::observe(
        &mut renderer,
        ndms_realtime::GraphStamp {
            generation,
            revision,
        },
    )
    .unwrap()
    .unwrap();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        device_meters: Some(meters),
        ..DeviceEditor::default()
    };
    let ctx = test_context();
    let mut frame = |session: &ProjectSession| {
        load(&mut editor, session, track);
        let shapes = ctx
            .run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320.0, 840.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, session, Some(track), &mut Vec::new())
                    });
                },
            )
            .shapes;
        cursor(&shapes)
    };
    assert!(!frame(&session));

    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 1,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 36,
                velocity: ndms_midi::normalized_velocity(127),
            },
        })])
        .unwrap();
    let mut frames = [[0.0_f32; 2]; 64];
    renderer.process_live_preview(&mut frames, None);
    assert!(frames.iter().flatten().any(|frame| frame.abs() > 0.01));
    assert!(frame(&session));

    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::SetRackGain { volume: 0.5 },
        }],
    );
    assert!(!frame(&session));
}

#[test]
fn factory_kits_replace_top_level_and_nested_drum_racks_in_one_undo() {
    use crate::devices_editor::factory_kits::{Jobs, pump_until_changed};

    for nested in [false, true] {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "tracks": [{"type": 1, "name": "Synthetic", "instrument": {
                        "kind": if nested { 3 } else { 4 }
                    }}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        if nested {
            apply(
                &mut session,
                &[
                    Command::EditRack {
                        rack,
                        edit: RackEdit::AddChain {
                            instrument_kind: Some(0),
                        },
                    },
                    Command::EditRack {
                        rack,
                        edit: RackEdit::AddChain {
                            instrument_kind: Some(4),
                        },
                    },
                ],
            );
        }
        let before = session.rack_state(rack).unwrap();
        let baseline = session.stamp();
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..Default::default()
        };
        let ctx = test_context();
        load(&mut editor, &session, track);
        let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
            let (shapes, edits) = frame_at_height(&ctx, editor, session, track, None, 900.0);
            assert!(edits.is_empty());
            let position = text_position(&shapes, label);
            assert!(
                frame_at_height(&ctx, editor, session, track, Some(position), 900.0)
                    .1
                    .is_empty()
            );
        };
        if nested {
            click(&mut editor, &session, "Chain 2");
            click(&mut editor, &session, "Drum Rack");
        }
        click(&mut editor, &session, "Factory kit");
        click(&mut editor, &session, "Kompakt");
        assert_eq!(session.stamp(), baseline);
        pump_until_changed(&mut Jobs::default(), &ctx, &mut session);
        assert_eq!(session.stamp().revision, baseline.revision + 1);
        assert_eq!(
            session.device_id(track, DeviceKind::Instrument, 0),
            Some(rack)
        );
        let after = session.rack_state(rack).unwrap();
        let drum = if nested {
            assert_eq!(after.chains[0], before.chains[0]);
            after.chains[1].instrument.payload.rack().unwrap()
        } else {
            &after
        };
        assert_eq!(
            drum.chains
                .iter()
                .map(|pad| pad.trigger)
                .collect::<Vec<_>>(),
            (36..52).collect::<Vec<_>>()
        );
        assert!(drum.chains.iter().all(|pad| pad.sampler.is_some()));
        load(&mut editor, &session, track);
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 900.0);
        assert!(find_text_position(&shapes, "Kit: Kompakt").is_some());
        Renderer::prepare(session.document(), 48_000).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), after);
    }
}

#[test]
fn rack_child_header_drag_and_device_clipboard_follow_the_selected_surface() {
    use crate::devices_editor::tests::frame_with_events_at_height;

    let mut rack_state = RackState::empty(RackKind::Audio);
    rack_state.chains.extend([
        ndms_racks::Chain {
            name: "Source chain".into(),
            effects: vec![
                Child {
                    kind: 4,
                    ..Child::default()
                },
                Child {
                    kind: 2,
                    ..Child::default()
                },
            ],
            ..Default::default()
        },
        ndms_racks::Chain {
            name: "Destination chain".into(),
            ..Default::default()
        },
    ]);
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack_state.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] =
        json!([{"type":0,"devices":[{"builtinKind":5,"state":reference},{"builtinKind":3}]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..Default::default()
    };
    let paint = |editor: &mut DeviceEditor, session: &ProjectSession, events| {
        let (output, commands) =
            frame_with_events_at_height(&ctx, editor, session, track, events, 1040.0);
        (output.shapes, commands)
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Source chain").is_empty());
    let (shapes, _) = paint(&mut editor, &session, vec![]);
    let begin = text_position(&shapes, "Utility");
    let end = text_position(&shapes, "Destination chain");
    let start = vec![
        egui::Event::PointerMoved(begin),
        pointer_button(begin, true),
    ];
    let drag = vec![egui::Event::PointerMoved(begin.lerp(end, 0.35))];
    let land = vec![egui::Event::PointerMoved(end)];
    let release = vec![pointer_button(end, false)];
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };

    for events in [
        start.clone(),
        drag.clone(),
        land.clone(),
        vec![escape],
        release.clone(),
    ] {
        assert!(paint(&mut editor, &session, events).1.is_empty());
    }
    for events in [start.clone(), drag.clone(), land.clone()] {
        assert!(paint(&mut editor, &session, events).1.is_empty());
    }
    apply(
        &mut session,
        &[Command::RenameTrack {
            track,
            name: "Renamed during drag".into(),
        }],
    );
    load(&mut editor, &session, track);
    assert!(paint(&mut editor, &session, release.clone()).1.is_empty());
    assert_eq!(session.rack_state(rack).unwrap(), rack_state);

    for events in [start, drag, land] {
        assert!(paint(&mut editor, &session, events).1.is_empty());
    }
    let commands = paint(&mut editor, &session, release).1;
    assert_eq!(commands.len(), 1);
    apply(&mut session, &commands);
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].effects, rack_state.chains[0].effects[1..]);
    assert_eq!(state.chains[1].effects, rack_state.chains[0].effects[..1]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), rack_state);

    load(&mut editor, &session, track);
    let (shapes, _) = paint(&mut editor, &session, vec![]);
    let click_at = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            pointer_button(pos, true),
            pointer_button(pos, false),
        ]
    };
    let delay = text_position(&shapes, "Delay");
    assert!(paint(&mut editor, &session, click_at(delay)).1.is_empty());
    assert!(
        paint(&mut editor, &session, vec![egui::Event::Copy])
            .1
            .is_empty()
    );
    // Select the rack header again to restore its body after changing focus to a sibling card.
    let (shapes, _) = paint(&mut editor, &session, vec![]);
    let rack_header = text_position(&shapes, "Audio Effect Rack");
    assert!(
        paint(&mut editor, &session, click_at(rack_header))
            .1
            .is_empty()
    );
    load(&mut editor, &session, track);
    let (shapes, _) = paint(&mut editor, &session, vec![]);
    let empty_chain = text_position(&shapes, "Destination chain");
    assert!(
        paint(&mut editor, &session, click_at(empty_chain))
            .1
            .is_empty()
    );
    let commands = paint(
        &mut editor,
        &session,
        vec![egui::Event::Paste(String::new())],
    )
    .1;
    assert_eq!(commands.len(), 1);
    apply(&mut session, &commands);
    assert_eq!(
        session.rack_state(rack).unwrap().chains[1].effects[0].kind,
        3
    );
}

#[test]
fn f1647_rack_plugin_submenu_places_a_bypassed_effect_without_a_host() {
    use crate::browser::device_drop::Request;
    use crate::settings::plugin_visibility::Visibility;
    use ndms_plugins::{PluginDescriptor, PluginId};

    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(
                json!({"formatVersion":39, "tracks":[{"type":0,"devices":[{"builtinKind":5}]}]}),
            )
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::AddChain {
                instrument_kind: None,
            }),
            edit(RackEdit::AddChain {
                instrument_kind: None,
            }),
            edit(RackEdit::AddChild {
                chain: 1,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
            }),
        ],
    );
    let initial = session.rack_state(rack).unwrap();

    let plugin = PluginId::Vst3([23; 16]);
    let hidden = PluginId::Vst2(123);
    let catalog = [
        (plugin, "Fixture Effect", false),
        (hidden, "Hidden Effect", false),
        (PluginId::Vst3([24; 16]), "Fixture Instrument", true),
    ]
    .map(|(id, name, instrument)| PluginDescriptor {
        sidechain: None,
        id,
        name: name.into(),
        instrument,
        vendor: None,
        category: None,
        version: 1,
    });
    let visibility: Visibility =
        serde_json::from_value(json!({"disabled":[hidden.to_string()]})).unwrap();
    let ctx = test_context();
    let mut inspector = RackInspector::default();
    let mut paint = |session: &ProjectSession, plugins: &[PluginDescriptor], events| {
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let node = &tracks[0];
        let card = Card {
            id: rack,
            stage: DeviceKind::Audio,
            slot: 0,
            value: &node["devices"][0],
        };
        let stamp = session.stamp();
        inspector.loaded = Some((
            CacheKey {
                stamp,
                device: rack,
            },
            Ok(RackDetails::from_state(&session.rack_state(rack).unwrap())),
        ));
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740.0, 620.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::right("f1647-rack")
                    .exact_width(248.0)
                    .show(ctx, |ui| {
                        let mut commands = Vec::new();
                        inspector.show(
                            ui,
                            Chain {
                                session,
                                track,
                                tracks,
                                node,
                                len: 1,
                                language: Default::default(),
                            },
                            card,
                            &mut commands,
                            RackSurface {
                                dock: None,
                                meters: None,
                                plugins,
                                plugin_visibility: &visibility,
                                #[cfg(any(
                                    target_os = "macos",
                                    all(
                                        any(windows, target_os = "linux"),
                                        any(target_arch = "x86_64", target_arch = "aarch64")
                                    )
                                ))]
                                hosted: None,
                            },
                        );
                        assert!(commands.is_empty());
                    });
            },
        )
        .shapes
    };
    let clicks = |at| {
        vec![
            egui::Event::PointerMoved(at),
            pointer_button(at, true),
            pointer_button(at, false),
        ]
    };
    let shapes = paint(&session, &[], vec![]);
    let chain = text_position(&shapes, "Chain 2");
    paint(&session, &[], clicks(chain));
    let shapes = paint(&session, &[], vec![]);
    let add = text_position(&shapes, "Add chain audio effect");
    paint(&session, &[], clicks(add));
    let shapes = paint(&session, &[], vec![]);
    let menu = text_position(&shapes, "Plug-ins");
    paint(&session, &[], vec![egui::Event::PointerMoved(menu)]);
    let shapes = paint(&session, &[], vec![]);
    assert!(find_text_position(&shapes, "No approved effect plug-ins available.").is_some());
    assert!(Request::take(&ctx).is_none());

    let shapes = paint(&session, &catalog, vec![]);
    let effect = text_position(&shapes, "Fixture Effect (VST3)");
    assert!(find_text_position(&shapes, "Hidden Effect (VST2)").is_none());
    assert!(find_text_position(&shapes, "Fixture Instrument (VST3)").is_none());
    paint(&session, &catalog, clicks(effect));
    let request = Request::take(&ctx).expect("plug-in menu queues a checked placement");
    assert_eq!(request.plugin(), Some(plugin));
    let plan = request.plan(&session).unwrap();
    apply(&mut session, &plan.commands);

    let edited = session.rack_state(rack).unwrap();
    assert_eq!(edited.chains[0], initial.chains[0]);
    assert_eq!(edited.chains[1].effects[..1], initial.chains[1].effects);
    let child = &edited.chains[1].effects[1];
    assert_eq!(child.kind, -1);
    assert_eq!(child.plugin_id, plugin.to_string());
    assert!(child.bypassed);
    assert!(request.plan(&session).is_err());
    let stamp = session.stamp();
    assert!(
        session
            .apply_manual(
                stamp,
                &[edit(RackEdit::SetChildBypass {
                    chain: 1,
                    kind: DeviceKind::Audio,
                    slot: 1,
                    bypassed: false,
                })]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);

    session.undo(stamp).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), initial);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), edited);
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("hosted-effect.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(rack).unwrap(), edited);
}

#[test]
fn f0463_cross_section_clipboard_pastes_supported_sections_into_existing_rack_chain() {
    use crate::devices_editor::{clipboard, tests::frame_with_events_at_height};
    use ndms_racks::Chain;

    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        name: "Destination chain".into(),
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        midi: vec![Child {
            kind: 0,
            ..Child::default()
        }],
        effects: vec![
            Child {
                kind: 16,
                ..Child::default()
            },
            Child {
                kind: 3,
                ..Child::default()
            },
        ],
        ..Chain::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(document.with_manifest(json!({
        "formatVersion":39,
        "tracks":[
            {"type":1,"midiEffects":[{"kind":4}],"instrument":{"kind":0},
             "devices":[{"builtinKind":4,"params":[0.5],"bypassed":true}]},
            {"type":1,"instrument":{"kind":3,"state":reference},
             "automation":[{"target":2,"deviceIndex":-1,"chain":0,"slot":1,"paramIndex":0,"points":[]}],
             "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":1,"param":0}],
             "modulators":[{"id":1,"kind":0}],
             "cvLinks":[{"source":1,"device":-1,"targetKind":0,"targetChain":0,"targetSlot":1,"param":0}]}
        ]
    })).unwrap());
    let source = session.track_id(0).unwrap();
    let destination = session.track_id(1).unwrap();
    let rack = session
        .device_id(destination, DeviceKind::Instrument, 0)
        .unwrap();
    let before = session.document().manifest().clone();
    let state = session.rack_state(rack).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor::default();
    let snapshots = [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        .map(|kind| session.device_id(source, kind, 0).unwrap());
    let snapshots = session.snapshot_track_devices(snapshots).unwrap();
    clipboard::set(&ctx, session.stamp(), snapshots);
    let paint = |editor: &mut DeviceEditor, events| {
        frame_with_events_at_height(&ctx, editor, &session, destination, events, 1200.0)
    };
    let click = |editor: &mut DeviceEditor, label| {
        let (output, _) = paint(editor, vec![]);
        let pos = text_position(&output.shapes, label);
        assert!(
            paint(
                editor,
                vec![
                    egui::Event::PointerMoved(pos),
                    pointer_button(pos, true),
                    pointer_button(pos, false),
                ]
            )
            .1
            .is_empty()
        );
    };
    click(&mut editor, "Instrument Rack");
    load(&mut editor, &session, destination);
    click(&mut editor, "Destination chain");
    click(&mut editor, "EQ Three");
    let (_, commands) = paint(&mut editor, vec![egui::Event::Paste(String::new())]);
    session.apply(session.stamp(), &commands).unwrap();
    let pasted = session.rack_state(rack).unwrap();
    assert_eq!(pasted.chains[0].instrument, state.chains[0].instrument);
    assert_eq!(pasted.chains[0].midi[0], state.chains[0].midi[0]);
    assert_eq!(pasted.chains[0].midi[1].kind, 4);
    assert_eq!(pasted.chains[0].effects[1].kind, 4);
    assert!(pasted.chains[0].effects[1].bypassed);
    assert_eq!(pasted.chains[0].effects[1].params, vec![0.5]);
    let row = &session.document().manifest()["tracks"][1];
    assert_eq!(row["automation"][0]["slot"], 2);
    assert_eq!(row["nestedCcRoutes"][0]["destSlot"], 2);
    assert_eq!(row["cvLinks"][0]["targetSlot"], 2);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.rack_state(rack).unwrap(), state);
    assert!(!session.can_undo());
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[test]
fn f1669_detached_drum_card_routes_loading_controls_to_its_pad_instrument() {
    use crate::playback::hosted_loading::{Action, Status};
    use egui::accesskit::{Action as UiAction, ActionRequest, TreeUpdate};
    use ndms_plugins::PluginId;
    use ndms_racks::{Chain as RackChain, Payload};
    use ndms_session::RackHostedAddress;

    let plugin = PluginId::Vst2(42);
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(RackChain {
        instrument: Child {
            plugin_id: plugin.to_string(),
            ..Child::default()
        },
        trigger: 36,
        ..RackChain::default()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(RackChain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..RackChain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "instrument": {"kind": 3, "state": reference}}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let stamp = session
        .apply(
            session.stamp(),
            &[Command::EditNestedDrumRack {
                rack,
                outer_chain: 0,
                edit: RackEdit::ActivateHostedChild {
                    chain: 0,
                    slot: None,
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let device = session
        .rack_hosted_id(
            rack,
            RackHostedAddress {
                drum: Some(0),
                chain: 0,
                slot: None,
            },
        )
        .unwrap();

    let mut hosted = super::super::plugins::PluginInspector::default();
    hosted.rack_approved.insert(device, None);
    let mut inspector = RackInspector {
        loaded: Some((
            CacheKey {
                stamp,
                device: rack,
            },
            Ok(RackDetails::from_state(&root)),
        )),
        ..Default::default()
    };
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut time = 0.0;
    let mut paint = |hosted: &mut super::super::plugins::PluginInspector, events| {
        time += 0.5;
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let node = &tracks[0];
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 900.0),
                )),
                events,
                time: Some(time),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut commands = Vec::new();
                    inspector.show_detached_drum(
                        ui,
                        Chain {
                            session: &session,
                            track,
                            tracks,
                            node,
                            len: 1,
                            language: Default::default(),
                        },
                        Card {
                            id: rack,
                            stage: DeviceKind::Instrument,
                            slot: 0,
                            value: &node["instrument"],
                        },
                        0,
                        &mut commands,
                        RackSurface {
                            dock: None,
                            meters: None,
                            plugins: &[],
                            plugin_visibility: &Default::default(),
                            hosted: Some(hosted),
                        },
                    );
                    assert!(commands.is_empty());
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };
    let click = |tree: &TreeUpdate, label: &str| {
        let target = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label().or(node.value()) == Some(label)
                    && node.supports_action(UiAction::Click)
            })
            .unwrap_or_else(|| panic!("no click action for {label}"))
            .0;
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: UiAction::Click,
            target,
            data: None,
        })]
    };
    for label in ["Chain", &plugin.to_string()] {
        let tree = paint(&mut hosted, vec![]);
        paint(&mut hosted, click(&tree, label));
    }
    hosted
        .playback_loads
        .insert((track, device), Status::TimedOut);
    let tree = paint(&mut hosted, vec![]);
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some("Instrument is silent until it loads.")
            || node.value() == Some("Instrument is silent until it loads.")
    }));
    for label in ["Keep waiting", "Give up", "Try again"] {
        if label == "Try again" {
            hosted
                .playback_loads
                .insert((track, device), Status::Failed("Synthetic failure".into()));
        }
        let tree = paint(&mut hosted, vec![]);
        paint(&mut hosted, click(&tree, label));
        let action = hosted.playback_load_action.take().unwrap();
        assert_eq!((action.0, action.1, action.2), (stamp, track, device));
        assert!(matches!(
            (label, action.3),
            ("Keep waiting", Action::KeepWaiting)
                | ("Give up", Action::GiveUp)
                | ("Try again", Action::Retry)
        ));
    }
}

fn rack_header_document() -> (ProjectDocument, RackState) {
    let mut state = RackState::empty(RackKind::Instrument);
    let child = |kind| Child {
        kind,
        ..Default::default()
    };
    let mut arp = child(0);
    arp.params.resize(127, 0.0);
    arp.params[111] = 45.;
    arp.params[126] = 1.;
    state.chains.extend([
        ndms_racks::Chain {
            name: "First lane".into(),
            instrument: child(0),
            midi: vec![arp, child(1)],
            effects: vec![child(4), child(1)],
            ..Default::default()
        },
        ndms_racks::Chain {
            name: "Second lane".into(),
            instrument: child(0),
            midi: vec![child(2)],
            effects: vec![child(2)],
            ..Default::default()
        },
    ]);
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":reference},
         "midiEffects":[{"kind":0,"folded":true,"ccDestDevice":-1,"ccDestChain":0,"ccDestSlot":0,"ccDestParam":0,"ccDepth":0.375}],
         "nestedCcRoutes":[{"host":-1,"chain":0,"index":0,"destDevice":-1,"destChain":0,"destSlot":0,"param":0,"depth":0.625}],
         "automation":[{"target":4,"deviceIndex":-1,"chain":0,"slot":-1000,"paramIndex":111,"points":[{"beat":1,"value":42}]},
                       {"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":2,"value":0.7}]},
                       {"target":2,"deviceIndex":-1,"paramIndex":0,"points":[]}],
         "cvLinks":[{"sourceKind":1,"sourceDevice":-1,"sourceChain":0,"sourceSlot":0,"sourceParam":0,
                     "device":-1,"targetKind":0,"targetChain":0,"targetSlot":1,"param":0}]},
        {"type":0,"cvLinks":[{"sourceKind":0,"source":1,"targetTrack":0,"targetKind":0,"device":-1,"targetChain":0,"targetSlot":0,"param":0}]}]);
    (document.with_manifest(manifest).unwrap(), state)
}

#[test]
fn f0463_rack_headers_copy_arp_steps_without_moving_routes_or_automation() {
    use crate::devices_editor::tests::frame_with_events_at_height;
    let (document, state) = rack_header_document();
    let mut session = ProjectSession::new(document.clone());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..Default::default()
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "First lane").is_empty());
    let mut paint =
        |events| frame_with_events_at_height(&ctx, &mut editor, &session, track, events, 3000.);
    for label in ["Arpeggiator", "Second lane"] {
        let frame = paint(vec![]).0;
        let pos = frame
            .shapes
            .iter()
            .rev()
            .find_map(|shape| find_text_position(std::slice::from_ref(shape), label))
            .unwrap();
        assert!(
            paint(vec![
                egui::Event::PointerMoved(pos),
                pointer_button(pos, true),
                pointer_button(pos, false),
            ])
            .1
            .is_empty()
        );
        if label == "Arpeggiator" {
            assert!(paint(vec![egui::Event::Copy]).1.is_empty());
        }
    }
    let commands = paint(vec![egui::Event::Paste(String::new())]).1;
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let mut expected = state.clone();
    expected.chains[1]
        .midi
        .push(state.chains[0].midi[0].clone());
    assert_eq!(session.rack_state(rack).unwrap(), expected);
    let after = session.document().manifest().clone();
    for key in ["automation", "nestedCcRoutes", "midiEffects", "cvLinks"] {
        assert_eq!(
            after["tracks"][0][key],
            document.manifest()["tracks"][0][key]
        );
    }
    assert_eq!(after["tracks"][1], document.manifest()["tracks"][1]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), document.manifest());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Copy.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(reopened.document().manifest()["tracks"], after["tracks"]);
    let rack = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(reopened.rack_state(rack).unwrap(), expected);
}

#[test]
fn f0463_rack_headers_move_arp_and_audio_with_their_control_lanes() {
    use crate::devices_editor::tests::frame_with_events_at_height;
    let (document, state) = rack_header_document();
    for (from, to, midi, across) in [
        ("Arpeggiator", "Chord", true, false),
        ("Arpeggiator", "Second lane", true, true),
        ("Utility", "Compressor", false, false),
        ("Utility", "Second lane", false, true),
    ] {
        let mut session = ProjectSession::new(document.clone());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let ctx = test_context();
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..Default::default()
        };
        load(&mut editor, &session, track);
        assert!(click(&ctx, &mut editor, &session, track, "First lane").is_empty());
        let mut paint =
            |events| frame_with_events_at_height(&ctx, &mut editor, &session, track, events, 1720.);
        let (frame, _) = paint(vec![]);
        let start = frame
            .shapes
            .iter()
            .rev()
            .find_map(|shape| find_text_position(std::slice::from_ref(shape), from))
            .unwrap();
        let end = text_position(&frame.shapes, to) + egui::vec2(0., 4.);
        let secondary = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Secondary,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [
            vec![egui::Event::PointerMoved(start), secondary(start, true)],
            vec![egui::Event::PointerMoved(end)],
            vec![secondary(end, false)],
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
            vec![egui::Event::PointerMoved(end)],
            vec![egui::Event::PointerGone, pointer_button(end, false)],
        ] {
            assert!(paint(events).1.is_empty());
        }
        for events in [
            vec![
                egui::Event::PointerMoved(start),
                pointer_button(start, true),
            ],
            vec![egui::Event::PointerMoved(start.lerp(end, 0.4))],
            vec![egui::Event::PointerMoved(end)],
        ] {
            assert!(paint(events).1.is_empty());
        }
        let mut release = vec![pointer_button(end, false)];
        if midi {
            // Touch-up, or another mouse move batched into the release frame.
            release.push(if across {
                egui::Event::PointerGone
            } else {
                egui::Event::PointerMoved(start)
            });
        }
        let commands = paint(release).1;
        assert_eq!(commands.len(), 1, "{from} to {to}");
        session.apply(session.stamp(), &commands).unwrap();
        let after = session.document().manifest().clone();
        let moved = session.rack_state(rack).unwrap();
        let target = usize::from(across);
        let row = &after["tracks"][0];
        let cc = &row["nestedCcRoutes"][0];
        let arp_target = &row["midiEffects"][0];
        if midi {
            assert_eq!(moved.chains[target].midi[1], state.chains[0].midi[0]);
            assert_eq!(cc["chain"], target);
            assert_eq!(cc["index"], 1);
            assert_eq!(cc["destSlot"], 0);
            assert_eq!(row["automation"][0]["slot"], -1001);
            assert_eq!(row["automation"][0]["chain"], target);
            assert_eq!(row["automation"][0]["points"][0]["value"], 42);
            assert_eq!(arp_target["ccDestSlot"], 0);
        } else {
            assert_eq!(moved.chains[target].effects[1], state.chains[0].effects[0]);
            assert_eq!(cc["destChain"], target);
            assert_eq!(cc["destSlot"], 1);
            assert_eq!(cc["depth"], 0.625);
            assert_eq!(arp_target["ccDestChain"], target);
            assert_eq!(arp_target["ccDestSlot"], 1);
            assert_eq!(arp_target["ccDepth"], 0.375);
            assert_eq!(row["automation"][1]["slot"], 1);
            assert_eq!(row["automation"][1]["chain"], target);
            assert_eq!(row["cvLinks"][0]["sourceChain"], target);
            assert_eq!(row["cvLinks"][0]["sourceSlot"], 1);
            assert_eq!(row["cvLinks"][0]["targetSlot"], 0);
            assert_eq!(after["tracks"][1]["cvLinks"][0]["targetChain"], target);
            assert_eq!(after["tracks"][1]["cvLinks"][0]["targetSlot"], 1);
        }
        assert_eq!(
            row["automation"][2],
            document.manifest()["tracks"][0]["automation"][2]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), document.manifest());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Rack.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        assert_eq!(reopened.document().manifest()["tracks"], after["tracks"]);
        let rack = reopened
            .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(rack).unwrap(), moved);
    }
}

#[test]
fn f1621_browser_wav_drop_replaces_a_synth_pad_and_rejects_stale_or_invalid_input() {
    use crate::{
        Desktop, Workspace, browser::BrowserAudio, devices_editor::tests::frame_with_events,
    };
    let ctx = test_context();
    let mut app = Desktop::empty(None, vec![]);
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":4}}]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(doc, &ctx, false));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let change = |edit| Command::EditRack { rack, edit };
    apply(
        session,
        &[
            change(RackEdit::AddChain {
                instrument_kind: Some(6),
            }),
            change(RackEdit::SetChainTrigger { chain: 0, note: 36 }),
            change(RackEdit::SetChainPad {
                chain: 0,
                choke: Some(3),
                tune: None,
                decay: None,
            }),
            change(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
            }),
        ],
    );
    let before = session.rack_state(rack).unwrap();
    app.device_editor.selected = Some(rack);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-pulse.wav");
    let invalid = dir.path().join("invalid.wav");
    std::fs::write(&invalid, b"invalid audio").unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.5]; 256],
    }
    .write_wav(&path)
    .unwrap();
    for (source, stale, success) in [
        (&invalid, false, false),
        (&path, true, false),
        (&path, false, true),
    ] {
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let editor = &mut app.device_editor;
        load(editor, session, track);
        let (shapes, _) = frame(&ctx, editor, session, track, None);
        let to = text_position(&shapes, "Pad 36");
        let from = egui::pos2(20., 100.);
        frame_with_events(
            &ctx,
            editor,
            session,
            track,
            vec![egui::Event::PointerMoved(from), pointer_button(from, true)],
        );
        egui::DragAndDrop::set_payload(&ctx, BrowserAudio(source.to_owned()));
        frame_with_events(
            &ctx,
            editor,
            session,
            track,
            vec![egui::Event::PointerMoved(to), pointer_button(to, false)],
        );
        if stale {
            let session = &mut app.workspace.as_mut().unwrap().session;
            session
                .apply(
                    stamp,
                    &[change(RackEdit::SetChainTrigger { chain: 0, note: 40 })],
                )
                .unwrap();
        }
        app.notice = None;
        app.tick_card_job(&ctx);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while app.card_job.is_some() {
            assert!(std::time::Instant::now() < deadline);
            app.tick_card_job(&ctx);
            std::thread::yield_now();
        }
        let session = &mut app.workspace.as_mut().unwrap().session;
        if !success {
            assert!(app.notice.as_ref().is_some_and(|notice| notice.error));
            if stale {
                assert_eq!(session.rack_state(rack).unwrap().chains[0].trigger, 40);
                session.undo(session.stamp()).unwrap();
            } else {
                assert_eq!(session.stamp(), stamp);
            }
            assert_eq!(session.rack_state(rack).unwrap(), before);
            continue;
        }
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = session.rack_state(rack).unwrap();
        assert_eq!(after.chains.len(), 1);
        let pad = &after.chains[0];
        // Nota names the pad after its file (RackCardView.Drum.cs:794-797).
        assert_eq!(pad.name, "private-pulse");
        let manifest = session.document().manifest().to_string();
        assert!(!manifest.contains("private-pulse"));
        assert!(!manifest.contains(dir.path().to_str().unwrap()));
        assert_eq!(pad.effects, before.chains[0].effects);
        assert_eq!(pad.choke_group, 3);
        let sample = pad.sampler.as_ref().unwrap();
        assert_eq!((sample.root, sample.frames, sample.channels), (36, 256, 2));
        assert_eq!(&sample.samples[..2], &[0.25, -0.5]);
        assert_saved_rack(session, track, DeviceKind::Instrument, rack);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), after);
    }
}

/// NDMS keeps the name of the file out of the project, so the pad starts as "Sample 1".
/// RackCardView.Drum.cs 324 and 351 to 372 let its user name it.
#[test]
fn f1621_a_dropped_pad_keeps_its_new_name_through_undo_and_reopening() {
    use crate::{
        Desktop, Workspace, browser::BrowserAudio, devices_editor::tests::frame_with_events,
    };
    let ctx = test_context();
    let mut app = Desktop::empty(None, vec![]);
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":4}}]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(doc, &ctx, false));
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let change = |edit| Command::EditRack { rack, edit };
    apply(
        session,
        &[
            change(RackEdit::AddChain {
                instrument_kind: Some(6),
            }),
            change(RackEdit::SetChainTrigger { chain: 0, note: 36 }),
        ],
    );
    app.device_editor.selected = Some(rack);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-pulse.wav");
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.5]; 256],
    }
    .write_wav(&path)
    .unwrap();

    let session = &app.workspace.as_ref().unwrap().session;
    let editor = &mut app.device_editor;
    load(editor, session, track);
    let to = text_position(&frame(&ctx, editor, session, track, None).0, "Pad 36");
    let from = egui::pos2(20., 100.);
    let press = vec![egui::Event::PointerMoved(from), pointer_button(from, true)];
    frame_with_events(&ctx, editor, session, track, press);
    egui::DragAndDrop::set_payload(&ctx, BrowserAudio(path));
    let release = vec![egui::Event::PointerMoved(to), pointer_button(to, false)];
    frame_with_events(&ctx, editor, session, track, release);
    app.tick_card_job(&ctx);
    while app.card_job.is_some() {
        app.tick_card_job(&ctx);
        std::thread::yield_now();
    }

    let session = &mut app.workspace.as_mut().unwrap().session;
    let editor = &mut app.device_editor;
    let name = |session: &ProjectSession| session.rack_state(rack).unwrap().chains[0].name.clone();
    // Nota names a dropped pad after the file stem (RackCardView.Drum.cs:794-797).
    assert_eq!(name(session), "private-pulse");
    let dropped = session.stamp();
    load(editor, session, track);
    let at = text_position(
        &frame(&ctx, editor, session, track, None).0,
        "private-pulse",
    );
    let secondary = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: Default::default(),
    };
    let menu = vec![
        egui::Event::PointerMoved(at),
        secondary(true),
        secondary(false),
    ];
    frame_with_events(&ctx, editor, session, track, menu);
    assert!(click(&ctx, editor, session, track, "Rename pad").is_empty());
    // The field is ready for typing, with the old name selected.
    frame(&ctx, editor, session, track, None);
    let typed = vec![egui::Event::Text("Kick 重い".into())];
    assert!(
        frame_with_events(&ctx, editor, session, track, typed)
            .1
            .is_empty()
    );
    let enter = vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }];
    let commands = frame_with_events(&ctx, editor, session, track, enter).1;
    apply(session, &commands);
    assert_eq!(name(session), "Kick 重い");
    assert_eq!(session.stamp().revision, dropped.revision + 1);

    load(editor, session, track);
    let shapes = frame(&ctx, editor, session, track, None).0;
    text_position(&shapes, "Kick 重い");
    assert!(find_text_position(&shapes, "Apply name").is_none());
    assert_saved_rack(session, track, DeviceKind::Instrument, rack);
    let manifest = session.document().manifest().to_string();
    assert!(!manifest.contains("private-pulse"));
    session.undo(session.stamp()).unwrap();
    assert_eq!(name(session), "private-pulse");
    session.redo(session.stamp()).unwrap();
    assert_eq!(name(session), "Kick 重い");
}
