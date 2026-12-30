// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, CentralPanel, Context, Event, Modifiers, PointerButton, Pos2, RawInput,
    epaint::ClippedShape,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, RhythmEdit};
use serde_json::json;

use super::super::{Chain, find_card, parameters, parameters::capture_cv_control, tests};
use super::{KIND, QUIET, Row, STEP_HEIGHT, VELOCITY_HEIGHT, show};

mod card;
mod samples;

struct Panel {
    ctx: Context,
    session: ProjectSession,
    width: f32,
    scope: Option<[f32; 21]>,
    /// The parameter that a control-voltage cable held at the pointer would reach.
    cable: std::cell::Cell<Option<usize>>,
    waveform: std::cell::RefCell<super::source::Source>,
}

impl Panel {
    fn new(width: f32) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Synthetic drums","instrument":{"kind":KIND}}]
            }))
            .unwrap();
        Self {
            ctx: tests::test_context(),
            session: ProjectSession::new(document),
            width,
            scope: None,
            cable: Default::default(),
            waveform: Default::default(),
        }
    }

    fn frame(&self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        self.frame_for(&self.session, events)
    }

    fn frame_for(
        &self,
        session: &ProjectSession,
        events: Vec<Event>,
    ) -> (Vec<ClippedShape>, Vec<Command>) {
        self.input(
            session,
            RawInput {
                events,
                ..Default::default()
            },
        )
    }

    fn input(
        &self,
        session: &ProjectSession,
        input: RawInput,
    ) -> (Vec<ClippedShape>, Vec<Command>) {
        let track = session.track_id(0).unwrap();
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        let node = &tracks[0];
        let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let card = find_card(session, track, node, id).unwrap();
        let native = Ok(session.rhythm_state(track).unwrap().parameters);
        let params = parameters(card.stage, card.value, Some(&native)).unwrap();
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(self.width, 950.0),
                )),
                ..input
            },
            |ctx| {
                commands.clear();
                CentralPanel::default().show(ctx, |ui| {
                    let right = ui.max_rect().right();
                    let cable = capture_cv_control(ui, |ui| {
                        show(
                            ui,
                            card,
                            Chain {
                                session,
                                track,
                                tracks,
                                node,
                                len: 1,
                                language: Default::default(),
                            },
                            &params,
                            &mut commands,
                            super::Live {
                                waveform: &mut self.waveform.borrow_mut(),
                                scope: self.scope.as_ref().map_or(&[], |s| &s[..]),
                                actions: None,
                            },
                            super::Host::Track(None),
                        );
                    });
                    self.cable.set(cable.map(|(index, _)| index));
                    assert!(
                        ui.min_rect().right() <= right + 1.0,
                        "card expanded to {} past {right}",
                        ui.min_rect().right()
                    );
                });
            },
        );
        (output.shapes, commands)
    }

    fn click(&self, label: &str, modifiers: Modifiers) -> Vec<Command> {
        let (shapes, _) = self.frame(vec![]);
        self.click_at(tests::text_position(&shapes, label), modifiers)
    }

    fn click_at(&self, at: Pos2, modifiers: Modifiers) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(at),
            pointer(at, true, modifiers),
            pointer(at, false, modifiers),
        ])
        .1
    }

    #[track_caller]
    fn apply(&mut self, commands: Vec<Command>) {
        assert_eq!(commands.len(), 1, "{commands:?}");
        self.session
            .apply_manual(self.session.stamp(), &commands)
            .unwrap();
    }

    fn edit(&mut self, edit: RhythmEdit) {
        self.apply(vec![Command::EditRhythm {
            track: self.session.track_id(0).unwrap(),
            edit,
        }]);
    }

    fn row(&self, bank: usize, voice: usize) -> Row {
        self.session
            .rhythm_state(self.session.track_id(0).unwrap())
            .unwrap()
            .banks[bank][voice]
    }
}

fn pointer(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    }
}

