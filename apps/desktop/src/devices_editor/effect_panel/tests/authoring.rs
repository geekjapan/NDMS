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

    /// Pick the modulation target from the title over the Envelope or LFO graph
    /// (AutoFilterDeviceBody.cs:316, 359 and 462-480).
    fn aim(&mut self, title: &str, name: &str, raw: f64) {
        self.tab(title);
        self.frame(vec![]);
        self.frame(vec![]);
        self.click(name, 21, raw);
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
        // egui 0.33 counts clicks on different widgets within 300 ms as a double-click.
        self.frame(vec![]);
        self.frame(vec![]);
        self.tab(displayed);
        self.frame(vec![]);
        assert!(
            self.ctx.wants_keyboard_input(),
            "cannot focus {displayed} to set {index}"
        );
        self.frame(vec![Event::Text(text.into())]);
        let edits = self.frame(key(egui::Key::Enter, Modifiers::NONE)).1;
        self.apply(edits, index, raw);
    }

    fn type_at(&mut self, at: Pos2, text: &str, index: usize, raw: f64) {
        let (_, edits) = self.frame(click(at, PointerButton::Primary, Modifiers::ALT));
        assert!(edits.is_empty());
        self.frame(vec![]);
        assert!(self.ctx.wants_keyboard_input());
        self.frame(vec![Event::Text(text.into())]);
        let (_, edits) = self.frame(key(egui::Key::Enter, Modifiers::NONE));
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
    ui.aim("Envelope → Freq", "Freq + Reso", 1.);
    editor::text_position(&ui.frame(vec![]).0.shapes, "Resonance 10% +38%");
    ui.aim("Envelope → Freq + Reso", "Freq", 0.);
    assert!(editor::find_text_position(&ui.frame(vec![]).0.shapes, "Resonance 10% +38%").is_none());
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
    editor::text_position(&ui.frame(vec![]).0.shapes, "1/16 at 120 BPM · 8.00 Hz");
    ui.click("Retrig", 25, 1.);
    ui.click("Stereo", 20, 0.5);
    ui.apply(ui.press("Stereo 90°", PointerButton::Secondary), 20, 0.75);
    ui.type_value("0°", "90°", 24, 0.25);
    ui.type_value("0%", "75%", 9, 0.75);
    ui.aim("LFO → Freq", "Freq + Reso", 1.);
    editor::text_position(&ui.frame(vec![]).0.shapes, "Resonance 10% ±38%");
    ui.aim("LFO → Freq + Reso", "Freq", 0.);
    ui.verify_audio_edit(|ui| ui.click("Saw", 11, 0.5));
    ui.click("S&H", 11, 1.);
    ui.verify_audio_edit(|ui| ui.click("LFO on", 16, 0.));
    ui.click("Free", 19, 0.);
}

#[test]
fn filter_reports_pitch_and_range_only_for_enabled_modulation() {
    let mut ui = Editor::new(7);
    ui.type_value("1012 Hz", "440 Hz", 0, (440f64 / 30.).ln() / 600f64.ln());
    ui.tab("LFO");
    ui.type_value("0%", "25%", 9, 0.25);
    ui.tab("Filter");
    let output = ui.frame(vec![]).0;
    editor::text_position(&output.shapes, "440 Hz · A4 +0 ¢");
    editor::text_position(&output.shapes, "Range 220–880 Hz");
    ui.tab("LFO");
    ui.click("LFO on", 16, 0.);
    ui.tab("Filter");
    assert!(editor::find_text_position(&ui.frame(vec![]).0.shapes, "Range 220–880 Hz").is_none());
}

#[test]
fn prism_overview_rows_select_their_detail_and_show_both_ratios() {
    let mut ui = Editor::new(21);
    ui.click("Low below", 18, 1.);
    ui.tab("Low · 2.00:1 / 1.40:1");
    ui.tab("Band detail");
    editor::text_position(&ui.frame(vec![]).0.shapes, "Low · Above");
    ui.type_value("1.40:1", "1:2", 20, 0.25);
    ui.tab("Bands");
    editor::text_position(&ui.frame(vec![]).0.shapes, "Low · 2.00:1 / ↑ 2.00:1");
    ui.tab("High above dB");
    ui.tab("Band detail");
    editor::text_position(&ui.frame(vec![]).0.shapes, "High · Above");
}

