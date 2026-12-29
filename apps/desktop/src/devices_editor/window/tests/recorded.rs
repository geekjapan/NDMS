// SPDX-License-Identifier: AGPL-3.0-only
//! A macro drag writes the lane that Nota writes (RackCard.Macros.cs:80-91, MacroPanel.cs:160-163).

use ndms_engine::{EffectTarget, NodeId, RackAddress, RackControl};
use serde_json::{Value, json};

use super::audition::{button, escape};
use super::held::{Place, at, open, play, reveal};
use super::{Action, Command, DesktopTest, DeviceKind, ProjectDocument, egui};
use crate::control_automation::Request;
use crate::devices_editor::take_effect_previews;
use ndms_session::{AutomationPoint, AutomationTarget};

/// Start or stop writing at one beat of a running transport.
fn write_at(test: &mut DesktopTest, beat: f64) {
    test.app.playback.playing = true;
    test.app.playback.beat = beat;
}

/// One update of the window: draw, record the drag, then apply what the panels saved.
fn step(test: &mut DesktopTest, events: Vec<egui::Event>) -> Vec<Command> {
    take_effect_previews(&test.ctx, test.session());
    test.app.publish_graph_recording(&test.ctx);
    let (_, actions) = test.frame(events);
    test.app.record_parameter_drags(&test.ctx);
    let mut saved = Vec::new();
    for action in actions {
        match &action {
            Action::PanelCommands(_, commands) => saved.extend(commands.iter().cloned()),
            Action::ControlAutomation(..) => {}
            _ => panic!("another action during the drag"),
        }
        test.dispatch(vec![action]);
    }
    test.app.finish_parameter_pointer(&test.ctx);
    saved
}

fn press(test: &mut DesktopTest, from: egui::Pos2, to: egui::Pos2) {
    for events in [
        vec![egui::Event::PointerMoved(from), button(from, true)],
        vec![egui::Event::PointerMoved(to)],
        vec![],
    ] {
        assert!(step(test, events).is_empty(), "saved while held");
    }
}

fn lanes(test: &DesktopTest, place: Place) -> Value {
    let manifest = test.session().document().manifest();
    let owner = if place == Place::Master {
        &manifest["master"]
    } else {
        &manifest["tracks"][0]
    };
    owner["automation"].clone()
}

fn macros(place: Place) -> [&'static str; 3] {
    match place {
        Place::Keys => ["Instrument Rack", "Macros", "Macro 1"],
        Place::Kit => ["Drum Rack", "Macro", "Macro 1"],
        Place::Insert | Place::Master => ["Audio Effect Rack", "Macros", "Macro 1"],
        Place::Midi => ["MIDI Effect Rack", "Macros", "Macro 1"],
        Place::Nested | Place::Rhythm => unreachable!(),
    }
}

/// The lane's address, and where the macro is heard while the pointer holds it.
fn address(place: Place) -> (Value, EffectTarget) {
    let named =
        |device| json!({"target":3,"deviceIndex":device,"paramIndex":-1,"pluginParamId":"macro1"});
    match place {
        Place::Keys | Place::Kit => (named(-1), at(RackAddress::Instrument, RackControl::Macro)),
        Place::Insert => (named(0), at(RackAddress::Audio(0), RackControl::Macro)),
        Place::Master => (
            named(0),
            EffectTarget::RackControl {
                node: NodeId::Master,
                rack: RackAddress::Audio(0),
                control: RackControl::Macro,
            },
        ),
        Place::Midi => (
            json!({"target":4,"deviceIndex":0,"paramIndex":0}),
            at(RackAddress::Midi(0), RackControl::Macro),
        ),
        Place::Nested | Place::Rhythm => unreachable!(),
    }
}