#[test]
fn paint_and_velocity_are_editable_in_one_undo_per_drag_and_save() {
    let mut panel = Panel::new(245.0);
    let before = panel.row(0, 0);
    let (shapes, _) = panel.frame(vec![]);
    let step = |label| tests::text_position(&shapes, label);
    let start = step("2");
    let end = step("4");
    assert!(!before[1].on && !before[2].on && !before[3].on);
    assert!(
        panel
            .frame(vec![
                Event::PointerMoved(start),
                pointer(start, true, Modifiers::NONE)
            ])
            .1
            .is_empty()
    );
    assert!(panel.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    assert_eq!(panel.row(0, 0), before);
    panel.apply(panel.frame(vec![pointer(end, false, Modifiers::NONE)]).1);
    let painted = panel.row(0, 0);
    assert!(painted[1..4].iter().all(|s| s.on && !s.accent));
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.row(0, 0), before);
    panel.session.redo(panel.session.stamp()).unwrap();
    assert_eq!(panel.row(0, 0), painted);

    let velocity_top = STEP_HEIGHT / 2.0 + 3.0;
    let low = end + egui::vec2(0.0, velocity_top + VELOCITY_HEIGHT * 0.8);
    let high = end + egui::vec2(0.0, velocity_top + VELOCITY_HEIGHT * 0.15);
    assert!(
        panel
            .frame(vec![
                Event::PointerMoved(low),
                pointer(low, true, Modifiers::NONE)
            ])
            .1
            .is_empty()
    );
    assert!(panel.frame(vec![Event::PointerMoved(high)]).1.is_empty());
    panel.apply(panel.frame(vec![pointer(high, false, Modifiers::NONE)]).1);
    let edited = panel.row(0, 0);
    assert!((edited[3].velocity - 0.85).abs() < 0.012, "{:?}", edited[3]);
    assert_eq!(edited[1..3], painted[1..3]);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.row(0, 0), painted);
    panel.session.redo(panel.session.stamp()).unwrap();

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("synthetic-rhythm.nota");
    ndms_storage::save_as(panel.session.document(), &path).unwrap();
    panel.session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(panel.row(0, 0), edited);
}

