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
    let input = egui::RawInput {
        events,
        time,
        ..Default::default()
    };
    frame_for(ctx, session, effect, live, input)
}

fn frame_with(
    ctx: &egui::Context,
    session: &ProjectSession,
    effect: MidiEffectKind,
    events: Vec<Event>,
    modifiers: Modifiers,
) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
    let input = egui::RawInput {
        events,
        modifiers,
        ..Default::default()
    };
    frame_for(ctx, session, effect, None, input)
}

fn frame_for(
    ctx: &egui::Context,
    session: &ProjectSession,
    effect: MidiEffectKind,
    live: Option<&MidiEffectObserver>,
    input: egui::RawInput,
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
            ..input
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
        let (top, well_width) = shapes
            .iter()
            .filter(|shape| shape.clip_rect.height() == height)
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect)
                    if rect.stroke.is_empty()
                        && (5.0..25.0).contains(&rect.rect.height())
                        && rect.corner_radius == egui::CornerRadius::ZERO =>
                {
                    // LengthGateViz.cs:117 reserves a 44px note-label gutter in L (Full), none in S.
                    let gutter = if mini { 0.0 } else { 44.0 };
                    let well = (shape.clip_rect.width() - 8.0 - gutter).max(10.0);
                    Some((rect, well))
                }
                _ => None,
            })
            .expect("first output gate");
        (top.rect.width() / well_width, top.fill == accent)
    };

    let (first_bar, lit) = first(&session, 0.05, false);
    assert!(lit, "the first output is sounding");
    let (same_bar, lit) = first(&session, 0.385, false);
    assert!(!lit, "the first output has ended");
    assert_eq!(same_bar, first_bar);
    let (second_bar, lit) = first(&session, 2.05, false);
    assert!(lit);
    assert!((second_bar - first_bar).abs() > 0.01);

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
    assert!((mini - first_bar).abs() < 1e-4, "{mini} vs {first_bar}");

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
    let before = session.document().clone();
    let mut original = Renderer::prepare(&before, 48_000).unwrap();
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
    let map = ndms_engine::GraphMap::in_place(&before, session.document());
    assert!(next.continue_from(&mut original, &map));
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

fn alternate(pos: Pos2, button: PointerButton, modifiers: Modifiers) -> Vec<Event> {
    let press = |pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    vec![Event::PointerMoved(pos), press(true), press(false)]
}

/// The middle of the slider that shows this number of semitones.
fn shift_slider(shapes: &[egui::epaint::ClippedShape], value: &str) -> Pos2 {
    text_position(shapes, value) - egui::vec2(60.0, 0.0)
}

