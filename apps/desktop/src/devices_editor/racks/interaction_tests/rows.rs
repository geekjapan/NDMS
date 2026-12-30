// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, RackAddress};
use ndms_racks::Chain as RackChain;
use ndms_session::{RackMappingTarget, RackMixParameter};

#[test]
fn f1600_closed_mix_buttons_edit_one_setting_without_expanding_the_chain() {
    for (stage, kind) in [
        (DeviceKind::Audio, 5),
        (DeviceKind::Instrument, 3),
        (DeviceKind::Midi, 6),
    ] {
        let (mut session, track, rack) = graph_rack(stage, kind);
        let mut editor = DeviceEditor {
            selected: Some(rack),
            ..Default::default()
        };
        let ctx = test_context();
        for (button, expected) in [("M", (true, false)), ("S", (true, true))] {
            load(&mut editor, &session, track);
            let before = session.rack_state(rack).unwrap();
            let commands = click(&ctx, &mut editor, &session, track, button);
            assert_eq!(commands.len(), 1);
            apply(&mut session, &commands);
            let after = session.rack_state(rack).unwrap();
            assert_eq!((after.chains[0].mute, after.chains[0].solo), expected);
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.rack_state(rack).unwrap(), before);
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.rack_state(rack).unwrap(), after);
            load(&mut editor, &session, track);
            let shapes = frame(&ctx, &mut editor, &session, track, None).0;
            assert!(find_text_position(&shapes, "Chain settings").is_none());
        }
        assert_saved_rack(&session, track, stage, rack);
    }
}

#[test]
fn f1600_audio_summary_tracks_device_count_select_zone_and_distinct_mapped_knobs() {
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..Default::default()
    };
    let ctx = test_context();
    let edit = |edit| Command::EditRack { rack, edit };
    let mut check = |session: &ProjectSession, summary: &str, status: &str| {
        load(&mut editor, session, track);
        let shapes = frame(&ctx, &mut editor, session, track, None).0;
        text_position(&shapes, summary);
        text_position(&shapes, status);
    };
    check(
        &session,
        "0 devices",
        "Parallel · 1 chain · Dry/Wet 100% · 0 macros mapped",
    );
    apply(
        &mut session,
        &[
            edit(RackEdit::SetRackMode { mode: 1 }),
            edit(RackEdit::SetDryWet { value: 0.75 }),
            edit(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
            }),
            edit(RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::Selector,
                min: 0.,
                max: 1.,
            }),
            edit(RackEdit::AddMapping {
                macro_index: 0,
                target: RackMappingTarget::ChainMix {
                    chain: 0,
                    parameter: RackMixParameter::Gain,
                },
                min: 0.,
                max: 1.,
            }),
        ],
    );
    check(
        &session,
        "1 device",
        "Serial · 1 chain · Dry/Wet 75% · 1 macro mapped",
    );
    apply(
        &mut session,
        &[
            edit(RackEdit::SetRackMode { mode: 2 }),
            edit(RackEdit::SetMacro {
                index: 0,
                name: None,
                value: Some(0.5),
            }),
            edit(RackEdit::SetChainZone {
                chain: 0,
                key: [None; 2],
                velocity: [None; 2],
                select: [Some(24), Some(99)],
            }),
        ],
    );
    check(
        &session,
        "Sel 24–99",
        "Select 64 · 1 chain · Dry/Wet 75% · 1 macro mapped",
    );
}

fn metered_track() -> ProjectSession {
    let mut instrument = RackState::empty(RackKind::Instrument);
    instrument.chains.push(RackChain {
        key: [48, 72],
        velocity: [4, 115],
        instrument: Child {
            kind: 1,
            ..Default::default()
        },
        sampler: Some(EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 1,
            frames: 1024,
            sample_rate: 48_000.,
            samples: vec![0.25; 1024],
        }),
        ..Default::default()
    });
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(RackChain::default());
    let mut audio = RackState::empty(RackKind::Audio);
    audio.mode = 2;
    audio.selector_follow = true;
    audio.chains.push(RackChain::default());
    let (doc, instrument) = ProjectDocument::new()
        .with_plugin_state(&instrument.encode().unwrap())
        .unwrap();
    let (doc, midi) = doc.with_plugin_state(&midi.encode().unwrap()).unwrap();
    let (doc, audio) = doc.with_plugin_state(&audio.encode().unwrap()).unwrap();
    ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,
            "instrument":{"kind":3,"state":instrument},
            "midiEffects":[{"kind":6,"state":midi}],
            "devices":[{"builtinKind":5,"state":audio}]
        }]}))
        .unwrap(),
    )
}

fn painted_level(shapes: &[egui::epaint::ClippedShape]) -> f32 {
    let width = |color| {
        shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == theme::color(color) && r.rect.height() == 3. => {
                Some(r.rect.width())
            }
            _ => None,
        })
    };
    width(theme::GREEN).unwrap_or(0.) / width(theme::LINE).unwrap()
}

