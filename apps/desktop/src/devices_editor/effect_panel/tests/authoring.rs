// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use eframe::egui::accesskit::{Action, ActionData, ActionRequest};
use serde_json::json;

use super::*;

struct Editor {
    ctx: Context,
    song: ProjectSession,
    _dir: tempfile::TempDir,
}

impl Editor {
    fn new(kind: u32) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("test.nota");
        fs::create_dir_all(root.join("samples")).unwrap();
        for (name, hz, level) in [("in", 1517., 0.55), ("key", 107., 0.13)] {
            let frames = (0..8192)
                .map(|i| {
                    let phase = std::f32::consts::TAU * hz * i as f32 / 48_000.;
                    [phase.sin() * level, phase.cos() * level * 0.7]
                })
                .collect();
            ndms_media::Audio {
                sample_rate: 48_000,
                frames,
            }
            .write_wav(&root.join(format!("samples/{name}.wav")))
            .unwrap();
        }
        let mut device = json!({"builtinKind":kind, "extra":{"sentinel":42}});
        if kind == 7 || kind == 21 {
            device["sidechainSource"] = json!(1);
            device["sidechainTapPre"] = json!(true);
        }
        fs::write(root.join("project.json"), json!({
            "formatVersion":39,
            "tracks":[
                {"type":0, "name":"Program", "devices":[device], "audioClips":[{"sample":"samples/in.wav", "startBeat":0}]},
                {"type":0, "name":"Key", "mainOutput":-1, "audioClips":[{"sample":"samples/key.wav", "startBeat":0}]}
            ]
        }).to_string()).unwrap();
        let song = ProjectSession::new(ProjectDocument::open(&root).unwrap());
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        Self {
            ctx,
            song,
            _dir: dir,
        }
    }

    fn frame(&self, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        let (output, edits, _) =
            frame_in_viewport(&self.ctx, &self.song, events, egui::vec2(700., 1200.), None);
        (output, edits)
    }

    fn press(&self, label: &str, button: PointerButton) -> Vec<Command> {
        let at = editor::text_position(&self.frame(vec![]).0.shapes, label);
        self.frame(click(at, button, Modifiers::NONE)).1
    }

    fn tab(&self, label: &str) {
        assert!(self.press(label, PointerButton::Primary).is_empty());
    }

    fn click(&mut self, label: &str, index: usize, raw: f64) {
        let commands = self.press(label, PointerButton::Primary);
        self.apply(commands, index, raw);
    }

    fn apply(&mut self, commands: Vec<Command>, index: usize, raw: f64) {
        assert!(
            matches!(&commands[..], [Command::SetDeviceParameter { index:i, value, .. }]
            if *i == index && (value-raw).abs() < 1e-5),
            "expected {index} = {raw}, got {commands:?}"
        );
        self.song.apply(self.song.stamp(), &commands).unwrap();
    }

    fn set_value(&self, name: &str, value: f64) -> Vec<Command> {
        let output = self.frame(vec![]).0;
        let target = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some(name) && node.supports_action(Action::SetValue))
            .unwrap_or_else(|| panic!("missing {name}"))
            .0;
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target,
            data: Some(ActionData::NumericValue(value)),
        })])
        .1
    }

    fn type_value(&mut self, displayed: &str, text: &str, index: usize, raw: f64) {
        self.tab(displayed);
        self.frame(vec![]);
        assert!(self.ctx.wants_keyboard_input());
        self.frame(vec![Event::Text(text.into())]);
        let edits = self.frame(key(egui::Key::Enter, Modifiers::NONE)).1;
        self.apply(edits, index, raw);
    }

    fn signal(&self) -> Vec<[f32; 2]> {
        ndms_engine::Renderer::prepare(self.song.document(), 48_000)
            .unwrap()
            .render(8192, 128)
            .unwrap()
            .frames
    }

    fn verify_audio_edit(&mut self, edit: impl FnOnce(&mut Self)) {
        let original = self.song.document().manifest().clone();
        let before = self.signal();
        edit(self);
        let after = self.signal();
        let delta = before
            .iter()
            .flatten()
            .zip(after.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(delta > 1e-4, "peak change {delta}");
        eprintln!("peak change {delta}");
        let saved = self.song.document().manifest()["tracks"][0]["devices"][0].clone();
        self.song.undo(self.song.stamp()).unwrap();
        assert_eq!(&original, self.song.document().manifest());
        assert_eq!(before, self.signal());
        self.song.redo(self.song.stamp()).unwrap();
        assert_eq!(after, self.signal());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reopened.nota");
        ndms_storage::save_as(self.song.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["tracks"][0]["devices"][0], saved);
        let restored = ndms_engine::Renderer::prepare(&reopened, 48_000)
            .unwrap()
            .render(8192, 128)
            .unwrap();
        assert_eq!(after, restored.frames);
    }
}