#[test]
fn a_chord_type_clears_the_velocity_offset_of_every_voice() {
    let effect = MidiEffectKind::Chord;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let offsets: Vec<_> = (0..6)
        .map(|voice| Command::SetDeviceParameter {
            device,
            index: 10 + voice,
            value: 9.0 - 5.0 * voice as f64,
        })
        .collect();
    session.apply(session.stamp(), &offsets).unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let (_, commands) = frame(
        &ctx,
        &session,
        effect,
        None,
        click(text_position(&shapes, "Min7")),
    );
    session.apply(session.stamp(), &commands).unwrap();
    let value = &session.document().manifest()["tracks"][0]["midiEffects"][0];
    let values = parameter_values(value).unwrap();
    assert_eq!(values[..6], [3.0, 7.0, 10.0, 0.0, 0.0, 0.0]);
    assert_eq!(values[10..16], [0.0; 6]);
    assert_eq!(values[16..22], [1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
    session.undo(session.stamp()).unwrap();
    let value = &session.document().manifest()["tracks"][0]["midiEffects"][0];
    assert_eq!(parameter_values(value).unwrap()[10], 9.0, "one undo step");
}

#[test]
fn a_chord_shift_has_the_automation_menu_and_turns_its_voice_on() {
    let effect = MidiEffectKind::Chord;
    let ctx = test_context();
    let session = project(effect);
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let slider = shift_slider(&shapes, "7 st");
    let open = alternate(slider, PointerButton::Secondary, Modifiers::NONE);
    frame(&ctx, &session, effect, None, open);
    let (menu, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&menu, "Show automation");
    let reset = text_position(&menu, "Reset to default");
    let (_, commands) = frame(&ctx, &session, effect, None, click(reset));
    let parameter = effect.param(1).unwrap();
    assert!(
        matches!(
            commands.as_slice(),
            [] | [Command::SetDeviceParameter { index: 1, .. }]
        ),
        "{commands:?} for default {}",
        parameter.default
    );

    // Voice 4 is off in a new Chord. Its slider still answers, and switches it on.
    let ctx = test_context();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let off = text_position(&shapes, "Shift 4 (off)");
    let slider = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "0 st" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .min_by(|a, b| (a.y - off.y).abs().total_cmp(&(b.y - off.y).abs()))
        .unwrap()
        - egui::vec2(60.0, 0.0);
    let mut commands = Vec::new();
    for event in alternate(slider, PointerButton::Primary, Modifiers::NONE) {
        commands.extend(frame(&ctx, &session, effect, None, vec![event]).1);
    }
    let set = |wanted| {
        commands.iter().find_map(|command| match command {
            Command::SetDeviceParameter { index, value, .. } if *index == wanted => Some(*value),
            _ => None,
        })
    };
    assert_ne!(set(3), None, "{commands:?}");
    assert_eq!(set(16 + 3), Some(1.0), "{commands:?}");
}

#[test]
fn the_small_random_card_steps_through_the_distributions() {
    let effect = MidiEffectKind::Random;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let small = Command::SetDeviceParameter {
        device,
        index: view_index(effect),
        value: 1.0,
    };
    session.apply(session.stamp(), &[small]).unwrap();
    let shift = Modifiers::SHIFT;
    for (label, modifiers, next) in [
        ("Gauss", Modifiers::NONE, 1.0),
        ("Even", Modifiers::NONE, 2.0),
        ("Walk", Modifiers::NONE, 0.0),
        ("Gauss", shift, 2.0),
        ("Walk", shift, 1.0),
    ] {
        let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
        let chip = text_position(&shapes, &format!("{label} ⏷"));
        let events = alternate(chip, PointerButton::Primary, modifiers);
        let (_, commands) = frame_with(&ctx, &session, effect, events, modifiers);
        assert!(
            matches!(commands.as_slice(), [Command::SetDeviceParameter { index: 6, value, .. }]
                if *value == next),
            "{label}: {commands:?}"
        );
        session.apply(session.stamp(), &commands).unwrap();
    }
}

#[test]
fn the_dice_show_their_shape_and_range() {
    let effect = MidiEffectKind::Random;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let bars = |shapes: &[egui::epaint::ClippedShape], range: &str| {
        let axis = text_position(shapes, range);
        shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(bar)
                    if bar.fill != egui::Color32::TRANSPARENT
                        && (2.0..12.0).contains(&bar.rect.width())
                        && (axis.y - 12.0..axis.y).contains(&bar.rect.bottom()) =>
                {
                    Some(bar.rect.height().round())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let set = |session: &mut ProjectSession, index, value| {
        let command = Command::SetDeviceParameter {
            device,
            index,
            value,
        };
        session.apply(session.stamp(), &[command]).unwrap();
    };
    set(&mut session, 1, 7.0);
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&shapes, "+7 st");
    let gauss = bars(&shapes, "−7 st");
    assert_eq!(gauss.len(), 17);
    assert!(gauss[8] > 3.0 * gauss[0], "{gauss:?}");
    set(&mut session, 6, 1.0);
    set(&mut session, 1, 12.0);
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let even = bars(&shapes, "−12 st");
    assert!(even.iter().all(|height| *height > 15.0), "{even:?}");
}

#[test]
fn arp_free_rate_holds_until_release_records_touches_and_opens_menu() {
    let effect = MidiEffectKind::Arpeggiator;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 1,
                    value: 0.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 2,
                    value: 8.0,
                },
            ],
        )
        .unwrap();

    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let field = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if matches!(text.galley.text(), "125" | "125 ms") => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("free rate field");

    // Dragging sends a held touch to playback/recording without saving until release.
    let target = field + egui::vec2(24.0, 0.0);
    let (_, press_commands) = frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(field), pointer(field, true)],
    );
    assert!(press_commands.is_empty(), "{press_commands:?}");
    let (_, drag_commands) = frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(target)],
    );
    assert!(drag_commands.is_empty(), "{drag_commands:?}");
    let held = crate::record::parameters::take_touches_of(&ctx, device);
    assert!(
        held.iter()
            .any(|&(index, value, released)| index == 2 && !released && (value - 8.0).abs() > 1e-3),
        "{held:?}"
    );

    let (_, release_commands) = frame(&ctx, &session, effect, None, vec![pointer(target, false)]);
    assert_eq!(release_commands.len(), 1, "{release_commands:?}");
    let saved = match release_commands[0] {
        Command::SetDeviceParameter {
            device: id,
            index: 2,
            value,
        } if id == device => value,
        ref other => panic!("unexpected command: {other:?}"),
    };
    let released = crate::record::parameters::take_touches_of(&ctx, device);
    assert!(
        released
            .iter()
            .any(|&(index, value, done)| { index == 2 && done && (value - saved).abs() < 1e-6 }),
        "{released:?} vs {saved}"
    );

    // Right-click opens the automation and reset menu on FreeRate (param 2).
    let ctx = test_context();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let field = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if matches!(text.galley.text(), "125" | "125 ms") => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("free rate field");
    frame(
        &ctx,
        &session,
        effect,
        None,
        alternate(field, PointerButton::Secondary, Modifiers::NONE),
    );
    let (menu, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&menu, "Show automation");
    text_position(&menu, "Reset to default");
}

