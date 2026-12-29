// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, Rect};
use ndms_project::ProjectDocument;
use ndms_session::{DeviceKind, ProjectSession};
use serde_json::json;

use super::*;
use crate::devices_editor::tests::{test_context, text_position};

fn project(kind: MidiEffectKind) -> ProjectSession {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1,
                "instrument": {"kind": 0},
                "midiEffects": [{"kind": kind as i32}],
                "midiClips": [{"startBeat": 0, "lengthBeats": 4, "active": true,
                    "notes": [{"pitch": 61, "start": 0, "length": 2, "velocity": 0.8}]}]
            }]
        }))
        .unwrap();
    ProjectSession::new(document)
}

fn frame(
    ctx: &egui::Context,
    session: &ProjectSession,
    effect: MidiEffectKind,
    live: Option<&MidiEffectObserver>,
    events: Vec<Event>,
) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
    frame_at(ctx, session, effect, live, events, None)
}

fn frame_at(
    ctx: &egui::Context,
    session: &ProjectSession,
    effect: MidiEffectKind,
    live: Option<&MidiEffectObserver>,
    events: Vec<Event>,
    time: Option<f64>,
) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    let track = session.track_id(0).unwrap();
    let node = &tracks[0];
    let card = Card {
        stage: DeviceKind::Midi,
        id: session.device_id(track, DeviceKind::Midi, 0).unwrap(),
        slot: 0,
        value: &node["midiEffects"][0],
    };
    let chain = Chain {
        session,
        track,
        tracks,
        node,
        len: 1,
        language: crate::settings::Language::English,
    };
    let mut commands = Vec::new();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(206.0, 1100.0))),
            events,
            time,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                show(ui, card, chain, effect, live, (false, None), &mut commands);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{effect:?} overflowed a 206px dock: {} > {right}",
                    ui.min_rect().right()
                );
            });
        },
    );
    (output.shapes, commands)
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(pos: Pos2) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        pointer(pos, true),
        pointer(pos, false),
    ]
}

#[test]
fn six_midi_panels_switch_size_and_show_graphs_in_a_narrow_dock() {
    use MidiEffectKind::*;
    for (effect, label) in [
        (Arpeggiator, "Pattern · preview chord"),
        (Scale, "Note map"),
        (NoteLength, "Gate · input / output"),
        (Velocity, "Transfer · input → output velocity"),
        (Random, "Random output preview · waiting for MIDI"),
        (Chord, "Result preview · C3  C3 E3 G3 B3"),
    ] {
        let ctx = test_context();
        let mut session = project(effect);
        let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
        text_position(&shapes, "MIDI Learn");
        text_position(&shapes, label);
        let small = text_position(&shapes, "S");
        let (_, commands) = frame(&ctx, &session, effect, None, click(small));
        assert!(
            matches!(commands.as_slice(), [Command::SetDeviceParameter { index, value, .. }]
            if *index == view_index(effect) && *value == 1.0),
            "{effect:?}"
        );
        session.apply(session.stamp(), &commands).unwrap();
        let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
        text_position(&shapes, label);
        session.undo(session.stamp()).unwrap();
        let value = &session.document().manifest()["tracks"][0]["midiEffects"][0];
        assert_eq!(parameter_values(value).unwrap()[view_index(effect)], 0.0);
    }
}

#[test]
fn compact_chord_steps_through_init_without_resetting_size_or_bypass() {
    let effect = MidiEffectKind::Chord;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let press = |session: &mut ProjectSession, label| {
        let (shapes, _) = frame(&ctx, session, effect, None, vec![]);
        let pos = text_position(&shapes, label);
        let (_, commands) = frame(&ctx, session, effect, None, click(pos));
        assert_eq!(commands.len(), 1, "{label}");
        session.apply(session.stamp(), &commands).unwrap();
    };
    press(&mut session, "S");
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    let initial = session.document().manifest()["tracks"][0]["midiEffects"][0].clone();
    press(&mut session, "›");
    let tagged = session.document().manifest().clone();
    assert_eq!(
        tagged["tracks"][0]["midiEffects"][0]["preset"]["name"],
        "Major Triad"
    );
    press(&mut session, "‹");
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiEffects"][0],
        initial
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), tagged);
    session.redo(session.stamp()).unwrap();
    press(&mut session, "‹");
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiEffects"][0]["preset"]["name"],
        "Soft Fifth + Oct"
    );
    press(&mut session, "›");
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiEffects"][0],
        initial
    );
}

