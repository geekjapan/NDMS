// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, Rect, Vec2};
use ndms_engine::{LiveMidiEvent, Renderer};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, tests as editor};

#[test]
fn f1257_parameter_list_names_the_wave_and_uses_the_synced_rate_without_rewriting_it() {
    use crate::devices_editor::parameters::{parameter_groups, parameters};
    let mut h = Harness::new(640.);
    h.seed(&[("lfosync", 1.), ("lforate", 0.701), ("lfopitch", 0.25)]);
    let native = instrument_values(&h.session);
    let node = &h.session.document().manifest()["tracks"][0]["instrument"];
    let params = parameters(DeviceKind::Instrument, node, Some(&Ok(native))).unwrap();
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640., 2400.))),
        ..Default::default()
    };
    let out = h.ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            for group in params.chunks(12).take(6) {
                parameter_groups(ui, group, None, |_, _| panic!("display changed a value"));
            }
        });
    });
    for label in [
        "Osc 1 wave",
        "Saw",
        "8′",
        "Mixer drive",
        "LFO rate",
        "1/8",
        "−300 c",
        "−2.9 dB",
    ] {
        position(&out, label);
    }
}

#[test]
fn f1257_musical_inputs_preserve_native_scales_and_reject_incompatible_units() {
    let mut values = instrument_values(&Harness::new(640.).session);
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == KIND)
        .unwrap();
    for (index, p) in registration.parameters.iter().enumerate() {
        if !(67..145).contains(&index) {
            let (_, scale) = units::display(p.id, &values).unwrap();
            for raw in [0., 0.25, 0.5, 0.75, 1.] {
                let shown = scale.format(raw);
                let typed = scale
                    .parse(&shown)
                    .unwrap_or_else(|| panic!("{} {shown}", p.id));
                assert_eq!(scale.format(typed), shown, "{}", p.id);
            }
            for invalid in ["NaN", "inf", "3/0", "300 watts"] {
                assert_eq!(scale.parse(invalid), None, "{}", p.id);
            }
        }
    }
    for (id, text, expected) in [
        ("o4oct", "16'", 0.25),
        ("o4freq", "−3.5 st", 0.25),
        ("o3wave", "pulse", 1.),
        ("mix3", "3.6", 0.36),
        ("cutoff", "2 kHz", 2. / 3.),
        ("reso", "2.5", 0.25),
        ("fenvamt", "+5", 0.75),
        ("spacing", "−3 oct", 0.),
        ("lfopitch", "-300 c", 0.25),
        ("lfopitch", "+300 ¢", 0.75),
        ("lforate", "30 Hz", 1.),
        ("glide", "0.5 s", 2. / 3.),
        ("glide", "off", 0.),
        ("volume", "0 dB", std::f64::consts::FRAC_1_SQRT_2),
        ("volume", "−∞ dB", 0.),
        ("dlytime", "1.5 s", 1.),
        ("dlyspacing", "−250 ms", 0.25),
        ("dlyping", "Ping", 1.),
        ("dlyping", "Stereo", 0.),
    ] {
        let (_, scale) = units::display(id, &values).unwrap();
        assert!(
            (scale.parse(text).unwrap() - expected).abs() < 1e-7,
            "{id}: {text}"
        );
    }
    values[parameter_index("lfosync")] = 1.;
    let (_, rate) = units::display("lforate", &values).unwrap();
    assert_eq!(rate.parse("0.5 Hz"), None);
    for (i, name) in [
        "8 bar", "4 bar", "2 bar", "1 bar", "1/2", "1/4.", "1/4", "1/8.", "1/4T", "1/8", "1/8T",
        "1/16", "1/16T", "1/32",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(rate.parse(name), Some(i as f64 / 13.));
    }
}

impl Harness {
    fn press(&mut self, label: &str) -> Vec<Command> {
        let (frame, pending) = self.frame(vec![]);
        assert!(pending.is_empty());
        self.click(&frame, label).1
    }

    fn edit(&mut self, label: &str, id: &str, expected: f32) {
        let edits = self.press(label);
        self.check_edit(edits, id, expected);
    }

    fn check_edit(&mut self, edits: Vec<Command>, id: &str, expected: f32) {
        assert_eq!(edits.len(), 1, "{id} {edits:?}");
        let mut values = instrument_values(&self.session);
        self.apply(&edits);
        let index = parameter_index(id);
        let result = instrument_values(&self.session);
        assert!(
            (result[index] - expected).abs() < 1e-6,
            "{id} {} != {expected}",
            result[index]
        );
        values[index] = result[index];
        assert_eq!(result, values, "{id} affected another control");
    }

    fn type_value(&mut self, initial: &str, text: &str) -> Vec<Command> {
        use crate::devices_editor::effect_panel::tests::key;
        let (frame, _) = self.frame(vec![]);
        assert!(
            self.frame(alt_click(position(&frame, initial)))
                .1
                .is_empty()
        );
        self.frame(vec![]);
        assert!(self.ctx.wants_keyboard_input(), "{initial}");
        assert!(self.frame(vec![Event::Text(text.into())]).1.is_empty());
        self.frame(key(egui::Key::Enter, Modifiers::NONE)).1
    }