#[test]
fn accent_quiet_keyboard_and_scope_stay_bank_local() {
    let mut panel = Panel::new(700.0);
    let mut scope = [0.0; 21];
    scope[0] = 2.0;
    scope[1] = 0.0;
    panel.scope = Some(scope);
    let (shapes, _) = panel.frame(vec![]);
    let step = tests::text_position(&shapes, "3");
    let head = |shapes: &[ClippedShape]| {
        shapes.iter().any(|shape| matches!(
        &shape.shape, egui::Shape::Rect(rect)
            // RhythmViews.cs:411.
            if rect.stroke.color == crate::theme::role("TextSecondary") && rect.rect.contains(step)
    ))
    };
    assert!(head(&shapes));
    panel.apply(panel.click("3", Modifiers::SHIFT));
    assert!(panel.row(0, 0)[2].accent);
    panel.apply(panel.click("3", Modifiers::ALT));
    let quiet = panel.row(0, 0)[2];
    assert!(quiet.on && !quiet.accent && (quiet.velocity - QUIET).abs() < 0.004);
    let edit = panel
        .frame(vec![Event::Key {
            key: egui::Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
        .1;
    panel.apply(edit);
    assert!((panel.row(0, 0)[2].velocity - (QUIET + 0.05)).abs() < 0.007);
    panel.apply(panel.click("B", Modifiers::NONE));
    assert!(!head(&panel.frame(vec![]).0));
    assert!(!panel.row(1, 0)[2].on);
    panel.scope.as_mut().unwrap()[1] = 1.0;
    panel.frame(vec![Event::PointerMoved(Pos2::ZERO)]);
    assert!(head(&panel.frame(vec![]).0));
}

#[test]
fn changed_bank_and_lost_pointer_discard_drag_without_edits() {
    let mut panel = Panel::new(500.0);
    let (shapes, _) = panel.frame(vec![]);
    let start = tests::text_position(&shapes, "2");
    let end = tests::text_position(&shapes, "4");
    let a = panel.row(0, 0);
    let b = panel.row(1, 0);
    let press = || {
        vec![
            Event::PointerMoved(start),
            pointer(start, true, Modifiers::NONE),
        ]
    };
    assert!(panel.frame(press()).1.is_empty());
    assert!(panel.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    panel.edit(RhythmEdit::SelectBank { bank: 1 });
    assert!(
        panel
            .frame(vec![pointer(end, false, Modifiers::NONE)])
            .1
            .is_empty()
    );
    assert_eq!(panel.row(0, 0), a);
    assert_eq!(panel.row(1, 0), b);

    panel.frame(vec![]);
    assert!(panel.frame(press()).1.is_empty());
    assert!(
        panel
            .frame(vec![Event::PointerMoved(end), Event::PointerGone])
            .1
            .is_empty()
    );
    assert!(
        panel
            .frame(vec![pointer(end, false, Modifiers::NONE)])
            .1
            .is_empty()
    );
    assert_eq!(panel.row(1, 0), b);
}

#[test]
fn fx_tab_adds_bypasses_and_removes_per_voice_with_history() {
    let mut panel = Panel::new(580.0);
    let track = panel.session.track_id(0).unwrap();
    assert!(panel.click("FX", Modifiers::NONE).is_empty());
    assert!(panel.click("Add voice effect", Modifiers::NONE).is_empty());
    panel.apply(panel.click("Utility", Modifiers::NONE));
    assert_eq!(panel.session.rhythm_voice_fx(track, 0).unwrap()[0].kind, 4);
    assert!(panel.click("Utility", Modifiers::NONE).is_empty());
    let (shapes, _) = panel.frame(vec![]);
    let knob = tests::text_position(&shapes, "0.000");
    let moved = knob + egui::vec2(20.0, 0.0);
    assert!(
        panel
            .frame(vec![
                Event::PointerMoved(knob),
                pointer(knob, true, Modifiers::NONE)
            ])
            .1
            .is_empty()
    );
    assert!(panel.frame(vec![Event::PointerMoved(moved)]).1.is_empty());
    panel.apply(panel.frame(vec![pointer(moved, false, Modifiers::NONE)]).1);
    let gain = panel.session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0];
    assert!(gain > 0.0);
    panel.apply(panel.click("Bypass", Modifiers::NONE));
    assert!(panel.session.rhythm_voice_fx(track, 0).unwrap()[0].bypassed);
    panel.apply(panel.click("Snare", Modifiers::NONE));
    assert!(panel.session.rhythm_voice_fx(track, 1).unwrap().is_empty());
    assert!(tests::find_text_position(&panel.frame(vec![]).0, "Utility").is_none());
    panel.apply(panel.click("Kick", Modifiers::NONE));
    panel.apply(panel.click("Remove effect", Modifiers::NONE));
    assert!(panel.session.rhythm_voice_fx(track, 0).unwrap().is_empty());
    panel.session.undo(panel.session.stamp()).unwrap();
    let restored = &panel.session.rhythm_voice_fx(track, 0).unwrap()[0];
    assert!(restored.bypassed);
    assert_eq!(restored.parameters[0], gain);
}

#[test]
fn rhythm_kit_controls_match_the_eight_pads_and_kit_effects() {
    for kit in ndms_instruments::factory_kits::factory_kits() {
        let controls = ndms_session::FactoryKitRecipe::find(&kit.id)
            .unwrap()
            .rhythm_controls(None)
            .unwrap();
        let values = controls.parameters();
        assert_eq!(values[56..58], [kit.swing, kit.humanize], "{}", kit.id);
        // RhythmVoicePads prefers percussion over the extra clap or snare at 47.
        let percussion = match kit.id.as_str() {
            "kompakt" => 50,
            "velvet" => 48,
            _ => 47,
        };
        for (voice, note) in [36, 38, 39, 37, 42, 46, 45, percussion]
            .into_iter()
            .enumerate()
        {
            let pad = kit.pads.iter().find(|pad| pad.note == note).unwrap();
            let base = voice * 7;
            let region = 60 + voice * 3;
            assert!(controls.is_sample(voice as u8), "{} {voice}", kit.id);
            assert_eq!(values[base..base + 2], [0.5, 1.0]);
            assert_eq!(values[base + 3..base + 5], [1.0, 0.0]);
            assert_eq!(values[base + 5], (0.8 * pad.gain).clamp(0.0, 1.0));
            assert_eq!(values[base + 6], 0.5 + 0.5 * pad.pan);
            assert_eq!(values[region..region + 3], [0.0, 1.0, 0.0]);
        }
        assert_eq!(controls.fx_kind(0, 0), Some(17), "{}", kit.id);
        assert_eq!(controls.fx_kind(7, 0), Some(3), "{}", kit.id);
        let macros = controls.macros();
        assert_eq!(macros[3].name, if kit.fx_tape { "Tape" } else { "Drive" });
        assert_eq!(
            macros[5].name,
            if kit.id == "yard" { "Dub" } else { "Echo" }
        );
        assert!(macros[3].targets.iter().any(|target| target.voice == 0));
        assert!(macros[5].targets.iter().any(|target| target.voice == 7));
    }
}

#[test]
fn factory_kits_update_rhythm_sound_and_keep_the_narrow_cards_pattern() {
    use crate::devices_editor::factory_kits::{Jobs, pump_until_changed};

    let mut panel = Panel::new(245.0);
    panel.edit(RhythmEdit::SelectBank { bank: 2 });
    panel.edit(RhythmEdit::SelectVoice { voice: 1 });
    let track = panel.session.track_id(0).unwrap();
    let sound = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        let fx = (0..8)
            .map(|voice| session.rhythm_voice_fx(track, voice).unwrap())
            .collect::<Vec<_>>();
        (fx, session.rhythm_macros(track).unwrap())
    };
    let old_sound = sound(&panel.session);
    let before = panel.session.rhythm_state(track).unwrap();
    let stamp = panel.session.stamp();
    assert!(panel.click("Factory kit", Modifiers::NONE).is_empty());
    assert!(panel.click("Kompakt", Modifiers::NONE).is_empty());
    let mut jobs = Jobs::default();
    pump_until_changed(&mut jobs, &panel.ctx, &mut panel.session);
    assert_eq!(panel.session.stamp().revision, stamp.revision + 1);
    let after = panel.session.rhythm_state(track).unwrap();
    assert_eq!(after.banks, before.banks);
    assert_eq!(after.current_bank, 2);
    assert_eq!(after.selected_voice, 1);
    assert_eq!(after.sample_sources, [true; 8]);
    assert!(tests::find_text_position(&panel.frame(vec![]).0, "Kit: Kompakt").is_some());
    let kit_sound = sound(&panel.session);
    assert_eq!(kit_sound.0[0][0].kind, 17);
    assert_eq!(kit_sound.1[3].name, "Drive");
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("Rhythm kit.nota");
    ndms_storage::save_as(panel.session.document(), &file).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&file).unwrap());
    assert_eq!(
        reopened
            .rhythm_state(reopened.track_id(0).unwrap())
            .unwrap(),
        after
    );
    assert_eq!(sound(&reopened), kit_sound);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_state(track).unwrap(), before);
    assert_eq!(sound(&panel.session), old_sound);
    panel.session.redo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_state(track).unwrap(), after);
    assert_eq!(sound(&panel.session), kit_sound);
}

