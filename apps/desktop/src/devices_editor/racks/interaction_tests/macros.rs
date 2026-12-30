// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_session::{RackMappingCurve, RackMappingTarget};

#[test]
fn adding_a_target_inherits_the_macro_curve_in_one_undo_step() {
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::SetMacro {
                index: 0,
                name: None,
                value: Some(0.5),
            }),
            edit(RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::Selector,
                min: 0.0,
                max: 1.0,
            }),
            edit(RackEdit::SetMacroCurve {
                index: 0,
                curve: RackMappingCurve::Exponential,
            }),
        ],
    );
    let before = session.rack_state(rack).unwrap();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map macro"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let edits = click(&ctx, &mut editor, &session, track, "Chain 1 • Pan");
    apply(&mut session, &edits);
    let after = session.rack_state(rack).unwrap();
    assert_eq!(after.chains[0].pan, -0.5);
    assert_eq!(after.mappings[1].curve, 1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
}

#[test]
fn macro_preview_and_inverted_range_show_the_shaped_position() {
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::SetMacro {
                index: 0,
                name: None,
                value: Some(0.25),
            }),
            edit(RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::Selector,
                min: 0.8,
                max: 0.2,
            }),
        ],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Rack selector"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    for (curve, shaped) in [
        (RackMappingCurve::Linear, 0.25),
        (RackMappingCurve::Exponential, 0.0625),
        (RackMappingCurve::Logarithmic, 0.5),
        (RackMappingCurve::Smooth, 0.15625),
    ] {
        apply(
            &mut session,
            &[edit(RackEdit::SetMacroCurve { index: 0, curve })],
        );
        load(&mut editor, &session, track);
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 900.0);
        let axis = graph_axis(&shapes, "Mapping range");
        let expected = 0.8 - 0.6 * shaped;
        assert!((session.rack_state(rack).unwrap().selector - expected).abs() < 0.0001);
        let x = axis_position(axis, expected).x;
        assert!(
            shapes.iter().any(|s| match &s.shape {
                egui::Shape::LineSegment { points, .. } => {
                    points.iter().all(|p| (p.x - x).abs() < 0.1)
                        && points[0].y <= axis.center().y
                        && points[1].y >= axis.center().y
                }
                _ => false,
            }),
            "missing range marker at {expected}"
        );
        let top = graph_axis(&shapes, "Macro level").bottom();
        let plot = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Path(path)
                    if path.points.len() >= 16
                        && path.points[0].y > top
                        && path.points[0].y < axis.top() =>
                {
                    Some(&path.points)
                }
                _ => None,
            })
            .expect("curve preview");
        let first = plot[0];
        let last = *plot.last().unwrap();
        let node = egui::pos2(
            egui::lerp(first.x..=last.x, 0.25),
            egui::lerp(first.y..=last.y, shaped),
        );
        assert!(plot.iter().any(|p| p.distance(node) < 0.1));
        assert!(
            shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Circle(c) if c.center.distance(node) < 0.1)
            )
        );
    }
}

/// MacroPanel.cs ReceiverRow and RackCardView.Drum.cs DrumMacroSurface, Nota ea4778c2.
#[test]
fn drum_macro_targets_show_their_range_in_musical_units_and_drag_it() {
    use ndms_session::RackMixParameter::{Decay, Gain, Pan, Tune};
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Instrument, 4);
    let edit = |edit| Command::EditRack { rack, edit };
    let mut edits = vec![edit(RackEdit::SetMacro {
        index: 0,
        name: None,
        value: Some(0.5),
    })];
    for (parameter, min, max) in [
        (Gain, 0.0, 2.0),
        (Pan, -1.0, 0.5),
        (Tune, -12.0, 12.0),
        (Decay, 0.1, 1.0),
    ] {
        edits.push(edit(RackEdit::AddMapping {
            macro_index: 0,
            target: RackMappingTarget::ChainMix {
                chain: 0,
                parameter,
            },
            min,
            max,
        }));
    }
    apply(&mut session, &edits);
    let name = &session.rack_state(rack).unwrap().chains[0].name;
    let name = if name.is_empty() { "Chain 1" } else { name }.to_owned();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macro", "Macro 1"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    // The tune bar covers ±24 st of the ±48 st that a pad can store.
    for (title, text, mark) in [
        ("Gain", "−∞–+6\u{2009}dB", 0.5),
        ("Pan", "50L–25R", 0.375),
        ("Pad tune", "−12–+12\u{2009}st", 0.5),
        ("Pad decay", "10–100\u{2009}%", 0.55),
    ] {
        let title = format!("{name} • {title}");
        assert!(click(&ctx, &mut editor, &session, track, &title).is_empty());
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 900.0);
        let axis = graph_axis(&shapes, "Mapping range");
        assert!(axis.contains(text_position(&shapes, text)), "{title}");
        let x = axis_position(axis, mark).x;
        assert!(
            shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == theme::color(theme::AMBER)
                        && points.iter().all(|p| (p.x - x).abs() < 0.6))),
            "{title} has no mark at {mark}"
        );
        if title.ends_with("tune") {
            let edits = drag_graph(
                &ctx,
                &mut editor,
                &session,
                track,
                "Mapping range",
                0.75,
                1.0,
            );
            assert!(
                matches!(
                    edits[..],
                    [Command::EditRack {
                        edit: RackEdit::SetMapping {
                            index: 2,
                            min: Some(-12.0),
                            max: Some(24.0),
                            curve: None
                        },
                        ..
                    }]
                ),
                "{edits:?}"
            );
        }
        assert!(click(&ctx, &mut editor, &session, track, &title).is_empty());
    }
}