fn record(place: Place, label: &str) {
    let name = format!("{place:?} {label}");
    let mut test = open(place, &macros(place));
    let original = test.session().document().clone();
    test.dispatch(vec![Action::ToggleTempoRecording]);
    let from = reveal(&mut test, label);
    let to = from + egui::vec2(24., 0.);
    let (address, target) = address(place);

    // Esc drops the pass, so that the release leaves nothing behind.
    write_at(&mut test, 1.);
    press(&mut test, from, to);
    step(&mut test, escape());
    step(&mut test, vec![button(to, false)]);
    step(&mut test, vec![]);
    assert_eq!(test.session().document().manifest(), original.manifest());

    write_at(&mut test, 2.);
    press(&mut test, from, to);
    write_at(&mut test, 2.5);
    step(&mut test, vec![]);
    // The pass owns the value now and playback keeps hearing it.
    let heard = test.app.parameter_recording.effect_previews(test.session());
    assert_eq!(heard.len(), 1, "{name}: {heard:?}");
    assert_eq!((heard[0].0, heard[0].1), (target, 0), "{name}");
    let turned = f64::from(heard[0].2);
    assert!(turned > 0.5, "{name}: {turned}");
    assert_eq!(test.session().document().manifest(), original.manifest());

    write_at(&mut test, 3.);
    step(&mut test, vec![button(to, false)]);
    step(&mut test, vec![]);
    let rows = lanes(&test, place);
    assert_eq!(rows.as_array().map(Vec::len), Some(1), "{name}: {rows}");
    let mut lane = rows[0].clone();
    let points = lane.as_object_mut().unwrap().remove("points").unwrap();
    assert_eq!(lane, address, "{name}");
    let points: Vec<_> = points
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["beat"].as_f64().unwrap(), p["value"].as_f64().unwrap()))
        .collect();
    assert_eq!(points[0], (2., 0.5), "{name}: the value before the drag");
    let (beat, value) = *points.last().unwrap();
    assert_eq!(beat, 3., "{name}");
    assert!((value - turned).abs() < 1e-6, "{name}: {points:?}");

    // The saved lane is what plays. Move it to the start, where the song's notes sound.
    let recorded = test.session().document().clone();
    let mut flat = recorded.manifest().clone();
    let mut fixed = original.manifest().clone();
    let owner = |manifest: &mut Value| {
        if place == Place::Master {
            manifest["master"].take()
        } else {
            manifest["tracks"][0].take()
        }
    };
    let (mut flat_owner, mut fixed_owner) = (owner(&mut flat), owner(&mut fixed));
    flat_owner["automation"][0]["points"] = json!([{"beat":0,"value":value}]);
    // The rack state on disk still holds the value of the release.
    fixed_owner["automation"] = json!([]);
    let with = |mut manifest: Value, owner: Value| {
        if place == Place::Master {
            manifest["master"] = owner;
        } else {
            manifest["tracks"][0] = owner;
        }
        recorded.with_manifest(manifest).unwrap()
    };
    let automated = play(&with(flat, flat_owner), &[]);
    let base = with(fixed, fixed_owner);
    assert!(
        automated == play(&base, &[(target, 0, value as f32)]),
        "{name}: the lane plays another value"
    );
    assert!(automated != play(&base, &[]), "{name}: the lane is silent");

    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().document().manifest(), original.manifest());
    test.dispatch(vec![Action::Redo]);
    assert_eq!(
        test.session().document().manifest(),
        recorded.manifest(),
        "{name}"
    );

    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("recorded.nota");
    ndms_storage::save_as(test.session().document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert!(
        play(&reopened, &[]) == play(&recorded, &[]),
        "{name}: another sound after saving"
    );
    let mut reopened = DesktopTest::with_project(reopened);
    assert_eq!(lanes(&reopened, place), rows, "{name}: saved lane");
    reopened.dispatch(vec![Action::SelectTrack(reopened.track)]);
}

fn macro_target(test: &DesktopTest, place: Place) -> AutomationTarget {
    let track = test.session().track_id(0).unwrap();
    let kind = match place {
        Place::Master => return AutomationTarget::MasterDevice { index: 0, param: 0 },
        Place::Insert => DeviceKind::Audio,
        Place::Midi => DeviceKind::Midi,
        _ => DeviceKind::Instrument,
    };
    AutomationTarget::Device {
        device: test.session().device_id(track, kind, 0).unwrap(),
        param: 0,
    }
}