#[test]
fn factory_kits_discard_stale_queued_and_in_flight_requests() {
    use crate::devices_editor::factory_kits::Jobs;

    for started in [false, true] {
        let mut panel = Panel::new(245.0);
        let mut jobs = Jobs::default();
        assert!(panel.click("Factory kit", Modifiers::NONE).is_empty());
        assert!(panel.click("Kompakt", Modifiers::NONE).is_empty());
        if started {
            assert!(!jobs.pump(&panel.ctx, &mut panel.session).unwrap());
        }
        panel.edit(RhythmEdit::SelectBank { bank: 1 });
        let changed = panel.session.stamp();
        assert!(!jobs.pump(&panel.ctx, &mut panel.session).unwrap());
        assert_eq!(panel.session.stamp(), changed);
        let rhythm = panel
            .session
            .rhythm_state(panel.session.track_id(0).unwrap())
            .unwrap();
        assert_eq!(rhythm.current_bank, 1);
        assert_eq!(rhythm.sample_sources, [false; 8]);
    }
}

#[test]
fn rhythm_sample_name_and_switch_skip_empty_rows_for_the_same_voice() {
    let mut panel = Panel::new(340.);
    let doc = panel.session.document();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["voiceSamples"] = json!([
        {"voice":0,"sample":"","name":"Unused"},
        {"voice":0,"sample":"samples/hit.wav","name":"Low hit","synth":true},
        {"voice":1,"sample":""}
    ]);
    panel.session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let shapes = panel.frame(vec![]).0;
    tests::text_position(&shapes, "Low hit");
    assert!(tests::find_text_position(&shapes, "Unused").is_none());
    panel.apply(panel.click("Snare", Modifiers::NONE));
    assert!(panel.click("Sample", Modifiers::NONE).is_empty());
}