#[test]
fn f1600_closed_rows_meter_only_the_current_graph_and_show_live_selector() {
    let mut session = metered_track();
    let track = session.track_id(0).unwrap();
    let mut renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let Stamp {
        generation,
        revision,
    } = session.stamp();
    let meters = crate::playback::DeviceMeters::observe(
        &mut renderer,
        ndms_realtime::GraphStamp {
            generation,
            revision,
        },
    )
    .unwrap()
    .unwrap();
    let show = |session: &ProjectSession, stage| {
        let ctx = test_context();
        let mut editor = DeviceEditor {
            selected: session.device_id(track, stage, 0),
            device_meters: Some(meters.clone()),
            ..Default::default()
        };
        load(&mut editor, session, track);
        frame(&ctx, &mut editor, session, track, None).0
    };
    let rows = [
        (DeviceKind::Midi, RackAddress::Midi(0), "C-1–G9"),
        (
            DeviceKind::Instrument,
            RackAddress::Instrument,
            "C3–C5 · v4–115",
        ),
        (DeviceKind::Audio, RackAddress::Audio(0), "Sel 0–127"),
    ];
    for (stage, _, summary) in rows {
        let shapes = show(&session, stage);
        text_position(&shapes, summary);
        assert_eq!(painted_level(&shapes), 0.);
    }
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: ndms_midi::normalized_velocity(103),
            },
        })])
        .unwrap();
    renderer.process_live_preview(&mut [[0.; 2]; 64], None);
    for (stage, address, _) in rows {
        let readback = meters.rack(&session, track, address).unwrap();
        let shapes = show(&session, stage);
        let level = painted_level(&shapes);
        assert!(level > 0.);
        assert!((level - readback.chain_level(0).unwrap().min(1.)).abs() < 1e-4);
        if stage == DeviceKind::Audio {
            let value = (readback.selector() * 127.).round() as u8;
            text_position(
                &shapes,
                &format!(
                    "Select {value} (follows input) · 1 chain · Dry/Wet 100% · 0 macros mapped"
                ),
            );
        } else if stage == DeviceKind::Midi {
            text_position(
                &shapes,
                "Parallel · 1 chain · Merged MIDI · 0 macros mapped",
            );
        }
    }
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    apply(
        &mut session,
        &[Command::EditRack {
            rack,
            edit: RackEdit::SetRackGain { volume: 0.5 },
        }],
    );
    for (stage, _, _) in rows {
        assert_eq!(painted_level(&show(&session, stage)), 0.);
    }
}

/// RackCard.Chains.cs 170-180 and RackCard.Macros.cs 133-140, Nota ea4778c2.
#[test]
fn f2154_double_click_renames_a_chain_or_macro_and_right_click_maps_the_macro() {
    use crate::devices_editor::tests::frame_with_events;
    use egui::{Event, Modifiers, PointerButton};

    let ctx = test_context();
    let (mut session, track, rack) = graph_rack(DeviceKind::Audio, 5);
    let mut editor = DeviceEditor {
        selected: Some(rack),
        ..DeviceEditor::default()
    };
    load(&mut editor, &session, track);
    assert!(click(&ctx, &mut editor, &session, track, "Macros").is_empty());
    for (row, name) in [("Chain 1", "Dry path"), ("Macro 1", "Drive")] {
        for _ in 0..2 {
            assert!(click(&ctx, &mut editor, &session, track, row).is_empty());
        }
        for _ in 0..3 {
            frame(&ctx, &mut editor, &session, track, None);
        }
        assert!(ctx.wants_keyboard_input(), "{row} has its name field open");
        let (_, typed) = frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![Event::Text(name.into())],
        );
        assert!(typed.is_empty());
        let key = |pressed| Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (_, edits) = frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![key(true), key(false)],
        );
        apply(&mut session, &edits);
        load(&mut editor, &session, track);
        // A later pair of clicks must not join this one.
        for _ in 0..30 {
            frame(&ctx, &mut editor, &session, track, None);
        }
    }
    let state = session.rack_state(rack).unwrap();
    assert_eq!(state.chains[0].name, "Dry path");
    assert_eq!(state.macro_names[0], "Drive");

    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let at = text_position(&shapes, "Drive");
    for pressed in [true, false] {
        frame_with_events(
            &ctx,
            &mut editor,
            &session,
            track,
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    let (shapes, _) = frame(&ctx, &mut editor, &session, track, None);
    let maps = |shapes: &[egui::epaint::ClippedShape]| {
        shapes
            .iter()
            .filter(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Map"))
            .count()
    };
    assert_eq!(maps(&shapes), 2, "the menu offers what the open row offers");
}