#[test]
fn forge_stage_controls_bind_to_each_algorithm_drive_feedback_and_shape() {
    let mut ui = Editor::new(17);
    let initial = ui.frame(vec![]).0;
    for name in ["Tube · Serial", "Diode · Serial", "Digital · Serial"] {
        editor::text_position(&initial.shapes, name);
    }
    // The wide card exposes all three tiles, even with the chain curve selected.
    ui.apply(ui.set_value("S3 trim dB", -3.), 23, 0.375);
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
            // ForgeViews.cs:33 shortens the chip. The stage tile keeps "Digital" (31).
            ("Dig", 0.8),
            ("Tube", 0.),
        ] {
            ui.click(label, base, raw);
        }
        let name = |label| format!("S{} {label}", stage + 1);
        ui.apply(ui.set_value(&name("drive %"), 67.), base + 1, 0.67);
        ui.apply(ui.set_value(&name("feedback %"), 18.), base + 3, 0.18);
        ui.apply(ui.set_value(&name("trim dB"), 3.), base + 2, 0.625);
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
        ("Multi", 1.), // ForgeDeviceBody.cs:46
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

#[test]
fn prism_solo_is_exclusive_and_only_active_bands_can_be_edited() {
    let mut ui = Editor::new(21);
    ui.click("Peak hold", 11, 1.);
    ui.tab("High");
    for (label, raw) in [
        ("Solo L", 1. / 3.),
        ("Solo M", 2. / 3.),
        ("Solo H", 1.),
        ("Solo H", 0.),
    ] {
        ui.verify_audio_edit(|ui| ui.click(label, 10, raw));
    }
    ui.click("Solo H", 10, 1.);
    ui.verify_audio_edit(|ui| ui.click("2 bands", 2, 0.5));
    let output = ui.frame(vec![]).0;
    assert!(editor::find_text_position(&output.shapes, "High").is_none());
    assert!(ui.press("Solo H", PointerButton::Primary).is_empty());
    ui.verify_audio_edit(|ui| ui.click("1 band", 2, 1.));
    assert!(ui.press("Solo L", PointerButton::Primary).is_empty());
    ui.click("Solo M", 10, 2. / 3.);
    ui.click("3 bands", 2, 0.);
    ui.click("Solo M", 10, 0.);
    ui.apply(ui.set_value("Low gain dB", -6.), 17, 0.375);
    ui.apply(ui.set_value("Mid above dB", -30.), 26, 0.5);
    ui.apply(ui.set_value("High below dB", -64.), 45, 0.2);
    ui.click("Low below", 18, 1.);
    ui.apply(
        vec![Command::SetDeviceParameter {
            device: ui
                .song
                .device_id(ui.song.track_id(0).unwrap(), DeviceKind::Audio, 0)
                .unwrap(),
            index: 52,
            value: 1.,
        }],
        52,
        1.,
    );
    ui.verify_audio_edit(|ui| ui.click("1 band", 2, 1.));
}