#[test]
fn auto_filter_envelope_hold_and_key_gain_reach_the_rendered_track() {
    let mut ui = Editor::new(7);
    ui.type_value("off", "30 ms", 23, 0.5);
    ui.tab("Envelope");
    ui.click("Down", 5, 0.31);
    ui.click("Up", 5, 0.69);
    ui.click("Hold", 8, 1.);
    ui.type_value("∞", "100 ms", 22, 0.5);
    ui.verify_audio_edit(|ui| {
        let commands = ui.set_value("Key gain dB", 12.);
        assert_eq!(commands.len(), 1);
        ui.song.apply(ui.song.stamp(), &commands).unwrap();
        let device = &ui.song.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["sidechainGain"], 12.);
        assert_eq!(device["sidechainSource"], 1);
        assert_eq!(device["sidechainTapPre"], true);
        assert_eq!(device["extra"]["sentinel"], 42);
    });
    ui.verify_audio_edit(|ui| ui.click("Envelope on key", 15, 0.));
}

#[test]
fn auto_filter_wave_sync_division_retrigger_and_stereo_use_the_lfo() {
    let mut ui = Editor::new(7);
    ui.tab("LFO");
    ui.click("Sync", 19, 1.);
    ui.click("1/16", 10, 5. / 7.);
    ui.click("Retrig", 25, 1.);
    ui.click("Stereo", 20, 0.5);
    ui.apply(ui.press("Stereo 90°", PointerButton::Secondary), 20, 0.75);
    ui.type_value("0°", "90°", 24, 0.25);
    ui.type_value("0%", "75%", 9, 0.75);
    ui.verify_audio_edit(|ui| ui.click("Saw", 11, 0.5));
    ui.click("S&H", 11, 1.);
    ui.verify_audio_edit(|ui| ui.click("LFO on", 16, 0.));
    ui.click("Free", 19, 0.);
}

#[test]
fn forge_stage_controls_bind_to_each_algorithm_drive_feedback_and_shape() {
    let mut ui = Editor::new(17);
    for stage in 0..3 {
        ui.tab(&format!("Stage {}", stage + 1));
        let base = 11 + stage * 5;
        if stage != 0 {
            ui.click(&format!("S{} on", stage + 1), base + 4, 1.);
        }
        for (label, raw) in [
            ("Tape", 0.4),
            ("Diode", 0.2),
            ("Fuzz", 0.6),
            ("Fold", 1.),
            ("Digital", 0.8),
            ("Tube", 0.),
        ] {
            ui.click(label, base, raw);
        }
        ui.apply(ui.set_value("Drive %", 67.), base + 1, 0.67);
        ui.apply(ui.set_value("Feedback %", 18.), base + 3, 0.18);
        ui.apply(ui.set_value("Trim dB", 3.), base + 2, 0.625);
        ui.apply(ui.set_value("Bias %", -50.), 27 + stage * 3, 0.25);
        ui.apply(ui.set_value("Tone dB", -6.), 28 + stage * 3, 0.25);
        ui.apply(ui.set_value("Width %", 150.), 29 + stage * 3, 0.75);
        ui.verify_audio_edit(|ui| ui.click(&format!("S{} on", stage + 1), base + 4, 0.));
    }
}
#[test]
fn forge_route_and_lfo_keep_the_selected_stage_across_edits() {
    let mut ui = Editor::new(17);
    ui.tab("Stage 2");
    ui.click("S2 on", 20, 1.);
    for (label, raw) in [
        ("Parallel", 1. / 3.),
        ("M/S", 2. / 3.),
        ("Multiband", 1.),
        ("Serial", 0.),
    ] {
        ui.verify_audio_edit(|ui| ui.click(label, 6, raw));
        editor::text_position(&ui.frame(vec![]).0.shapes, "Shape · Stage 2");
    }
    ui.apply(ui.set_value("LFO → Drive %", 50.), 7, 0.5);
    ui.apply(ui.set_value("Env → Tone %", 25.), 8, 0.25);
    ui.click("1/64", 9, 1.);
    ui.verify_audio_edit(|ui| ui.click("Free", 10, 0.));
    ui.apply(ui.set_value("Rate Hz", 1.), 9, 0.5);
    ui.click("Sync", 10, 1.);
    ui.verify_audio_edit(|ui| ui.click("Fold", 16, 1.));
    editor::text_position(&ui.frame(vec![]).0.shapes, "Aliasing risk · Digital / Fold");
}