#[test]
fn picking_child_controls_maps_only_the_selected_instance_through_reorder_and_history() {
    use crate::devices_editor::tests::frame_with_events;
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    let add = edit(RackEdit::AddChild {
        chain: 0,
        kind: DeviceKind::Audio,
        builtin_kind: 4,
    });
    apply(
        &mut session,
        &[
            add.clone(),
            add,
            Command::SetRackDeviceParameter {
                rack,
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
                index: 0,
                value: 12.0,
            },
        ],
    );
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    let press = |editor: &mut DeviceEditor, session: &ProjectSession, text| {
        click(&ctx, editor, session, track, text)
    };
    for label in ["Macros", "Macro 1", "Map", "Chain 1"] {
        assert!(press(&mut editor, &session, label).is_empty());
    }
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let second = shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Utility" => {
                Some(t.pos + 0.5 * t.galley.size())
            }
            _ => None,
        })
        .nth(1)
        .expect("second Utility");
    assert!(
        frame(&ctx, &mut editor, &session, track, Some(second))
            .1
            .is_empty()
    );
    let before = session.rack_state(rack).unwrap();
    let pick = press(&mut editor, &session, "12.000");
    apply(&mut session, &pick);
    let mapped = session.rack_state(rack).unwrap();
    assert_eq!(mapped.mappings.len(), 1);
    let first = mapped.mappings[0];
    assert_eq!(
        (
            first.macro_index,
            first.chain,
            first.device,
            first.parameter
        ),
        (0, 0, 1, 0)
    );
    assert!((first.min + 2.4).abs() < 0.0001);
    assert_eq!(first.max, 24.0);
    assert_eq!(mapped.chains[0].effects[0], before.chains[0].effects[0]);
    assert_eq!(mapped.chains[0].effects[1].params[0], first.min);
    load(&mut editor, &session, track);
    let second_pick = press(&mut editor, &session, "Balance");
    apply(&mut session, &second_pick);
    let both = session.rack_state(rack).unwrap();
    assert_eq!(both.mappings.len(), 2);
    let second = both.mappings[1];
    assert_eq!((second.device, second.parameter), (1, 1));
    load(&mut editor, &session, track);
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let gain = text_position(&shapes, "Gain · dB");
    let (_, edits) = frame_with_events(
        &ctx,
        &mut editor,
        &session,
        track,
        vec![egui::Event::PointerMoved(gain), pointer_button(gain, true)],
    );
    assert!(edits.is_empty());
    apply(
        &mut session,
        &[Command::MoveRackChild {
            rack,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 1,
            index: 0,
        }],
    );
    load(&mut editor, &session, track);
    let (_, edits) = frame_with_events(
        &ctx,
        &mut editor,
        &session,
        track,
        vec![pointer_button(gain, false)],
    );
    assert!(edits.is_empty());
    assert!(!editor.racks.has_confirmation());
    let moved = session.rack_state(rack).unwrap();
    assert!(moved.mappings.iter().all(|m| m.device == 0));
    assert_eq!(moved.chains[0].effects[1], before.chains[0].effects[0]);
    assert_eq!(moved.chains[0].effects[0], both.chains[0].effects[1]);
    assert_saved_rack(&session, track, DeviceKind::Audio, rack);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), both);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), mapped);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    for expected in [mapped, both, moved] {
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), expected);
    }
}

