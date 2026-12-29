// SPDX-License-Identifier: AGPL-3.0-only

//! The bottom panel in its own window: `DetailWindow.cs` and `MainWindow.DetailWindow.cs` 59-103.

use super::*;

const POP_OUT: &str = "Open detail in its own window";
const TOGGLE: &str = "Devices";
const NO_TRACK: &str = "Select a track to edit its devices.";

impl DesktopWindows {
    fn with_tracks(tracks: serde_json::Value, master: serde_json::Value) -> Self {
        let mut ui = Self::new();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "bpm": 120.0, "tracks": tracks, "master": master,
            }))
            .unwrap();
        ui.app.replace(doc, &ui.ctx);
        ui.app.show_mixer = false;
        ui
    }

    fn keys() -> Self {
        Self::with_tracks(
            serde_json::json!([{
                "type": 1, "name": "Keys", "instrument": {"kind": 0},
                "midiClips": [{"startBeat": 0, "lengthBeats": 8, "notes": []}]
            }]),
            serde_json::json!({"devices": [{"builtinKind": 4}]}),
        )
    }

    fn open_clip_tab(&mut self) {
        self.idle(ROOT);
        self.click(ROOT, "MIDI clip");
        self.click(ROOT, "Open clip editor");
    }

    fn floating(&self) -> bool {
        self.app.workspace.as_ref().unwrap().editor.is_floating()
    }
}

#[test]
fn f2003_opening_the_window_leaves_the_devices_setting_alone() {
    for clip in [false, true] {
        let mut ui = DesktopWindows::keys();
        ui.app.settings.current.detached_clip_show_devices = false;
        if clip {
            ui.open_clip_tab();
        }
        ui.app.show_devices_detail();
        ui.idle(ROOT);
        ui.click(ROOT, POP_OUT);
        assert!(ui.floating());
        assert!(!ui.app.settings.current.detached_clip_show_devices);
        let shown = ui.inspect(clip_id(), |out| control(out, TOGGLE).1.toggled());
        assert_eq!(shown, Some(Toggled::False), "clip: {clip}");
    }
}

#[test]
fn f2003_the_window_docks_on_the_devices_tab() {
    // DockDetail runs for the button, the command and the window's own close button.
    for route in ["button", "command", "close"] {
        let mut ui = DesktopWindows::keys();
        ui.open_clip_tab();
        assert!(ui.app.editor_visible);
        ui.click(ROOT, "Float");
        assert!(ui.floating());
        match route {
            "button" => ui.control(clip_id(), "Dock clip editor", AccessAction::Click, None),
            "command" => {
                let ctx = ui.ctx.clone();
                ui.app
                    .dispatch(Action::WindowCommand(Shortcut::PopOutDetail), &ctx);
            }
            _ => {
                let mut close = raw(clip_id(), true, vec![]);
                close
                    .viewports
                    .get_mut(&clip_id())
                    .unwrap()
                    .events
                    .push(ViewportEvent::Close);
                ui.frame(close);
            }
        }
        ui.idle(ROOT);
        assert!(!ui.floating(), "{route}");
        assert!(ui.app.devices_detail_visible, "{route}");
        assert!(!ui.app.editor_visible, "{route}");
        // The clip stays one click away.
        ui.click(ROOT, "Clip");
        assert!(ui.app.editor_visible);
    }
}

#[test]
fn f2003_the_window_shows_the_chain_of_the_master() {
    let mut ui = DesktopWindows::keys();
    ui.open_clip_tab();
    ui.click(ROOT, "Float");
    let ctx = ui.ctx.clone();
    let generation = ui
        .app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .stamp()
        .generation;
    ui.app.dispatch(Action::SelectMixerMaster(generation), &ctx);
    ui.idle(clip_id());
    ui.inspect(clip_id(), |out| {
        assert!(!text_is_painted(out, NO_TRACK));
        assert!(text_is_painted(out, "Master · Audio Effects"));
    });
}

#[test]
fn f2003_the_panel_leaves_for_its_window_during_a_take() {
    let mut ui = DesktopWindows::keys();
    ui.open_clip_tab();
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
    let pending = ui.app.recording.test_pending_slot(stamp, track, 0);
    ui.idle(ROOT);
    assert!(ui.app.recording.capturing());
    assert!(!control(&ui.root, POP_OUT).1.is_disabled());
    ui.click(ROOT, POP_OUT);
    assert!(ui.floating());
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
    drop(pending);
}

#[test]
fn f2003_the_window_opens_at_the_pinned_size_with_a_fixed_chain() {
    let mut ui = DesktopWindows::keys();
    ui.open_clip_tab();
    ui.click(ROOT, "Float");
    let builder = &ui.root.viewport_output[&clip_id()].builder;
    assert_eq!(builder.inner_size, Some(vec2(900., 760.)));
    assert_eq!(builder.min_inner_size, Some(vec2(520., 400.)));
    // The chain keeps two insets and one card (DeviceChainView.Xl.cs 112-115); the clip has
    // the rest of the window.
    for height in [760., 1000.] {
        let mut sized = raw(clip_id(), true, vec![]);
        sized.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900., height)));
        ui.frame(sized);
        let split = ui.inspect(clip_id(), |out| {
            out.shapes
                .iter()
                .filter_map(|shape| match shape.shape {
                    Shape::LineSegment { points: [a, b], .. } if a.y == b.y && b.x - a.x > 880. => {
                        Some(a.y)
                    }
                    _ => None,
                })
                .fold(0., f32::max)
        });
        let bottom = height - ui.ctx.style().spacing.window_margin.bottom as f32;
        assert!((bottom - split - 272.).abs() < 9., "{height}: {split}");
    }
}
