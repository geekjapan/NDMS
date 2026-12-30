// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit;
use egui::{Event, FullOutput, Modifiers, PointerButton, RawInput};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::record::{RecordingAction, RecordingState};

const PLAY_PAD: [u8; 3] = [0x99, 36, 100];
const STOP_PAD: [u8; 3] = [0x99, 37, 100];

struct Window {
    app: Desktop,
    ctx: Context,
}

impl Window {
    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1500.0, 800.0))),
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        self.ctx.run(input, |ctx| {
            let recording_after_typing = app.tick(ctx);
            app.finish_frame_input(ctx, recording_after_typing);
            let workspace = app.workspace.as_ref();
            app.midi_monitor
                .prepare_hosted_card(ctx, workspace.map(|workspace| &workspace.session));
            let mut actions = Vec::new();
            app.transport(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        })
    }

    fn midi(&mut self, packets: &[[u8; 3]]) {
        let session = &self.app.workspace.as_ref().unwrap().session;
        self.app
            .midi_monitor
            .queue_controller_for_test(session, packets);
        self.frame(vec![]);
    }

    /// Choose MIDI Learn from a button's context menu, then press and release a pad.
    fn learn(&mut self, button: &str, menu: &str, pad: [u8; 3]) {
        let output = self.frame(vec![]);
        let at = bounds(&output, button).center();
        let secondary = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(at), secondary(true)]);
        self.frame(vec![secondary(false)]);
        let output = self.frame(vec![]);
        let target = node(&output, menu).0;
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )]);
        self.frame(vec![]);
        self.midi(&[pad, [pad[0], pad[1], 0]]);
    }
}

fn node<'a>(output: &'a FullOutput, label: &str) -> (accesskit::NodeId, &'a accesskit::Node) {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn bounds(output: &FullOutput, label: &str) -> Rect {
    let rect = node(output, label).1.bounds().unwrap();
    Rect::from_min_max(
        pos2(rect.x0 as f32, rect.y0 as f32),
        pos2(rect.x1 as f32, rect.y1 as f32),
    )
}

#[test]
fn f1037_a_pad_learned_from_the_stop_button_ends_playback_and_a_take() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let recovery = tempfile::tempdir().unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.recording = RecordingState::with_recovery_root(Some(recovery.path()));
    app.show_welcome = false;
    app.settings.current.language = Language::English;
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm": 120}, "sceneCount": 2,
            "tracks": [
                {"type": 0, "volume": 0.0},
                {"type": 1, "volume": 0.0, "instrument": {"kind": 0}, "midiClips": [{
                    "startBeat": 0.0, "lengthBeats": 64.0,
                    "notes": [{"pitch": 60, "start": 0.0, "length": 1.0, "velocity": 0.5}]
                }]}
            ]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(project, &ctx, false));
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    let mut window = Window { app, ctx };
    let ctx = window.ctx.clone();
    window.midi(&[]);
    window.learn("Stop", "MIDI Learn Stop", STOP_PAD);
    window.learn("Play", "MIDI Learn Play", PLAY_PAD);

    window.app.playback.play_recording_test_clock();
    window.midi(&[STOP_PAD, [STOP_PAD[0], STOP_PAD[1], 0]]);
    assert!(!window.app.playback.playing);

    window.app.playback.play_recording_test_clock();
    window
        .app
        .recording_action(RecordingAction::ShowSession, &ctx);
    window
        .app
        .dispatch(Action::Recording(RecordingAction::Toggle), &ctx);
    assert!(window.app.recording.capturing());
    // Play would edit the transport under the take, so only Stop reaches it.
    window.midi(&[PLAY_PAD]);
    assert!(window.app.recording.capturing() && window.app.playback.playing);
    window.midi(&[STOP_PAD]);
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while window.app.recording.capturing() {
        window.app.recording_tick(&ctx);
        assert!(Instant::now() < deadline, "Stop did not end the take");
        std::thread::yield_now();
    }
}

/// MainWindow.axaml.cs:219 binds Play without asking whether the song has anything to play.
#[test]
fn f1037_play_is_learned_from_its_button_in_an_empty_song() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, vec![]);
    app.show_welcome = false;
    app.settings.current.language = Language::English;
    let mut workspace = Workspace::new(ProjectDocument::new(), &ctx, false);
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while workspace.assets.validation.is_none() {
        assert!(
            Instant::now() < deadline,
            "empty project validation timed out"
        );
        workspace.assets.poll();
        std::thread::yield_now();
    }
    // An empty song can play; a rejected arrangement still disables Play while MIDI Learn stays open.
    workspace.assets.validation = Some(Err("unsupported".into()));
    app.workspace = Some(workspace);
    let mut window = Window { app, ctx };
    window.midi(&[]);
    assert!(node(&window.frame(vec![]), "Play").1.is_disabled());
    window.learn("Play", "MIDI Learn Play", PLAY_PAD);
    assert_eq!(window.app.midi_monitor.learned_labels_for_test(), ["Play"]);
}