#[test]
fn f1559_arp_octaves_swing_free_rate_and_pattern_gutter() {
    let effect = MidiEffectKind::Arpeggiator;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();

    // Swing 1.0 displays as 50% (ArpMidiBody.cs:289), Free rate clamps display to 1000 ms (ArpMidiBody.cs:43).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 1,
                    value: 0.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 2,
                    value: 0.5,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 7,
                    value: 1.0,
                },
            ],
        )
        .unwrap();

    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    // L Pattern shows note names in left gutter and cycle info (ArpGrid.cs:286, ArpMidiBody.cs:148).
    for expected in ["C3", "E3", "G3", "B3", "4 notes · 1 oct · cycle 4 steps"] {
        text_position(&shapes, expected);
    }
    // Swing shows 50 (not 100) and Free rate clamps 0.5 Hz (2000 ms) to 1000 ms.
    let row_texts = |anchor: &str| {
        let pos = text_position(&shapes, anchor);
        shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if (text.pos.y - pos.y).abs() < 12.0 => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let swing_row = row_texts("Swing · %");
    assert!(swing_row.iter().any(|t| t == "50"), "{swing_row:?}");
    assert!(!swing_row.iter().any(|t| t == "100"), "{swing_row:?}");
    let rate_row = row_texts("Rate · ms");
    assert!(rate_row.iter().any(|t| t == "1000"), "{rate_row:?}");
    assert!(!rate_row.iter().any(|t| t == "2000"), "{rate_row:?}");

    // Octaves chooses 1..=4 (ArpMidiBody.cs:291).
    let oct3 = text_position(&shapes, "3");
    let (_, commands) = frame(&ctx, &session, effect, None, click(oct3));
    assert!(
        matches!(commands.as_slice(), [Command::SetDeviceParameter { index: 4, value, .. }] if *value == 3.0),
        "{commands:?}"
    );
    session.apply(session.stamp(), &commands).unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&shapes, "4 notes · 3 oct · cycle 12 steps");
}