#[test]
fn prism_meters_show_all_live_reductions_and_boosts_and_pick_the_detail_band() {
    let mut ui = Editor::new(21);
    ui.click("Peak hold", 11, 1.);
    let mut effect = ndms_effects::Effect::prepare(
        &ui.song.document().manifest()["tracks"][0]["devices"][0],
        48_000.,
        512,
    )
    .unwrap();
    for (index, value) in [
        (13, 0.05),
        (26, 0.15),
        (39, 1.),
        (44, 1.),
        (45, 0.95),
        (46, 0.),
    ] {
        effect.set_parameter(index, value);
    }
    let observer = effect.enable_observation().unwrap();
    for block in 0..64 {
        let mut frames: [[f32; 2]; 512] = std::array::from_fn(|i| {
            let t = (block * 512 + i) as f32 * std::f32::consts::TAU / 48_000.;
            [0.6 * (87. * t).sin() + 0.3 * (1030. * t).sin() + 0.08 * (8700. * t).sin(); 2]
        });
        effect.process(
            &mut frames,
            ndms_effects::ProcessContext {
                start_frame: block as u64 * 512,
                beat: 0.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    let mut scope = [0.; 20];
    assert_eq!(observer.read_scope(&mut scope), 20);
    assert!(scope[0] > 1. && scope[1] > 1. && scope[5] > 1., "{scope:?}");
    let live = Some((48_000., &observer));
    let (output, edits) = frame_with_live(&ui.ctx, &ui.song, vec![], 330., live);
    assert!(edits.is_empty());
    for (prefix, db) in [("−", scope[0]), ("−", scope[1]), ("+", scope[5])] {
        editor::text_position(&output.shapes, &format!("{prefix}{db:.1}"));
    }
    eprintln!(
        "Prism low GR {}, mid GR {}, high boost {} dB",
        scope[0], scope[1], scope[5]
    );
    let high = editor::text_position(&output.shapes, &format!("+{:.1}", scope[5]));
    let (_, edits) = frame_with_live(
        &ui.ctx,
        &ui.song,
        click(high, PointerButton::Primary, Modifiers::NONE),
        330.,
        live,
    );
    assert!(edits.is_empty());
    ui.tab("Band detail");
    editor::text_position(&ui.frame(vec![]).0.shapes, "High · Above");
}

#[test]
fn prism_ratios_thresholds_and_time_controls_follow_the_selected_band() {
    let mut ui = Editor::new(21);
    ui.tab("Band detail");
    for (i, name) in ["Low", "Mid", "High"].into_iter().enumerate() {
        ui.tab(name);
        let base = 13 + i * 13;
        ui.type_value("2.00:1", "∞:1", base + 1, 1.);
        ui.type_value("∞:1", "4:1", base + 1, 0.75);
        ui.click("Below", base + 5, 1.);
        ui.type_value("1.40:1", "↑ 2:1", base + 7, 0.25);
        ui.type_value("-40.0 dB", "-20 dB", base + 6, 0.75);
        ui.type_value("6.0 dB", "3 dB", base + 11, 0.125);
    }
    ui.tab("Time");
    ui.click("RMS", 5, 1.);
    ui.click("Low auto release", 25, 1.);
    ui.click("Mid auto release", 38, 1.);
    ui.click("High auto release", 51, 1.);
    ui.verify_audio_edit(|ui| ui.apply(ui.set_value("Lookahead ms", 5.), 6, 0.5));
    ui.verify_audio_edit(|ui| ui.click("Listen", 9, 1.));
    ui.click("Peak", 5, 0.);
    ui.click("Listen", 9, 0.);
    ui.tab("Band detail");
    ui.verify_audio_edit(|ui| ui.click("Auto makeup", 7, 1.));
    ui.apply(ui.set_value("Output dB", 18.), 1, 0.875);
    ui.verify_audio_edit(|ui| ui.click("Soft clip", 8, 1.));
}

#[test]
fn filter_and_forge_graphs_accept_physical_values_on_each_tab() {
    let mut ui = Editor::new(7);
    let center = plot(&ui.frame(vec![]).0).center();
    ui.type_at(center, "1.8 kHz", 0, 60f64.ln() / 600f64.ln());
    ui.tab("Envelope");
    let center = plot(&ui.frame(vec![]).0).center();
    ui.type_at(center, "-60 %", 5, 0.2);
    ui.tab("LFO");
    let center = plot(&ui.frame(vec![]).0).center();
    ui.type_at(center, "70%", 9, 0.7);
    let mut ui = Editor::new(17);
    let center = plot(&ui.frame(vec![]).0).center();
    ui.verify_audio_edit(|ui| ui.type_at(center, "18 dB", 0, 0.6));
}

#[test]
fn prism_types_crossovers_in_hz_and_the_lower_handle_in_db_without_resetting() {
    let mut ui = Editor::new(21);
    let rect = plot(&ui.frame(vec![]).0);
    let cross = egui::pos2(rect.left() + rect.width() * 0.693, rect.center().y);
    ui.type_at(cross, "2 kHz", 4, 2. / 3.);
    ui.verify_audio_edit(|ui| ui.apply(ui.set_value("Low/Mid Hz", 200.), 3, 1. / 3.));
    ui.tab("Band detail");
    let rect = plot(&ui.frame(vec![]).0).shrink(4.);
    let below = egui::pos2(
        rect.left() + rect.width() * 32. / 72.,
        rect.top() + rect.height() * 40. / 72.,
    );
    ui.type_at(below, "-32 dB", 32, 0.6);
}

#[test]
fn every_parameter_keeps_an_automation_control_on_the_large_card() {
    let views: [(u32, usize, &[&[&str]]); 3] = [
        (7, 26, &[&["Filter"], &["Envelope"], &["LFO"]]),
        (
            17,
            36,
            &[
                &["Master offsets"], // Forge.h:15-17
                &["Stage 1"],
                &["Stage 2"],
                &["Stage 3"],
            ],
        ),
        (
            21,
            52,
            &[
                &["Bands"],
                &["Band detail", "Low"],
                &["Mid"],
                &["High"],
                &["Time"],
            ],
        ),
    ];
    let mut lost = Vec::new();
    for (kind, count, views) in views {
        for index in 0..count {
            let song = session(kind);
            let mut manifest = song.document().manifest().clone();
            manifest["tracks"][0]["automation"] = json!([{
                "target":2, "deviceIndex":0, "paramIndex":index,
                "points":[{"beat":0, "value":0.5}]
            }]);
            let song = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
            let ctx = editor::test_context();
            ctx.enable_accesskit();
            let frame =
                |events| frame_in_viewport(&ctx, &song, events, egui::vec2(700., 2400.), None).0;
            let shown = views.iter().any(|labels| {
                for label in *labels {
                    let at = editor::text_position(&frame(vec![]).shapes, label);
                    frame(click(at, PointerButton::Primary, Modifiers::NONE));
                }
                // Let the collapsing section finish opening.
                for _ in 0..5 {
                    frame(vec![]);
                }
                let nodes = frame(vec![])
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes;
                nodes
                    .iter()
                    .any(|(_, node)| node.description() == Some("Automated"))
            });
            if !shown {
                lost.push((kind, index));
            }
        }
    }
    assert!(lost.is_empty(), "no automation control for {lost:?}");
}

#[test]
fn factory_presets_render_identically_in_both_card_sizes() {
    use ndms_session::preset::{PresetTarget, factory_catalog};

    for (kind, view, expected) in [(7, 26, 30), (17, 36, 32), (21, 52, 12)] {
        let mut ui = Editor::new(kind);
        let track = ui.song.track_id(0).unwrap();
        let device = ui.song.device_id(track, DeviceKind::Audio, 0).unwrap();
        let mut count = 0;
        for preset in factory_catalog()
            .iter()
            .filter(|preset| preset.kind == DeviceKind::Audio && preset.builtin_kind == kind as i32)
        {
            let edit = Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(true).unwrap(),
                tag: Some((preset.id.clone(), preset.name().into())),
            };
            ui.song.apply(ui.song.stamp(), &[edit]).unwrap();
            let large = ui.frame(vec![]);
            assert!(large.1.is_empty());
            assert!(plot(&large.0).width() > 260.);
            let reference = ui.signal();
            assert!(reference.iter().flatten().all(|v| v.is_finite()));
            assert!(
                reference.iter().flatten().any(|v| v.abs() > 1e-6),
                "{}",
                preset.name()
            );
            let resize = Command::SetDeviceParameter {
                device,
                index: view,
                value: 1.,
            };
            ui.apply(vec![resize], view, 1.);
            let small = ui.frame(vec![]);
            assert!(small.1.is_empty());
            assert!(plot(&small.0).width() <= 260.);
            assert!(reference == ui.signal(), "{}", preset.name());
            ui.song.undo(ui.song.stamp()).unwrap();
            count += 1;
        }
        assert_eq!(count, expected);
        eprintln!("kind {kind}: {count} presets");
    }
}

#[test]
fn prism_holds_each_peak_for_one_and_a_half_seconds_and_clears_missing_data() {
    let mut ui = Editor::new(21);
    ui.click("Peak hold", 11, 1.);
    let lines = |time, scope: &[f32]| {
        let (out, edits, _) =
            scope_frame(&ui.ctx, &ui.song, scope, 330., time, vec![], prism::show);
        assert!(edits.is_empty());
        out.shapes
            .iter()
            .filter_map(|clip| match &clip.shape {
                Shape::LineSegment { points, stroke }
                    if stroke.color == crate::theme::color(crate::theme::INK)
                        && points[0].y == points[1].y =>
                {
                    Some(points[0].y)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let peaks = lines(1., &[3., 6., 9., 0., 0., 0.]);
    assert_eq!(peaks.len(), 3);
    assert!(peaks[0] < peaks[1] && peaks[1] < peaks[2]);
    let silence = [0.; 6];
    assert_eq!(lines(2.5, &silence), peaks);
    let decay = lines(2.6, &silence);
    assert_eq!(decay.len(), 3);
    for (held, now) in peaks.iter().zip(decay) {
        // 0.2 dB per update over a 12 dB, 60-point bar.
        assert!((held - now - 1.).abs() < 0.01);
    }
    assert!(lines(2.7, &[]).is_empty());
    assert!(lines(2.8, &silence).is_empty());
}

fn area(ui: &Editor, name: &str) -> Rect {
    let nodes = ui
        .frame(vec![])
        .0
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes;
    let (_, node) = nodes
        .iter()
        .find(|(_, node)| node.label() == Some(name) && node.supports_action(Action::SetValue))
        .unwrap_or_else(|| panic!("missing {name}"));
    let bounds = node.bounds().unwrap();
    Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

fn field(ui: &Editor, name: &str) -> String {
    let area = area(ui, name);
    let shapes = ui.frame(vec![]).0.shapes;
    shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if area.contains(text.visual_bounding_rect().center()) => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text in {name}"))
}

/// AutoFilterDeviceBody.cs:566 and 580 read a drive up to 0.1 % as "off".
#[test]
fn auto_filter_drive_reads_off_at_zero_and_takes_off_as_a_value() {
    let mut ui = Editor::new(7);
    ui.tab("Envelope");
    ui.type_value("off", "25%", 13, 0.25);
    ui.type_value("25%", "off", 13, 0.);
    editor::text_position(&ui.frame(vec![]).0.shapes, "off");
    ui.type_value("off", "0.2%", 13, 0.002);
    assert!(editor::find_text_position(&ui.frame(vec![]).0.shapes, "off").is_none());
    ui.song.undo(ui.song.stamp()).unwrap();
    ui.type_value("off", "3%", 13, 0.03);
    ui.type_value("3%", "0", 13, 0.);

    let resize = Command::SetDeviceParameter {
        device: ui
            .song
            .device_id(ui.song.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap(),
        index: 26,
        value: 1.,
    };
    ui.apply(vec![resize], 26, 1.);
    assert_eq!(field(&ui, "Drive %"), "off");
    ui.type_value("off", "40", 13, 0.4);
    assert_eq!(field(&ui, "Drive %"), "40");
    ui.type_value("40", "Off", 13, 0.);
    assert_eq!(field(&ui, "Drive %"), "off");
}

/// ForgeDeviceBody.cs:99 reads a feedback under 0.5 % as a dash.
#[test]
fn forge_feedback_reads_a_dash_at_zero_and_takes_it_as_a_value() {
    let mut ui = Editor::new(17);
    for stage in 0..3 {
        let name = format!("S{} feedback %", stage + 1);
        let index = 14 + stage * 5;
        assert_eq!(field(&ui, &name), "—");
        ui.apply(ui.set_value(&name, 18.), index, 0.18);
        assert_eq!(field(&ui, &name), "18");
        ui.type_value("18", "—", index, 0.);
        assert_eq!(field(&ui, &name), "—");
        ui.apply(ui.set_value(&name, 1.), index, 0.01);
        assert_eq!(field(&ui, &name), "1");
        // The drive beside it keeps its number at zero.
        let drive = format!("S{} drive %", stage + 1);
        ui.apply(ui.set_value(&drive, 0.), index - 2, 0.);
        assert_eq!(field(&ui, &drive), "0");
    }
}

/// AutoFilterDeviceBody.cs:462-486: the chips read Freq, Reso and Both; the Envelope and LFO
/// graphs carry the target in their title, and the title picks it.
#[test]
fn auto_filter_names_its_target_like_the_pinned_card_on_every_tab() {
    let mut ui = Editor::new(7);
    editor::text_position(&ui.frame(vec![]).0.shapes, "Target");
    for (chip, raw, name) in [
        ("Reso", 0.5, "Reso"),
        ("Both", 1., "Freq + Reso"),
        ("Freq", 0., "Freq"),
    ] {
        let shapes = ui.frame(vec![]).0.shapes;
        let right = editor::text_position(&shapes, "Target").x;
        let at = texts(&shapes, chip)
            .into_iter()
            .find(|at| at.x > right)
            .unwrap();
        let commands = ui
            .frame(click(at, PointerButton::Primary, Modifiers::NONE))
            .1;
        ui.apply(commands, 21, raw);
        for (tab, source) in [("Envelope", "Envelope"), ("LFO", "LFO")] {
            ui.tab(tab);
            editor::text_position(&ui.frame(vec![]).0.shapes, &format!("{source} → {name}"));
        }
        ui.tab("Filter");
    }
    ui.tab("Envelope");
    ui.aim("Envelope → Freq", "Reso", 0.5);
    ui.aim("Envelope → Reso", "Freq + Reso", 1.);
    ui.song.undo(ui.song.stamp()).unwrap();
    editor::text_position(&ui.frame(vec![]).0.shapes, "Envelope → Reso");
}

fn texts(shapes: &[egui::epaint::ClippedShape], label: &str) -> Vec<Pos2> {
    shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
        .collect()
}

fn in_row(points: &[Pos2]) -> bool {
    points
        .windows(2)
        .all(|pair| (pair[0].y - pair[1].y).abs() < 1.5 && pair[0].x < pair[1].x)
}

fn stacked(points: &[Pos2]) -> bool {
    points.windows(2).all(|pair| pair[0].y + 4. < pair[1].y)
}

/// CardLayout.cs:8-14 and AutoFilterDeviceBody.cs:273-300, 562-570.
#[test]
fn wide_auto_filter_puts_knobs_beside_the_graph_and_the_output_under_the_right_panel() {
    let ui = Editor::new(7);
    let output = ui.frame(vec![]).0;
    let graph = plot(&output);
    let at = |label| editor::text_position(&output.shapes, label);
    let knobs = ["Freq", "Res", "Morph"].map(at);
    assert!(stacked(&knobs), "{knobs:?}");
    for knob in knobs {
        assert!(knob.x > graph.right(), "{knob:?} {graph:?}");
        assert!(graph.y_range().contains(knob.y), "{knob:?} {graph:?}");
    }
    let row = ["LP", "BP", "HP", "Notch", "12", "24", "Clean", "Analog"].map(at);
    assert!(in_row(&row), "{row:?}");
    assert!(row[0].y > graph.bottom() && row[0].x > graph.left());

    let panel = ["Modulation", "Target", "Env amount", "Drive"].map(at);
    assert!(stacked(&panel), "{panel:?}");
    assert!(panel.iter().all(|at| at.x > knobs[2].x + 20.), "{panel:?}");
    let strip = ["Drive", "Dry/wet", "Gain"].map(at);
    assert!(in_row(&strip), "{strip:?}");
    for (tab, first) in [("Envelope", "Envelope on key"), ("LFO", "LFO on")] {
        ui.tab(tab);
        let output = ui.frame(vec![]).0;
        let graph = plot(&output);
        let at = |label| editor::text_position(&output.shapes, label);
        assert!(at(first).x > graph.right());
        let strip = ["Drive", "Dry/wet", "Gain"].map(at);
        assert!(in_row(&strip) && strip[0].x > graph.right(), "{strip:?}");
        assert!(strip[0].y > at(first).y);
    }
}

/// ForgeDeviceBody.cs:153-240 (left), 243-266 (centre), 269-351 (right).
#[test]
fn wide_forge_shows_stages_curve_and_shape_in_three_columns() {
    let ui = Editor::new(17);
    let output = ui.frame(vec![]).0;
    let graph = plot(&output);
    let at = |label| editor::text_position(&output.shapes, label);
    let routes = ["Serial", "Parallel", "M/S", "Multi"].map(at);
    assert!(in_row(&routes) && routes[3].x < graph.left(), "{routes:?}");
    let stages = ["Stage 1", "Stage 2", "Stage 3"].map(at);
    assert!(stacked(&stages), "{stages:?}");
    assert!(stages[0].y > routes[0].y);
    assert!(stages.iter().all(|at| at.x < graph.left()), "{stages:?}");

    let macros = ["Amount dB", "Dry/wet %", "Out dB"].map(at);
    assert!(in_row(&macros), "{macros:?}");
    for label in macros {
        assert!(graph.x_range().contains(label.x) && label.y < graph.top());
    }
    let shape = [
        "Shape · Stage 1",
        "Tube",
        "Bias %",
        "LFO → Drive %",
        "OVERSAMPLE",
        "8×",
    ]
    .map(at);
    assert!(stacked(&shape[..5]), "{shape:?}");
    assert!(shape.iter().all(|at| at.x > graph.right()), "{shape:?}");
}

/// CardLayout.cs:8-14 and PrismDeviceBody.cs:246-290, 295-370, 385-420, 427-575.
#[test]
fn wide_prism_keeps_bands_in_the_centre_and_meters_or_detector_on_the_right() {
    let ui = Editor::new(21);
    let output = ui.frame(vec![]).0;
    let graph = plot(&output);
    let at = |label| editor::text_position(&output.shapes, label);
    let rows = [
        "Low · 2.00:1 / off",
        "Mid · 2.00:1 / off",
        "High · 2.00:1 / off",
    ]
    .map(at);
    assert!(stacked(&rows) && rows[0].y > graph.bottom(), "{rows:?}");
    assert!(rows.iter().all(|at| at.x < graph.right()), "{rows:?}");
    let panel = ["3 bands", "Gain reduction · dB", "Solo L", "Amount %"].map(at);
    assert!(stacked(&panel), "{panel:?}");
    assert!(panel.iter().all(|at| at.x > graph.right()), "{panel:?}");

    ui.tab("Band detail");
    let output = ui.frame(vec![]).0;
    let graph = plot(&output);
    let at = |label| editor::text_position(&output.shapes, label);
    let knobs = ["Mid · Above", "Below", "Auto makeup"].map(at);
    assert!(knobs[0].y < knobs[1].y);
    for knob in knobs {
        assert!(knob.x > graph.right(), "{knob:?} {graph:?}");
    }
    assert!(graph.y_range().contains(knobs[0].y));
    let threshold = texts(&output.shapes, "Threshold");
    assert!(
        threshold
            .iter()
            .all(|at| at.x > graph.right() && at.x < knobs[2].x)
    );

    ui.tab("Time");
    let output = ui.frame(vec![]).0;
    let graph = plot(&output);
    let at = |label| editor::text_position(&output.shapes, label);
    assert!(at("Low auto release").y > graph.bottom());
    assert!(at("Low auto release").x < graph.right());
    let detector = ["RMS", "Lookahead ms", "Amount %"].map(at);
    assert!(stacked(&detector), "{detector:?}");
    assert!(detector.iter().all(|at| at.x > graph.right()));
}

/// The host asserts on every frame that the panel stays inside its width.
#[test]
fn panels_fit_from_the_inspector_to_a_wide_window() {
    let tabs: [(u32, &[&str]); 3] = [
        (7, &["Filter", "Envelope", "LFO"]),
        (17, &["Stage 1", "Stage 2", "Stage 3"]),
        (21, &["Bands", "Band detail", "Time"]),
    ];
    for (kind, tabs) in tabs {
        for width in [246., 330., 610., 616., 700., 1000.] {
            let ui = Editor::new(kind);
            let frame = |events| {
                frame_in_viewport(&ui.ctx, &ui.song, events, egui::vec2(width, 1600.), None).0
            };
            for label in tabs {
                let at = editor::text_position(&frame(vec![]).shapes, label);
                frame(click(at, PointerButton::Primary, Modifiers::NONE));
                let output = frame(vec![]);
                let graph = plot(&output);
                assert!(graph.width() >= 100., "{kind} {label} {width}: {graph:?}");
                assert!(graph.right() <= width, "{kind} {label} {width}: {graph:?}");
                // One place to type each value.
                let nodes = output.platform_output.accesskit_update.unwrap().nodes;
                let mut fields: Vec<_> = nodes
                    .iter()
                    .filter(|(_, node)| node.supports_action(Action::SetValue))
                    .filter_map(|(_, node)| node.label())
                    .collect();
                fields.sort_unstable();
                let shown = fields.len();
                fields.dedup();
                assert_eq!(fields.len(), shown, "{kind} {label} {width}: {fields:?}");
            }
        }
    }
}

/// Nota's cards write each step of a drag to the engine (EffectCardEditing.cs:36-39), so a held
/// control is heard before its release. A release keeps the value that was heard as one edit,
/// and Escape on a graph brings the saved sound back.
#[test]
fn dragging_filter_forge_and_prism_controls_changes_rolling_audio_until_release_or_escape() {
    // Graphs by tab, numbers by name.
    for (kind, tab, number) in [
        (7, Some("Filter"), None),
        (7, None, Some("Gain")),
        (17, None, None),
        (17, None, Some("Out dB")),
        (21, Some("Band detail"), None),
        (21, None, Some("Output dB")),
    ] {
        let name = format!("{kind} {tab:?} {number:?}");
        let mut ui = Editor::new(kind);
        // One tone feeds the insert and the key track that Auto Filter and Prism listen to.
        let tone: Vec<_> = (0..120_000)
            .map(|i| {
                let phase = std::f32::consts::TAU * 1517. * i as f32 / 48_000.;
                [phase.sin() * 0.5; 2]
            })
            .collect();
        for sample in ["in", "key"] {
            let fresh = ui._dir.path().join("tone.wav");
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: tone.clone(),
            }
            .write_wav(&fresh)
            .unwrap();
            let used = format!("test.nota/samples/{sample}.wav");
            fs::rename(fresh, ui._dir.path().join(used)).unwrap();
        }
        let stamp = ndms_realtime::GraphStamp {
            generation: ui.song.stamp().generation,
            revision: ui.song.stamp().revision,
        };
        let renderer = ndms_engine::Renderer::prepare(ui.song.document(), 48_000).unwrap();
        let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
        control.play();
        // Half a second lets every detector settle. The level is read over its last 4,096 frames.
        let mut play = || {
            let mut block = [[0.; 2]; 128];
            let mut energy = 0.;
            for i in 0..188 {
                audio.process(&mut block);
                if i >= 156 {
                    energy += block
                        .iter()
                        .map(|frame| f64::from(frame[0]).powi(2))
                        .sum::<f64>();
                }
            }
            (energy / 4096.).sqrt()
        };
        if let Some(tab) = tab {
            ui.tab(tab);
        }
        let start = match number {
            Some(number) => area(&ui, number).center(),
            None => {
                let output = ui.frame(vec![]).0;
                let graph = plot(&output);
                // Prism's upper threshold is its filled handle. The others take any point.
                let handle = output.shapes.iter().find_map(|entry| match &entry.shape {
                    Shape::Circle(circle)
                        if graph.contains(circle.center)
                            && circle.fill != egui::Color32::TRANSPARENT =>
                    {
                        Some(circle.center)
                    }
                    _ => None,
                });
                handle.filter(|_| kind == 21).unwrap_or(graph.center())
            }
        };
        let end = start + egui::vec2(-70., 60.);
        let baseline = play();
        let mut heard = Vec::new();
        for events in [
            vec![Event::PointerMoved(start), button(start, true)],
            vec![Event::PointerMoved(start + (end - start) * 0.5)],
            vec![Event::PointerMoved(end)],
        ] {
            assert!(ui.frame(events).1.is_empty(), "{name}");
            heard = take_effect_previews(&ui.ctx, &ui.song);
            assert!(control.preview_effect_parameters(stamp, &heard));
        }
        let held = play();
        assert!(baseline > 0.05, "{name}: {baseline}");
        assert!(
            (held / baseline - 1.).abs() > 0.05,
            "{name}: {baseline} stays {held} with {heard:?}"
        );
        if number.is_some() {
            let before = ui.song.document().manifest().clone();
            let edits = ui.frame(vec![button(end, false)]).1;
            let [(_, index, value)] = heard[..] else {
                panic!("{name}: {heard:?}");
            };
            assert!(take_effect_previews(&ui.ctx, &ui.song).is_empty());
            ui.apply(edits, index as usize, f64::from(value));
            assert_ne!(ui.song.document().manifest(), &before, "{name}");
            ui.song.undo(ui.song.stamp()).unwrap();
            assert_eq!(ui.song.document().manifest(), &before, "{name}");
            continue;
        }
        assert!(
            ui.frame(key(egui::Key::Escape, Modifiers::NONE))
                .1
                .is_empty(),
            "{name}"
        );
        let touches = take_effect_previews(&ui.ctx, &ui.song);
        assert!(control.preview_effect_parameters(stamp, &touches));
        let restored = play();
        assert!(
            (restored / baseline - 1.).abs() < 0.01,
            "{name}: {baseline} comes back as {restored}"
        );
        assert!(ui.frame(vec![button(end, false)]).1.is_empty(), "{name}");
        assert!(!ui.song.can_undo(), "{name}");
    }
}