#[test]
fn scale_steps_past_its_own_init_then_clears_the_tag_on_return() {
    let effect = MidiEffectKind::Scale;
    let ctx = test_context();
    let mut session = project(effect);
    for (button, name) in [("›", Some("C Major")), ("‹", None)] {
        let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
        let pos = text_position(&shapes, button);
        let (_, commands) = frame(&ctx, &session, effect, None, click(pos));
        session.apply(session.stamp(), &commands).unwrap();
        let node = &session.document().manifest()["tracks"][0]["midiEffects"][0];
        assert_eq!(node["preset"]["name"].as_str(), name);
        assert_eq!(
            parameter_values(node).unwrap()[1],
            if name.is_some() { 0.0 } else { 1.0 }
        );
    }
}

#[test]
fn length_gate_preview_rerolls_at_the_bar_and_highlights_only_while_sounding() {
    let effect = MidiEffectKind::NoteLength;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 8,
                value: 0.5,
            }],
        )
        .unwrap();

    let accent = egui::Color32::from_rgb(255, 66, 145);
    ctx.style_mut(|style| style.visuals.selection.stroke.color = accent);
    let first = |session: &ProjectSession, time, mini: bool| {
        use egui::epaint::Shape;
        let (shapes, _) = frame_at(&ctx, session, effect, None, vec![], Some(time));
        let height = if mini { 70.0 } else { 115.0 };
        let top = shapes
            .iter()
            .filter(|shape| shape.clip_rect.height() == height)
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect)
                    if rect.stroke.is_empty()
                        && (5.0..25.0).contains(&rect.rect.height())
                        && rect.corner_radius == egui::CornerRadius::ZERO =>
                {
                    Some(rect)
                }
                _ => None,
            })
            .expect("first output gate");
        (top.rect.width(), top.fill == accent)
    };

    let (first_bar, lit) = first(&session, 0.05, false);
    assert!(lit, "the first output is sounding");
    let (same_bar, lit) = first(&session, 0.385, false);
    assert!(!lit, "the first output has ended");
    assert_eq!(same_bar, first_bar);
    let (second_bar, lit) = first(&session, 2.05, false);
    assert!(lit);
    assert!((second_bar - first_bar).abs() > 1.0);

    let beat_id = egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID);
    ctx.data_mut(|data| data.insert_temp(beat_id, 0.1_f64));
    assert_eq!(first(&session, 3.0, false), (first_bar, true));

    let (shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(3.1));
    let small = text_position(&shapes, "S");
    let (_, commands) = frame_at(&ctx, &session, effect, None, click(small), Some(3.2));
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    let (mini, lit) = first(&session, 3.3, true);
    assert!(lit);
    assert_eq!(mini, first_bar);

    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    ctx.data_mut(|data| data.insert_temp(beat_id, 4.1_f64));
    assert_eq!(first(&session, 3.4, true), (mini, false));
}

#[test]
fn scale_note_map_preserves_the_preset_mask_and_undo_removes_one_edit() {
    let ctx = test_context();
    let mut session = project(MidiEffectKind::Scale);
    let (shapes, _) = frame(&ctx, &session, MidiEffectKind::Scale, None, vec![]);
    let cell = text_position(&shapes, "C♯→D");
    let (_, commands) = frame(&ctx, &session, MidiEffectKind::Scale, None, click(cell));
    assert!(!commands.is_empty());
    session.apply(session.stamp(), &commands).unwrap();
    let values = |session: &ProjectSession| {
        parameter_values(&session.document().manifest()["tracks"][0]["midiEffects"][0]).unwrap()
    };
    let edited = values(&session);
    assert_eq!(edited[1], 10.0);
    assert_eq!(edited[4], 1.0); // C♯ added to the default minor scale.
    assert_eq!(edited[6], 1.0); // E♭ retained from the minor scale.
    assert_eq!(edited[7], 0.0); // E♮ retained outside the minor scale.
    session.undo(session.stamp()).unwrap();
    assert_eq!(values(&session)[1], 1.0);
    assert_eq!(values(&session)[4], 0.0);
}

