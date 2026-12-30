// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Key, Modifiers};

use super::{DeviceKind, Editor, device, key, project};
use crate::custom_devices::Review;

impl Editor {
    fn patch_click(&mut self, label: &str) {
        let update = self
            .run_frame(vec![], vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        let target = update
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| {
                panic!(
                    "missing {label}: {:?}",
                    update
                        .nodes
                        .iter()
                        .filter_map(|(_, node)| node.label().or(node.value()))
                        .collect::<Vec<_>>()
                )
            })
            .0;
        self.frame(vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Focus,
                target,
                data: None,
            },
        )]);
        self.frame(vec![]);
        self.frame(vec![]);
        let bounds = self
            .run_frame(vec![], vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(id, _)| *id == target)
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let point = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 / 2.0,
            (bounds.y0 + bounds.y1) as f32 / 2.0,
        );
        assert!(
            (930.0..1200.0).contains(&point.x) && (0.0..2400.0).contains(&point.y),
            "{label}: {point:?}"
        );
        self.click_at(point);
    }
}

#[test]
fn f2379_patch_edited_on_the_card_changes_audio_after_approval_and_reopening() {
    let folder = tempfile::tempdir().unwrap();
    let original = folder.path().join("Before.nota");
    project(&original);
    let mut editor = Editor::open(&original);
    editor.ctx.enable_accesskit();
    editor
        .ctx
        .style_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
    editor.click("Custom Instrument");
    editor.click("Inspect saved source");
    editor.click("Approve this version");
    editor.frame(vec![]);
    let dry = editor.render();
    assert!(dry[0][0] > 0.);
    let before = editor.session().stamp();
    let stage = DeviceKind::Audio;
    let read = |e: &Editor| {
        Review::read(e.session(), device(e.session(), stage))
            .unwrap()
            .source
            .clone()
    };
    editor.click("Custom Audio Effect");
    editor.click("Inspect saved source");
    editor.click("Edit source");
    editor.click("Start a patch");
    editor.click("Add box");
    editor.patch_click("Find a box to add");
    editor.frame(vec![Event::Text("audio.gain".into())]);
    editor.patch_click("Add Gain");
    editor.patch_click("gain1.amount value");
    editor.replace_text("0.25");
    editor.frame(vec![key(Key::Enter, Modifiers::NONE)]);
    editor.patch_click("out.in input");
    editor.patch_click("gain1.in input");
    editor.patch_click("gain1.out output");
    editor.patch_click("out.in input");
    editor.patch_click("Validate draft");
    assert_eq!(editor.session().stamp(), before);
    assert_eq!(editor.render(), dry);
    editor.patch_click("Save source");
    editor.frame(vec![]);
    assert_eq!(editor.session().stamp().revision, before.revision + 1);
    let patch = read(&editor);
    let document: serde_json::Value = serde_json::from_str(&patch).unwrap();
    assert_eq!(document["blocks"][2]["params"]["amount"], 0.25);
    assert_eq!(document["wires"][1]["from"], "gain1.out");
    assert!(!editor.approved(stage, 0));
    assert_eq!(editor.render(), dry);
    editor.app.dispatch(crate::Action::Undo, &editor.ctx);
    assert_eq!(read(&editor), super::super::EFFECT);
    editor.app.dispatch(crate::Action::Redo, &editor.ctx);
    assert_eq!(read(&editor), patch);
    assert!(!editor.approved(stage, 0));
    let saved = folder.path().join("Edited.nota");
    assert!(editor.app.save_to(&editor.ctx, &saved, false));

    let mut reopened = Editor::open(&saved);
    assert_eq!(read(&reopened), patch);
    assert!(!reopened.approved(stage, 0));
    reopened.click("Custom Instrument");
    reopened.click("Inspect saved source");
    reopened.click("Approve this version");
    reopened.frame(vec![]);
    assert_eq!(reopened.render(), dry);
    reopened.click("Custom Audio Effect");
    reopened.click("Inspect saved source");
    reopened.click("Approve this version");
    reopened.frame(vec![]);
    let wet = reopened.render();
    for (input, output) in dry.iter().zip(wet) {
        for (sample, actual) in input.iter().zip(output) {
            assert!((actual - sample * 0.25).abs() < 1e-6);
        }
    }
    reopened.click("Edit source");
    reopened.click("Convert to code");
    reopened.click("Validate draft");
    reopened.click("Save source");
    reopened.frame(vec![]);
    assert!(read(&reopened).contains("export default device("));
    assert!(!reopened.approved(stage, 0));
    assert_eq!(reopened.render(), dry);
    reopened.click("Inspect saved source");
    reopened.click("Approve this version");
    reopened.frame(vec![]);
    assert_eq!(reopened.render(), wet);
}

#[test]
fn f2379_midi_and_instrument_patches_render_only_after_the_saved_source_is_approved() {
    for (stage, label, field, value) in [
        (
            DeviceKind::Midi,
            "Custom MIDI Effect",
            "out.pitch value",
            "78",
        ),
        (
            DeviceKind::Instrument,
            "Custom Instrument",
            "Patch voices",
            "16",
        ),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let original = folder.path().join("Before.nota");
        project(&original);
        let mut editor = Editor::open(&original);
        editor.ctx.enable_accesskit();
        editor
            .ctx
            .style_mut(|style| style.scroll_animation = egui::style::ScrollAnimation::none());
        editor.click(label);
        editor.click("Inspect saved source");
        editor.click("Edit source");
        editor.click("Start a patch");
        if stage == DeviceKind::Midi {
            editor.patch_click("Select out");
        }
        editor.patch_click(field);
        editor.replace_text(value);
        editor.frame(vec![key(Key::Enter, Modifiers::NONE)]);
        editor.patch_click("Validate draft");
        editor.patch_click("Save source");
        editor.frame(vec![]);
        let saved = folder.path().join("Edited.nota");
        assert!(editor.app.save_to(&editor.ctx, &saved, false));

        let mut reopened = Editor::open(&saved);
        let review = Review::read(reopened.session(), device(reopened.session(), stage)).unwrap();
        let graph: serde_json::Value = serde_json::from_str(&review.source).unwrap();
        if stage == DeviceKind::Midi {
            assert_eq!(graph["blocks"][1]["params"]["pitch"], 78.0);
            reopened.click("Custom Instrument");
            reopened.click("Inspect saved source");
            reopened.click("Approve this version");
            reopened.frame(vec![]);
        } else {
            assert_eq!(graph["voices"], 16);
        }
        assert!(!reopened.approved(stage, 0));
        let before = reopened.render();
        reopened.click(label);
        reopened.click("Inspect saved source");
        reopened.click("Approve this version");
        reopened.frame(vec![]);
        let after = reopened.render();
        assert!(after.iter().flatten().all(|s| s.is_finite()));
        assert!(after.iter().flatten().any(|s| s.abs() > 1e-5));
        if stage == DeviceKind::Midi {
            // This synthetic instrument reports the incoming note pitch as amplitude.
            assert!(before[0][0] > 0.);
            for (dry, wet) in before.iter().flatten().zip(after.iter().flatten()) {
                assert!((wet - dry * 78.0 / 60.0).abs() < 1e-6);
            }
        } else {
            assert_eq!(before, [[0.0; 2]; 128]);
        }
    }
}