#[test]
fn rhythm_macros_show_and_edit_receivers_on_the_card() {
    let mut panel = Panel::new(360.);
    let track = panel.session.track_id(0).unwrap();
    panel.edit(RhythmEdit::SetMacro {
        index: 0,
        name: None,
        value: Some(0.75),
    });
    assert!(panel.click("Macros", Modifiers::NONE).is_empty());
    assert!(panel.click("Add mapping", Modifiers::NONE).is_empty());
    panel.apply(panel.click("Decay", Modifiers::NONE));
    let shapes = panel.frame(vec![]).0;
    tests::text_position(&shapes, "Kick · Decay");
    assert_eq!(
        panel.session.rhythm_state(track).unwrap().parameters[1],
        0.75
    );
    let low = tests::text_position(&shapes, "0.000");
    let moved = low + egui::vec2(48.0, 0.);
    assert!(
        panel
            .frame(vec![
                Event::PointerMoved(low),
                pointer(low, true, Modifiers::NONE)
            ])
            .1
            .is_empty()
    );
    assert!(panel.frame(vec![Event::PointerMoved(moved)]).1.is_empty());
    panel.apply(panel.frame(vec![pointer(moved, false, Modifiers::NONE)]).1);
    let macros = panel.session.rhythm_macros(track).unwrap();
    assert!(macros[0].targets[0].minimum > 0.);
    assert!(panel.session.rhythm_state(track).unwrap().parameters[1] > 0.75);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(
        panel.session.rhythm_state(track).unwrap().parameters[1],
        0.75
    );
    panel.session.redo(panel.session.stamp()).unwrap();
    panel.apply(panel.click("Remove", Modifiers::NONE));
    assert!(
        panel.session.rhythm_macros(track).unwrap()[0]
            .targets
            .is_empty()
    );
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), macros);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("macros.nota");
    ndms_storage::save_as(panel.session.document(), &path).unwrap();
    panel.session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        panel
            .session
            .rhythm_macros(panel.session.track_id(0).unwrap())
            .unwrap(),
        macros
    );
}

#[test]
fn rhythm_click_auditions_the_selected_pad_only_on_the_current_graph() {
    let mut panel = Panel::new(248.);
    let track = panel.session.track_id(0).unwrap();
    let before = panel.session.stamp();
    let stamp = ndms_realtime::GraphStamp {
        generation: before.generation,
        revision: before.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(panel.session.document(), 48_000).unwrap();
    let mut editor = crate::devices_editor::DeviceEditor {
        device_meters: crate::playback::DeviceMeters::observe(&mut renderer, stamp).unwrap(),
        ..Default::default()
    };
    let (_control, mut audio) = ndms_realtime::connect(renderer, stamp);
    let mut click = |panel: &Panel, label| {
        let mut frame =
            |at| tests::frame_at_height(&panel.ctx, &mut editor, &panel.session, track, at, 1050.);
        let shapes = frame(None).0;
        let pos = tests::text_position(&shapes, label);
        frame(Some(pos)).1
    };
    assert!(click(&panel, "Rhythm").is_empty());
    assert!(click(&panel, "Kick").is_empty());
    assert_eq!(panel.session.stamp(), before);
    let mut output = [[0.; 2]; 128];
    for _ in 0..8 {
        audio.process(&mut output);
    }
    assert!(output.iter().flatten().any(|s| s.abs() > 0.001));
    panel.edit(RhythmEdit::SelectBank { bank: 1 });
    for _ in 0..800 {
        audio.process(&mut output);
    }
    assert!(click(&panel, "Kick").is_empty());
    for _ in 0..8 {
        audio.process(&mut output);
        assert!(output.iter().flatten().all(|s| s.abs() < 0.001));
    }
}

#[test]
fn rhythm_map_all_replaces_only_matching_receivers_and_keeps_fx_slot_numbers() {
    let mut panel = Panel::new(248.);
    let track = panel.session.track_id(0).unwrap();
    for voice in [0, 0, 3] {
        panel.edit(RhythmEdit::AddVoiceFx { voice, kind: 4 });
    }
    panel.edit(RhythmEdit::SetMacro {
        index: 0,
        name: None,
        value: Some(0.75),
    });
    let choose = |panel: &Panel, label| assert!(panel.click(label, Modifiers::NONE).is_empty());
    let map = |panel: &mut Panel, label| {
        choose(panel, "Add mapping");
        if label == "Utility 2 · Gain" {
            let over = tests::text_position(&panel.frame(vec![]).0, "Decay");
            panel.frame(vec![
                Event::PointerMoved(over),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -470.),
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..20 {
                panel.frame(vec![]);
            }
        }
        let commands = panel.click(label, Modifiers::NONE);
        assert!(!commands.is_empty());
        panel
            .session
            .apply_manual(panel.session.stamp(), &commands)
            .unwrap();
    };
    choose(&panel, "Macros");
    map(&mut panel, "Utility 2 · Gain");
    choose(&panel, "Voice · Kick");
    choose(&panel, "All voices");
    map(&mut panel, "Every Utility (2) · Gain");
    let fx = panel.session.rhythm_voice_fx(track, 0).unwrap();
    assert_eq!((fx[0].parameters[0], fx[1].parameters[0]), (12., 12.));
    assert_eq!(
        panel.session.rhythm_voice_fx(track, 3).unwrap()[0].parameters[0],
        12.
    );
    let initial = panel.session.rhythm_macros(track).unwrap();
    assert_eq!(initial[0].targets.len(), 3);
    map(&mut panel, "Pan");
    let after = panel.session.rhythm_macros(track).unwrap();
    assert_eq!(after[0].targets.len(), 11);
    for v in 0..8 {
        assert_eq!(
            panel.session.rhythm_state(track).unwrap().parameters[v * 7 + 6],
            0.75
        );
    }
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), initial);
    panel.session.redo(panel.session.stamp()).unwrap();
    map(&mut panel, "Pan");
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), after);
    choose(&panel, "Macro 2 · 0");
    choose(&panel, "Voice · Kick");
    choose(&panel, "Kit");
    let render = |panel: &Panel| {
        let doc = panel.session.document();
        ndms_instruments::render_rhythm_voice(doc, &doc.manifest()["tracks"][0], 0, 0.8)
            .unwrap()
            .frames
    };
    let before_volume = render(&panel);
    assert!(before_volume.iter().flatten().any(|v| v.abs() > 0.001));
    map(&mut panel, "Volume");
    let macros = panel.session.rhythm_macros(track).unwrap();
    assert_eq!(macros[1].targets[0].voice, -1);
    assert_eq!(
        panel.session.rhythm_state(track).unwrap().parameters[59],
        0.
    );
    assert!(render(&panel).iter().flatten().all(|v| *v == 0.));
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(render(&panel), before_volume);
    panel.session.redo(panel.session.stamp()).unwrap();
    assert!(render(&panel).iter().flatten().all(|v| *v == 0.));
    panel.apply(panel.click("Clear mappings", Modifiers::NONE));
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), after);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_macros(track).unwrap(), macros);
}

