// SPDX-License-Identifier: AGPL-3.0-only

use crate::devices_editor::{DeviceEditor, parameters, tests as editor};
use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession};
use serde_json::json;

#[test]
fn pentad_lane_picker_names_and_steps_follow_the_patch() {
    let document = ProjectDocument::new();
    let lanes: Vec<_> =
        parameters::automation_parameters(&document, DeviceKind::Instrument, &json!({"kind":14}))
            .collect();
    assert_eq!(lanes.len(), 82);
    for (name, value, levels) in [
        ("Voice Count", 0., 3),
        ("Osc A Octave", f64::from(2.0f32 / 3.0), 4),
        ("Bend Range", f64::from(1.0f32 / 11.0), 12),
        ("Voice Allocation", 0., 2),
        ("Osc B Keyboard", 1., 2),
        ("Poly-Mod Filter", 0., 2),
        ("Wheel-Mod Freq-A", 1., 2),
        ("Filter-Env Exp", 1., 2),
        ("Vintage Seed", 0.5, 0),
        ("LFO Rate", f64::from(0.55f32), 0),
    ] {
        assert!(
            lanes
                .iter()
                .any(|(_, label, v, n)| label == name && *v == value && *n == levels),
            "{name}"
        );
    }
}

struct Dock {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
}

impl Dock {
    fn new() -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"name": "Lab", "type": 1, "instrument": {"kind": 14}}]
            }))
            .unwrap();
        let mut dock = Self {
            ctx: editor::test_context(),
            editor: DeviceEditor::default(),
            session: ProjectSession::new(document),
        };
        dock.press("Pentad");
        dock
    }

    fn frame(&mut self, events: Vec<Event>) -> (egui::FullOutput, Vec<Command>) {
        editor::frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.session.track_id(0).unwrap(),
            events,
            1500.,
        )
    }

    fn position(&mut self, label: &str) -> Pos2 {
        let (frame, commands) = self.frame(vec![]);
        assert!(commands.is_empty());
        editor::text_position(&frame.shapes, label)
    }

    fn click(&mut self, label: &str) -> Vec<Command> {
        let pos = self.position(label);
        self.frame(vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ])
        .1
    }

    fn press(&mut self, label: &str) {
        assert!(self.click(label).is_empty(), "{label}");
    }

    fn change(&mut self, label: &str, id: &str, target: f32) {
        let edits = self.click(label);
        let mut want = values(&self.session);
        want[index(id)] = target;
        assert_eq!(edits.len(), 1, "{label} {edits:?}");
        self.session.apply(self.session.stamp(), &edits).unwrap();
        assert_eq!(values(&self.session), want, "{label}");
    }
}

fn values(session: &ProjectSession) -> Vec<f32> {
    let doc = session.document();
    ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
        .unwrap()
}

fn index(id: &str) -> usize {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == 14)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn pentad_tabs_edit_the_docked_instrument_and_keep_the_other_tab_open() {
    let mut dock = Dock::new();
    dock.position("Oscillators");
    dock.position("Mixer");
    dock.position("±2 st");
    dock.change("Lo freq", "oblofreq", 1.);
    dock.change("Kbd", "obkbd", 0.);
    dock.change("Mono", "voicemode", 1.);
    dock.change("Legato", "glidemode", 1.);
    dock.press("Filter");
    dock.change("0", "keytrk", 0.);
    dock.change("½", "keytrk", 0.5);
    dock.press("Env");
    dock.position("Filter envelope");
    dock.position("Amplitude envelope");
    dock.change("Release", "releaseon", 0.);
    dock.press("Output");
    dock.change("7 st", "bendrange", 6. / 11.);
    dock.position("±7 st");
    dock.change("Vel → filter", "velfilt", 0.5);
    dock.press("Voices");
    dock.position("Filter envelope");
    dock.change("10", "polyphony", 0.5);
    dock.change("Oldest", "alloc", 1.);
    dock.change("×4", "oversample", 1.);
    dock.change("Release switch", "releaseon", 1.);
    dock.change("Bass comp", "lowcomp", 1.);
    dock.press("Oscillators");
    dock.change("16", "polyphony", 1.);
    dock.change("5", "polyphony", 0.);
    dock.press("Mixer");
    dock.change("Pink", "noisecolor", 1.);
    dock.change("×5", "unison", 1.);
    let after = values(&dock.session);
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(values(&dock.session)[index("unison")], 0.);
    dock.session.redo(dock.session.stamp()).unwrap();
    assert_eq!(values(&dock.session), after);
}

