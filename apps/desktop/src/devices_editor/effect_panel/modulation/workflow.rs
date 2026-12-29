// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Key, Modifiers, PointerButton};
use ndms_effects::{Effect, Frame, ProcessContext};
use ndms_session::{Command, ProjectSession};

use crate::devices_editor::{
    effect_panel::tests::{click, frame_in_viewport, key, reopen, session},
    tests::{find_text_position, test_context},
};

struct Editor {
    ctx: egui::Context,
    song: ProjectSession,
}

impl Editor {
    fn new(kind: u32) -> Self {
        Self {
            ctx: test_context(),
            song: session(kind),
        }
    }

    fn draw(&self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        let (output, commands, _) =
            frame_in_viewport(&self.ctx, &self.song, events, egui::vec2(700., 920.), None);
        (output, commands)
    }

    fn at(&self, label: &str) -> egui::Pos2 {
        self.draw(vec![])
            .0
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label:?}"))
    }

    fn absent(&self, label: &str) {
        assert!(
            find_text_position(&self.draw(vec![]).0.shapes, label).is_none(),
            "{label}"
        );
    }

    fn press(&mut self, label: &str, index: usize, expected: f64) {
        let pos = self.at(label);
        let edits = self
            .draw(click(pos, PointerButton::Primary, Modifiers::NONE))
            .1;
        self.commit(label, edits, index, expected);
    }

    fn type_value(&mut self, label: &str, text: &str, index: usize, expected: f64) {
        let at = self.at(label) + egui::vec2(0., 24.);
        assert!(
            self.draw(click(at, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
        self.draw(vec![]);
        assert!(self.ctx.wants_keyboard_input(), "{label}");
        assert!(self.draw(vec![Event::Text(text.into())]).1.is_empty());
        let edits = self.draw(key(Key::Enter, Modifiers::NONE)).1;
        self.commit(text, edits, index, expected);
    }

    fn commit(&mut self, label: &str, edits: Vec<Command>, index: usize, expected: f64) {
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter {index: i, value, ..}]
            if *i == index && (*value - expected).abs() < 1e-6),
            "{label} {edits:?}"
        );
        self.song.apply(self.song.stamp(), &edits).unwrap();
    }

    fn verify_sound_and_history(&mut self, last_edit: impl FnOnce(&mut Self)) -> [f32; 32] {
        let before = self.song.document().manifest().clone();
        let dry = render(&self.song).0;
        last_edit(self);
        let after = self.song.document().manifest().clone();
        let (wet, scope) = render(&self.song);
        assert!(wet.iter().flatten().all(|v| v.is_finite()));
        assert!(wet.iter().flatten().any(|v| v.abs() > 0.01));
        assert!(
            dry.iter()
                .flatten()
                .zip(wet.iter().flatten())
                .any(|(a, b)| (a - b).abs() > 0.001)
        );
        self.song.undo(self.song.stamp()).unwrap();
        assert_eq!(self.song.document().manifest(), &before);
        assert_eq!(render(&self.song).0, dry);
        self.song.redo(self.song.stamp()).unwrap();
        assert_eq!(self.song.document().manifest(), &after);
        assert_eq!(render(&self.song).0, wet);
        let reopened = reopen(&self.song);
        assert_eq!(reopened.document().manifest()["tracks"], after["tracks"]);
        assert_eq!(render(&reopened).0, wet);
        scope
    }
}

