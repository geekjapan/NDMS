// SPDX-License-Identifier: AGPL-3.0-only

//! The device in a rack that a controller's knobs follow.

use serde_json::Value;

use super::*;
use crate::{devices_editor::tests::frame_with_events_at_height, midi_monitor::DeviceKnob};

const NONE: i32 = -1;
const ANALOG: i32 = 0;
const VOLT: i32 = 6;
const COMPRESSOR: i32 = 1;
const EQ_THREE: i32 = 16;
const ARPEGGIATOR: i32 = 0;

struct Rig {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
    rack: DeviceId,
}

/// A track that plays Volt, or a rack of that kind in its place, with an audio effect after it.
fn rig(kind: RackKind) -> Rig {
    let child = |kind| Child {
        kind,
        ..Child::default()
    };
    let chain = |name: &str| ndms_racks::Chain {
        name: name.into(),
        instrument: child(match kind {
            RackKind::Instrument | RackKind::Drum => ANALOG,
            RackKind::Audio | RackKind::Midi => NONE,
        }),
        midi: match kind {
            RackKind::Instrument | RackKind::Midi => vec![child(ARPEGGIATOR), child(4)],
            _ => vec![],
        },
        effects: match kind {
            RackKind::Midi => vec![],
            _ => vec![child(COMPRESSOR), child(EQ_THREE)],
        },
        ..Default::default()
    };
    let mut state = RackState::empty(kind);
    state.macro_names[0] = "Air".into();
    state
        .chains
        .extend([chain("First chain"), chain("Second chain")]);
    let (document, state) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut track = json!({"type":1, "instrument":{"kind":VOLT}, "devices":[{"builtinKind":3}]});
    let stage = match kind {
        RackKind::Instrument | RackKind::Drum => {
            let code = if kind == RackKind::Drum { 4 } else { 3 };
            track["instrument"] = json!({"kind":code, "state":state});
            DeviceKind::Instrument
        }
        RackKind::Audio => {
            track["devices"] = json!([{"builtinKind":5, "state":state}, {"builtinKind":3}]);
            DeviceKind::Audio
        }
        RackKind::Midi => {
            track["midiEffects"] = json!([{"kind":6, "state":state}]);
            DeviceKind::Midi
        }
    };
    let manifest = json!({"formatVersion":39, "tracks":[track]});
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, stage, 0).unwrap();
    let mut rig = Rig {
        ctx: test_context(),
        editor: DeviceEditor {
            selected: Some(rack),
            ..Default::default()
        },
        session,
        track,
        rack,
    };
    load(&mut rig.editor, &rig.session, track);
    rig
}

impl Rig {
    fn paint(
        &mut self,
        events: Vec<egui::Event>,
    ) -> (Vec<egui::epaint::ClippedShape>, Vec<Command>) {
        let (editor, session) = (&mut self.editor, &self.session);
        let (output, commands) =
            frame_with_events_at_height(&self.ctx, editor, session, self.track, events, 1600.0);
        (output.shapes, commands)
    }

    /// Click a text and apply what it edits.
    #[track_caller]
    fn click(&mut self, text: &str) {
        let (shapes, _) = self.paint(vec![]);
        self.press(text_position(&shapes, text));
    }

    fn press(&mut self, at: egui::Pos2) {
        let (_, commands) = self.paint(vec![
            egui::Event::PointerMoved(at),
            pointer_button(at, true),
            pointer_button(at, false),
        ]);
        self.apply(&commands);
    }

    /// Click a button in the open card of a device, not the button of the same name on its chain.
    #[track_caller]
    fn click_in(&mut self, card: &str, text: &str) {
        let (shapes, _) = self.paint(vec![]);
        let title = text_position(&shapes, card);
        let mut found = shapes
            .iter()
            .filter_map(|shape| find_text_position(std::slice::from_ref(shape), text));
        let at = found.find(|at| at.y > title.y).unwrap();
        self.press(at);
    }

    fn apply(&mut self, commands: &[Command]) {
        if !commands.is_empty() {
            apply(&mut self.session, commands);
        }
        load(&mut self.editor, &self.session, self.track);
        self.paint(vec![]);
    }

    fn focus(&mut self) -> Value {
        self.step(None)
    }

    fn step(&mut self, direction: Option<i8>) -> Value {
        let track = Some(self.track);
        self.editor
            .controller_focus(&self.session, track, direction)
    }