    fn type_edit(&mut self, initial: &str, text: &str, id: &str, expected: f32) {
        let edits = self.type_value(initial, text);
        self.check_edit(edits, id, expected);
    }
}

#[test]
fn f1257_oscillators_mixer_and_drive_preserve_the_patch_and_sequence() {
    let mut h = Harness::new(780.);
    h.seed(&[
        ("sp8", 0.67),
        ("c1src", 1. / 63.),
        ("c1dst", 6. / 63.),
        ("c1amt", 0.65),
    ]);
    let before = instrument_values(&h.session);
    let (frame, _) = h.frame(vec![]);
    for label in [
        "Osc · Mix",
        "Master",
        "8′",
        "+0.05 st",
        "−0.04 st",
        "+0.08 st",
        "PWM",
        "Noise",
        "EXT",
    ] {
        position(&frame, label);
    }
    h.edit("Pulse", "o1wave", 1.);
    h.edit("Sync → 1", "o2sync", 1.);
    h.edit("Sync → 3", "o4sync", 1.);
    h.edit("Pink", "noisecolor", 1.);
    h.edit("Mixer drive", "mixdrive", 1.);
    h.type_edit("8′", "16", "o1oct", 0.25);
    h.type_edit("−0.04 st", "-3.50 st", "o3freq", 0.25);
    h.type_edit("7.5", "5", "mix1", 0.5);
    h.type_edit("40%", "80%", "pw", 0.8);
    let after = instrument_values(&h.session);
    for _ in 0..9 {
        h.session.undo(h.session.stamp()).unwrap();
    }
    assert_eq!(instrument_values(&h.session), before);
    for _ in 0..9 {
        h.session.redo(h.session.stamp()).unwrap();
    }
    assert_eq!(instrument_values(&h.session), after);
}

#[test]
fn f1257_narrow_oscillator_drag_commits_once_and_cancels_after_revision() {
    let mut h = Harness::new(248.);
    let (frame, _) = h.frame(vec![]);
    let start = position(&frame, "+0.05 st");
    let before = instrument_values(&h.session);
    let edits = h.drag(start, start - egui::vec2(0., 35.));
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter{index, value,..}] if *index == parameter_index("o2freq") && *value > 0.6)
    );
    h.apply(&edits);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
    h.frame(vec![]);
    h.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
    assert!(
        h.frame(vec![Event::PointerMoved(start - egui::vec2(0., 45.))])
            .1
            .is_empty()
    );
    h.seed(&[("o2freq", 0.17)]);
    assert!(h.frame(vec![pointer(start, false)]).1.is_empty());
    assert_eq!(
        instrument_values(&h.session)[parameter_index("o2freq")],
        0.17
    );
}

#[test]
fn f1257_dual_ladder_uses_tenths_for_resonance_and_octaves_for_spacing() {
    use crate::devices_editor::effect_panel::tests::key;
    let mut h = Harness::new(780.);
    assert!(h.press("Filters").is_empty());
    h.edit("HP/LP ser", "filtmode", 0.);
    h.edit("HP/LP st", "filtmode", 1.);
    h.edit("LP/LP st", "filtmode", 0.5);
    h.edit("Bass comp", "basscomp", 1.);
    h.edit("0", "kbdtrk", 0.);
    h.type_edit("+0.5 oct", "-1.5 oct", "spacing", 0.25);
    h.type_edit("+3.2", "-5", "fenvamt", 0.25);
    let (frame, _) = h.frame(vec![]);
    let plot = frame
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if r.fill == theme::WELL && (r.rect.height() - 104.).abs() < 0.1 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .unwrap();
    assert!(h.frame(alt_click(plot.center())).1.is_empty());
    for (id, text, expected) in [("cutoff", "2 kHz", 2. / 3.), ("reso", "6.5", 0.65)] {
        h.frame(vec![]);
        assert!(h.ctx.wants_keyboard_input());
        assert!(h.frame(vec![Event::Text(text.into())]).1.is_empty());
        let edits = h.frame(key(egui::Key::Tab, Modifiers::NONE)).1;
        h.check_edit(edits, id, expected);
    }
    h.frame(vec![]);
    h.frame(key(egui::Key::Escape, Modifiers::NONE));
    let (frame, _) = h.frame(vec![]);
    position(&frame, "2.0 kHz");
    position(&frame, "6.5");
    let before = instrument_values(&h.session);
    let edits = h.drag(
        plot.center(),
        plot.center() + egui::vec2(plot.width() / 4., plot.height() / 4.),
    );
    assert_eq!(edits.len(), 2);
    h.apply(&edits);
    let after = instrument_values(&h.session);
    assert!((after[parameter_index("cutoff")] - 0.75).abs() < 1e-5);
    assert!((after[parameter_index("reso")] - 0.25).abs() < 1e-5);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), after);
}