#[test]
fn direct_mapping_cancel_and_confirm_keep_the_original_curve_and_range() {
    use crate::devices_editor::tests::frame_with_events;
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::AddMapping {
                macro_index: 1,
                target: RackMappingTarget::Selector,
                min: 0.9,
                max: 0.1,
            }),
            edit(RackEdit::SetMacroCurve {
                index: 1,
                curve: RackMappingCurve::Smooth,
            }),
        ],
    );
    let before = session.rack_state(rack).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in [
        "Macros",
        "Macro 1",
        "Map",
        "Rack selector",
        "Cancel",
        "Rack selector",
    ] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    assert_eq!(session.rack_state(rack).unwrap(), before);
    let confirm = click(&ctx, &mut editor, &session, track, "Confirm reassign");
    apply(&mut session, &confirm);
    let after = session.rack_state(rack).unwrap();
    let mut expected = before.clone();
    expected.mappings[0].macro_index = 0;
    assert_eq!(after, expected);
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Rack selector").is_empty());
    let remove = click(&ctx, &mut editor, &session, track, "Confirm remove");
    apply(&mut session, &remove);
    assert!(session.rack_state(rack).unwrap().mappings.is_empty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    load(&mut editor, &session, track);
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let (_, commands) = frame_with_events(&ctx, &mut editor, &session, track, vec![escape]);
    assert!(commands.is_empty());
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    text_position(&shapes, "Map");
    assert!(find_text_position(&shapes, "Done").is_none());
    assert!(click(&ctx, &mut editor, &session, track, "Map").is_empty());
    assert!(click(&ctx, &mut editor, &session, track, "Done").is_empty());
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn mapping_instrument_and_midi_controls_uses_their_raw_slots_and_survives_folding() {
    let (mut session, track, rack) = graph_rack(DeviceKind::Instrument, 3);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::SetChainInstrument {
                chain: 0,
                instrument_kind: 8,
            }),
            edit(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Midi,
                builtin_kind: 2,
            }),
        ],
    );
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map", "Chain 1", "Scale"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let transpose = click(&ctx, &mut editor, &session, track, "Transpose · semitones");
    apply(&mut session, &transpose);
    let midi = session.rack_state(rack).unwrap();
    assert_eq!(
        (midi.mappings[0].device, midi.mappings[0].parameter),
        (-1000, 2)
    );
    load(&mut editor, &session, track);
    for label in ["Scale", "Chain 1", "Chain 1", "Pendulum"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    // Pendulum names it so (PendulumSynth.cpp:91).
    let rate = click(&ctx, &mut editor, &session, track, "Motion Rate");
    apply(&mut session, &rate);
    let both = session.rack_state(rack).unwrap();
    assert_eq!(
        (both.mappings[1].device, both.mappings[1].parameter),
        (-1, 1)
    );
    assert!((both.mappings[1].min - 0.42).abs() < 0.0001);
    assert_eq!(both.mappings[1].max, 1.0);
    assert_eq!(both.chains[0].midi, midi.chains[0].midi);
    load(&mut editor, &session, track);
    for label in ["Done", "Macros", "Replace chain instrument", "Volt"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    assert!(click(&ctx, &mut editor, &session, track, "Cancel").is_empty());
    assert_eq!(session.rack_state(rack).unwrap(), both);
    for label in ["Replace chain instrument", "Volt"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let replace = click(&ctx, &mut editor, &session, track, "Confirm replace");
    apply(&mut session, &replace);
    let replaced = session.rack_state(rack).unwrap();
    assert_eq!(replaced.mappings, midi.mappings);
    assert_eq!(replaced.chains[0].instrument.kind, 6);
    assert_saved_rack(&session, track, DeviceKind::Instrument, rack);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), both);
    assert_saved_rack(&session, track, DeviceKind::Instrument, rack);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), replaced);
}

