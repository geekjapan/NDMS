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

    fn edit_name(&mut self, expected: &str, replacement: &str) {
        let frame = self.frame();
        let (id, field) = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::TextInput && node.value() == Some(expected)
            })
            .unwrap_or_else(|| panic!("Missing track name input {expected:?}"));
        assert!(!field.is_disabled());
        desktop_frame(
            &self.ctx,
            &mut self.app,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: *id,
                    data: None,
                },
            )],
        );
        desktop_frame(
            &self.ctx,
            &mut self.app,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                key(egui::Key::Backspace, egui::Modifiers::NONE),
                egui::Event::Text(replacement.into()),
            ],
        );
    }

    fn press(&mut self, button: egui::Key) {
        desktop_frame(
            &self.ctx,
            &mut self.app,
            vec![key(button, egui::Modifiers::NONE)],
        );
    }
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn inspector_name_commits_on_enter_or_blur_and_esc_restores_the_owner() {
    let mut ui = Inspector::open(document(json!([
        {"type":0,"name":"Lead","extra":"keep"}, {"type":0,"name":"Bus"}
    ])));
    ui.click("Lead");
    let original = ui.manifest().clone();
    ui.edit_name("Lead", "  Test A  ");
    assert_eq!(ui.manifest(), &original);
    ui.press(egui::Key::Enter);
    assert_eq!(ui.manifest()["tracks"][0]["name"], "Test A");
    ui.edit_name("Test A", "discard");
    ui.press(egui::Key::Escape);
    ui.edit_name("Test A", "Test B");
    ui.click("Bus");
    assert_eq!(ui.manifest()["tracks"][0]["name"], "Test B");
    assert_eq!(ui.manifest()["tracks"][1], original["tracks"][1]);
    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest()["tracks"][0]["name"], "Test A");
    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &original);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn inspector_name_respects_stale_edits_and_leaving_the_tab() {
    let mut ui = Inspector::open(document(json!([{"type":0,"name":"  Manual  "}])));
    ui.click("  Manual  ");
    ui.edit_name("  Manual  ", "stale");
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    ui.app.dispatch(
        crate::Action::PanelCommands(
            session.stamp(),
            vec![Command::RenameTrack {
                track,
                name: "Current".into(),
            }],
        ),
        &ui.ctx,
    );
    ui.press(egui::Key::Enter);
    assert_eq!(ui.manifest()["tracks"][0]["name"], "Current");
    ui.edit_name("Current", "Button");
    ui.click("Rename");
    ui.edit_name("Button", "Tab");
    ui.click("Files");
    assert_eq!(ui.manifest()["tracks"][0]["name"], "Tab");
    for previous in ["Button", "Current", "  Manual  "] {
        ui.app.dispatch(crate::Action::Undo, &ui.ctx);
        assert_eq!(ui.manifest()["tracks"][0]["name"], previous);
    }
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn inspector_name_reset_is_automatic_across_undo_redo_and_reopen() {
    let mut ui = Inspector::open(document(json!([
        {"type":0,"name":"Original","extra":"keep"},
        {"type":1,"instrument":{"kind":6}},
        {"type":2,"name":"","returnIndex":0},
        {"type":3,"name":""}
    ])));
    ui.click("Original");
    let original = ui.manifest().clone();
    ui.edit_name("Original", "   ");
    ui.press(egui::Key::Enter);
    let mut automatic = original.clone();
    automatic["tracks"][0]["name"] = json!("");
    assert_eq!(ui.manifest(), &automatic);
    ui.edit_name("Audio 1", "");
    ui.press(egui::Key::Enter);
    ui.edit_name("Audio 1", "Audio 1");
    ui.press(egui::Key::Enter);
    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &original);
    ui.app.dispatch(crate::Action::Redo, &ui.ctx);
    assert_eq!(ui.manifest(), &automatic);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("automatic.nota");
    ui.save(&path);
    let mut reopened = Inspector::open(ProjectDocument::open(&path).unwrap());
    for title in ["Audio 1", "Nota Volt", "Return 1", "Group"] {
        reopened.click(title);
        reopened.edit_name(title, "");
        reopened.press(egui::Key::Enter);
        assert!(!reopened.app.workspace.as_ref().unwrap().session.can_undo());
    }
    assert_eq!(reopened.manifest()["tracks"], automatic["tracks"]);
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

#[test]
fn f0418_track_inspector_edits_the_shared_cue_state_and_reopens() {
    let mut ui = Inspector::open(document(json!([
        {"type":0,"name":"Lead","volume":0.7},
        {"type":2,"name":"Room","returnIndex":0}
    ])));
    ui.click("Lead");
    ui.app.view = crate::View::Modular;
    ui.click("Track inspector");
    assert!(control(&ui.frame(), "Cue Lead").is_none());

    let session = &ui.app.workspace.as_ref().unwrap().session;
    let room = session.track_id(1).unwrap();
    ui.app.dispatch(
        crate::Action::PanelCommands(
            session.stamp(),
            vec![Command::SetCue {
                track: room,
                value: true,
            }],
        ),
        &ui.ctx,
    );
    let cue = "Cue Lead";
    let frame = ui.frame();
    assert_eq!(
        control(&frame, cue).unwrap().toggled(),
        Some(egui::accesskit::Toggled::False)
    );
    ui.click(cue);
    assert_eq!(ui.manifest()["tracks"][0]["cue"], true);
    assert_eq!(ui.manifest()["tracks"][0]["volume"], 0.7);
    assert_eq!(ui.manifest()["tracks"][1]["cue"], true);
    ui.app.browser_visible = false;
    ui.app.view = crate::View::Arrangement;
    assert_eq!(
        control(&ui.frame(), cue).unwrap().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    ui.app.browser_visible = true;
    ui.app.view = crate::View::Modular;

    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(
        control(&ui.frame(), cue).unwrap().toggled(),
        Some(egui::accesskit::Toggled::False)
    );
    ui.app.dispatch(crate::Action::Redo, &ui.ctx);
    assert_eq!(
        control(&ui.frame(), cue).unwrap().toggled(),
        Some(egui::accesskit::Toggled::True)
    );

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("cue.nota");
    ui.save(&path);
    let mut reopened = Inspector::open(ProjectDocument::open(&path).unwrap());
    reopened.click("Lead");
    reopened.app.view = crate::View::Modular;
    reopened.click("Track inspector");
    assert_eq!(
        control(&reopened.frame(), cue).unwrap().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    reopened.click(cue);
    assert_eq!(reopened.manifest()["tracks"][0]["cue"], false);
    assert_eq!(reopened.manifest()["tracks"][1]["cue"], true);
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

#[test]
fn f1741_inspector_live_freeze_edit_discard_done_and_confirm_flatten() {
    let mut ui = Inspector::open(document(json!([
        {"type":1,"name":"Lead","instrument":{"kind":0},"midiClips":[
            {"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":0.5,"velocity":0.8}]}
        ]}
    ])));
    wait_for(|| {
        let ws = ui.app.workspace.as_mut().unwrap();
        if ws.assets.poll() {
            ws.refresh();
        }
        ws.assets.validation.is_some()
    });
    ui.click("Lead");
    ui.click("Live freeze");
    assert!(ui.app.freeze.is_some());
    wait_for(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
    let before = ui.manifest().clone();
    assert_eq!(before["tracks"][1]["name"], "Lead (frozen)");
    assert_eq!(before["tracks"][0]["mute"], true);
    assert!(before["tracks"][0]["instrument"].is_object());
    let first = before["tracks"][1]["audioClips"][0]["sample"].clone();
    assert!(first.is_string());

    ui.click("Lead (frozen)");
    ui.click("Edit source");
    assert_eq!(ui.manifest()["tracks"][1]["mute"], true);
    ui.click("Discard");
    assert_eq!(ui.manifest(), &before);

    ui.click("Edit source");
    {
        let ws = ui.app.workspace.as_mut().unwrap();
        let source = ws.session.track_id(0).unwrap();
        let clip = ws
            .session
            .clip_id(source, ndms_session::ClipKind::Midi, 0)
            .unwrap();
        let note = ws.session.note_id(clip, 0).unwrap();
        ws.session
            .apply(
                ws.session.stamp(),
                &[ndms_session::Command::SetNotePitch { note, pitch: 72 }],
            )
            .unwrap();
    }
    ui.app.revision_changed(&ui.ctx);
    wait_for(|| {
        let ws = ui.app.workspace.as_mut().unwrap();
        if ws.assets.poll() {
            ws.refresh();
        }
        ws.assets.validation.is_some()
    });
    ui.click("Done (re-freeze)");
    assert!(ui.app.freeze.is_some());
    wait_for(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
    assert_ne!(ui.manifest()["tracks"][1]["audioClips"][0]["sample"], first);
    assert_eq!(
        ui.manifest()["tracks"][1]["audioClips"][0]["lengthFrames"],
        before["tracks"][1]["audioClips"][0]["lengthFrames"],
    );

    ui.activate("Edit source");
    let ws = ui.app.workspace.as_mut().unwrap();
    let source = ws.session.track_id(0).unwrap();
    assert!(ws.session.live_freeze_link(source).unwrap().editing);
    let clip = ws
        .session
        .clip_id(source, ndms_session::ClipKind::Midi, 0)
        .unwrap();
    ws.session
        .apply(
            ws.session.stamp(),
            &[ndms_session::Command::DeleteClip { clip }],
        )
        .unwrap();
    ui.app.revision_changed(&ui.ctx);
    wait_for(|| {
        let ws = ui.app.workspace.as_mut().unwrap();
        if ws.assets.poll() {
            ws.refresh();
        }
        ws.assets.validation.is_some()
    });
    ui.activate("Done (re-freeze)");
    assert!(ui.app.freeze.is_some());
    wait_for(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
    let ws = ui.app.workspace.as_ref().unwrap();
    let document = ws.session.document();
    assert!(!ws.session.live_freeze_link(source).unwrap().editing);
    let old_bounce = &before["tracks"][1]["audioClips"][0];
    let new_bounce = &document.manifest()["tracks"][1]["audioClips"][0];
    assert_eq!(new_bounce["lengthFrames"], old_bounce["lengthFrames"]);
    let sample = document
        .resolve_sample(new_bounce["sample"].as_str().unwrap())
        .unwrap();
    let (pcm, _) = document.resident_sample(&sample).unwrap();
    assert!(pcm.frames.iter().all(|&frame| frame == [0.0; 2]));

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("live-frozen.nota");
    ui.save(&path);
    let mut reopened = Inspector::open(ProjectDocument::open(&path).unwrap());
    reopened.click("Lead");
    let linked = reopened.manifest().clone();
    reopened.click("Flatten");
    reopened.click("Cancel");
    assert_eq!(reopened.manifest(), &linked);

    reopened.activate("Flatten");
    assert!(matches!(
        reopened.app.modal,
        Some(crate::Modal::FlattenTrack(..))
    ));
    reopened.click("Confirm flatten");
    assert_eq!(reopened.manifest()["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(reopened.manifest()["tracks"][0]["name"], "Lead");
    assert!(reopened.manifest()["tracks"][0]["instrument"].is_null());
    let ws = reopened.app.workspace.as_mut().unwrap();
    ws.session.undo(ws.session.stamp()).unwrap();
    assert_eq!(reopened.manifest(), &linked);
}

#[test]
fn f1741_inspector_arm_replaces_the_previous_set_in_one_edit() {
    let mut ui = Inspector::open(document(json!([
        {"type":0,"name":"Old","armed":true},
        {"type":3,"name":"Pair","editLink":true},
        {"type":1,"name":"First","groupId":1},
        {"type":1,"name":"Second","groupId":1}
    ])));
    ui.click("First");
    let before = ui.manifest().clone();
    ui.click("Arm");
    let after = ui.manifest().clone();
    assert_ne!(after["tracks"][0]["armed"], true);
    assert_eq!(after["tracks"][2]["armed"], true);
    assert_eq!(after["tracks"][3]["armed"], true);
    ui.app.dispatch(crate::Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &before);
    ui.app.dispatch(crate::Action::Redo, &ui.ctx);
    assert_eq!(ui.manifest(), &after);
    ui.click("Arm");
    assert_ne!(ui.manifest()["tracks"][2]["armed"], true);
    assert_ne!(ui.manifest()["tracks"][3]["armed"], true);
}

#[test]
fn f1741_inspector_opens_the_track_midi_port_and_channel_editor() {
    let mut ui = Inspector::open(document(json!([{"type":1,"name":"Keys"}])));
    ui.click("Keys");
    ui.click("Ports and channels…");
    assert!(crate::midi_monitor::ports::editing(&ui.ctx));
}

#[test]
fn f1741_live_inspector_can_add_an_arm_but_cannot_edit_inputs_or_rename() {
    let mut ui = Inspector::open(document(json!([
        {"type":1,"name":"Playing","armed":true},
        {"type":1,"name":"Extra"}
    ])));
    ui.click("Extra");
    let original = ui.manifest().clone();
    let root = tempfile::tempdir().unwrap();
    ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(root.path()));
    ui.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Start),
        &ui.ctx,
    );
    assert!(ui.app.recording.accepts_live_input());
    ui.click("Arm");
    let added = ui.frame();
    let checked =
        |label| control(&added, label).unwrap().toggled() == Some(egui::accesskit::Toggled::True);
    assert!(checked("Arm"));
    assert!(checked("Arrangement arm Playing"));
    assert!(checked("Arrangement arm Extra"));
    assert!(
        control(&added, "Ports and channels…")
            .unwrap()
            .is_disabled()
    );
    assert!(control(&added, "Rename").unwrap().is_disabled());
    assert_eq!(ui.manifest(), &original);
    ui.click("Arm");
    ui.app.dispatch(
        crate::Action::Recording(crate::record::RecordingAction::Stop),
        &ui.ctx,
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while ui.app.recording.capturing() {
        ui.app.recording_tick(&ui.ctx);
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(ui.manifest(), &original);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}