/// Every control that MidiLearn.Bind tags gets an automation marker (MidiLearn.cs:200-203,
/// RackCard.Macros.cs:95, MacroPanel.cs:168). A double-click on the knob gives the default.
fn lane_controls(place: Place, default: f64) {
    let mut test = open(place, &macros(place));
    let target = macro_target(&test, place);
    let at = reveal(&mut test, "Macro value");
    let press = vec![egui::Event::PointerMoved(at), button(at, true)];
    let followed = test.frame(press).1.into_iter().any(
        |action| matches!(action, Action::ControlAutomation(_, Request::Follow(t)) if t == target),
    );
    assert!(followed, "{place:?}: the lane follows a touch");
    test.frame(vec![button(at, false)]);

    let point = Command::SetAutomationPoint {
        target,
        beat: 1.,
        point: Some(AutomationPoint {
            value: 0.75,
            curve: 0.,
        }),
    };
    test.dispatch(vec![Action::PanelCommands(
        test.session().stamp(),
        vec![point],
    )]);
    let automated = test.session().document().manifest().clone();
    let marked = |test: &mut DesktopTest| {
        reveal(test, "Macro value");
        let (tree, _) = test.frame(vec![]);
        tree.nodes
            .iter()
            .filter(|(_, node)| node.description() == Some("Automated"))
            .count()
    };
    let controls = if place == Place::Kit { 1 } else { 2 };
    assert_eq!(marked(&mut test), controls, "{place:?}: marker");

    let choose = |test: &mut DesktopTest, item: &str| {
        let at = reveal(test, "Macro value");
        for pressed in [true, false] {
            test.frame(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        test.open_control(item);
        test.frame(vec![]);
    };
    test.app.view = crate::View::Session;
    choose(&mut test, "Show automation");
    assert!(
        test.app.view == crate::View::Arrangement,
        "{place:?}: the lane is shown"
    );
    choose(&mut test, "Reset to default");
    let rack = match place {
        Place::Master => test.session().master_audio_device_id(0).unwrap(),
        _ => match target {
            AutomationTarget::Device { device, .. } => device,
            _ => unreachable!(),
        },
    };
    let value = test.session().rack_state(rack).unwrap().macro_values[0];
    assert_eq!(f64::from(value), default, "{place:?}: default");
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().document().manifest(), &automated);

    choose(&mut test, "Delete automation");
    assert!(
        lanes(&test, place).as_array().is_none_or(Vec::is_empty),
        "{place:?}: deleted"
    );
    assert_eq!(marked(&mut test), 0, "{place:?}");
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.session().document().manifest(), &automated);
}

#[test]
fn a_rack_macro_marks_shows_resets_and_deletes_its_lane() {
    for (place, default) in [
        (Place::Keys, 0.),
        (Place::Kit, 0.5),
        (Place::Insert, 0.),
        (Place::Master, 0.),
        (Place::Midi, 0.),
    ] {
        lane_controls(place, default);
    }
}

#[test]
fn instrument_and_drum_rack_macros_record_their_drags() {
    for label in ["Macro level", "Macro value"] {
        record(Place::Keys, label);
    }
    record(Place::Kit, "Macro value");
}

#[test]
fn effect_and_midi_rack_macros_record_their_drags() {
    for place in [Place::Insert, Place::Midi] {
        for label in ["Macro level", "Macro value"] {
            record(place, label);
        }
    }
}

#[test]
fn master_rack_macros_record_their_drags() {
    for label in ["Macro level", "Macro value"] {
        record(Place::Master, label);
    }
}

/// MacroPanel.cs:160 writes nothing for a Drum Rack inside a chain, and RackCard.RightPanel.cs
/// writes nothing for the rack's own faders.
#[test]
fn a_nested_macro_and_a_rack_fader_keep_a_plain_edit() {
    let nested = [
        "Instrument Rack",
        "Lead",
        "Drum Rack: Dedicated device editor",
        "Macro",
        "Macro 1",
    ];
    for (place, path, label) in [
        (Place::Nested, &nested[..], "Macro value"),
        (
            Place::Keys,
            &["Instrument Rack", "Rack settings"][..],
            "Rack gain",
        ),
    ] {
        let mut test = open(place, path);
        let original = test.session().document().clone();
        test.dispatch(vec![Action::ToggleTempoRecording]);
        let from = reveal(&mut test, label);
        let to = from + egui::vec2(24., 0.);
        write_at(&mut test, 2.);
        press(&mut test, from, to);
        // It is still heard, by the audition that every rack control uses.
        assert_eq!(
            take_effect_previews(&test.ctx, test.session()).len(),
            1,
            "{label}"
        );
        assert_eq!(step(&mut test, vec![button(to, false)]).len(), 1);
        assert!(lanes(&test, place).is_null(), "{label}");
        assert_ne!(test.session().document().manifest(), original.manifest());
    }
}