#[test]
fn mixed_curves_add_linear_targets_and_change_as_one_edit() {
    use ndms_session::RackMixParameter;
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let edit = |edit| Command::EditRack { rack, edit };
    let add = |target| {
        edit(RackEdit::AddMapping {
            macro_index: 0,
            target,
            min: 0.,
            max: 1.,
        })
    };
    apply(
        &mut session,
        &[
            add(RackMappingTarget::Selector),
            add(RackMappingTarget::ChainMix {
                chain: 0,
                parameter: RackMixParameter::Pan,
            }),
            edit(RackEdit::SetMapping {
                index: 0,
                curve: Some(RackMappingCurve::Exponential),
                min: None,
                max: None,
            }),
            edit(RackEdit::SetMapping {
                index: 1,
                curve: Some(RackMappingCurve::Smooth),
                min: None,
                max: None,
            }),
        ],
    );
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map", "Chain 1"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let gain = click(&ctx, &mut editor, &session, track, "Chain gain");
    apply(&mut session, &gain);
    let before = session.rack_state(rack).unwrap();
    assert_eq!(
        before.mappings.iter().map(|m| m.curve).collect::<Vec<_>>(),
        [1, 3, 0]
    );
    load(&mut editor, &session, track);
    for label in ["Done", "Mixed"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let change = click(&ctx, &mut editor, &session, track, "Logarithmic");
    apply(&mut session, &change);
    let after = session.rack_state(rack).unwrap();
    assert_eq!(
        after.mappings.iter().map(|m| m.curve).collect::<Vec<_>>(),
        [2, 2, 2]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), after);
    assert_saved_rack(&session, track, DeviceKind::Audio, rack);
}

#[test]
fn direct_mapping_reads_the_loop_switch_of_an_embedded_sampler() {
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(ndms_racks::Chain {
        instrument: Child {
            kind: 1,
            ..Default::default()
        },
        sampler: Some(ndms_racks::EmbeddedSample {
            root: 60,
            loop_enabled: true,
            channels: 1,
            frames: 4,
            sample_rate: 48_000.0,
            samples: vec![0.0, 0.25, -0.25, 0.0],
        }),
        ..Default::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":reference}}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map", "Chain 1", "Sampler"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 980.);
    let control = text_position(&shapes, "loopmode · normalized");
    let (_, edits) = frame_at_height(&ctx, &mut editor, &session, track, Some(control), 980.);
    apply(&mut session, &edits);
    let mapped = session.rack_state(rack).unwrap();
    let target = mapped.mappings[0];
    assert_eq!(target.parameter, 7);
    assert!(
        (target.min - 0.2).abs() < 0.0001 && (target.max - 0.8).abs() < 0.0001,
        "{target:?}"
    );
    assert_eq!(mapped.chains[0].sampler, before.chains[0].sampler);
    assert_saved_rack(&session, track, DeviceKind::Instrument, rack);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn map_mode_leaves_unapproved_hosted_children_bypassed() {
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let plugin_id = ndms_plugins::PluginId::Vst3([23; 16]);
    let title = format!("{plugin_id} · Bypassed");
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddHostedEffect {
                chain: 0,
                plugin_id,
            },
        }],
    );
    let before = session.rack_state(rack).unwrap();
    assert!(before.chains[0].effects[0].bypassed);
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in [
        "Macros",
        "Macro 1",
        "Map",
        "Chain 1",
        &title,
        "No available controls.",
        "Done",
    ] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[test]