#[test]
fn f1257_contours_keep_separate_shape_times_levels_and_live_handles() {
    let mut h = Harness::new(780.);
    assert!(h.press("Env").is_empty());
    h.edit("Lin", "fenvexp", 0.);
    h.type_edit("1.0 ms", "100 ms", "fattack", 0.5);
    h.type_edit("1.0 ms", "10 s", "aattack", 1.);
    h.type_edit("40%", "25%", "fsustain", 0.25);
    h.type_edit("85%", "60%", "asustain", 0.6);
    h.type_edit("0%", "−50%", "fdcurve", 0.25);
    let (frame, _) = h.frame(vec![]);
    position(&frame, "Filter envelope");
    position(&frame, "Amplitude envelope");
    assert_eq!(
        frame
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Circle(c) if (c.radius - 3.5).abs() < 0.01))
            .count(),
        6
    );
}

#[test]
fn f1257_lfo_sync_keeps_the_rate_and_routes_signed_pitch() {
    let mut h = Harness::new(248.);
    h.seed(&[("lforate", 0.), ("lfopwm", 0.19)]);
    assert!(h.press("LFO · Delay").is_empty());
    for (name, normalized) in [
        ("Ramp up", 0.2),
        ("Ramp down", 0.4),
        ("Square", 0.6),
        ("S&H", 0.8),
        ("Smooth random", 1.),
        ("Sine", 0.),
    ] {
        h.edit(name, "lfowave", normalized);
    }
    h.edit("Sync", "lfosync", 1.);
    h.type_edit("8 bar", "1/8T", "lforate", 10. / 13.);
    h.edit("2 + 4", "lfodest", 1.);
    h.type_edit("0 c", "-300 c", "lfopitch", 0.25);
    h.type_edit("19%", "45%", "lfopwm", 0.45);
    h.edit("Sync", "lfosync", 0.);
    let (frame, _) = h.frame(vec![]);
    let hz = 0.05 * 600f64.powf(10. / 13.);
    h.type_edit(&format!("{hz:.2} Hz"), "30 Hz", "lforate", 1.);
    position(&frame, "−300 c");
    assert!(h.type_value("30 Hz", "1/8T").is_empty());
}