#[test]
fn arp_pointer_stroke_writes_one_undoable_lane_edit() {
    let ctx = test_context();
    let mut session = project(MidiEffectKind::Arpeggiator);
    let effect = MidiEffectKind::Arpeggiator;
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let groove = text_position(&shapes, "Groove");
    frame(&ctx, &session, effect, None, click(groove));
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let step = text_position(&shapes, "Step");
    let start = egui::pos2(18.0, step.y - 28.0);
    let end = egui::pos2(168.0, step.y - 101.0);
    assert!(
        frame(
            &ctx,
            &session,
            effect,
            None,
            vec![Event::PointerMoved(start), pointer(start, true)]
        )
        .1
        .is_empty()
    );
    assert!(
        frame(&ctx, &session, effect, None, vec![Event::PointerMoved(end)])
            .1
            .is_empty()
    );
    let (_, commands) = frame(&ctx, &session, effect, None, vec![pointer(end, false)]);
    assert!(
        commands.len() >= 8,
        "expected lane edits over the dragged range, got {commands:?}"
    );
    session.apply(session.stamp(), &commands).unwrap();
    let values = |session: &ProjectSession| {
        parameter_values(&session.document().manifest()["tracks"][0]["midiEffects"][0]).unwrap()
    };
    let edited = values(&session);
    assert!(
        edited[13] < 0.4 && edited[24] > 0.6,
        "stroke produced {:?}",
        &edited[13..29]
    );
    session.undo(session.stamp()).unwrap();
    assert!(values(&session)[13..29].iter().all(|&value| value == 0.8));
}

#[test]
fn chord_previews_the_last_input_after_release_and_revoices_it_on_edit() {
    use crate::playback::DeviceMeters;
    use ndms_engine::Renderer;
    use ndms_realtime::GraphStamp;

    let effect = MidiEffectKind::Chord;
    let session = project(effect);
    let track = session.track_id(0).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let meters = DeviceMeters::observe(
        &mut renderer,
        GraphStamp {
            generation: session.stamp().generation,
            revision: session.stamp().revision,
        },
    )
    .unwrap()
    .unwrap();
    let observer = meters.midi_effect(&session, track, 0).unwrap();
    let ctx = test_context();
    let draw = |events| frame(&ctx, &session, effect, Some(observer), events);
    text_position(&draw(vec![]).0, "Result preview · C3  C3 E3 G3 B3");
    renderer.process(&mut [[0.0; 2]; 256]);
    text_position(&draw(vec![]).0, "Result held · C♯4  C♯4 F4 G♯4 C5");
    for _ in 0..200 {
        renderer.process(&mut [[0.0; 2]; 256]);
    }
    let (released, commands) = draw(vec![]);
    assert!(commands.is_empty());
    text_position(&released, "Result preview · C♯4  C♯4 F4 G♯4 C5");
    let (edited, _) = draw(click(text_position(&released, "5th")));
    text_position(&edited, "Result preview · C♯4  C♯4 G♯4");
    let (other, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&other, "Result preview · C3  C3 E3 G3 B3");
}