fn direct_mapping_to_a_nested_drum_macro_preserves_the_other_slots() {
    let (mut session, track, rack) = graph_rack(DeviceKind::Instrument, 3);
    let edit = |edit| Command::EditRack { rack, edit };
    apply(
        &mut session,
        &[
            edit(RackEdit::SetChainInstrument {
                chain: 0,
                instrument_kind: 4,
            }),
            edit(RackEdit::SetMacro {
                index: 0,
                name: None,
                value: Some(0.75),
            }),
        ],
    );
    let before = session.rack_state(rack).unwrap();
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map", "Chain 1", "Drum Rack"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let edits = click(&ctx, &mut editor, &session, track, "Macro 2");
    apply(&mut session, &edits);
    let after = session.rack_state(rack).unwrap();
    let target = after.mappings[0];
    assert_eq!((target.chain, target.device, target.parameter), (0, -1, 1));
    let drum = after.chains[0].instrument.payload.rack().unwrap();
    let mut expected = before.chains[0]
        .instrument
        .payload
        .rack()
        .unwrap()
        .macro_values;
    expected[1] = 0.75 * 0.3;
    assert_eq!(drum.macro_values, expected);
    assert_saved_rack(&session, track, DeviceKind::Instrument, rack);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[test]
fn f1659_loaded_plugins_offer_their_parameters_to_the_macros_of_every_rack() {
    use crate::devices_editor::tests::frame_with_events_at_height;
    use ndms_plugins::{ParameterInfo, PluginId};
    use ndms_racks::Payload;
    use ndms_session::RackHostedAddress;

    const LOAD: &str = "Allow and load the plug-in to map its parameters.";
    let plugin = PluginId::Vst2(42);
    let external = || Child {
        plugin_id: plugin.to_string(),
        bypassed: true,
        ..Child::default()
    };
    let chain = || ndms_racks::Chain {
        instrument: external(),
        effects: vec![external()],
        ..ndms_racks::Chain::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(ndms_racks::Chain {
        name: "Pad".into(),
        trigger: 36,
        ..chain()
    });
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains.push(ndms_racks::Chain {
        name: "Direct".into(),
        ..chain()
    });
    root.chains.push(ndms_racks::Chain {
        name: "Kit".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..ndms_racks::Chain::default()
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
    let parameters: std::sync::Arc<[ParameterInfo]> = [("Cutoff", 0.0, 1.0), ("Drive", -6.0, 6.0)]
        .iter()
        .zip(70..)
        .map(|(&(name, min, max), id)| ParameterInfo {
            id,
            name: name.into(),
            min,
            max,
            default: 0.0,
        })
        .collect();

    for (drum, slot, title) in [
        (None, None, format!("Direct • {plugin} • Drive")),
        (None, Some(0), format!("Direct • {plugin} 1 • Drive")),
        (Some(1), None, format!("Pad • {plugin} • Drive")),
        (Some(1), Some(0), format!("Pad • {plugin} 1 • Drive")),
    ] {
        let ctx = test_context();
        let mut session = ProjectSession::new(doc.clone());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let send = |session: &mut ProjectSession, edit| {
            let command = match drum {
                Some(outer_chain) => Command::EditNestedDrumRack {
                    rack,
                    outer_chain,
                    edit,
                },
                None => Command::EditRack { rack, edit },
            };
            session.apply(session.stamp(), &[command]).unwrap();
        };
        send(
            &mut session,
            RackEdit::ActivateHostedChild {
                chain: 0,
                slot,
                plugin_id: plugin,
            },
        );
        let address = RackHostedAddress {
            drum,
            chain: 0,
            slot,
        };
        let device = session.rack_hosted_id(rack, address).unwrap();
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..DeviceEditor::default()
        };
        load(&mut editor, &session, track);
        if drum.is_some() {
            for label in ["Kit", "Drum Rack"] {
                assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
            }
        }
        let rack_macros = |editor: &mut DeviceEditor, session: &ProjectSession, label: &str| {
            let (shapes, _) = frame_at_height(&ctx, editor, session, track, None, 1600.0);
            let at = shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .max_by(|a, b| a.y.total_cmp(&b.y))
                .unwrap_or_else(|| panic!("missing {label}"));
            frame_at_height(&ctx, editor, session, track, Some(at), 1600.0).1
        };
        let page = if drum.is_some() { "Macro" } else { "Macros" };
        for label in [page, "Macro 1", "Map macro"] {
            assert!(rack_macros(&mut editor, &session, label).is_empty());
        }
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1600.0);
        let filter = text_position(&shapes, "Filter targets") + egui::vec2(0.0, 20.0);
        frame_at_height(&ctx, &mut editor, &session, track, Some(filter), 1600.0);
        let typed = vec![egui::Event::Text("drive".into())];
        frame_with_events_at_height(&ctx, &mut editor, &session, track, typed, 1600.0);
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1600.0);
        assert!(find_text_position(&shapes, LOAD).is_some());
        assert!(find_text_position(&shapes, &title).is_none());

        editor.plugins.rack_approved.insert(device, None);
        editor
            .plugins
            .rack_parameters
            .insert(device, parameters.clone());
        let before = session.rack_state(rack).unwrap();
        let change = rack_macros(&mut editor, &session, &title);
        session.apply(session.stamp(), &change).unwrap();
        let after = session.rack_state(rack).unwrap();
        let mapped = match drum {
            Some(outer) => after.chains[outer].instrument.payload.rack().unwrap(),
            None => &after,
        };
        let mapping = mapped.mappings[0];
        assert_eq!(
            (mapping.macro_index, mapping.chain, mapping.device),
            (0, 0, slot.map_or(-1, |slot| slot as i32))
        );
        assert_eq!((mapping.parameter, mapping.min, mapping.max), (1, -6., 6.));
        load(&mut editor, &session, track);
        assert!(rack_macros(&mut editor, &session, &title).is_empty());
        let (shapes, _) = frame_at_height(&ctx, &mut editor, &session, track, None, 1600.0);
        assert!(find_text_position(&shapes, "Mapping minimum").is_some());

        session.undo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(rack).unwrap(), after);
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("Mapped.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let track = reopened.track_id(0).unwrap();
        let rack = reopened
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        assert_eq!(reopened.rack_state(rack).unwrap(), after);
    }
}

/// Open Macro 1 of the drum rack's Macro page and click an item of its map menu.
fn map_on_pads(
    ctx: &egui::Context,
    session: &ProjectSession,
    track: TrackId,
    rack: DeviceId,
    item: &str,
) -> (DeviceEditor, Vec<Command>) {
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, session, track);
    for label in ["Macro", "Macro 1", "Map macro"] {
        assert!(click(ctx, &mut editor, session, track, label).is_empty());
    }
    let edits = click(ctx, &mut editor, session, track, item);
    (editor, edits)
}