fn strike(renderer: &mut ndms_engine::Renderer) -> Vec<[f32; 2]> {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            track: 0,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: LiveMidiKind::NoteOn {
                pitch: 63,
                velocity: 0.82,
                note_id: 1,
            },
        })])
        .unwrap();
    let mut frames = vec![[0.; 2]; 4096];
    for chunk in frames.chunks_mut(128) {
        renderer.process_live_preview(chunk, None);
    }
    assert!(frames.iter().flatten().all(|v| v.is_finite()));
    assert!(frames.iter().flatten().any(|v| v.abs() > 1e-4));
    frames
}

fn render(session: &ProjectSession) -> Vec<[f32; 2]> {
    strike(&mut ndms_engine::Renderer::prepare(session.document(), 48000).unwrap())
}

impl Dock {
    fn type_value(&mut self, label: &str, input: &str, id: &str, expected: f32) {
        self.press(label);
        let (_, edits) = self.frame(vec![
            Event::Text(input.into()),
            Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        assert_eq!(edits.len(), 1, "{id} {input} {edits:?}");
        self.session.apply(self.session.stamp(), &edits).unwrap();
        assert!(
            (values(&self.session)[index(id)] - expected).abs() < 1e-6,
            "{id}"
        );
    }
}

#[test]
fn pentad_poly_mod_and_wheel_destinations_change_audio_without_replacing_the_patch() {
    let mut dock = Dock::new();
    dock.press("Poly Mod");
    dock.position("0 active routes per voice");
    let dry = render(&dock.session);
    dock.type_value("0.0", "6.5", "pmenv", 0.65);
    assert_eq!(dry, render(&dock.session));
    dock.change("Osc A freq", "pmfreqa", 1.);
    let modulated = render(&dock.session);
    assert_ne!(modulated, dry);
    dock.type_value("0.0", "4", "pmoscb", 0.4);
    dock.change("Osc A PW", "pmpwa", 1.);
    dock.change("Filter cutoff", "pmfilter", 1.);
    dock.position("6 active routes per voice");
    dock.change("Freq A", "wmfreqa", 0.);
    dock.change("Freq B", "wmfreqb", 0.);
    dock.change("PW A", "wmpwa", 1.);
    dock.change("PW B", "wmpwb", 1.);
    dock.change("Wheel filter", "wmfilter", 1.);
    dock.change("Square", "lfosquare", 1.);
    dock.change("Sync", "lfosync", 1.);
    dock.position("1/8.");
    dock.type_value("0%", "70%", "modwheel", 0.7);
    let unpitched = render(&dock.session);
    dock.change("Freq B", "wmfreqb", 1.);
    let pitched = render(&dock.session);
    assert_ne!(unpitched, pitched);
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(render(&dock.session), unpitched);
    dock.session.redo(dock.session.stamp()).unwrap();
    assert_eq!(render(&dock.session), pitched);
}

#[test]
fn pentad_vintage_seed_rerolls_are_undoable_and_survive_reopen() {
    let mut dock = Dock::new();
    let original = values(&dock.session);
    let played = render(&dock.session);
    let changes = dock.click("Re-roll");
    assert_eq!(changes.len(), 1);
    dock.session.apply(dock.session.stamp(), &changes).unwrap();
    let current = values(&dock.session);
    let mut want = original.clone();
    want[index("seed")] = current[index("seed")];
    assert_eq!(want, current);
    assert_ne!(current, original);
    let rerolled = render(&dock.session);
    assert_ne!(played, rerolled);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pentad.nota");
    ndms_storage::save_as(dock.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(values(&reopened), current);
    assert_eq!(render(&reopened), rerolled);
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(render(&dock.session), played);
    dock.session.redo(dock.session.stamp()).unwrap();
    assert_eq!(render(&dock.session), rerolled);
    dock.press("Filter");
    dock.press("Voices");
    let changes = dock.click("Re-roll");
    dock.session.apply(dock.session.stamp(), &changes).unwrap();
    assert_ne!(render(&dock.session), rerolled);
}

#[test]
fn pentad_dock_reads_the_active_voices_and_mixer_from_the_prepared_renderer() {
    use crate::playback::DeviceMeters;
    use ndms_realtime::GraphStamp;
    let mut dock = Dock::new();
    dock.press("Voices");
    dock.change("10", "polyphony", 0.5);
    dock.press("Mixer");
    dock.change("×5", "unison", 1.);
    let stamp = dock.session.stamp();
    let mut renderer = ndms_engine::Renderer::prepare(dock.session.document(), 48000).unwrap();
    dock.editor.device_meters = DeviceMeters::observe(
        &mut renderer,
        GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        },
    )
    .unwrap();
    renderer.process_live_preview(&mut [[0.; 2]; 128], None);
    dock.position("0/10 voices");
    strike(&mut renderer);
    dock.position("5/10 voices");
    let mut scope = [0.; 28];
    let (data, _, _) = dock
        .editor
        .device_meters
        .as_ref()
        .unwrap()
        .read(
            &dock.session,
            dock.session.track_id(0).unwrap(),
            &mut scope,
            &mut [],
        )
        .unwrap();
    assert!(data[4] > 0.);
    dock.position(&format!("Sum {:.1} dB", 20. * (data[4] * 0.6).log10()));
    dock.change("×2", "unison", 0.5);
    let (stale, _) = dock.frame(vec![]);
    assert!(editor::find_text_position(&stale.shapes, "5/10 voices").is_none());
}

#[test]
fn pentad_strip_only_lights_reported_voice_slots() {
    let ctx = editor::test_context();
    let mut scope = [0.; 28];
    scope[0] = 16.;
    scope[1] = 2.;
    scope[8 + 3] = 0.17;
    scope[8 + 14] = 0.8;
    let cells = |n| {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(214.);
                    assert_eq!(ui.available_width(), 214.);
                    super::meters::voices(ui, &scope[..n], 1.);
                });
            });
        });
        output
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                // PentadViews.cs:141-142
                egui::Shape::Rect(r)
                    if r.stroke.color == crate::theme::role("Accent")
                        || r.stroke.color == crate::theme::role("BorderDefault") =>
                {
                    Some(r)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(cells(8).is_empty());
    let cells = cells(28);
    assert_eq!(cells.len(), 16);
    assert_eq!(
        cells
            .iter()
            .enumerate()
            .filter(|(_, r)| r.stroke.color == crate::theme::role("Accent"))
            .map(|(i, _)| i)
            .collect::<Vec<_>>(),
        [3, 14]
    );
    assert_ne!(cells[3].fill, cells[14].fill);
    assert!(cells.last().unwrap().rect.right() - cells[0].rect.left() <= 214.01);
}

