// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::playback::preview_mix;
use ndms_engine::{Renderer, StreamingPolicy};
use ndms_realtime::{AudioEndpoint, Control, GraphStamp, connect};

const GAIN: &str = "Keys gain, linear multiplier";

struct Player {
    control: Control,
    audio: AudioEndpoint,
}

fn graph(session: &ProjectSession) -> (Renderer, GraphStamp) {
    let source = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 480_000],
    };
    let renderer = Renderer::prepare_with_sources(
        &session.playback_document().unwrap(),
        48_000,
        [(0, std::sync::Arc::new(source), 0)],
        &Default::default(),
        StreamingPolicy::Memory,
        &Default::default(),
    )
    .unwrap();
    let stamp = session.stamp();
    let stamp = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    (renderer, stamp)
}

impl Player {
    fn new(session: &ProjectSession) -> Self {
        let (renderer, stamp) = graph(session);
        let (mut control, audio) = connect(renderer, stamp);
        control.play();
        Self { control, audio }
    }

    fn publish(&mut self, session: &ProjectSession) {
        let (renderer, stamp) = graph(session);
        self.control.publish(stamp, renderer).unwrap();
    }

    /// Fader gain heard after the frame's touches reach the audio thread.
    fn gain(&mut self, dock: &Dock) -> f32 {
        let touches: Vec<_> = map_mix_previews(&dock.ctx, dock.session().stamp()).collect();
        if !preview_mix(&mut self.control, dock.session(), &touches, None) {
            self.control.clear_mix_previews();
        }
        let mut block = [[0.; 2]; 128];
        for _ in 0..8 {
            self.audio.process(&mut block);
        }
        let [left, right] = block[127];
        assert_eq!(left, right);
        left / (0.25 * std::f32::consts::FRAC_1_SQRT_2)
    }
}

/// The curve holds 0.25, then steps to 1 at beat 4. The saved fader is 0.5.
fn stepped() -> ProjectDocument {
    let project = automation_ramp();
    let mut manifest = project.manifest().clone();
    let track = &mut manifest["tracks"][0];
    track["pan"] = json!(0.);
    track["audioClips"] = json!([{"sample":"unused.wav","startBeat":0,"lengthFrames":480_000}]);
    track["automation"] = json!([{"target":0,"points":[
        {"beat":0,"value":0.25},{"beat":4,"value":0.25},{"beat":4,"value":1.}]}]);
    project.with_manifest(manifest).unwrap()
}

#[track_caller]
fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1e-4, "{actual} != {expected}");
}

fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Drags the automated fader to silence and back, with the audio following.
fn hold(dock: &mut Dock, player: &mut Player) -> egui::Pos2 {
    dock.ctx.data_mut(|data| {
        data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
    });
    let start = parity_tests::point(&dock.frame(vec![]), GAIN);
    close(player.gain(dock), 0.25);
    dock.frame(vec![egui::Event::PointerMoved(start), button(start, true)]);
    dock.frame(vec![egui::Event::PointerMoved(start + vec2(0., 30.))]);
    close(player.gain(dock), 0.);
    dock.frame(vec![egui::Event::PointerMoved(start)]);
    close(player.gain(dock), 0.25);
    player.control.seek_beat(6.);
    dock.frame(vec![]);
    close(player.gain(dock), 0.25);
    start
}

#[test]
fn f1028_a_returned_fader_keeps_its_level_in_pcm_until_automation_is_reenabled() {
    let project = stepped();
    let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
    let mut player = Player::new(dock.session());
    let start = hold(&mut dock, &mut player);
    dock.frame(vec![button(start, false)]);
    player.publish(dock.session());
    close(player.gain(&dock), 0.25);

    // Stopping and starting again leaves the hand in charge.
    player.control.stop();
    close(player.gain(&dock), 0.);
    player.control.seek_beat(6.);
    player.control.play();
    close(player.gain(&dock), 0.25);

    dock.app
        .dispatch(crate::Action::ReenableAutomation, &dock.ctx);
    player.publish(dock.session());
    close(player.gain(&dock), 1.);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().document().manifest(), project.manifest());
    player.publish(dock.session());
    close(player.gain(&dock), 1.);
}

#[test]
fn f1028_escape_and_project_changes_return_the_audio_to_the_curve() {
    for replace in [false, true] {
        let project = stepped();
        let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
        let mut player = Player::new(dock.session());
        let start = hold(&mut dock, &mut player);
        if replace {
            let session = &mut dock.app.workspace.as_mut().unwrap().session;
            session.replace(project.clone());
            // The old graph may still be playing, but the old touch must not reach it.
            close(player.gain(&dock), 1.);
            player.publish(dock.session());
            // A new project starts stopped.
            close(player.gain(&dock), 0.);
            player.control.seek_beat(6.);
            player.control.play();
        } else {
            dock.frame(vec![key(egui::Key::Escape)]);
        }
        close(player.gain(&dock), 1.);
        dock.frame(vec![egui::Event::PointerMoved(start + vec2(0., 30.))]);
        close(player.gain(&dock), 1.);
        dock.frame(vec![button(start, false)]);
        close(player.gain(&dock), 1.);
        assert!(!dock.session().has_automation_overrides());
        assert!(!dock.session().can_undo());
        assert_eq!(dock.session().document().manifest(), project.manifest());
    }
}
