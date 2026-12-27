// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use serde_json::{Value, json};

use super::*;
use crate::{Desktop, Workspace};

struct Inspector {
    app: Desktop,
    ctx: Context,
}

impl Inspector {
    fn open(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, vec![]);
        app.browser_visible = true;
        app.show_inspector = false;
        app.show_mixer = false;
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let mut inspector = Self { app, ctx };
        inspector.click("Track inspector");
        inspector
    }

    fn frame(&mut self) -> egui::FullOutput {
        desktop_frame(&self.ctx, &mut self.app, vec![])
    }

    fn click(&mut self, label: &str) {
        let output = self.frame();
        let rect = control(&output, label)
            .unwrap_or_else(|| panic!("Missing control {label:?}"))
            .bounds()
            .expect("Control has bounds");
        let pos = pos2(
            ((rect.x0 + rect.x1) / 2.) as f32,
            ((rect.y0 + rect.y1) / 2.) as f32,
        );
        desktop_frame(
            &self.ctx,
            &mut self.app,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        desktop_frame(&self.ctx, &mut self.app, vec![pointer_button(pos, false)]);
    }

    fn activate(&mut self, label: &str) {
        let output = self.frame();
        let (target, _) = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing action {label:?}"));
        desktop_frame(
            &self.ctx,
            &mut self.app,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: *target,
                    data: None,
                },
            )],
        );
    }

    fn manifest(&self) -> &Value {
        self.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
    }

    fn save(&mut self, path: &Path) {
        assert!(self.app.save_to(&self.ctx, path, false));
    }
}

fn control<'a>(output: &'a egui::FullOutput, label: &str) -> Option<&'a egui::accesskit::Node> {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .or_else(|| nodes.iter().find(|(_, node)| node.value() == Some(label)))
        .map(|(_, node)| node)
}

fn document(tracks: Value) -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    document.with_manifest(manifest).unwrap()
}

fn lane_height(output: &egui::FullOutput, track: &str) -> f64 {
    control(output, &format!("{track} arrangement lane"))
        .unwrap()
        .bounds()
        .unwrap()
        .height()
}

#[test]
fn f1741_track_inspector_changes_only_the_selected_row_and_restores_height_on_reopen() {
    let mut ui = Inspector::open(document(json!([
        {"type":0,"name":"Lead"},
        {"type":0,"name":"Bus"},
        {"type":2,"name":"Room","returnIndex":0}
    ])));
    let before = ui.manifest().clone();
    ui.click("Lead");
    for (label, height) in [("Compact", 30.), ("Standard", 54.), ("Large", 128.)] {
        ui.click(label);
        let frame = ui.frame();
        assert_eq!(lane_height(&frame, "Lead"), height);
        assert_eq!(lane_height(&frame, "Bus"), 72.);
        assert_eq!(
            control(&frame, label).unwrap().toggled(),
            Some(egui::accesskit::Toggled::True)
        );
    }
    assert_eq!(ui.manifest(), &before);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());

    ui.click("Room");
    assert!(control(&ui.frame(), "Compact").is_none());

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("inspector.nota");
    ui.save(&path);
    let mut reopened = Inspector::open(ProjectDocument::open(&path).unwrap());
    reopened.click("Lead");
    let frame = reopened.frame();
    assert_eq!(lane_height(&frame, "Lead"), 128.);
    assert_eq!(lane_height(&frame, "Bus"), 72.);
    assert_eq!(
        control(&frame, "Large").unwrap().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for software freeze"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn f1741_track_inspector_gates_freeze_and_handles_cancel_freeze_and_unfreeze() {
    let mut ui = Inspector::open(document(json!([
        {"type":1,"name":"Lead","instrument":{"kind":0},"midiClips":[
            {"startBeat":1,"lengthBeats":2,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}
        ]},
        {"type":1,"name":"Other","instrument":{"kind":0}},
        {"type":1,"name":"External","instrument":{"kind":19}}
    ])));
    wait_for(|| {
        let workspace = ui.app.workspace.as_mut().unwrap();
        if workspace.assets.poll() {
            workspace.refresh();
        }
        workspace.assets.validation.is_some()
    });
    let before = ui.manifest().clone();

    ui.click("External");
    assert!(control(&ui.frame(), "Freeze track").is_none());
    ui.click("Lead");
    ui.app.playback.preparing = true;
    assert!(control(&ui.frame(), "Freeze track").unwrap().is_disabled());
    ui.click("Freeze track");
    assert!(ui.app.freeze.is_none());
    assert_eq!(ui.manifest(), &before);

    ui.app.playback.preparing = false;
    ui.click("Freeze track");
    assert!(ui.app.freeze.is_some());
    ui.frame();
    ui.activate("Cancel freeze");
    assert!(control(&ui.frame(), "Cancel freeze").unwrap().is_disabled());
    wait_for(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
    assert_eq!(ui.manifest(), &before);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "Track freeze cancelled"
    );

    ui.click("Freeze track");
    assert!(ui.app.freeze.is_some());
    wait_for(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
    assert!(ui.manifest()["tracks"][0]["frozenState"].is_string());
    assert_eq!(ui.manifest()["tracks"][1], before["tracks"][1]);

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("frozen-inspector.nota");
    ui.save(&path);
    let mut reopened = Inspector::open(ProjectDocument::open(&path).unwrap());
    assert!(reopened.manifest()["tracks"][0]["frozenState"].is_string());
    reopened.click("Lead");
    reopened.click("Unfreeze track");
    assert!(reopened.manifest()["tracks"][0]["frozenState"].is_null());
}

#[test]
fn f1741_track_inspector_uses_the_instrument_articulation_controls() {
    let map = json!({
        "format":ndms_session::articulation::FORMAT,"version":1,"id":"test-strings",
        "name":"Test strings","defaultArticulationId":1,
        "articulations":[{"id":1,"name":"Short","trigger":"momentary","noteOffsetMs":-5,"actions":[]}]
    });
    let mut ui = Inspector::open(document(json!([
        {"type":1,"name":"Lead","articulationMap":map,"midiOffsetMs":-10.},
        {"type":0,"name":"Bus"}
    ])));
    ui.click("Lead");
    assert!(control(&ui.frame(), "Edit maps…").is_some());
    let anchor = label_position(&ui.frame(), "MIDI from").unwrap();
    desktop_frame(
        &ui.ctx,
        &mut ui.app,
        vec![
            egui::Event::PointerMoved(anchor),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -320.0),
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    for _ in 0..8 {
        ui.frame();
    }
    assert!(label_position(&ui.frame(), "Test strings").is_some());
    ui.click("Test strings");
    ui.activate("None");
    assert!(ui.manifest()["tracks"][0]["articulationMap"].is_null());
    assert_eq!(ui.manifest()["tracks"][0]["midiOffsetMs"], -10.);
    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest()["tracks"][0]["articulationMap"], map);
    ui.click("Bus");
    assert!(control(&ui.frame(), "Edit maps…").is_none());
}