#[test]
fn f1257_delay_reads_both_taps_and_switches_from_ping_to_stereo() {
    let mut h = Harness::new(780.);
    h.seed(&[("dlytime", 0.), ("dlyspacing", 0.5), ("dlymix", 0.12)]);
    assert!(h.press("LFO · Delay").is_empty());
    let (frame, _) = h.frame(vec![]);
    position(&frame, "Analog delay · BBD");
    position(&frame, "L 20 · R 20 ms");
    let taps = |out: &egui::FullOutput| {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.rect.width() == 3.
                        && (r.fill == theme::color(theme::SOLO)
                            || r.fill == theme::color(theme::MUTED)) =>
                {
                    Some(r.rect.center().x)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let ping = taps(&frame);
    assert!(
        ping.len() >= 3 && ping[1] > ping[0] && ping[2] > ping[1],
        "{ping:?}"
    );
    h.edit("Stereo", "dlyping", 0.);
    let stereo = taps(&h.frame(vec![]).0);
    assert!(
        stereo.len() >= 4 && stereo[0] == stereo[1] && stereo[2] == stereo[3],
        "{stereo:?}"
    );
    h.edit("Digital", "dlydigital", 1.);
    h.type_edit("0 ms", "-500 ms", "dlyspacing", 0.);
    position(&h.frame(vec![]).0, "L 20 · R 5 ms");
    h.type_edit("20 ms", "1.5 s", "dlytime", 1.);
    h.type_edit("−500 ms", "+500 ms", "dlyspacing", 1.);
    h.type_edit("35%", "55%", "dlyfb", 0.55);
    h.type_edit("12%", "37%", "dlymix", 0.37);
    let (frame, _) = h.frame(vec![]);
    position(&frame, "L 1500 · R 2000 ms");
    position(&frame, "fb 55% · digital");
}

#[test]
fn f1257_all_pages_fit_a_narrow_editor() {
    let mut h = Harness::new(248.);
    for label in [
        "Filters",
        "Env",
        "LFO · Delay",
        "Voice / Output",
        "Osc · Mix",
        "Sequencer",
    ] {
        assert!(h.press(label).is_empty());
        assert!(h.frame(vec![]).1.is_empty());
    }
}

#[test]
fn f1257_output_edits_decibels_time_and_range_without_a_second_list() {
    let mut h = Harness::new(780.);
    assert!(h.press("Voice / Output").is_empty());
    let frame = h.frame(vec![]).0;
    assert!(editor::find_text_position(&frame.shapes, "Parameters 13–24").is_none());
    position(&frame, "±2 st");
    h.type_edit("−2.9 dB", "0 dB", "volume", std::f32::consts::FRAC_1_SQRT_2);
    h.type_edit("0.0 st", "+0.5 st", "tune", 0.625);
    h.type_edit("off", "500 ms", "glide", 2. / 3.);
    h.type_edit("2 st", "12 st", "bendrange", 1.);
    h.edit("×4", "oversample", 1.);
    h.edit("Aftertouch → cut", "atcut", 1.);
    h.edit("Velocity → VCA", "velvca", 1.);
    h.type_edit("25%", "50%", "drift", 0.5);
    let frame = h.frame(vec![]).0;
    for label in ["±12 st", "500 ms", "+0.5 st", "50%"] {
        position(&frame, label);
    }
}

#[test]
fn f1257_render_changes_with_card_edits_and_repeats_after_history_and_reopen() {
    fn render(session: &ProjectSession) -> Vec<[f32; 2]> {
        let doc = session.document();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["midiClips"] = json!([{
            "startBeat": 0, "lengthBeats": 1, "active": true,
            "notes": [{"pitch": 60, "start": 0, "length": 0.25, "velocity": 0.8}]
        }]);
        let doc = doc.with_manifest(manifest).unwrap();
        let pcm = Renderer::prepare(&doc, 48_000)
            .unwrap()
            .render(12_000, 128)
            .unwrap()
            .frames;
        assert!(pcm.iter().flatten().all(|v| v.is_finite()));
        pcm
    }

    let mut h = Harness::new(780.);
    h.seed(&[
        ("dlytime", 0.),
        ("dlyspacing", 0.5),
        ("c1src", 1. / 63.),
        ("c1dst", 10. / 63.),
        ("c1amt", 0.65),
        ("sp9", 0.875),
    ]);
    let before = instrument_values(&h.session);
    let initial = render(&h.session);
    assert!(initial.iter().flatten().any(|v| v.abs() > 0.001));
    let mut previous = initial.clone();
    let mut edits = 0;
    let mut changed = |h: &Harness, id: &str| {
        let current = render(&h.session);
        let peak = previous
            .iter()
            .flatten()
            .zip(current.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(peak > 1e-4, "{id} had no effect");
        println!("{id} max |ΔPCM| = {peak:.6}");
        edits += 1;
        previous = current;
    };
    h.edit("Pulse", "o1wave", 1.);
    changed(&h, "wave");
    h.type_edit("7.5", "9", "mix1", 0.9);
    changed(&h, "mixer");
    h.edit("Mixer drive", "mixdrive", 1.);
    changed(&h, "drive");
    assert!(h.press("Filters").is_empty());
    h.edit("HP/LP ser", "filtmode", 0.);
    changed(&h, "ladder");
    assert!(h.press("Env").is_empty());
    h.type_edit("1.0 ms", "100 ms", "fattack", 0.5);
    changed(&h, "filter attack");
    h.type_edit("1.0 ms", "100 ms", "aattack", 0.5);
    changed(&h, "amp attack");
    assert!(h.press("LFO · Delay").is_empty());
    h.type_edit("0 c", "+300 c", "lfopitch", 0.75);
    changed(&h, "LFO pitch");
    h.type_edit("0%", "70%", "lfocut", 0.7);
    changed(&h, "LFO cutoff");
    h.type_edit("0%", "20%", "lfopwm", 0.2);
    changed(&h, "LFO PWM");
    h.type_edit("0%", "50%", "dlymix", 0.5);
    changed(&h, "BBD");
    h.edit("Digital", "dlydigital", 1.);
    changed(&h, "digital");
    h.edit("Stereo", "dlyping", 0.);
    changed(&h, "stereo");
    assert!(h.press("Voice / Output").is_empty());
    h.type_edit(
        "−2.9 dB",
        "-9 dB",
        "volume",
        (10f32.powf(-9. / 20.) / 2.).sqrt(),
    );
    changed(&h, "output");
    let final_values = instrument_values(&h.session);
    for _ in 0..edits {
        h.session.undo(h.session.stamp()).unwrap();
    }
    assert_eq!(instrument_values(&h.session), before);
    assert_eq!(render(&h.session), initial);
    for _ in 0..edits {
        h.session.redo(h.session.stamp()).unwrap();
    }
    assert_eq!(instrument_values(&h.session), final_values);
    assert_eq!(render(&h.session), previous);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("edited-consort.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(instrument_values(&reopened), final_values);
    assert_eq!(render(&reopened), previous);
}

struct Harness {
    session: ProjectSession,
    editor: DeviceEditor,
    ctx: Context,
    width: f32,
}

impl Harness {
    fn new(width: f32) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 1, "name": "Patch", "instrument": {"kind": 15}}]
            }))
            .unwrap();
        let mut harness = Self {
            session: ProjectSession::new(document),
            editor: DeviceEditor::default(),
            ctx: editor::test_context(),
            width,
        };
        let (output, commands) = harness.frame(vec![]);
        assert!(commands.is_empty());
        assert!(harness.click(&output, "Consort").1.is_empty());
        harness
    }

    fn renderer(&mut self) -> Renderer {
        let mut renderer = Renderer::prepare(self.session.document(), 48_000).unwrap();
        let stamp = self.session.stamp();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        self.editor.device_meters =
            crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
        renderer
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        let modifiers = events
            .iter()
            .find_map(|event| match event {
                Event::PointerButton { modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .unwrap_or_default();
        let track = self.session.track_id(0);
        self.editor.refresh(&self.session, track);
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(self.width, 1140.0),
                )),
                modifiers,
                events,
                ..Default::default()
            },
            |ctx| {
                commands.clear();
                egui::CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    self.editor.show(ui, &self.session, track, &mut commands);
                    assert!(
                        ui.min_rect().right() <= right + 1.0,
                        "{} exceeds {right}",
                        ui.min_rect().right()
                    );
                });
            },
        );
        (output, commands)
    }

    fn click(
        &mut self,
        output: &egui::FullOutput,
        label: &str,
    ) -> (egui::FullOutput, Vec<Command>) {
        let at = position(output, label);
        self.frame(vec![
            Event::PointerMoved(at),
            pointer(at, true),
            pointer(at, false),
        ])
    }

    fn drag(&mut self, from: Pos2, to: Pos2) -> Vec<Command> {
        assert!(
            self.frame(vec![Event::PointerMoved(from), pointer(from, true)])
                .1
                .is_empty()
        );
        assert!(self.frame(vec![Event::PointerMoved(to)]).1.is_empty());
        self.frame(vec![pointer(to, false)]).1
    }

    fn apply(&mut self, edits: &[Command]) {
        assert!(!edits.is_empty());
        self.session
            .apply_manual(self.session.stamp(), edits)
            .unwrap();
    }

    fn seed(&mut self, assignments: &[(&str, f64)]) {
        let track = self.session.track_id(0).unwrap();
        let device = self
            .session
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let commands: Vec<_> = assignments
            .iter()
            .map(|&(id, value)| Command::SetDeviceParameter {
                device,
                index: parameter_index(id),
                value,
            })
            .collect();
        self.apply(&commands);
    }
}

