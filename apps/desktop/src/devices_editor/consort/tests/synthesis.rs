// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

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
                parameter_groups(ui, group, None, None, |_, _| {
                    panic!("display changed a value")
                });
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
    for id in [
        "fattack", "fdecay", "frelease", "aattack", "adecay", "arelease",
    ] {
        let (_, time) = units::display(id, &values).unwrap();
        for (input, output) in [
            ("999.4 ms", "999 ms"),
            ("999.6 ms", "1.00 s"),
            ("1250 ms", "1.25 s"),
        ] {
            assert_eq!(time.format(time.parse(input).unwrap()), output, "{id}");
        }
    }
    values[parameter_index("lfosync")] = 1.;
    let (_, rate) = units::display("lforate", &values).unwrap();
    assert_eq!(rate.parse("0.5 Hz"), None);
    assert_eq!(rate.format(0.5), "1/8.");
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
    h.type_edit("1 ms", "100 ms", "fattack", 0.5);
    h.type_edit("1 ms", "10 s", "aattack", 1.);
    h.type_edit("40%", "25%", "fsustain", 0.25);
    h.type_edit("85%", "60%", "asustain", 0.6);
    h.type_edit("0%", "−50%", "fdcurve", 0.25);
    let (frame, _) = h.frame(vec![]);
    position(&frame, "100 ms");
    position(&frame, "10.00 s");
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
    assert!(h.type_value("30.0 Hz", "1/8T").is_empty());
}

#[test]
fn f1257_delay_reads_both_taps_and_switches_from_ping_to_stereo() {
    let mut h = Harness::new(780.);
    h.seed(&[("dlytime", 0.), ("dlyspacing", 0.5), ("dlymix", 0.12)]);
    assert!(h.press("LFO · Delay").is_empty());
    let (frame, _) = h.frame(vec![]);
    position(&frame, "Analog delay · BBD");
    position(&frame, "L 20 · R 20 ms");
    // ConsortViews.cs:278
    let taps = |out: &egui::FullOutput| {
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.rect.width() == 3.
                        && (r.fill == theme::role("VizInk")
                            || r.fill == theme::role("TextTertiary")) =>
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
    h.type_edit("1 ms", "100 ms", "fattack", 0.5);
    changed(&h, "filter attack");
    h.type_edit("1 ms", "100 ms", "aattack", 0.5);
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

#[test]
fn f1257_pitch_preview_recenters_and_mixer_drag_has_one_undo() {
    let mut h = Harness::new(780.);
    h.ctx.enable_accesskit();
    assert!(h.press("Voice / Output").is_empty());
    let stamp = h.session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let (mut control, mut audio) = ndms_realtime::connect(h.renderer(), graph);
    control.play();
    let mut preview = crate::devices_editor::VoltBendPreview::default();
    let (out, _) = h.frame(vec![]);
    let tree = out.platform_output.accesskit_update.unwrap();
    let bounds = tree
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some("Pitch bend")
                && !node.is_disabled()
                && node.role() == egui::accesskit::Role::Slider)
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        bounds.y0 as f32 + 7.,
    );
    for pressed in [true, false] {
        let (out, edits) = h.frame_with_preview(
            vec![Event::PointerMoved(pos), pointer(pos, pressed)],
            |ctx, session| {
                preview.update(ctx, Some(&mut control), Some(session), true);
            },
        );
        assert!(edits.is_empty());
        audio.process(&mut [[0.; 2]; 128]);
        // The wheel writes `bend` itself, not a MIDI wheel (ConsortInstrumentCard.cs:354).
        assert_eq!(control.delivered_controller(0, 128), None);
        let tree = out.platform_output.accesskit_update.unwrap();
        let bend = tree.nodes.iter().find_map(|(_, node)| {
            (node.label() == Some("Pitch bend"))
                .then(|| node.value()?.strip_suffix(" st"))
                .flatten()
        });
        if pressed {
            assert!(bend.unwrap().parse::<f64>().unwrap() > 1.0, "{bend:?}");
        } else {
            assert_eq!(bend, Some("±2"));
        }
    }
    assert_eq!(h.session.stamp(), stamp);
    assert!(h.press("Voice / Output").is_empty());
    let before = instrument_values(&h.session);
    let (frame, _) = h.frame(vec![]);
    let slider = position(&frame, "7.5") - egui::vec2(44., 0.);
    let edits = h.drag(slider, slider - egui::vec2(41., 0.));
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter{index:31, value,..}] if *value < 0.25),
        "{edits:?}"
    );
    h.apply(&edits);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(instrument_values(&h.session), before);
}