#[test]
fn f1566_scale_note_map_holds_and_fades_and_range_uses_note_names() {
    use crate::playback::DeviceMeters;
    use ndms_engine::Renderer;
    use ndms_realtime::GraphStamp;

    let effect = MidiEffectKind::Scale;
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let ctx = test_context();

    // Note map lighting: stays lit while held > 1s, then fades gradually over ~0.22s on release (ScaleNoteMap.cs:27, 68).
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

    // Prime at t=0, then strike pitch 61 (C♯4, held for 2 beats = 48,000 frames).
    frame_at(&ctx, &session, effect, Some(observer), vec![], Some(0.0));
    renderer.process(&mut [[0.0; 2]; 256]);
    let stroke_alpha = |time: f64| {
        let (shapes, _) = frame_at(&ctx, &session, effect, Some(observer), vec![], Some(time));
        let cell = text_position(&shapes, "C♯→D");
        shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.rect.contains(cell) => Some(rect.stroke.color.a()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    };
    let at_hold_start = stroke_alpha(0.05);
    let while_still_held = stroke_alpha(1.20);
    assert_eq!(at_hold_start, 255, "held key is fully lit");
    assert_eq!(
        while_still_held, 255,
        "held key stays lit past old 0.28s flash"
    );

    // Release the note (past 2 beats = 48,000 frames = ~188 blocks of 256 frames).
    for _ in 0..200 {
        renderer.process(&mut [[0.0; 2]; 256]);
    }
    let mid_fade = stroke_alpha(1.30);
    assert!(
        (1..255).contains(&mid_fade),
        "fading smoothly at +0.10s: {mid_fade}"
    );
    let after_fade = stroke_alpha(1.60);
    assert!(
        after_fade < mid_fade,
        "faded out by +0.40s: {after_fade} vs {mid_fade}"
    );

    // Range uses note names, ±12 octave buttons, and clamps low <= high (ScaleMidiBody.cs:378-395).
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let lo_text = text_position(&shapes, "C-1");
    text_position(&shapes, "G9");
    let lo_plus = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "+" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .min_by(|a, b| (a.y - lo_text.y).abs().total_cmp(&(b.y - lo_text.y).abs()))
        .expect("range low + button");
    let (_, commands) = frame(&ctx, &session, effect, None, click(lo_plus));
    assert!(
        matches!(commands.as_slice(), [Command::SetDeviceParameter { index: 17, value, .. }] if *value == 12.0),
        "{commands:?}"
    );
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 17,
                    value: 20.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 18,
                    value: 24.0,
                },
            ],
        )
        .unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let lo_text = text_position(&shapes, "G♯0");
    text_position(&shapes, "C1");
    let lo_plus = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "+" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .min_by(|a, b| (a.y - lo_text.y).abs().total_cmp(&(b.y - lo_text.y).abs()))
        .expect("range low + button");
    let (_, commands) = frame(&ctx, &session, effect, None, click(lo_plus));
    assert!(
        matches!(commands.as_slice(), [Command::SetDeviceParameter { index: 17, value, .. }] if *value == 24.0),
        "range low must clamp to range high: {commands:?}"
    );
}

#[test]
fn f1575_length_gate_shows_nota_demo_notes_tags_ruler_and_sync_ms() {
    let effect = MidiEffectKind::NoteLength;
    let ctx = test_context();
    let session = project(effect);
    let (shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.05));
    // Exact Nota demo notes (48, 55, 60, 67, 72) and velocities (LengthGateViz.cs:42).
    for expected in [
        "C3",
        "vel 112",
        "G3",
        "vel 64",
        "C4",
        "vel 96",
        "G4",
        "vel 44",
        "C5",
        "vel 124",
        "250\u{2009}ms",
        "1/8 · 250\u{2009}ms",
        "500\u{2009}ms",
        "1.0\u{2009}s",
        "2.5\u{2009}s",
    ] {
        text_position(&shapes, expected);
    }
}