#[test]
fn all_pentad_factory_patches_render_and_survive_a_user_preset_round_trip() {
    use ndms_session::preset::{self, PresetPatch, PresetTarget};
    let mut dock = Dock::new();
    let track = dock.session.track_id(0).unwrap();
    let apply = |patch| Command::ApplyDevicePreset {
        target: PresetTarget::InPlace { track, index: 0 },
        patch,
        tag: None,
    };
    let mut count = 0;
    for preset in preset::factory_catalog()
        .iter()
        .filter(|p| p.kind == DeviceKind::Instrument && p.builtin_kind == 14)
    {
        let patch = preset.patch(true).unwrap();
        let expected = patch.values.iter().map(|v| v.unwrap()).collect::<Vec<_>>();
        dock.session
            .apply(dock.session.stamp(), &[apply(patch)])
            .unwrap();
        let (kind, settings) =
            preset::capture(&dock.session, track, DeviceKind::Instrument, 0).unwrap();
        assert_eq!(kind, 14);
        assert_eq!(settings, expected, "{}", preset.id);
        let played = render(&dock.session);
        let user = PresetPatch::from_values(
            DeviceKind::Instrument,
            kind,
            &settings.into_iter().map(f64::from).collect::<Vec<_>>(),
        )
        .unwrap();
        let device = dock
            .session
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        dock.session
            .apply(
                dock.session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: index("volume"),
                    value: 0.,
                }],
            )
            .unwrap();
        dock.session
            .apply(dock.session.stamp(), &[apply(user)])
            .unwrap();
        assert_eq!(render(&dock.session), played, "{}", preset.id);
        count += 1;
    }
    assert_eq!(count, 40);
}