#[test]
fn rhythm_pad_menu_targets_the_clicked_voice_without_selecting_it() {
    let mut panel = Panel::new(248.);
    let doc = panel.session.document();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["voiceSamples"] = json!([
        {"voice":0,"sample":""},
        {"voice":0,"sample":"samples/kick.wav"}
    ]);
    panel.session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    panel.apply(panel.click("Snare", Modifiers::NONE));
    let track = panel.session.track_id(0).unwrap();
    let before = panel.session.rhythm_state(track).unwrap();
    let menu = |panel: &Panel, label| {
        let pos = tests::text_position(&panel.frame(vec![]).0, "Kick");
        let right = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(
            panel
                .frame(vec![Event::PointerMoved(pos), right(true), right(false)])
                .1
                .is_empty()
        );
        panel.click(label, Modifiers::NONE)
    };
    panel.apply(menu(&panel, "Play synth"));
    let synth = panel.session.rhythm_state(track).unwrap();
    assert_eq!(synth.selected_voice, 1);
    assert!(!synth.sample_sources[0]);
    panel.apply(menu(&panel, "Clear steps in A"));
    let after = panel.session.rhythm_state(track).unwrap();
    assert_eq!(after.selected_voice, 1);
    assert!(after.banks[0][0].iter().all(|step| !step.on));
    assert_eq!(after.banks[0][1..], before.banks[0][1..]);
    assert_eq!(after.banks[1..], before.banks[1..]);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_state(track).unwrap(), synth);
    panel.session.undo(panel.session.stamp()).unwrap();
    assert_eq!(panel.session.rhythm_state(track).unwrap(), before);
}