#[test]
fn chord_keys_strum_only_after_an_edit_or_during_playback() {
    let effect = MidiEffectKind::Chord;
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let ctx = test_context();
    let set = |session: &mut ProjectSession, index, value| {
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                }],
            )
            .unwrap();
    };
    set(&mut session, 6, 80.0);
    let accent = ctx.style().visuals.selection.stroke.color;
    // How many keys show the played root, the added notes and the outlined root.
    let keys = |session: &ProjectSession, time| {
        let (shapes, _) = frame_at(&ctx, session, effect, None, vec![], Some(time));
        let count = |keep: &dyn Fn(&egui::epaint::RectShape) -> bool| {
            shapes
                .iter()
                .filter(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if keep(rect)))
                .count()
        };
        (
            count(&|rect| rect.fill == accent),
            count(&|rect| rect.fill == accent.gamma_multiply(0.5)),
            count(&|rect| rect.stroke.color == accent && rect.stroke.width > 0.0),
        )
    };
    for time in [0.0, 0.05, 1.0] {
        assert_eq!(keys(&session, time), (1, 3, 0), "stopped at {time}");
    }
    let (shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(1.1));
    for label in ["played", "added", "root off", "C3–B5"] {
        text_position(&shapes, label);
    }

    set(&mut session, 6, 100.0);
    assert_eq!(keys(&session, 2.0), (1, 0, 0));
    assert_eq!(keys(&session, 2.15), (1, 1, 0));
    for time in [2.65, 3.0, 9.0] {
        assert_eq!(keys(&session, time), (1, 3, 0), "settled at {time}");
    }

    let beat_id = egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID);
    ctx.data_mut(|data| data.insert_temp(beat_id, 4.3));
    assert_eq!(keys(&session, 9.1), (1, 1, 0));
    ctx.data_mut(|data| data.insert_temp(beat_id, 6.0));
    assert_eq!(keys(&session, 9.2), (1, 3, 0));
    ctx.data_mut(|data| data.remove::<f64>(beat_id));

    set(&mut session, 7, 0.0);
    keys(&session, 10.0);
    assert_eq!(keys(&session, 11.0), (0, 3, 1));
}

#[test]
fn random_readback_survives_midi_processor_handoff_and_stale_meter_is_hidden() {
    use crate::playback::DeviceMeters;
    use ndms_engine::Renderer;
    use ndms_realtime::GraphStamp;

    let mut session = project(MidiEffectKind::Random);
    let track = session.track_id(0).unwrap();
    let graph = |session: &ProjectSession| GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    };
    let mut original = Renderer::prepare(session.document(), 48_000).unwrap();
    let old_meter = DeviceMeters::observe(&mut original, graph(&session))
        .unwrap()
        .unwrap();
    original.process(&mut [[0.0; 2]; 256]);
    let old = old_meter.midi_effect(&session, track, 0).unwrap();
    let mut scope = [0.0; MIDI_SCOPE_CAPACITY];
    assert_eq!(old.scope(&mut scope), 21);
    assert_eq!(scope[10], 1.0);
    assert_eq!(scope[15], 61.0);
    let count = scope[11];
    let drops = scope[12];

    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed".into(),
            }],
        )
        .unwrap();
    assert!(old_meter.midi_effect(&session, track, 0).is_none());
    let mut next = Renderer::prepare(session.document(), 48_000).unwrap();
    let meters = DeviceMeters::observe(&mut next, graph(&session))
        .unwrap()
        .unwrap();
    assert!(next.continue_routing_from(&mut original));
    next.continue_session_wires(&mut original, true);
    let observer = meters.midi_effect(&session, track, 0).unwrap();
    let ctx = test_context();
    let (shapes, _) = frame(
        &ctx,
        &session,
        MidiEffectKind::Random,
        Some(observer),
        vec![],
    );
    text_position(
        &shapes,
        &format!("Bar 1 · 1 notes · {count:.0} changed · {drops:.0} dropped"),
    );
}

#[test]
fn midi_picker_lists_the_sound_parameters_including_learn_and_both_end_steps() {
    for (kind, indices) in
        MidiEffectKind::ALL
            .into_iter()
            .zip([0..126, 0..24, 0..20, 2..12, 0..8, 0..11])
    {
        let session = project(kind);
        let doc = session.document();
        let node = &doc.manifest()["tracks"][0]["midiEffects"][0];
        let offered =
            crate::devices_editor::parameters::automation_parameters(doc, DeviceKind::Midi, node)
                .map(|(index, ..)| index)
                .collect::<Vec<_>>();
        assert_eq!(offered, indices.collect::<Vec<_>>(), "{kind:?}");
    }
}

