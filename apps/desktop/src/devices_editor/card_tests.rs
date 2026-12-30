// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::{Event, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::TrackKind;

#[test]
fn stock_processor_cards_edit_a_parameter_and_undo_through_egui() {
    // Nota DeviceIds.h at ea4778c2. Racks and External MIDI have dedicated interaction tests.
    for (stage, expected) in [
        (
            DeviceKind::Audio,
            (0..=30)
                .filter(|kind| !matches!(kind, 5 | 28))
                .collect::<Vec<_>>(),
        ),
        (DeviceKind::Midi, (0..=5).collect()),
        (
            DeviceKind::Instrument,
            (1..=2).chain(5..=6).chain(8..=18).collect(),
        ),
    ] {
        let stock: Vec<_> = available_devices(stage)
            .into_iter()
            .filter(|(_, slug)| !slug.starts_with("custom-") && !slug.ends_with("-rack"))
            .collect();
        let mut kinds: Vec<_> = stock.iter().map(|(kind, _)| *kind).collect();
        kinds.sort_unstable();
        assert_eq!(kinds, expected, "{stage:?}");
        for (kind, slug) in stock {
            check_card(stage, kind, &device_name(slug));
        }
    }
}

#[test]
fn legacy_synth_and_bass_cards_still_edit_and_undo_in_saved_tracks() {
    for kind in [0, 7] {
        let slug = registered_slug(DeviceKind::Instrument, kind).unwrap();
        check_card(DeviceKind::Instrument, kind, &device_name(slug));
    }
}