fn parameter_index(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == 15)
        .unwrap()
        .parameters
        .iter()
        .position(|param| param.id == id)
        .unwrap()
}

fn instrument_values(session: &ProjectSession) -> Vec<f32> {
    let doc = session.document();
    ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
        .unwrap()
}

fn slot(values: &[f32], n: usize) -> [f32; 3] {
    ["src", "dst", "amt"].map(|field| values[parameter_index(&format!("c{n}{field}"))])
}

fn position(output: &egui::FullOutput, expected: &str) -> Pos2 {
    editor::text_position(&output.shapes, expected)
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn alt_click(at: Pos2) -> Vec<Event> {
    let mut events = vec![Event::PointerMoved(at)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos: at,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::ALT,
    }));
    events
}

#[test]
fn consort_feedback_cables_commit_once_and_survive_save_then_pull_from_jack() {
    let mut harness = Harness::new(780.0);
    let (summary, _) = harness.frame(vec![]);
    position(&summary, "0 / 12 cables · 42 points");
    harness.click(&summary, "Cables");
    let (strip, _) = harness.frame(vec![]);
    let from = position(&strip, "○ F");
    let ext = position(&strip, "○ Ext");
    let wrong_side = position(&strip, "○ O1");
    assert!(harness.drag(from, wrong_side).is_empty());
    let initial = instrument_values(&harness.session);
    let edits = harness.drag(ext, from);
    harness.apply(&edits);
    let connected = instrument_values(&harness.session);
    assert_eq!(slot(&connected, 1), [9.0 / 63.0, 19.0 / 63.0, 0.75]);
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(instrument_values(&harness.session), initial);
    harness.session.redo(harness.session.stamp()).unwrap();
    assert_eq!(instrument_values(&harness.session), connected);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("consort.nota");
    ndms_storage::save_as(harness.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(instrument_values(&reopened), connected);
    let (strip, _) = harness.frame(vec![]);
    position(&strip, "Filt out → Ext in");
    let from = position(&strip, "● F");
    let vca = position(&strip, "○ VI");
    let edits = harness.drag(from, vca);
    harness.apply(&edits);
    let (strip, _) = harness.frame(vec![]);
    let from = position(&strip, "● F");
    let (_, edits) = harness.frame(alt_click(from));
    harness.apply(&edits);
    assert_eq!(instrument_values(&harness.session), initial);
    let (strip, _) = harness.frame(vec![]);
    position(&strip, "0 / 12 cables · 42 points");
}

#[test]
fn consort_rejects_stale_drag_after_preset_or_project_revision() {
    let mut harness = Harness::new(780.0);
    let (summary, _) = harness.frame(vec![]);
    harness.click(&summary, "Cables");
    let (strip, _) = harness.frame(vec![]);
    let lfo = position(&strip, "○ LFO");
    let rate = position(&strip, "○ Rate");
    assert!(
        harness
            .frame(vec![Event::PointerMoved(lfo), pointer(lfo, true)])
            .1
            .is_empty()
    );
    assert!(harness.frame(vec![Event::PointerMoved(rate)]).1.is_empty());
    harness.seed(&[
        ("c1src", 2.0 / 63.0),
        ("c1dst", 15.0 / 63.0),
        ("c1amt", 0.3),
    ]);
    let current = instrument_values(&harness.session);
    assert!(harness.frame(vec![pointer(rate, false)]).1.is_empty());
    assert_eq!(instrument_values(&harness.session), current);
}

#[test]
fn consort_matrix_drag_edits_signed_depth_at_narrow_width() {
    let mut harness = Harness::new(248.0);
    let (summary, _) = harness.frame(vec![]);
    harness.click(&summary, "Matrix");
    let (matrix, _) = harness.frame(vec![]);
    let from = position(&matrix, "·");
    let edits = harness.drag(from, from + Vec2::new(0.0, 80.0));
    harness.apply(&edits);
    assert_eq!(
        slot(&instrument_values(&harness.session), 1),
        [1.0 / 63.0, 4.0 / 63.0, 0.35]
    );
    let (matrix, _) = harness.frame(vec![]);
    position(&matrix, "-30%");
}

#[test]
fn consort_overlay_displays_all_points_reports_capacity_and_clears_in_one_undo() {
    let mut harness = Harness::new(940.0);
    let mut assignments = Vec::new();
    for slot in 1..=12 {
        assignments.push((format!("c{slot}src"), slot as f64 / 63.0));
        assignments.push((format!("c{slot}dst"), 1.0 / 63.0));
    }
    harness.seed(
        &assignments
            .iter()
            .map(|(id, value)| (id.as_str(), *value))
            .collect::<Vec<_>>(),
    );
    let full = instrument_values(&harness.session);
    let (summary, _) = harness.frame(vec![]);
    position(&summary, "12 / 12 cables · 42 points");
    harness.click(&summary, "Expand");
    harness.frame(vec![]);
    let (overlay, _) = harness.frame(vec![]);
    for &(label, _) in &OUTPUTS {
        let patched = format!("● {label}");
        let unpatched = format!("○ {label}");
        assert!(
            editor::find_text_position(&overlay.shapes, &patched)
                .or_else(|| editor::find_text_position(&overlay.shapes, &unpatched))
                .is_some(),
            "{label}"
        );
    }
    for &(label, _) in &INPUTS {
        let patched = format!("● {label}");
        let unpatched = format!("○ {label}");
        assert!(
            editor::find_text_position(&overlay.shapes, &patched)
                .or_else(|| editor::find_text_position(&overlay.shapes, &unpatched))
                .is_some(),
            "{label}"
        );
    }
    let from = position(&overlay, "○ Velocity");
    let to = position(&overlay, "○ VCA in");
    assert!(harness.drag(from, to).is_empty());
    let (overlay, _) = harness.frame(vec![]);
    position(&overlay, "All 12 cable slots are in use");
    let (_, edits) = harness.click(&overlay, "Clear all");
    harness.apply(&edits);
    let empty = instrument_values(&harness.session);
    for n in 1..=12 {
        assert_eq!(slot(&empty, n), [0.0, 0.0, 0.75]);
    }
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(instrument_values(&harness.session), full);
}

#[test]
fn consort_keyboard_and_accesskit_can_wire_jacks_and_keep_automation_addressable() {
    use egui::accesskit::{Action, ActionRequest};
    use ndms_session::{AutomationLaneKey, BuiltinAutomationEdit};

    fn accessible(output: &egui::FullOutput, label: &str, action: Action) -> Event {
        let target = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
            .unwrap_or_else(|| panic!("missing accessible {label}"))
            .0;
        Event::AccessKitActionRequest(ActionRequest {
            action,
            target,
            data: None,
        })
    }

    let mut harness = Harness::new(248.0);
    harness.ctx.enable_accesskit();
    let (summary, _) = harness.frame(vec![]);
    harness.click(&summary, "Cables");
    let (strip, _) = harness.frame(vec![]);
    assert!(
        harness
            .frame(vec![accessible(&strip, "LFO out · output", Action::Focus)])
            .1
            .is_empty()
    );
    let (selected, commands) = harness.frame(vec![Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(commands.is_empty());
    let (_, commands) = harness.frame(vec![accessible(
        &selected,
        "LFO rate · input",
        Action::Click,
    )]);
    harness.apply(&commands);
    assert_eq!(
        slot(&instrument_values(&harness.session), 1),
        [1.0 / 63.0, 1.0 / 63.0, 0.75]
    );

    let expected = AutomationLaneKey(2, -1, parameter_index("c1amt") as i64);
    harness.apply(&[Command::EditBuiltinAutomation {
        track: harness.session.track_id(0),
        expected,
        action: BuiltinAutomationEdit::AddInstrumentParameter { id: "c1amt".into() },
    }]);
    let lanes = harness.session.document().manifest()["tracks"][0]["automation"]
        .as_array()
        .unwrap();
    assert_eq!(lanes[0]["pluginParamId"], "c1amt");
    let owner = &harness.session.document().manifest()["tracks"][0];
    assert_eq!(
        AutomationLaneKey::named_instrument(owner, &lanes[0]),
        Some(expected)
    );
}

#[test]
fn voice_cells_follow_rendered_oscillators_and_clear_with_stale_meters() {
    let mut h = Harness::new(248.0);
    h.seed(&[("unison", 0.0)]);
    let mut renderer = h.renderer();
    let (idle, _) = h.frame(vec![]);
    position(&idle, "Para 0/4");
    let events = [60, 65].map(|pitch| {
        LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: u64::from(pitch),
                pitch,
                velocity: 0.8,
            },
        })
    });
    renderer.queue_live_midi(&events).unwrap();
    renderer.process_live_preview(&mut [[0.0; 2]; 1024], None);
    let (active, commands) = h.frame(vec![]);
    assert!(commands.is_empty());
    position(&active, "Para 2/4");
    for note in ["C4", "F4"] {
        let pos = position(&active, note);
        assert!(active.shapes.iter().any(|s| matches!(&s.shape,
            egui::Shape::Rect(r) if r.rect.contains(pos) && r.fill == theme::color(theme::AMBER_WELL))));
    }
    h.seed(&[("voicemode", 0.5)]);
    let (stale, _) = h.frame(vec![]);
    assert!(editor::find_text_position(&stale.shapes, "C4").is_none());
}