/// LengthMidiBody.cs 178-180, RandomMidiBody.cs 382, ArpMidiBody.cs 233-337,
/// ScaleMidiBody.cs 420 and ValueText.cs 157.
#[test]
fn f2014_midi_effect_values_take_their_units_and_note_names() {
    use MidiEffectKind::*;
    let type_over = |session: &ProjectSession, effect, shown: &str, typed: &str| {
        let ctx = test_context();
        for _ in 0..2 {
            frame(&ctx, session, effect, None, vec![]);
        }
        let (shapes, _) = frame(&ctx, session, effect, None, vec![]);
        let at = text_position(&shapes, shown) + egui::vec2(3.0, 5.0);
        let (_, clicked) = frame(&ctx, session, effect, None, click(at));
        assert!(clicked.is_empty(), "{shown}: {clicked:?}");
        frame(&ctx, session, effect, None, vec![]);
        let key = Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (_, mut edits) = frame(&ctx, session, effect, None, vec![Event::Text(typed.into())]);
        edits.extend(frame(&ctx, session, effect, None, vec![key]).1);
        edits.extend(frame(&ctx, session, effect, None, vec![]).1);
        edits
            .into_iter()
            .map(|command| match command {
                Command::SetDeviceParameter { index, value, .. } => (index, value),
                other => panic!("{other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let with = |effect, values: &[(usize, f64)]| {
        let mut session = project(effect);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
        let commands: Vec<_> = values
            .iter()
            .map(|&(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect();
        session.apply(session.stamp(), &commands).unwrap();
        session
    };
    let length = with(NoteLength, &[(2, 1.0), (3, 333.0)]);
    for (typed, value) in [("250 ms", 250.0), ("0.5 s", 500.0), ("120", 120.0)] {
        assert_eq!(
            type_over(&length, NoteLength, "333", typed),
            [(3, value)],
            "{typed}"
        );
    }
    for typed in ["abc", "20 st", "333 ms"] {
        assert!(
            type_over(&length, NoteLength, "333", typed).is_empty(),
            "{typed}"
        );
    }
    let random = with(Random, &[(0, 0.37)]);
    let roll = type_over(&random, Random, "37", "±40 %");
    assert!(
        matches!(roll[..], [(0, value)] if (value - 0.4).abs() < 1e-6),
        "{roll:?}"
    );
    let arp = with(Arpeggiator, &[(1, 0.0), (2, 5.0), (7, 0.5)]);
    assert_eq!(
        type_over(&arp, Arpeggiator, "200", "0.5 s"),
        [(2, 2.0)],
        "2 Hz is a step of 500 ms"
    );
    // Half of the range reads 25 %.
    assert_eq!(type_over(&arp, Arpeggiator, "25", "50 %"), [(7, 1.0)]);
    let scale = with(Scale, &[(17, 36.0), (18, 84.0)]);
    for (shown, typed, edit) in [
        ("C2", "f#3", (17, 54.0)),
        ("C2", "Bb2", (17, 46.0)),
        ("C6", "C4", (18, 60.0)),
        ("C6", "72", (18, 72.0)),
    ] {
        assert_eq!(
            type_over(&scale, Scale, shown, typed),
            [edit],
            "{shown} {typed}"
        );
    }
    assert!(type_over(&scale, Scale, "C2", "H2").is_empty());
}

/// ValueEntry.cs 105-113 and LengthMidiBody.cs 181.
#[test]
fn f2014_midi_effect_value_menu_types_over_the_value() {
    let effect = MidiEffectKind::NoteLength;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let commands = [(2, 1.0), (3, 333.0)].map(|(index, value)| Command::SetDeviceParameter {
        device,
        index,
        value,
    });
    session.apply(session.stamp(), &commands).unwrap();
    let draw = |events| frame(&ctx, &session, effect, None, events);
    draw(vec![]);
    let at = text_position(&draw(vec![]).0, "333") + egui::vec2(3.0, 5.0);
    let secondary = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw(vec![
        Event::PointerMoved(at),
        secondary(true),
        secondary(false),
    ]);
    draw(vec![]);
    let entry = text_position(&draw(vec![]).0, "Type value…") + egui::vec2(3.0, 5.0);
    assert!(draw(click(entry)).1.is_empty());
    draw(vec![]);
    assert!(draw(vec![Event::Text("250 ms".into())]).1.is_empty());
    let key = Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let mut edits = draw(vec![key]).1;
    edits.extend(draw(vec![]).1);
    assert!(
        matches!(edits[..], [Command::SetDeviceParameter { index: 3, value, .. }] if value == 250.0),
        "{edits:?}"
    );
}