#[test]
fn f1621_one_choice_maps_a_macro_to_every_pad_and_to_every_pad_with_an_effect() {
    // RackCardView.Drum.cs:1046-1091.
    let mut state = RackState::empty(RackKind::Drum);
    let utility = || ndms_racks::Child {
        kind: 4,
        ..Default::default()
    };
    for (trigger, name, effects) in [
        (40, "Late", vec![utility(), utility()]),
        (-1, "Loose", vec![utility()]),
        (36, "First", vec![]),
        (38, "Middle", vec![utility()]),
    ] {
        state.chains.push(ndms_racks::Chain {
            name: name.into(),
            trigger,
            effects,
            ..Default::default()
        });
    }
    state.macro_values[0] = 0.5;
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":4,"state":reference}}
        ]}))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    let mapped = |session: &ProjectSession| {
        let mut rows: Vec<_> = session
            .rack_state(rack)
            .unwrap()
            .mappings
            .iter()
            .map(|m| (m.macro_index, m.chain, m.device, m.parameter, m.min, m.max))
            .collect();
        rows.sort_by_key(|row| (row.2, row.3, row.1));
        rows
    };
    for (item, device, parameter, chains, range) in [
        ("All 3 pads • Gain", -2, 0, vec![0, 2, 3], (0.0, 1.0)),
        ("All 3 pads • Pad tune", -2, 2, vec![0, 2, 3], (-12.0, 12.0)),
        (
            "Every Utility (2 pads) • Gain",
            0,
            0,
            vec![0, 3],
            (-24.0, 24.0),
        ),
    ] {
        let ctx = test_context();
        let (_, edits) = map_on_pads(&ctx, &session, track, rack, item);
        apply(&mut session, &edits);
        let expected: Vec<_> = chains
            .iter()
            .map(|&chain| (0, chain, device, parameter, range.0, range.1))
            .collect();
        assert_eq!(mapped(&session), expected, "{item}");
        if parameter == 0 && device == -2 {
            let after = session.rack_state(rack).unwrap();
            assert_eq!(after.chains[2].gain, 0.5);
            assert_eq!(after.chains[1].gain, before.chains[1].gain);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.rack_state(rack).unwrap(),
            before,
            "one step: {item}"
        );
    }

    // A pad on this macro takes the group's range. One on another macro asks first and keeps it.
    let pad_gain = |macro_index, chain| Command::EditRack {
        rack,
        edit: RackEdit::AddMapping {
            macro_index,
            target: RackMappingTarget::ChainMix {
                chain,
                parameter: ndms_session::RackMixParameter::Gain,
            },
            min: 0.2,
            max: 0.4,
        },
    };
    apply(&mut session, &[pad_gain(0, 2)]);
    let ctx = test_context();
    let (_, edits) = map_on_pads(&ctx, &session, track, rack, "All 3 pads • Gain");
    apply(&mut session, &edits);
    let all = [0, 2, 3].map(|chain| (0, chain, -2, 0, 0.0, 1.0));
    assert_eq!(mapped(&session), all);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();

    apply(&mut session, &[pad_gain(3, 2)]);
    let stamp = session.stamp();
    let ctx = test_context();
    let (mut editor, edits) = map_on_pads(&ctx, &session, track, rack, "All 3 pads • Gain");
    assert!(edits.is_empty());
    let edits = click(&ctx, &mut editor, &session, track, "Confirm reassign");
    assert_eq!(session.stamp(), stamp);
    apply(&mut session, &edits);
    let mut kept = all;
    kept[1] = (0, 2, -2, 0, 0.2, 0.4);
    assert_eq!(mapped(&session), kept);
}

