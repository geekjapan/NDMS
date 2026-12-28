// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn f0641_clip_scope_keeps_tool_and_preview_actions_reachable_in_the_dock() {
    fn pointer_control(ui: &mut DesktopWindows, label: &str, modifiers: Modifiers) {
        let nodes = &ui
            .root
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let node = nodes
            .iter()
            .find(|(_, node)| node.label().or(node.value()).map(str::trim_end) == Some(label))
            .map(|(_, node)| node)
            .unwrap_or_else(|| {
                panic!(
                    "missing {label:?}: {:?}",
                    nodes
                        .iter()
                        .filter_map(|(_, node)| node.label().or(node.value()))
                        .collect::<Vec<_>>()
                )
            });
        let bounds = node.bounds().unwrap();
        let bounds_center = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        );
        let pos = ui
            .root
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    let center = text.visual_bounding_rect().center();
                    shape.clip_rect.contains(center).then_some(center)
                }
                _ => None,
            })
            .min_by(|a, b| {
                a.distance(bounds_center)
                    .total_cmp(&b.distance(bounds_center))
            })
            .unwrap_or(bounds_center);
        let pos = if node.role() == egui::accesskit::Role::CheckBox {
            egui::pos2(bounds.x0 as f32 + 8.0, bounds_center.y)
        } else {
            pos
        };
        assert!(
            (0.0..1440.0).contains(&pos.x) && (0.0..1000.0).contains(&pos.y),
            "{label} is outside the viewport at {pos}"
        );
        for pressed in [true, false] {
            let mut input = raw(
                ROOT,
                true,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
            );
            input.modifiers = modifiers;
            ui.frame(input);
        }
        ui.idle(ROOT);
        ui.idle(ROOT);
    }

    fn painted_in_clip(output: &FullOutput, label: &str) -> bool {
        output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Text(text)
                if text.galley.text() == label
                    && shape.clip_rect.contains(text.visual_bounding_rect().center()))
        })
    }

    fn notes(ui: &DesktopWindows, clip: usize) -> &serde_json::Value {
        &ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiClips"][clip]["notes"]
    }

    for (height, mixer, in_menu) in [
        (178.0, true, true),
        (720.0, true, true),
        (720.0, false, false),
    ] {
        let mut ui = DesktopWindows::new();
        ui.ctx.style_mut(|style| style.animation_time = 0.0);
        let document = ndms_project::ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        let notes_at = |root| {
            (0..6)
                .map(|index| {
                    serde_json::json!({
                        "pitch": root + index, "start": 0.5 + f64::from(index) * 0.5,
                        "length": 0.25, "velocity": 0.8
                    })
                })
                .collect::<Vec<_>>()
        };
        manifest["tracks"] = serde_json::json!([{
            "type": 1, "name": "Keys", "midiClips": [
                {"name": "Opening", "startBeat": 0, "lengthBeats": 4, "notes": notes_at(60)},
                {"name": "Ending", "startBeat": 4, "lengthBeats": 4, "notes": notes_at(67)}
            ]
        }]);
        ui.app
            .replace(document.with_manifest(manifest).unwrap(), &ui.ctx);
        ui.app.settings.current.dock_sizes.clip = Some(height);
        ui.app.show_mixer = mixer;
        ui.app.settings.current.open_detail_on_select = false;
        ui.app.editor_visible = false;
        ui.idle(ROOT);
        pointer_control(&mut ui, "Opening", Modifiers::NONE);
        pointer_control(&mut ui, "Ending", Modifiers::SHIFT);
        ui.app.editor_visible = true;
        ui.idle(ROOT);
        let editor = &ui.app.workspace.as_ref().unwrap().editor;
        assert!(
            editor.tool_clips.is_empty(),
            "selection alone opens ghost notes"
        );
        ui.app.show_selection_detail(
            crate::arrangement::SelectionDetail::OpenSelectedMidi,
            &ui.ctx,
        );
        ui.idle(ROOT);
        ui.click(ROOT, "Generate");

        let overflow = !painted_in_clip(&ui.root, "Clip scope");
        assert_eq!(overflow, in_menu);
        if overflow {
            pointer_control(&mut ui, "More…", Modifiers::NONE);
        }
        pointer_control(&mut ui, "Clip scope", Modifiers::NONE);
        pointer_control(&mut ui, "G4 · beat 0.500", Modifiers::NONE);
        assert_eq!(
            control(&ui.root, "G4 · beat 0.500").1.toggled(),
            Some(Toggled::True),
            "active checkbox in {height}px dock"
        );
        pointer_control(&mut ui, "Keys · Ending · beat 4.000", Modifiers::NONE);
        pointer_control(&mut ui, "Keys · Opening · beat 0.000", Modifiers::NONE);
        pointer_control(&mut ui, "Keys · Opening · beat 0.000", Modifiers::NONE);
        pointer_control(&mut ui, "C4 · beat 0.500", Modifiers::NONE);
        assert_eq!(
            control(&ui.root, "C4 · beat 0.500").1.toggled(),
            Some(Toggled::True),
            "other clip checkbox in {height}px dock"
        );
        if overflow {
            pointer_control(&mut ui, "More…", Modifiers::NONE);
        }
        for label in ["Choose tool", "Apply", "Cancel"] {
            assert!(
                painted_in_clip(&ui.root, label),
                "{label} clipped in {height}px dock"
            );
        }

        let before = [notes(&ui, 0).clone(), notes(&ui, 1).clone()];
        pointer_control(&mut ui, "Transforms", Modifiers::NONE);
        pointer_control(&mut ui, "Choose tool", Modifiers::NONE);
        ui.click(ROOT, "Span");
        assert_eq!(notes(&ui, 1), &before[1]);
        let workspace = ui.app.workspace.as_ref().unwrap();
        let preview = workspace.editor.piano_preview(workspace.session.stamp());
        assert_eq!(
            preview.map(|(_, commands)| commands.len()),
            Some(2),
            "selected note scopes in {height}px dock"
        );
        pointer_control(&mut ui, "Apply", Modifiers::NONE);
        assert_eq!(notes(&ui, 0)[0]["length"], 3.5, "Apply in {height}px dock");
        assert_eq!(notes(&ui, 1)[0]["length"], 3.5);
        assert_eq!(notes(&ui, 1)[1], before[1][1]);
        ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
        assert_eq!(notes(&ui, 0), &before[0]);
        assert_eq!(notes(&ui, 1), &before[1]);
        pointer_control(&mut ui, "Cancel", Modifiers::NONE);
        assert_eq!(notes(&ui, 0), &before[0]);
        assert_eq!(notes(&ui, 1), &before[1]);
    }
}