    fn knobs(&self) -> Vec<DeviceKnob> {
        self.editor.hardware_knobs(&self.session, self.track, None)
    }

    #[track_caller]
    fn is_on(&mut self, chain: impl Into<Value>, slot: impl Into<Value>, key: &str) {
        let focus = self.focus();
        let place = (focus["rackChain"].clone(), focus["rackSlot"].clone());
        assert_eq!(place, (chain.into(), slot.into()), "{focus}");
        assert_eq!(focus["typeKey"], key);
        let named = self.editor.hardware_focus_name(&self.session, self.track);
        assert_eq!(focus["device"], named.unwrap().1);
    }
}

/// The same built-in device on a track of its own.
fn plain(stage: DeviceKind, kind: i32) -> Vec<DeviceKnob> {
    let mut track = json!({"type":1, "instrument":{"kind":VOLT}});
    match stage {
        DeviceKind::Instrument => track["instrument"] = json!({"kind":kind}),
        DeviceKind::Audio => track["devices"] = json!([{"builtinKind":kind}]),
        DeviceKind::Midi => track["midiEffects"] = json!([{"kind":kind}]),
    }
    let manifest = json!({"formatVersion":39, "tracks":[track]});
    let session = ProjectSession::new(ProjectDocument::new().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let editor = DeviceEditor {
        selected: session.device_id(track, stage, 0),
        ..Default::default()
    };
    editor.hardware_knobs(&session, track, None)
}

fn read(knobs: &[DeviceKnob]) -> Vec<(String, Option<f64>)> {
    let read = |knob: &DeviceKnob| (knob.name().to_owned(), knob.normalized());
    knobs.iter().map(read).collect()
}

/// FocusedDevice.cs:282-330, DeviceChainView.Clipboard.cs:111-144 and RackCard.Clipboard.cs:34-60.
#[test]
fn f1055_knobs_follow_the_device_selected_in_each_kind_of_rack() {
    let volt = plain(DeviceKind::Instrument, VOLT);

    let mut rig = rig(RackKind::Instrument);
    rig.is_on(Value::Null, Value::Null, "rack:inst");
    let macros = read(&rig.knobs());
    assert_eq!((macros.len(), &*macros[0].0), (8, "Air"));
    rig.click("Second chain");
    rig.is_on(1, -1, "builtin:inst:synth");
    let instrument = read(&rig.knobs());
    assert_eq!(instrument, read(&plain(DeviceKind::Instrument, ANALOG)));
    rig.click("Compressor");
    rig.is_on(1, 0, "builtin:fx:compressor");
    let compressor = plain(DeviceKind::Audio, COMPRESSOR);
    assert_eq!(read(&rig.knobs()), read(&compressor));
    // The macros reach the MIDI effects of a chain.
    rig.click("Arpeggiator");
    rig.is_on(1, 0, "rack:inst");
    assert_eq!(read(&rig.knobs()), macros);
    // The instrument's own card takes no selection, so the knobs return to the track's device.
    rig.click("Compressor");
    rig.click("Synth");
    rig.is_on(Value::Null, Value::Null, "rack:inst");
    rig.click("Synth");
    rig.click("Compressor");
    rig.click("Instrument Rack");
    rig.is_on(Value::Null, Value::Null, "rack:inst");

    for (kind, key, child, stage, code) in [
        (
            RackKind::Audio,
            "rack:audio",
            "Compressor",
            DeviceKind::Audio,
            COMPRESSOR,
        ),
        (
            RackKind::Midi,
            "rack:midi",
            "Arpeggiator",
            DeviceKind::Midi,
            ARPEGGIATOR,
        ),
    ] {
        let mut rig = self::rig(kind);
        rig.is_on(Value::Null, Value::Null, key);
        // A chain with nothing selected in it has no knobs here.
        rig.click("First chain");
        rig.is_on(Value::Null, Value::Null, "builtin:inst:volt");
        assert_eq!(read(&rig.knobs()), read(&volt));
        rig.click(child);
        let focus = rig.focus();
        assert_eq!(
            (&focus["rackChain"], &focus["rackSlot"]),
            (&json!(0), &json!(0))
        );
        assert_eq!(focus["index"], 0);
        assert_eq!(read(&rig.knobs()), read(&plain(stage, code)), "{key}");
    }

    let mut rig = self::rig(RackKind::Drum);
    let before = rig.focus();
    let (shapes, _) = rig.paint(vec![]);
    if find_text_position(&shapes, "Compressor").is_some() {
        rig.click("Compressor");
    }
    assert_eq!(rig.focus(), before);
}

/// Next and Previous device treat a rack as one device.
#[test]
fn f1055_stepping_leaves_the_rack_that_holds_the_selected_device() {
    let mut rig = rig(RackKind::Audio);
    rig.click("First chain");
    rig.click("EQ Three");
    rig.is_on(0, 1, "builtin:fx:eq3");
    let next = rig.step(Some(1));
    assert_eq!(
        (&next["section"], &next["index"]),
        (&json!("audio"), &json!(1))
    );
    assert_eq!(next["rackChain"], Value::Null);
    let back = rig.step(Some(-1));
    assert_eq!(
        (&back["index"], &back["typeKey"]),
        (&json!(0), &json!("rack:audio"))
    );
}

/// RackCard.Clipboard.cs:62-75 and 95-160: what each edit leaves selected.
#[test]
fn f1055_the_selection_in_a_rack_follows_moves_copies_and_removal() {
    let mut rig = rig(RackKind::Audio);
    rig.click("First chain");
    rig.click("Compressor");
    rig.click_in("Compressor", "Move down");
    rig.is_on(0, 1, "builtin:fx:compressor");
    // Each slot keeps its own card open or closed.
    rig.click("Compressor");
    rig.click_in("Compressor", "Move up");
    rig.is_on(0, 0, "builtin:fx:compressor");
    rig.click_in("Compressor", "Duplicate device");
    rig.is_on(0, 2, "builtin:fx:compressor");
    let state = rig.session.rack_state(rig.rack).unwrap();
    let kinds: Vec<_> = state.chains[0]
        .effects
        .iter()
        .map(|child| child.kind)
        .collect();
    assert_eq!(kinds, [COMPRESSOR, EQ_THREE, COMPRESSOR]);

    // The copy is gone after Undo, so the chain itself is selected.
    rig.session.undo(rig.session.stamp()).unwrap();
    rig.apply(&[]);
    rig.is_on(Value::Null, Value::Null, "builtin:inst:volt");

    rig.click("EQ Three");
    let (_, commands) = rig.paint(vec![egui::Event::Copy]);
    rig.apply(&commands);
    rig.is_on(0, 1, "builtin:fx:eq3");
    let (_, commands) = rig.paint(vec![egui::Event::Paste(String::new())]);
    rig.apply(&commands);
    rig.is_on(0, 2, "builtin:fx:eq3");
    let (_, commands) = rig.paint(vec![egui::Event::Cut]);
    rig.apply(&commands);
    rig.is_on(Value::Null, Value::Null, "builtin:inst:volt");
}

/// The child's values are saved in the rack, one undo step for each turn of a knob.
#[test]
fn f1055_a_knob_turns_the_device_selected_in_a_rack() {
    for (kind, child) in [
        (RackKind::Instrument, None),
        (RackKind::Instrument, Some("Compressor")),
        (RackKind::Audio, Some("Compressor")),
        (RackKind::Midi, Some("Arpeggiator")),
    ] {
        let mut rig = rig(kind);
        rig.click("First chain");
        if let Some(child) = child {
            rig.click(child);
        }
        let mut monitor = crate::midi_monitor::Monitor::default();
        let before = rig.session.rack_state(rig.rack).unwrap();
        let first = read(&rig.knobs());
        let edits = monitor.turn_for_test(
            &rig.ctx,
            (&rig.session, rig.track),
            &mut rig.editor,
            &[[0xba, 1, 0], [0xba, 1, 127]],
        );
        assert!(!edits.is_empty(), "{kind:?} {child:?} {first:?}");
        apply(&mut rig.session, &edits);
        let after = rig.session.rack_state(rig.rack).unwrap();
        assert_eq!(after.chains[1], before.chains[1]);
        assert_ne!(after.chains[0], before.chains[0], "{kind:?} {child:?}");
        let turned = read(&rig.knobs());
        let changed: Vec<_> = first.iter().zip(&turned).filter(|(a, b)| a != b).collect();
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(changed[0].1.1, Some(1.0));
        rig.session.undo(rig.session.stamp()).unwrap();
        assert_eq!(rig.session.rack_state(rig.rack).unwrap(), before);
    }
}
