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