fn check_card(stage: DeviceKind, kind: i32, title: &str) {
    let ctx = tests::test_context();
    ctx.enable_accesskit();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: if stage == DeviceKind::Audio {
                    TrackKind::Audio
                } else {
                    TrackKind::Instrument
                },
                name: "Card test".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut setup = Vec::new();
    if stage == DeviceKind::Instrument {
        setup.push(Command::RemoveDevice {
            device: session.device_id(track, stage, 0).unwrap(),
        });
    }
    setup.push(Command::InsertDevice {
        track,
        kind: stage,
        builtin_kind: kind,
        index: 0,
    });
    session
        .apply(session.stamp(), &setup)
        .unwrap_or_else(|error| panic!("{title}: {error}"));
    let device = session.device_id(track, stage, 0).unwrap();

    let mut frame = |session: &ProjectSession, event| {
        let (output, commands) =
            tests::frame_with_events_at_height(&ctx, &mut editor, session, track, event, 1000.0);
        (output.platform_output.accesskit_update.unwrap(), commands)
    };
    let (closed, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    let (header, _) = closed
        .nodes
        .iter()
        .find(|(_, node)| node.label().or(node.value()) == Some(title))
        .unwrap_or_else(|| panic!("missing card {title}"));
    let (_, edits) = frame(
        &session,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target: *header,
            data: None,
        })],
    );
    assert!(edits.is_empty(), "{title}");

    let (open, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    let scaled = match (stage, kind) {
        // Nota names these fields after the parameter and drives them by its stored 0–1
        // value: SamplerInstrumentCard.cs:731, PhysicalSynth.cpp:94, WavetableParams.cpp:215,
        // BassSynth.cpp:98, Knob.cs:141-143.
        (DeviceKind::Instrument, 1) => Some(("Mod Wheel", "modwheel", 0.0, 1.0)),
        (DeviceKind::Instrument, 2) => Some(("Noise Env", "noiseenv", 0.0, 1.0)),
        (DeviceKind::Instrument, 5) => Some(("Sub Level", "sublevel", 0.0, 1.0)),
        // VoltSynth.cpp:182 names it.
        (DeviceKind::Instrument, 6) => Some(("Mod Wheel", "modwheel", 0.0, 1.0)),
        (DeviceKind::Instrument, 7) => Some(("Bend Range", "bendrange", 0.0, 1.0)),
        (DeviceKind::Instrument, 8) => Some(("Rate (%)", "rate", -100.0, 100.0)),
        // GrainSynth.cpp:83 names it.
        (DeviceKind::Instrument, 10) => Some(("Grain Size", "grainsize", 0.0, 1.0)),
        (DeviceKind::Instrument, 11) => Some(("Vector X", "vecx", 0.0, 1.0)),
        (DeviceKind::Instrument, 14) => Some(("Mod Wheel", "modwheel", 0.0, 1.0)),
        _ => None,
    };
    let audio_scaled = match (stage, kind) {
        (DeviceKind::Audio, 2) => Some(("Decay s", 0, 0.2, 12.0, 1.0)),
        (DeviceKind::Audio, 6) => Some(("Output dB", 6, -12.0, 12.0, 10.0)),
        (DeviceKind::Audio, 8) => Some(("Tone", 2, -5.0, 5.0, 1.0)),
        // Eq3.cpp 158
        (DeviceKind::Audio, 16) => Some(("Output", 9, -24.0, 24.0, 1.0)),
        (DeviceKind::Audio, 17) => Some(("Amount dB", 0, 0.0, 30.0, 1.0)),
        (DeviceKind::Audio, 19) => Some(("Floor dB", 5, -120.0, 0.0, 1.0)),
        (DeviceKind::Audio, 20) => Some(("Output dB", 39, -24.0, 12.0, 1.0)),
        (DeviceKind::Audio, 21) => Some(("Output dB", 1, -24.0, 24.0, 1.0)),
        (DeviceKind::Audio, 22) => Some(("Smooth %", 7, 0.0, 100.0, 1.0)),
        (DeviceKind::Audio, 26) => Some(("Bands", 0, 8.0, 32.0, 1.0)),
        (DeviceKind::Audio, 29) => Some(("A gain dB", 0, -24.0, 24.0, 1.0)),
        _ => None,
    };
    let midi_scaled = match (stage, kind) {
        (DeviceKind::Midi, 0) => Some(("Gate", 3, 0.0, 200.0, 100.0)),
        // The six voice sliders also switch their voice on: ChordMidiBody.cs:517.
        (DeviceKind::Midi, 1) => Some(("Strum", 6, 0.0, 100.0, 1.0)),
        (DeviceKind::Midi, 3) => Some(("Gate", 1, 0.0, 200.0, 100.0)),
        // VelocityMidiBody.cs:205 keeps Out high strictly above Out low (default 1).
        (DeviceKind::Midi, 4) => Some(("Out high", 5, 2.0, 127.0, 127.0)),
        (DeviceKind::Midi, 5) => Some(("Roll", 0, 0.0, 100.0, 100.0)),
        _ => None,
    };
    let (control, original, min, max) = open
        .nodes
        .iter()
        .find_map(|(id, node)| {
            if audio_scaled.is_some_and(|(label, ..)| node.label() != Some(label))
                || scaled.is_some_and(|(label, ..)| node.label() != Some(label))
                || midi_scaled.is_some_and(|(label, ..)| node.label() != Some(label))
            {
                return None;
            }
            let min = node.min_numeric_value()?;
            let max = node.max_numeric_value()?;
            let value = node.numeric_value()?;
            (min < max && node.supports_action(accesskit::Action::SetValue))
                .then_some((*id, value, min, max))
        })
        .unwrap_or_else(|| panic!("{title} has no editable parameter"));
    let wanted = if original <= (min + max) * 0.5 {
        max
    } else {
        min
    };
    let (_, edits) = frame(
        &session,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::SetValue,
            target: control,
            data: Some(accesskit::ActionData::NumericValue(wanted)),
        })],
    );
    let expected = if let Some((_, parameter, low, high)) = scaled {
        assert_eq!((min, max), (low, high), "{title}");
        let index = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == kind)
            .unwrap()
            .parameters
            .iter()
            .position(|p| p.id == parameter)
            .unwrap();
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: edited, .. }] if *edited == index),
            "{title}: {edits:?}"
        );
        // Both linear and logarithmic displays map the endpoints to normalized 0 and 1.
        if wanted == max { 1.0 } else { 0.0 }
    } else if let Some((_, index, low, high, factor)) = midi_scaled {
        assert_eq!((min, max), (low, high), "{title}");
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter { index: edited, .. }] if *edited == index),
            "{title}: {edits:?}"
        );
        f64::from(wanted as f32 / factor)
    } else if let Some((_, index, low, high, raw_max)) = audio_scaled {
        assert_eq!((min, max), (low, high), "{title}");
        assert!(matches!(
            &edits[..],
            [Command::SetDeviceParameter { index: edited, .. }] if *edited == index
        ));
        if wanted == max { raw_max } else { 0.0 }
    } else {
        wanted
    };
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { device: id, value, .. }] if *id == device && *value == expected),
        "{title}: {edits:?}"
    );
    let before = session.document().manifest().clone();
    session
        .apply(session.stamp(), &edits)
        .unwrap_or_else(|error| panic!("{title}: {error}"));
    assert_ne!(*session.document().manifest(), before, "{title}");
    let read = |tree: accesskit::TreeUpdate| {
        // Revision-bound controls get a fresh ID to discard gestures from the prior edit.
        if let Some(label) = scaled
            .map(|(label, ..)| label)
            .or(audio_scaled.map(|(label, ..)| label))
        {
            let mut numeric = tree
                .nodes
                .iter()
                .filter(|(_, node)| node.label() == Some(label))
                .filter_map(|(_, node)| node.numeric_value());
            let value = numeric.next().expect(label);
            assert!(numeric.next().is_none(), "{title}: {label}");
            return value;
        }
        tree.nodes
            .iter()
            .find(|(id, _)| *id == control)
            .and_then(|(_, node)| node.numeric_value())
            .unwrap_or_else(|| panic!("{title}: edited control disappeared"))
    };
    let (edited, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    assert_eq!(read(edited), wanted, "{title}");

    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before, "{title}");
    let (restored, edits) = frame(&session, vec![]);
    assert!(edits.is_empty(), "{title}");
    assert_eq!(read(restored), original, "{title}");
}