#[test]
fn f1581_velocity_drive_fixed_range_random_and_transfer_motion() {
    use crate::playback::DeviceMeters;
    use ndms_engine::Renderer;
    use ndms_realtime::GraphStamp;

    // Drive log mapping puts 1.00 at exact midpoint 0.5 (VelocityMidiBody.cs:44-45).
    assert!((velocity_drive_norm(1.0) - 0.5).abs() < 1e-9);
    assert_eq!(velocity_drive_from_norm(0.5), 1.0);
    assert_eq!(velocity_drive_from_norm(0.0), 0.25);
    assert_eq!(velocity_drive_from_norm(1.0), 4.0);

    let effect = MidiEffectKind::Velocity;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();

    // Random off in L still shows Random amount and Direction (VelocityMidiBody.cs:316).
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 7,
                value: 0.0,
            }],
        )
        .unwrap();
    let (shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.0));
    text_position(&shapes, "Drive");
    text_position(&shapes, "1.00×");
    text_position(&shapes, "Random amount");
    text_position(&shapes, "Direction");

    // Transfer curve glides smoothly on Drive change (VelocityTransferViz.cs:76).
    let curve_mid_y = |shapes: &[egui::epaint::ClippedShape]| {
        shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() == 41 => Some(path.points[20].y),
                _ => None,
            })
            .expect("velocity transfer curve")
    };
    let y_linear = curve_mid_y(&shapes);
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 4.0,
            }],
        )
        .unwrap();
    let (after_one, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.02));
    let y_glide = curve_mid_y(&after_one);
    let mut y_settled = y_glide;
    for step in 2..20 {
        let (s, _) = frame_at(
            &ctx,
            &session,
            effect,
            None,
            vec![],
            Some(0.02 * step as f64),
        );
        y_settled = curve_mid_y(&s);
    }
    assert!(
        (y_glide - y_linear).abs() > 1.0 && (y_glide - y_settled).abs() > 1.0,
        "curve should glide: linear={y_linear}, glide={y_glide}, settled={y_settled}"
    );

    // Fixed mode clamps to 1..=127 (VelocityMidiBody.cs:198).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 4,
                    value: 2.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 1,
                    value: 0.0,
                },
            ],
        )
        .unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let mode_pos = text_position(&shapes, "Mode");
    let fixed_label = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == "Fixed" && text.pos.y > mode_pos.y + 8.0 =>
            {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .next()
        .expect("Fixed parameter label");
    let fixed_val = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if (text.pos.y - fixed_label.y).abs() < 12.0 => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        fixed_val.iter().any(|t| t == "1") && !fixed_val.iter().any(|t| t == "0"),
        "Fixed must clamp at 1, not 0: {fixed_val:?}"
    );

    // Out low clamps strictly below Out high (VelocityMidiBody.cs:204).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 2,
                    value: 60.0 / 127.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 5,
                    value: 70.0 / 127.0,
                },
            ],
        )
        .unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let lo_label = text_position(&shapes, "Out low");
    let lo_field = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == "60" && (text.pos.y - lo_label.y).abs() < 12.0 =>
            {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .next()
        .expect("Out low field");
    let far_right = lo_field + egui::vec2(120.0, 0.0);
    frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(lo_field), pointer(lo_field, true)],
    );
    frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(far_right)],
    );
    let (_, lo_cmds) = frame(
        &ctx,
        &session,
        effect,
        None,
        vec![pointer(far_right, false)],
    );
    let new_lo = lo_cmds
        .iter()
        .find_map(|c| match c {
            Command::SetDeviceParameter {
                index: 2, value, ..
            } => Some((value * 127.0).round() as i32),
            _ => None,
        })
        .expect("Out low edit");
    assert_eq!(new_lo, 69, "Out low must stop at Out high - 1 (69)");
    // Reset Out low/high back to 0..1 for the live bypassed check below.
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 2,
                    value: 0.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 5,
                    value: 1.0,
                },
            ],
        )
        .unwrap();

    // Bypassed Velocity keeps last 12 notes dots and histogram in grey (VelocityTransferViz.cs:154).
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
    renderer.process(&mut [[0.0; 2]; 256]);
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    let accent = egui::Color32::from_rgb(255, 66, 145);
    ctx.style_mut(|style| style.visuals.selection.stroke.color = accent);
    let (shapes, _) = frame_at(&ctx, &session, effect, Some(observer), vec![], Some(1.0));
    let last12: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text().contains("Last 12") => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect();
    assert_eq!(last12, vec!["Last 12 notes · 102 → 1"], "{last12:?}");
    let dots: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Circle(circle) if circle.fill != egui::Color32::TRANSPARENT => {
                Some(circle.fill)
            }
            _ => None,
        })
        .collect();
    assert!(!dots.is_empty(), "bypassed velocity must keep note dots");
    assert!(
        dots.iter().all(|&fill| fill != accent),
        "bypassed velocity dots must be grey, not accent: {dots:?}"
    );

    // In S mode, editing Random amount while Random is off turns Random On (VelocityMidiBody.cs:409).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceBypass {
                    device,
                    bypassed: false,
                },
                Command::SetDeviceParameter {
                    device,
                    index: view_index(effect),
                    value: 1.0,
                },
            ],
        )
        .unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    let rnd_label = text_position(&shapes, "Random amount");
    let rnd_field = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text)
                if text.galley.text() == "16" && (text.pos.y - rnd_label.y).abs() < 12.0 =>
            {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .next()
        .expect("S random amount field");
    let drag_end = rnd_field + egui::vec2(20.0, 0.0);
    frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(rnd_field), pointer(rnd_field, true)],
    );
    frame(
        &ctx,
        &session,
        effect,
        None,
        vec![Event::PointerMoved(drag_end)],
    );
    let (_, commands) = frame(&ctx, &session, effect, None, vec![pointer(drag_end, false)]);
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, Command::SetDeviceParameter { index: 3, .. }))
            && commands.iter().any(
                |c| matches!(c, Command::SetDeviceParameter { index: 7, value, .. } if *value == 1.0)
            ),
        "S random amount drag should turn Random On: {commands:?}"
    );
}

