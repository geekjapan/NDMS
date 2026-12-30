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
    // Returning to the value heard at the press adds no undo step
    // (Nota EngineHistory.cpp:424-439, EngineAutomation.cpp:108-152).
    assert!(!dock.session().can_undo());
    let mut expected = project.manifest().clone();
    expected["tracks"][0]["volume"] = json!(0.25);
    let stamp = dock.session().stamp();
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(dock.session().stamp(), stamp);
    assert_eq!(dock.session().document().manifest(), &expected);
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

const PAN: &str = "Keys pan, left to right";
const MASTER_PAN: &str = "Master pan, left to right";

/// Presses a control and waits longer than a click lasts without moving.
fn press(dock: &mut Dock, name: &str) -> egui::Pos2 {
    let at = parity_tests::point(&dock.frame(vec![]), name);
    dock.frame(vec![egui::Event::PointerMoved(at), button(at, true)]);
    at
}

fn wait(dock: &mut Dock, frames: usize) {
    for _ in 0..frames {
        dock.frame(vec![]);
    }
}

#[test]
fn f1028_pressing_the_fader_holds_its_level_before_it_moves() {
    for frames in [1, 80] {
        let project = stepped();
        let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
        let mut player = Player::new(dock.session());
        for cancel in [true, false] {
            let at = press(&mut dock, GAIN);
            player.control.seek_beat(6.);
            dock.app.playback.beat = 6.;
            wait(&mut dock, frames);
            close(player.gain(&dock), 0.25);
            assert!(!dock.session().can_undo());
            if cancel {
                dock.frame(vec![key(egui::Key::Escape)]);
                close(player.gain(&dock), 1.);
            }
            dock.frame(vec![button(at, false)]);
            assert_eq!(dock.session().has_automation_overrides(), !cancel);
            // The next press is a new one, not the second half of a double-click.
            dock.app.playback.beat = 0.;
            wait(&mut dock, 40);
        }
        player.publish(dock.session());
        close(player.gain(&dock), 0.25);
        dock.app
            .dispatch(crate::Action::ReenableAutomation, &dock.ctx);
        player.publish(dock.session());
        close(player.gain(&dock), 1.);
        assert!(!dock.session().can_undo());
        let mut expected = project.manifest().clone();
        expected["tracks"][0]["volume"] = json!(0.25);
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(dock.session().document().manifest(), &expected);
        assert!(!dock.session().can_undo());
    }
}

#[test]
fn f1028_a_click_leaves_the_compact_meter_fader_on_its_curve() {
    for frames in [1, 80] {
        let project = stepped();
        let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
        let mut player = Player::new(dock.session());
        dock.ctx.data_mut(|data| {
            data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
        });
        let at = press(&mut dock, GAIN);
        player.control.seek_beat(6.);
        wait(&mut dock, frames);
        close(player.gain(&dock), 1.);
        dock.frame(vec![button(at, false)]);
        close(player.gain(&dock), 1.);
        assert!(!dock.session().has_automation_overrides());
        assert_eq!(dock.session().document().manifest(), project.manifest());
    }
}

#[test]
fn f1028_pressing_a_pan_control_takes_over_only_its_own_lane() {
    for layout in [StripLayout::Full, StripLayout::Compact] {
        for name in [PAN, MASTER_PAN] {
            let project = automation_ramp();
            let mut manifest = project.manifest().clone();
            manifest["master"]["pan"] = json!(0.25);
            manifest["master"]["automation"] =
                json!([{"target":1,"points":[{"beat":0,"value":0.5}]}]);
            let project = project.with_manifest(manifest).unwrap();
            let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
            dock.ctx
                .data_mut(|data| data.insert_persisted(Id::new("mixer-strip-layout"), layout));
            let master = name == MASTER_PAN;
            let at = press(&mut dock, name);
            wait(&mut dock, 80);
            let stamp = dock.session().stamp();
            let held = if master {
                take_master_pan_preview(&dock.ctx, stamp).map(f64::from)
            } else {
                map_mix_previews(&dock.ctx, stamp).find_map(|(fader, value)| {
                    matches!(fader, ndms_remote::Fader::Pan(_)).then_some(value)
                })
            };
            assert_eq!(held, Some(if master { 0.25 } else { -0.5 }), "{name}");
            dock.frame(vec![button(at, false)]);
            let session = dock.session();
            let track = session.track_id(0).unwrap();
            assert_eq!(session.track_mix_overrides(track), [false, !master]);
            assert_eq!(
                session.overridden_automation(None).count(),
                usize::from(master)
            );
            let mut expected = project.manifest().clone();
            if !master {
                expected["tracks"][0]["pan"] = json!(-0.5);
            }
            assert_eq!(session.document().manifest(), &expected);
        }
    }
}

#[test]
fn f1028_double_clicking_an_automated_fader_still_resets_it() {
    for (name, field, value) in [(GAIN, "volume", 1.), (PAN, "pan", 0.)] {
        let mut dock = Dock::new(automation_ramp(), vec2(1020., 780.));
        let at = press(&mut dock, name);
        for pressed in [false, true, false] {
            dock.frame(vec![button(at, pressed)]);
        }
        let track = &dock.session().document().manifest()["tracks"][0];
        assert_eq!(track[field], value, "{name}");
        assert!(dock.session().has_automation_overrides());
    }
}