#[test]
fn step_brush_paints_one_undoable_stroke_and_alt_erases_at_narrow_width() {
    let mut h = Harness::new(248.0);
    let (summary, _) = h.frame(vec![]);
    h.click(&summary, "Sequencer");
    let (seq, _) = h.frame(vec![]);
    let (_, edits) = h.click(&seq, "Seq");
    h.apply(&edits);
    let (seq, _) = h.frame(vec![]);
    let (_, edits) = h.click(&seq, "×4");
    h.apply(&edits);
    let (seq, _) = h.frame(vec![]);
    h.click(&seq, "Ratchet");
    let (seq, _) = h.frame(vec![]);
    let first = position(&seq, "1");
    let second = position(&seq, "2");
    let initial = instrument_values(&h.session);
    let edits = h.drag(first, second);
    assert_eq!(edits.len(), 2);
    h.apply(&edits);
    let values = instrument_values(&h.session);
    assert_eq!(values[parameter_index("seqmode")], 0.5);
    assert_eq!(values[parameter_index("seqratchet")], 1.0);
    assert_eq!(
        values[parameter_index("st1")..=parameter_index("st2")],
        [1.0 / 3.0; 2]
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), initial);
    for (brush, value) in [("Tie", 2.0 / 3.0), ("Rest", 1.0), ("Note", 0.0)] {
        let (seq, _) = h.frame(vec![]);
        h.click(&seq, brush);
        let (_, edits) = h.frame(vec![
            Event::PointerMoved(first),
            pointer(first, true),
            pointer(first, false),
        ]);
        h.apply(&edits);
        assert_eq!(instrument_values(&h.session)[parameter_index("st1")], value);
    }
    let (_, edits) = h.frame(alt_click(first));
    h.apply(&edits);
    assert_eq!(instrument_values(&h.session)[parameter_index("st1")], 1.0);
}