#[test]
fn f1586_random_lock_bar_preview_eight_notes_and_bypassed_outlines() {
    use crate::playback::DeviceMeters;
    use ndms_engine::Renderer;
    use ndms_realtime::GraphStamp;

    let effect = MidiEffectKind::Random;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();

    // Without live input, Lock locks the displayed bar (bar 3 at beat 12.5), not bar 0 (RandomMidiBody.cs:98).
    let beat_id = egui::Id::new(crate::workspace_ui::PLAYING_BEAT_ID);
    ctx.data_mut(|data| data.insert_temp(beat_id, 12.5_f64));
    let (shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.1));
    let lock_btn = text_position(&shapes, "Lock roll");
    let (_, commands) = frame_at(&ctx, &session, effect, None, click(lock_btn), Some(0.2));
    assert!(
        commands.iter().any(
            |c| matches!(c, Command::SetDeviceParameter { index: 9, value, .. } if *value == 1.0)
        ) && commands.iter().any(
            |c| matches!(c, Command::SetDeviceParameter { index: 12, value, .. } if *value == 3.0)
        ),
        "Lock should hold displayed bar 3: {commands:?}"
    );
    session.apply(session.stamp(), &commands).unwrap();
    let (locked_shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.3));
    text_position(
        &locked_shapes,
        "Random output preview · waiting for MIDI · Lock 4",
    );

    // Unlock and bypass at bar 3: Lock still holds frozen bar 3 (not 0).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 9,
                    value: 0.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 12,
                    value: 0.0,
                },
                Command::SetDeviceBypass {
                    device,
                    bypassed: true,
                },
            ],
        )
        .unwrap();
    let (bypassed_shapes, _) = frame_at(&ctx, &session, effect, None, vec![], Some(0.4));
    let lock_btn = text_position(&bypassed_shapes, "Lock roll");
    let (_, commands) = frame_at(&ctx, &session, effect, None, click(lock_btn), Some(0.5));
    assert!(
        commands.iter().any(
            |c| matches!(c, Command::SetDeviceParameter { index: 12, value, .. } if *value == 3.0)
        ),
        "bypassed Lock must hold displayed bar 3: {commands:?}"
    );

    // Bypassed Random after live MIDI keeps live input outlines and does not fall back to preview.
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: false,
            }],
        )
        .unwrap();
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
    renderer.process(&mut [[0.0; 2]; 256]);
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: true,
            }],
        )
        .unwrap();
    let (shapes, _) = frame_at(&ctx, &session, effect, Some(observer), vec![], Some(0.6));
    let has_live_caption = shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Text(text) => text.galley.text().starts_with("Bar 1 · 1 notes"),
        _ => false,
    });
    assert!(
        has_live_caption,
        "bypassed Random must keep live bar instead of falling back to preview"
    );
}

#[test]
fn f1592_chord_custom_type_off_voice_edit_and_signed_intervals() {
    let effect = MidiEffectKind::Chord;
    let ctx = test_context();
    let mut session = project(effect);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Midi, 0).unwrap();

    // TYPE list includes Custom and clicking it pins Type Custom (ChordMidiBody.cs:159).
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&shapes, "Type Maj7");
    let custom = text_position(&shapes, "Custom");
    let (_, commands) = frame(&ctx, &session, effect, None, click(custom));
    assert!(commands.is_empty());
    let (pinned, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&pinned, "Type Custom");

    // Negative shifts show a minus sign U+2212 (ChordMidiBody.cs:120).
    session
        .apply(
            session.stamp(),
            &[
                Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: -3.0,
                },
                Command::SetDeviceParameter {
                    device,
                    index: 1,
                    value: -12.0,
                },
            ],
        )
        .unwrap();
    let (shapes, _) = frame(&ctx, &session, effect, None, vec![]);
    text_position(&shapes, "Shift 1 (−m3)");
    text_position(&shapes, "Shift 2 (−P8)");
}