#[test]
fn rhythm_region_shows_pcm_and_discards_it_when_the_next_sample_is_missing() {
    let mut panel = Panel::new(248.);
    let doc = panel.session.document();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["voiceSamples"] = json!([
        {"voice":0,"sample":""},
        {"voice":1,"sample":"samples/missing.wav"}
    ]);
    panel.session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let track = panel.session.track_id(0).unwrap();
    let signal = ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..12_000)
            .map(|i| if i % 2 == 0 { [0.5; 2] } else { [-0.5; 2] })
            .collect(),
    };
    panel
        .session
        .assign_prepared_sample(
            panel.session.stamp(),
            ndms_session::PreparedSampleTarget::RhythmVoice { track, voice: 0 },
            ndms_project::PreparedAudio::stage(std::sync::Arc::new(signal), 1).unwrap(),
            60,
            "Sample 1",
        )
        .unwrap();
    let wait_for = |panel: &Panel, label| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let shapes = panel.frame(vec![]).0;
            if tests::find_text_position(&shapes, label).is_some() {
                break shapes;
            }
            assert!(
                std::time::Instant::now() < until,
                "missing region display {label}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    assert!(panel.click("Sample region", Modifiers::NONE).is_empty());
    let pcm = wait_for(&panel, "0.000 – 0.250 s");
    let peaks = pcm
        .iter()
        .filter(|s| {
            matches!(s.shape, egui::Shape::LineSegment { points: [a,b], .. }
        if a.x == b.x && (a.y - b.y).abs() > 20.)
        })
        .count();
    assert!(peaks > 100, "expected visible signal peaks, got {peaks}");
    panel.edit(RhythmEdit::SetParameters {
        values: vec![(60, 0.5)],
    });
    wait_for(&panel, "0.125 – 0.250 s");
    panel.session.undo(panel.session.stamp()).unwrap();
    wait_for(&panel, "0.000 – 0.250 s");
    panel.apply(panel.click("Snare", Modifiers::NONE));
    assert!(panel.click("Sample region", Modifiers::NONE).is_empty());
    let missing = wait_for(&panel, "Waveform unavailable");
    assert!(tests::find_text_position(&missing, "0.000 – 0.250 s").is_none());
}

#[test]
fn rhythm_lane_picker_lists_the_kit_and_card_macro_drag_records_its_own_id() {
    let panel = Panel::new(460.);
    let session = &panel.session;
    let track = session.track_id(0).unwrap();
    let doc = session.document();
    let lanes = parameters::automation_parameters(
        doc,
        DeviceKind::Instrument,
        &doc.manifest()["tracks"][0]["instrument"],
    )
    .collect::<Vec<_>>();
    assert_eq!(lanes.len(), 95);
    for (i, name, value, _) in lanes {
        assert_eq!(
            ndms_instruments::named_automation_parameter(12, i),
            Some(name.as_str())
        );
        assert_eq!(
            value,
            f64::from(session.rhythm_state(track).unwrap().parameters[i])
        );
    }
    assert!(panel.click("Macros", Modifiers::NONE).is_empty());
    let shapes = panel.frame(vec![]).0;
    let at = tests::text_position(&shapes, "0.000");
    let moved = at + egui::vec2(40., 0.);
    panel.frame(vec![
        Event::PointerMoved(at),
        pointer(at, true, Modifiers::NONE),
    ]);
    panel.frame(vec![Event::PointerMoved(moved)]);
    let commands = panel.frame(vec![pointer(moved, false, Modifiers::NONE)]).1;
    let [command] = commands.as_slice() else {
        panic!("expected one gesture")
    };
    let (target, value) = session.recordable_parameter(command).unwrap();
    assert!(value > 0.);
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert_eq!(
        target,
        ndms_session::AutomationTarget::Device { device, param: 85 }
    );
}