#[test]
fn sequencer_highlight_follows_reverse_playback_and_stops_at_note_off() {
    let mut h = Harness::new(248.0);
    h.seed(&[
        ("seqmode", 0.5),
        ("seqrate", 1.0),
        ("seqorder", 0.5),
        ("seqlen", 0.2),
        ("seqswing", 0.0),
        ("seqlatch", 0.0),
        ("st3", 0.0),
        ("st4", 0.0),
    ]);
    let mut renderer = h.renderer();
    let event = |kind| {
        LiveMidiEvent::new(MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let (idle, _) = h.frame(vec![]);
    h.click(&idle, "Sequencer");
    let highlighted = |h: &mut Harness| {
        let (output, edits) = h.frame(vec![]);
        assert!(edits.is_empty());
        // The length input also displays "4". Only accept text inside the live step border.
        output.shapes.iter().find_map(|s| {
            let egui::Shape::Rect(r) = &s.shape else {
                return None;
            };
            if r.stroke != Stroke::new(2.0, theme::color(theme::AMBER)) {
                return None;
            }
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if r.rect.contains(t.pos + t.galley.size() * 0.5) => {
                    t.galley.text().parse::<usize>().ok()
                }
                _ => None,
            })
        })
    };
    assert_eq!(highlighted(&mut h), None);
    renderer
        .queue_live_midi(&[event(MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 61,
            velocity: 0.8,
        })])
        .unwrap();
    renderer.process_live_preview(&mut [[0.0; 2]; 1024], None);
    assert_eq!(highlighted(&mut h), Some(4));
    for _ in 0..2 {
        renderer.process_live_preview(&mut [[0.0; 2]; 1024], None);
    }
    assert_eq!(highlighted(&mut h), Some(3));
    renderer
        .queue_live_midi(&[event(MidiEventKind::NoteOff {
            note_id: 1,
            pitch: 61,
            velocity: 0,
        })])
        .unwrap();
    renderer.process_live_preview(&mut [[0.0; 2]; 128], None);
    assert_eq!(highlighted(&mut h), None);
}