#[test]
fn f1659_the_knobs_of_a_custom_effect_can_be_mapped_before_approval() {
    // RackCardView.cs:744-764 lists them, and RackCard.Chains.cs:807-897 picks them on the card.
    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 28,
            },
        }],
    );
    let slot = session.rack_state(rack).unwrap().chains[0].effects.len() - 1;
    let title = format!("Chain 1 • Custom Audio Effect {} • gain", slot + 1);
    let before = session.rack_state(rack).unwrap();
    let expected = RackMappingTarget::Audio {
        chain: 0,
        slot,
        parameter: 0,
    };
    let mapped = |commands: &[Command]| match commands {
        [
            Command::EditRack {
                edit:
                    RackEdit::AddMapping {
                        macro_index: 0,
                        target,
                        min,
                        max,
                    },
                ..
            },
        ] => (*target, *min as f32, *max as f32),
        other => panic!("{other:?}"),
    };

    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map macro"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let edits = click(&ctx, &mut editor, &session, track, &title);
    assert_eq!(mapped(&edits), (expected, 0.0, 1.0));
    assert!(editor.poll_custom_action().is_none());
    apply(&mut session, &edits);
    let after = session.rack_state(rack).unwrap();
    assert_eq!(after.mappings.len(), 1);

    load(&mut editor, &session, track);
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    assert!(find_text_position(&shapes, &title).is_some());
    assert!(find_text_position(&shapes, "Saved target (0, 0, 0)").is_none());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);

    // On the card, a pick sweeps 30 % around the value that the knob holds.
    let ctx = test_context();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1", "Map", "Chain 1", "Custom Audio Effect"] {
        assert!(
            click(&ctx, &mut editor, &session, track, label).is_empty(),
            "{label}"
        );
    }
    let edits = click(&ctx, &mut editor, &session, track, &title);
    let (target, min, max) = mapped(&edits);
    assert_eq!((target, max), (expected, 1.0));
    assert!((min - 0.7).abs() < 1e-6, "{min}");
    assert!(editor.poll_custom_action().is_none());
}

/// RackCard.Macros.cs:95 binds MIDI Learn to the macro knob on the card itself.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[test]
fn f1037_a_macro_is_learned_from_the_rack_card() {
    for (stage, code) in [
        (DeviceKind::Audio, 5),
        (DeviceKind::Midi, 6),
        (DeviceKind::Instrument, 3),
    ] {
        let ctx = test_context();
        let (mut session, track, rack) = graph_rack(stage, code);
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..DeviceEditor::default()
        };
        load(&mut editor, &session, track);
        assert!(click(&ctx, &mut editor, &session, track, "Macros").is_empty());
        let mut monitor = crate::midi_monitor::Monitor::default();
        monitor.queue_controller_for_test(&session, &[]);
        let poll = |monitor: &mut crate::midi_monitor::Monitor, session: &ProjectSession| {
            let edits = monitor.poll(&ctx, Some(session), Some(track), true, |_, _, _, _| {});
            monitor.prepare_hosted_card(&ctx, Some(session));
            edits
        };
        poll(&mut monitor, &session);
        crate::midi_monitor::card_learn::toggle(&ctx);
        poll(&mut monitor, &session);
        assert!(click(&ctx, &mut editor, &session, track, "Macro 2").is_empty());
        poll(&mut monitor, &session);
        monitor.queue_controller_for_test(&session, &[[0xb0, 21, 0]]);
        assert!(poll(&mut monitor, &session).is_empty());
        crate::midi_monitor::card_learn::toggle(&ctx);
        poll(&mut monitor, &session);
        monitor.queue_controller_for_test(&session, &[[0xb0, 21, 0], [0xb0, 21, 127]]);
        let edits = poll(&mut monitor, &session);
        apply(&mut session, &edits);
        assert_eq!(
            session.rack_state(rack).unwrap().macro_values[1],
            1.0,
            "{stage:?} {code}"
        );
    }
}