/// RhythmInstrumentCard.cs 154, 172 and 394, MacroPanel.cs 169, AutomationContextMenu.cs.
#[test]
fn f1213_every_rhythm_knob_offers_its_lane_and_its_default_value() {
    use crate::control_automation::{Request, take};
    use ndms_session::AutomationTarget;

    for (page, text, id) in [
        ("Perform", "Volume", "volume"),
        ("Perform", "Glue", "glue"),
        ("Voice controls", "Drive", "v0_drive"),
        ("Macros", "0.000", "macro1"),
    ] {
        let mut panel = Panel::new(460.);
        let track = panel.session.track_id(0).unwrap();
        let device = panel
            .session
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let index = ndms_session::builtin_instrument_parameter_index(KIND, id).unwrap();
        panel.click(page, Modifiers::NONE);
        for _ in 0..12 {
            panel.frame(vec![]);
        }
        let shapes = panel.frame(vec![]).0;
        let mut at = tests::text_position(&shapes, text);
        if page != "Macros" {
            // The number stands before its name, at the left edge of the section.
            at.x = 44.;
        }
        let menu = |panel: &Panel, choice| {
            let secondary = |pressed| Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            panel.frame(vec![Event::PointerMoved(at)]);
            panel.frame(vec![
                Event::PointerMoved(at),
                secondary(true),
                secondary(false),
            ]);
            panel.click(choice, Modifiers::NONE);
            take(&panel.ctx).unwrap_or_else(|| panic!("{id}: {choice}"))
        };
        let (stamp, request) = menu(&panel, "Show automation");
        assert_eq!(stamp, panel.session.stamp());
        let target = AutomationTarget::Device {
            device,
            param: index,
        };
        assert!(
            matches!(request, Request::Show(Some(at), shown) if at == track && shown == target),
            "{id}"
        );

        let read = |panel: &Panel| panel.session.rhythm_state(track).unwrap().parameters[index];
        let default = read(&panel);
        panel
            .session
            .apply_manual(
                panel.session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index,
                    value: 0.25,
                }],
            )
            .unwrap();
        assert_eq!(read(&panel), 0.25);
        let (stamp, request) = menu(&panel, "Reset to default");
        let Request::Reset(command) = request else {
            panic!("{id}")
        };
        panel.session.apply_manual(stamp, &[command]).unwrap();
        assert_eq!(read(&panel), default, "{id}");
    }
}

#[test]
fn rhythm_drags_record_intermediate_moves_and_undo_together() {
    use crate::{Action, Desktop, Workspace};
    for (tab, label, ids) in [
        ("Macros", Some("0.000"), vec!["macro1"]),
        ("Voice controls", Some("0.220"), vec!["v0_tune"]),
        ("Hit contour", None, vec!["v0_decay", "v0_tune"]),
    ] {
        let panel = Panel::new(460.);
        let ctx = &panel.ctx;
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(panel.session.document().clone(), ctx, false));
        app.dispatch(Action::ToggleTempoRecording, ctx);
        app.playback.playing = true;
        let mut frame = |beat, events| {
            app.playback.beat = beat;
            app.publish_graph_recording(ctx);
            let session = &app.workspace.as_ref().unwrap().session;
            let stamp = session.stamp();
            let (shapes, commands) = panel.frame_for(session, events);
            app.record_parameter_drags(ctx);
            if !commands.is_empty() {
                app.dispatch(Action::PanelCommands(stamp, commands), ctx);
            }
            app.finish_parameter_pointer(ctx);
            shapes
        };
        let at = tests::text_position(&frame(0., vec![]), tab);
        frame(
            0.,
            vec![
                Event::PointerMoved(at),
                pointer(at, true, Modifiers::NONE),
                pointer(at, false, Modifiers::NONE),
            ],
        );
        let shapes = frame(0., vec![]);
        let origin = if let Some(label) = label {
            tests::text_position(&shapes, label)
        } else {
            shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if (r.rect.height() - 58.).abs() < 0.5 && r.rect.width() > 200. =>
                    {
                        Some(r.rect.center())
                    }
                    _ => None,
                })
                .unwrap()
        };
        frame(
            0.25,
            vec![
                Event::PointerMoved(origin),
                pointer(origin, true, Modifiers::NONE),
            ],
        );
        for (beat, delta) in [(0.5, 20.), (0.75, 40.)] {
            frame(
                beat,
                vec![Event::PointerMoved(origin + egui::vec2(delta, -delta / 4.))],
            );
        }
        frame(
            1.,
            vec![pointer(
                origin + egui::vec2(40., -10.),
                false,
                Modifiers::NONE,
            )],
        );
        let session = &mut app.workspace.as_mut().unwrap().session;
        let lanes = &session.document().manifest()["tracks"][0]["automation"];
        assert_eq!(
            lanes.as_array().map(Vec::len),
            Some(ids.len()),
            "{tab} {lanes}"
        );
        for id in ids {
            let lane = lanes
                .as_array()
                .unwrap()
                .iter()
                .find(|lane| lane["pluginParamId"] == id)
                .unwrap();
            let points = lane["points"].as_array().unwrap();
            assert!(points.iter().any(|p| p["beat"] == 0.5), "{id} {points:?}");
            assert_eq!(points.last().unwrap()["beat"], 1.);
            assert_ne!(
                points.first().unwrap()["value"],
                points.last().unwrap()["value"]
            );
        }
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert!(session.document().manifest()["tracks"][0]["automation"].is_null());
    }
}