#[test]
fn pitch_drag_keeps_the_pressed_step_and_preserves_ties_and_other_parameters() {
    let mut h = Harness::new(248.0);
    h.seed(&[
        ("st2", 2.0 / 3.0),
        ("sp2", 0.125),
        ("sp16", 0.71),
        ("dlytime", 0.723),
    ]);
    let before = instrument_values(&h.session);
    let (summary, _) = h.frame(vec![]);
    h.click(&summary, "Sequencer");
    let (seq, _) = h.frame(vec![]);
    position(&seq, "Pitch · ±24 st");
    let first = position(&seq, "1");
    let tie = position(&seq, "~");
    let origin = seq
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if r.rect.center().y > first.y
                    && r.fill == theme::color(theme::SOLO)
                    && (r.rect.center().x - first.x).abs() < 2.0 =>
            {
                Some(r.rect.center())
            }
            _ => None,
        })
        .expect("zero pitch on step 1");
    let edits = h.drag(origin, Pos2::new(tie.x, first.y));
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    let mut expected = before.clone();
    expected[parameter_index("sp1")] = 1.0;
    assert_eq!(instrument_values(&h.session), expected);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
    h.session.redo(h.session.stamp()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("pitch.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(instrument_values(&reopened), expected);
    let at = Pos2::new(tie.x, origin.y + 12.0);
    for value in [0.375, 0.5] {
        let (_, edits) = h.frame(vec![
            Event::PointerMoved(at),
            pointer(at, true),
            pointer(at, false),
        ]);
        h.apply(&edits);
        expected[parameter_index("sp2")] = value;
        assert_eq!(instrument_values(&h.session), expected);
    }
    h.frame(vec![Event::PointerMoved(origin), pointer(origin, true)]);
    h.seed(&[("sp1", 0.75)]);
    assert!(h.frame(vec![pointer(origin, false)]).1.is_empty());
    assert_eq!(instrument_values(&h.session)[parameter_index("sp1")], 0.75);
}

#[test]
fn voicing_and_arp_helpers_drive_playback_and_undo_without_rewriting_the_pattern() {
    let mut h = Harness::new(248.0);
    h.seed(&[("sp1", 0.0), ("st2", 2.0 / 3.0)]);
    let mut expected = instrument_values(&h.session);
    let (summary, _) = h.frame(vec![]);
    h.click(&summary, "Voice / Output");
    let (voices, _) = h.frame(vec![]);
    h.click(&voices, "Sequencer");
    for (label, id, value) in [
        ("Duo", "voicemode", 0.5),
        ("Multi trig", "multitrig", 0.0),
        ("Gated", "glidegated", 1.0),
        ("LCT", "glidetype", 0.5),
        ("Velocity → VCA", "velvca", 1.0),
        ("True poly · 16", "truepoly", 1.0),
        ("Arp", "seqmode", 1.0),
        ("3 oct", "arpoct", 1.0),
        ("Back", "seqorder", 0.5),
        ("1/32", "seqrate", 1.0),
        ("Latch", "seqlatch", 1.0),
    ] {
        let (panel, _) = h.frame(vec![]);
        let (_, edits) = h.click(&panel, label);
        assert_eq!(edits.len(), 1, "{label}");
        h.apply(&edits);
        expected[parameter_index(id)] = value;
        assert_eq!(instrument_values(&h.session), expected, "{label}");
    }
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(
        instrument_values(&h.session)[parameter_index("seqlatch")],
        0.0
    );
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), expected);
    let mut renderer = h.renderer();
    let notes = [
        MidiEventKind::NoteOn {
            note_id: 2,
            pitch: 60,
            velocity: 0.7,
        },
        MidiEventKind::NoteOff {
            note_id: 2,
            pitch: 60,
            velocity: 0,
        },
    ];
    for kind in notes {
        renderer
            .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind,
            })])
            .unwrap();
        renderer.process_live_preview(&mut [[0.0; 2]; 1024], None);
    }
    renderer.process_live_preview(&mut [[0.0; 2]; 1024], None);
    let (panel, commands) = h.frame(vec![]);
    assert!(commands.is_empty());
    position(&panel, "Playing C6");
    position(&panel, "Poly 1/16");
    position(&panel, "Pitch · Arp uses held notes");
}

#[test]
fn consort_cable_double_click_resets_only_depth_and_alt_still_types() {
    let mut h = Harness::new(620.);
    h.seed(&[
        ("c3src", 1. / 63.),
        ("c3dst", 4. / 63.),
        ("c3amt", 0.35),
        ("atten1", 0.24),
    ]);
    let before = instrument_values(&h.session);
    let (summary, _) = h.frame(vec![]);
    h.click(&summary, "Cables");
    let (strip, _) = h.frame(vec![]);
    assert!(h.click(&strip, "-30%").1.is_empty());
    let (strip, _) = h.frame(vec![]);
    let (_, edits) = h.click(&strip, "-30%");
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    let mut expected = before.clone();
    expected[parameter_index("c3amt")] = 0.75;
    assert_eq!(instrument_values(&h.session), expected);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), expected);
    let (strip, _) = h.frame(vec![]);
    let (_, edits) = h.frame(alt_click(position(&strip, "+50%")));
    assert!(edits.is_empty());
    position(&h.frame(vec![]).0, "Apply depth");
}

#[test]
fn consort_matrix_double_click_only_removes_the_same_cell() {
    let mut h = Harness::new(620.);
    h.seed(&[
        ("c1src", 1. / 63.),
        ("c1dst", 4. / 63.),
        ("c1amt", 0.35),
        ("c2src", 2. / 63.),
        ("c2dst", 4. / 63.),
        ("c2amt", 0.7),
    ]);
    let before = instrument_values(&h.session);
    let (summary, _) = h.frame(vec![]);
    h.click(&summary, "Matrix");
    for name in ["-30%", "+40%"] {
        let (matrix, _) = h.frame(vec![]);
        assert!(h.click(&matrix, name).1.is_empty());
    }
    let (matrix, _) = h.frame(vec![]);
    let (_, edits) = h.click(&matrix, "+40%");
    h.apply(&edits);
    let values = instrument_values(&h.session);
    assert_eq!(slot(&values, 1), slot(&before, 1));
    assert_eq!(slot(&values, 2), [0., 0., 0.75]);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
}