#[test]
fn pentad_wave_switches_sum_and_a_mixer_drag_commits_once() {
    let mut dock = Dock::new();
    let dry = render(&dock.session);
    dock.change("Pulse", "oapulse", 1.);
    assert_eq!(values(&dock.session)[index("oasaw")], 1.);
    let combined = render(&dock.session);
    assert_ne!(combined, dry);
    dock.change("Saw", "oasaw", 0.);
    assert_ne!(render(&dock.session), combined);
    dock.change("Triangle", "obtri", 1.);
    dock.change("Sync", "oasync", 1.);
    dock.ctx.enable_accesskit();
    let (frame, _) = dock.frame(vec![]);
    let positions = frame.platform_output.accesskit_update.unwrap();
    let slider = positions
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == egui::accesskit::Role::Slider
                && (node.numeric_value()? - 0.8).abs() < 0.001)
                .then(|| node.bounds())
                .flatten()
        })
        .expect("Osc A mixer fader");
    let start = egui::pos2(
        (slider.x0 + slider.width() * 0.8) as f32,
        ((slider.y0 + slider.y1) * 0.5) as f32,
    );
    let end = egui::pos2((slider.x0 + 2.) as f32, start.y);
    let before = values(&dock.session);
    let cancel = Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![cancel],
        vec![Event::PointerMoved(start.lerp(end, 0.5))],
        vec![button(end, false)],
    ] {
        assert!(dock.frame(events).1.is_empty());
    }
    assert!(
        dock.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(dock.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    let (_, edits) = dock.frame(vec![button(end, false)]);
    assert_eq!(edits.len(), 1);
    dock.session.apply(dock.session.stamp(), &edits).unwrap();
    assert!(values(&dock.session)[index("mixa")] < 0.1);
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(values(&dock.session), before);
}

#[test]
fn pentad_wide_card_bends_live_audio_then_returns_to_center_without_a_project_edit() {
    use crate::devices_editor::VoltBendPreview;
    use ndms_realtime::GraphStamp;
    let mut dock = Dock::new();
    let stamp = dock.session.stamp();
    let graph = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let renderer = ndms_engine::Renderer::prepare(dock.session.document(), 48000).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    let mut preview = VoltBendPreview::default();
    let track = dock.session.track_id(0);
    dock.ctx.enable_accesskit();
    let mut draw = |events| {
        let mut edits = Vec::new();
        let out = dock.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(780., 900.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let limit = ui.max_rect().right();
                    dock.editor.show(ui, &dock.session, track, &mut edits);
                    assert!(ui.min_rect().right() <= limit + 1.);
                });
                preview.update(ctx, Some(&mut control), Some(&dock.session), true);
            },
        );
        assert!(edits.is_empty());
        audio.process(&mut [[0.; 2]; 128]);
        (out, control.delivered_controller(0, 128))
    };
    let (open, _) = draw(vec![]);
    let pitch = editor::text_position(&open.shapes, "Pitch");
    let mid = editor::text_position(&open.shapes, "Oscillators");
    let right = editor::text_position(&open.shapes, "Mixer");
    assert!(pitch.x < mid.x && mid.x < right.x && (right.y - mid.y).abs() < 1.);
    let wheel = open
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(_, node)| {
            // The wheel rests at 0.5 of its 0..1 travel (Nota's PerformWheel.cs:107).
            (node.role() == egui::accesskit::Role::Slider
                && node.label() == Some("Pitch bend")
                && node.numeric_value()? == 0.5)
                .then(|| node.bounds())
                .flatten()
        })
        .expect("centered pitch wheel");
    let up = egui::pos2(((wheel.x0 + wheel.x1) * 0.5) as f32, wheel.y0 as f32 + 6.);
    let (_, sent) = draw(vec![Event::PointerMoved(up), button(up, true)]);
    assert!(sent.is_some_and(|v| v > 0.5), "{sent:?}");
    let (_, sent) = draw(vec![button(up, false)]);
    assert_eq!(sent, Some(0.));
    assert_eq!(dock.session.stamp(), stamp);
}

#[test]
fn pentad_filter_drag_is_a_single_history_item() {
    let mut dock = Dock::new();
    dock.press("Filter");
    let plot = dock
        .frame(vec![])
        .0
        .shapes
        .into_iter()
        .find_map(|s| match s.shape {
            egui::Shape::Rect(r)
                if r.fill == crate::theme::WELL && (r.rect.height() - 104.).abs() < 0.1 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .unwrap();
    let before = values(&dock.session);
    let start = plot.center();
    let end = plot.lerp_inside(egui::vec2(0.72, 0.33));
    assert!(
        dock.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(dock.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    let edits = dock.frame(vec![button(end, false)]).1;
    assert_eq!(edits.len(), 2);
    dock.session.apply(dock.session.stamp(), &edits).unwrap();
    let edited = values(&dock.session);
    assert!((edited[index("cutoff")] - 0.72).abs() < 1e-4);
    assert!((edited[index("reso")] - 0.67).abs() < 1e-4);
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(values(&dock.session), before);
    dock.session.redo(dock.session.stamp()).unwrap();
    assert_eq!(values(&dock.session), edited);
}

#[test]
fn pentad_drift_hex_seed_and_white_pink_switch_control_rendered_audio() {
    let mut dock = Dock::new();
    let default_audio = render(&dock.session);
    dock.type_value("25%", "60%", "drift", 0.6);
    assert_ne!(default_audio, render(&dock.session));
    dock.press("Voices");
    dock.type_value("#800000", "#C0FFEE", "seed", 0xc0ffee as f32 / 16777215.);
    dock.position("#C0FFEE");
    let quiet = render(&dock.session);
    dock.press("Filter");
    dock.press("Mixer");
    dock.change("Pink", "noisecolor", 1.);
    assert_eq!(quiet, render(&dock.session));
    dock.type_value("0.0", "5.5", "mixnoise", 0.55);
    let pink = render(&dock.session);
    assert_ne!(quiet, pink);
    dock.change("White", "noisecolor", 0.);
    assert_ne!(pink, render(&dock.session));
    dock.session.undo(dock.session.stamp()).unwrap();
    assert_eq!(pink, render(&dock.session));
}