#[test]
fn utility_card_uses_named_modes_and_switches() {
    let ctx = tests::test_context();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Utility test".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index: 0,
            }],
        )
        .unwrap();
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
        let (shapes, commands) = tests::frame_at_height(&ctx, editor, session, track, None, 1000.0);
        assert!(commands.is_empty());
        let at = tests::text_position(&shapes, label);
        tests::frame_at_height(&ctx, editor, session, track, Some(at), 1000.0).1
    };
    let output = |session: &ProjectSession| {
        let utility = &session.document().manifest()["tracks"][0]["devices"][0];
        let mut effect = ndms_effects::Effect::prepare(utility, 48_000, 128).unwrap();
        let mut signal = [[0.25, 0.5]];
        effect.process(
            &mut signal,
            ndms_effects::ProcessContext {
                start_frame: 0,
                beat: 0.0,
                bpm: 120.0,
                playing: false,
                beats_per_bar: 4.0,
                sidechain: None,
            },
        );
        signal[0]
    };
    assert!(click(&mut editor, &session, "Utility").is_empty());
    let original = session.document().manifest().clone();
    assert_eq!(output(&session), [0.25, 0.5]);
    let edit = click(&mut editor, &session, "Invert L");
    assert_eq!(edit.len(), 1);
    session.apply_manual(session.stamp(), &edit).unwrap();
    assert_eq!(output(&session), [-0.25, 0.5]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);
    assert_eq!(output(&session), [0.25, 0.5]);

    assert!(click(&mut editor, &session, "Stereo").is_empty());
    let edit = click(&mut editor, &session, "Swap");
    assert_eq!(edit.len(), 1);
    session.apply_manual(session.stamp(), &edit).unwrap();
    assert_eq!(output(&session), [0.5, 0.25]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);

    assert!(click(&mut editor, &session, "Parameters 13–17").is_empty());
    assert!(click(&mut editor, &session, "LUFS-S").is_empty());
    let edit = click(&mut editor, &session, "RMS");
    assert_eq!(edit.len(), 1);
    session.apply_manual(session.stamp(), &edit).unwrap();
    let (shapes, commands) =
        tests::frame_at_height(&ctx, &mut editor, &session, track, None, 1000.0);
    assert!(commands.is_empty());
    tests::text_position(&shapes, "RMS");
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"][0]["params"][14],
        2.0
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);

    let edit = click(&mut editor, &session, "TP Limit");
    assert_eq!(edit.len(), 1);
    session.apply_manual(session.stamp(), &edit).unwrap();
    let utility = &session.document().manifest()["tracks"][0]["devices"][0];
    let effect = ndms_effects::Effect::prepare(utility, 48_000, 128).unwrap();
    assert_eq!(effect.latency_frames(), 16);
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);
}

#[test]
fn external_midi_card_starts_unassigned_and_saves_a_role_with_undo() {
    let ctx = tests::test_context();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Routing test".into(),
            }],
        )
        .unwrap();
    let role = session
        .create_midi_output_role(session.stamp(), "Stage Synth")
        .unwrap();
    let track = session.track_id(0).unwrap();
    let click = |editor: &mut DeviceEditor, session: &ProjectSession, label| {
        let (shapes, commands) = tests::frame(&ctx, editor, session, track, None);
        assert!(commands.is_empty());
        let at = tests::text_position(&shapes, label);
        tests::frame(&ctx, editor, session, track, Some(at)).1
    };

    assert!(click(&mut editor, &session, "Choose instrument").is_empty());
    let add = click(&mut editor, &session, "External MIDI");
    assert_eq!(add.len(), 1);
    session.apply_manual(session.stamp(), &add).unwrap();
    assert!(click(&mut editor, &session, "External MIDI").is_empty());
    let original = session.document().manifest().clone();
    assert_eq!(original["tracks"][0]["instrument"]["kind"], 19);
    assert!(original["tracks"][0]["instrument"]["externalMidi"].is_null());
    let (shapes, commands) = tests::frame(&ctx, &mut editor, &session, track, None);
    assert!(commands.is_empty());
    tests::text_position(&shapes, "No output assigned");
    tests::text_position(&shapes, "Channel 1");

    assert!(click(&mut editor, &session, "Choose output").is_empty());
    let edit = click(&mut editor, &session, "Stage Synth");
    assert_eq!(edit.len(), 1);
    session.apply_manual(session.stamp(), &edit).unwrap();
    let manifest = session.document().manifest();
    let saved = &manifest["tracks"][0]["instrument"]["externalMidi"];
    assert_eq!(saved["roleId"], role);
    assert_eq!(saved["channel"], 1);
    assert_eq!(
        ndms_session::external_midi_route(manifest, saved).unwrap()["outputUid"],
        ""
    );
    let (shapes, commands) = tests::frame(&ctx, &mut editor, &session, track, None);
    assert!(commands.is_empty());
    tests::text_position(&shapes, "Stage Synth");
    tests::text_position(&shapes, "No output assigned");

    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);
    let (shapes, commands) = tests::frame(&ctx, &mut editor, &session, track, None);
    assert!(commands.is_empty());
    tests::text_position(&shapes, "Choose output");
}