/// Nota opens the automation write when the macro knob is grabbed, moved or not
/// (RackCard.Macros.cs:79-88, RackCardView.cs:684).
#[test]
fn f1028_pressing_a_rack_macro_keeps_the_value_it_caught() {
    use crate::devices_editor::tests::frame_with_events_at_height;
    use crate::{Action, Desktop, Workspace};
    use egui::Event;

    fn session(app: &Desktop) -> &ProjectSession {
        &app.workspace.as_ref().unwrap().session
    }

    let ctx = test_context();
    let (rack_only, ..) = graph_rack(DeviceKind::Audio, 5);
    let mut manifest = rack_only.document().manifest().clone();
    manifest["tracks"][0]["automation"] = json!([{"target":3,"deviceIndex":0,
        "pluginParamId":"macro1","points":[{"beat":0,"value":0.2},{"beat":4,"value":0.8}]}]);
    let document = rack_only.document().with_manifest(manifest).unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document, &ctx, false));
    app.playback.beat = 2.;
    let original = session(&app).document().manifest().clone();
    let track = session(&app).track_id(0).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, session(&app), track);
    for label in ["Macros", "Macro 1"] {
        assert!(click(&ctx, &mut editor, session(&app), track, label).is_empty());
    }
    let mut frame = |app: &mut Desktop, events| {
        load(&mut editor, session(app), track);
        let stamp = session(app).stamp();
        let (output, commands) =
            frame_with_events_at_height(&ctx, &mut editor, session(app), track, events, 900.);
        app.record_parameter_drags(&ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
        }
        app.finish_parameter_pointer(&ctx);
        output.shapes
    };
    let shapes = frame(&mut app, vec![]);
    // The bar jumps to a click, so press it where the saved value already is.
    assert_eq!(session(&app).rack_state(rack).unwrap().macro_values[0], 0.);
    let at = axis_position(graph_axis(&shapes, "Macro level"), 0.);
    for cancel in [true, false] {
        frame(
            &mut app,
            vec![Event::PointerMoved(at), pointer_button(at, true)],
        );
        if cancel {
            let escape = Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&mut app, vec![escape]);
        }
        frame(&mut app, vec![pointer_button(at, false)]);
        assert_eq!(session(&app).has_automation_overrides(), !cancel);
        if cancel {
            assert_eq!(session(&app).document().manifest(), &original);
        }
    }
    let caught = session(&app).rack_state(rack).unwrap().macro_values[0];
    assert!((caught - 0.5).abs() < 1e-6, "{caught}");
    // An unmoved press keeps the caught value without creating an undo step.
    assert!(!session(&app).can_undo());
}

#[test]
fn f1028_escape_on_a_rack_bar_cancels_without_committing_on_release() {
    use crate::devices_editor::tests::frame_with_events_at_height;
    use egui::Event;

    let ctx = test_context();
    let (session, track, rack, ..) = graph_rack(DeviceKind::Audio, 5);
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    for label in ["Macros", "Macro 1"] {
        assert!(click(&ctx, &mut editor, &session, track, label).is_empty());
    }
    let (output, _) = frame_with_events_at_height(&ctx, &mut editor, &session, track, vec![], 900.);
    let at = axis_position(graph_axis(&output.shapes, "Macro level"), 0.75);
    let (_, edits_press) = frame_with_events_at_height(
        &ctx,
        &mut editor,
        &session,
        track,
        vec![Event::PointerMoved(at), pointer_button(at, true)],
        900.,
    );
    assert!(edits_press.is_empty());
    let escape = Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    let (_, edits_escape) =
        frame_with_events_at_height(&ctx, &mut editor, &session, track, vec![escape], 900.);
    assert!(edits_escape.is_empty());
    let (_, edits_release) = frame_with_events_at_height(
        &ctx,
        &mut editor,
        &session,
        track,
        vec![pointer_button(at, false)],
        900.,
    );
    assert!(
        edits_release.is_empty(),
        "releasing after Escape must not commit a click value: {edits_release:?}"
    );
}