fn render(song: &ProjectSession) -> (Vec<Frame>, [f32; 32]) {
    let value = &song.document().manifest()["tracks"][0]["devices"][0];
    let mut effect = Effect::prepare(value, 48_000, 128).unwrap();
    let observer = effect.enable_observation().unwrap();
    let mut pcm = vec![[0.; 2]; 3072];
    for (i, sample) in pcm.iter_mut().flatten().enumerate() {
        *sample = (((i * 73) % 251) as f32 - 125.) / 512.;
    }
    for (block, buf) in pcm.chunks_mut(128).enumerate() {
        effect.process(
            buf,
            ProcessContext {
                start_frame: block as u64 * 128,
                beat: block as f64 * 128. / 24_000.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
    }
    let mut scope = [0.; 32];
    assert_eq!(observer.read_scope(&mut scope), 32);
    (pcm, scope)
}

#[test]
fn flanger_comb_controls_and_feedback_snaps_survive_reopen() {
    let mut editor = Editor::new(23);
    editor.at("0.20 Hz");
    editor.type_value("Delay", "4 ms", 1, 40_f64.log(80.));
    editor.type_value("Stereo", "135°", 8, 0.75);
    editor.press("Saw", 5, 1.);
    editor.press("Sync", 6, 1.);
    editor.absent("0.20 Hz");
    editor.press("1/4D", 7, 0.375);
    editor.press("0", 3, 0.5);
    editor.press("+", 3, 0.5 + 0.7 / 1.9);
    let scope = editor.verify_sound_and_history(|ui| ui.press("−", 3, 0.5 - 0.7 / 1.9));
    assert!((scope[6] - 4. / 3.).abs() < 1e-6);
    editor.at("Delay 4.00 ms · Feedback -70%");
    editor.press("Hz", 6, 0.);
    editor.at("0.20 Hz");
}

#[test]
fn phaser_selects_each_stage_count_and_displays_the_octave_sweep() {
    let mut editor = Editor::new(24);
    editor.type_value("Center", "1 kHz", 1, 20_f64.log(100.));
    editor.type_value("Depth", "±1.5 oct", 2, 0.5);
    editor.type_value("Rate", "2 Hz", 0, 100_f64.log(400.));
    editor.press("Tri", 5, 0.5);
    editor.press("Sync", 6, 1.);
    editor.press("1/4T", 7, 0.75);
    for (n, stages) in [2, 4, 6, 8, 12].into_iter().enumerate() {
        let scope =
            editor.verify_sound_and_history(|ui| ui.press(&stages.to_string(), 9, n as f64 / 4.));
        assert_eq!(scope[24], stages as f32);
        assert_eq!(scope[25], stages as f32 / 2.);
        assert_eq!(scope[6], 3.);
    }
    editor.at("±1.5 oct");
    editor.press("Hz", 6, 0.);
    editor.at("2 Hz");
}

#[test]
fn chorus_modes_lock_only_the_ignored_control_and_keep_its_setting() {
    let mut editor = Editor::new(25);
    editor.type_value("Offset", "45°", 4, 0.25);
    editor.type_value("Width", "165%", 8, 0.825);
    editor.type_value("Dry/wet", "39%", 10, 0.39);
    editor.type_value("HPF", "200 Hz", 5, 0.5);
    editor.type_value("Warmth", "73%", 9, 0.73);
    editor.type_value("Feedback", "−45%", 7, 0.25);
    editor.press("Sync", 2, 1.);
    editor.press("1/8T", 3, 0.875);
    let scope = editor.verify_sound_and_history(|ui| ui.press("Ensemble", 1, 0.5));
    assert_eq!(
        [scope[10], scope[19], scope[21], scope[22]],
        [6., 3., 200., 165.]
    );
    editor.at("Offset · 3 × 120°");
    editor.absent("45°");
    editor.at("39%");
    let scope = editor.verify_sound_and_history(|ui| ui.press("Vibrato", 1, 1.));
    assert_eq!([scope[14], scope[19], scope[20]], [48000., 2., 2.]);
    editor.at("Dry/wet · wet only");
    editor.at("45°");
    editor.absent("39%");
    editor.verify_sound_and_history(|ui| ui.press("Classic", 1, 0.));
    editor.at("39%");
    editor.at("45°");
    editor.at("73%");
    let scope = editor.verify_sound_and_history(|ui| ui.type_value("HPF", "off", 5, 0.));
    assert_eq!(scope[21], 0.);
    editor.at("Off");
}

#[test]
fn orbit_switches_shape_to_glide_without_losing_the_free_rate_or_phase() {
    let mut editor = Editor::new(9);
    editor.at("Shape");
    editor.type_value("Rate", "2.5 Hz", 0, 250_f64.log(4000.));
    editor.type_value("Phase", "270 deg", 4, 0.75);
    editor.press("S&H", 2, 1.);
    editor.absent("Shape");
    editor.type_value("Glide", "40%", 3, 0.4);
    editor.press("Sync", 6, 1.);
    editor.absent("2.50 Hz");
    editor.press("1/16D", 7, 0.8);
    let scope = editor.verify_sound_and_history(|ui| ui.press("Sqr", 2, 0.75));
    assert!((scope[7] - 16. / 3.).abs() < 1e-6);
    editor.at("Shape");
    editor.at("40%");
    editor.at("270°");
    editor.press("Hz", 6, 0.);
    editor.at("2.50 Hz");
    editor.press("0°", 4, 0.);
    editor.at("Tremolo");
    editor.press("90°", 4, 0.25);
    editor.at("Offset pan");
    editor.press("180°", 4, 0.5);
    editor.at("Auto-pan");
}

#[test]
fn orbit_meter_text_is_the_gain_and_the_period_covers_one_cycle() {
    use crate::devices_editor::effect_panel::tests::frame_with_live;
    use ndms_session::DeviceKind;
    let mut song = session(9);
    let device = song
        .device_id(song.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    let changes = [(1, 0.5), (2, 0.75), (6, 1.), (7, 7. / 15.)].map(|(index, value)| {
        Command::SetDeviceParameter {
            device,
            index,
            value,
        }
    });
    song.apply(song.stamp(), &changes).unwrap();
    let mut fx = Effect::prepare(
        &song.document().manifest()["tracks"][0]["devices"][0],
        48000,
        128,
    )
    .unwrap();
    let observer = fx.enable_observation().unwrap();
    fx.process(
        &mut [[0.25, 0.25]; 128],
        ProcessContext {
            start_frame: 0,
            beat: 0.,
            bpm: 120.,
            playing: true,
            beats_per_bar: 4.,
            sidechain: None,
        },
    );
    let mut scope = [0.; 32];
    assert_eq!(observer.read_scope(&mut scope), 32);
    assert!((scope[1] + 12.0412).abs() < 1e-3);
    assert!((scope[2] + 18.0618).abs() < 1e-3);
    let output = frame_with_live(
        &test_context(),
        &song,
        vec![],
        700.,
        Some((48000., &observer)),
    )
    .0;
    for label in [
        "Out L · 0.0 dB",
        "Out R · -6.0 dB",
        "2.00 Hz · Period 500 ms",
    ] {
        assert!(
            find_text_position(&output.shapes, label).is_some(),
            "{label}"
        );
    }
}

#[test]
fn every_note_selects_the_matching_tempo_division_on_its_own_card() {
    for (kind, names, sync, rate) in [
        (
            9,
            "4/1 2/1 1/1 1/2D 1/2 1/2T 1/4D 1/4 1/4T 1/8D 1/8 1/8T 1/16D 1/16 1/16T 1/32",
            6,
            7,
        ),
        (23, "2/1 1/1 1/2 1/4D 1/4 1/4T 1/8 1/8T 1/16", 6, 6),
        (24, "4/1 2/1 1/1 1/2 1/4D 1/4 1/4T 1/8 1/16", 6, 6),
        (25, "4/1 2/1 1/1 1/2 1/4 1/4T 1/8 1/8T 1/16", 2, 10),
    ] {
        let mut editor = Editor::new(kind);
        editor.press("Sync", sync, 1.);
        let count = names.split_whitespace().count();
        for (index, name) in names.split_whitespace().enumerate() {
            editor.press(name, sync + 1, index as f64 / (count - 1) as f64);
            let (num, den) = name.trim_end_matches(['D', 'T']).split_once('/').unwrap();
            let beats = 4. * num.parse::<f64>().unwrap() / den.parse::<f64>().unwrap();
            let ratio = if name.ends_with('D') {
                1.5
            } else if name.ends_with('T') {
                2. / 3.
            } else {
                1.
            };
            let hz = 2. / (beats * ratio);
            let (_, scope) = render(&editor.song);
            assert!((f64::from(scope[rate]) - hz).abs() < 1e-6, "{kind} {name}");
            let text = if kind == 9 {
                format!("{hz:.2} Hz · Period {:.0} ms", 1000. / hz)
            } else {
                format!("{hz:.2} Hz · 2 × {:.2} s", hz.recip())
            };
            editor.at(&text);
        }
    }
}

#[test]
fn sweep_readouts_follow_polarity_and_keep_null_depth_without_a_notch() {
    let mut flanger = Editor::new(23);
    flanger.at("First L notch 200 Hz");
    flanger.at("Null −13.7 dB");
    flanger.at("positive · L 2.50 · R 2.50 ms");
    flanger.press("−", 3, 0.5 - 0.7 / 1.9);
    flanger.at("First L notch 399 Hz");
    flanger.at("negative · L 2.50 · R 2.50 ms");

    let mut phaser = Editor::new(24);
    phaser.type_value("Feedback", "-70%", 3, 0.5 - 0.7 / 1.9);
    phaser.press("2", 9, 0.);
    phaser.at("First L notch —");
    phaser.at("Null −13.7 dB");
    phaser.press("4", 9, 0.25);
    phaser.at("First L notch 800 Hz");
    let chorus = Editor::new(25);
    chorus.at("Delay 6.00–10.00 ms");
    chorus.at("Detune ±17.3 ct");
}

#[test]
fn compact_synced_rate_edits_the_division_and_view_is_silent() {
    for (kind, sync, view, sixteenth, half) in [
        (9, 6, 8, 13. / 15., 4. / 15.),
        (23, 6, 9, 1., 2. / 8.),
        (24, 6, 10, 1., 3. / 8.),
        (25, 2, 11, 1., 3. / 8.),
    ] {
        let mut editor = Editor::new(kind);
        editor.press("Sync", sync, 1.);
        editor.press("1/16", sync + 1, sixteenth);
        let large = render(&editor.song).0;
        let song = &mut editor.song;
        let device = song
            .device_id(
                song.track_id(0).unwrap(),
                ndms_session::DeviceKind::Audio,
                0,
            )
            .unwrap();
        song.apply(
            song.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: view,
                value: 1.,
            }],
        )
        .unwrap();
        assert_eq!(render(song).0, large);
        editor.absent("Rate Hz");
        let at = editor.at("1/16");
        assert!(
            editor
                .draw(click(at, PointerButton::Primary, Modifiers::NONE))
                .1
                .is_empty()
        );
        editor.draw(vec![]);
        editor.verify_sound_and_history(|ui| ui.press("1/2", sync + 1, half));
        editor.at("1/2");
    }
}
