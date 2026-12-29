// SPDX-License-Identifier: AGPL-3.0-only
// What a rack child's right-click menu reaches follows AutomationAddress.FromMidiTarget
// and AutomationContextMenu at Nota ea4778c2.

use super::*;
use eframe::egui::accesskit::Role;
use ndms_racks::{Chain, Child, RackKind, RackState};
use ndms_session::{AutomationPoint, AutomationTarget};
use serde_json::Value;

const OPEN: &str = "Dock device editor";
const TRANSPOSE: &str = "Transpose";
const SHOW: &str = "Show automation";
const RESET: &str = "Reset to default";
const DELETE: &str = "Delete automation";

fn number(tree: &TreeUpdate, label: &str) -> Option<NodeId> {
    let mut found = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::SpinButton && node.label() == Some(label));
    let first = found.next().map(|(id, _)| *id);
    assert!(found.next().is_none(), "Two numbers are named {label:?}");
    first
}

impl DesktopTest {
    fn until_number(&mut self, label: &str) -> (TreeUpdate, NodeId) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (tree, actions) = self.frame(vec![]);
            self.dispatch(actions);
            if let Some(id) = number(&tree, label) {
                return (tree, id);
            }
            assert!(
                Instant::now() < deadline,
                "Missing number {label:?} among {:?}",
                tree.nodes
                    .iter()
                    .filter(|(_, node)| node.role() == Role::SpinButton)
                    .map(|(_, node)| node.label())
                    .collect::<Vec<_>>()
            );
        }
    }

    fn menu(&mut self, label: &str) -> TreeUpdate {
        let (_, id) = self.until_number(label);
        let (_, actions) = self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target: id,
            data: None,
        })]);
        self.dispatch(actions);
        let (_, actions) = self.frame(vec![]);
        self.dispatch(actions);
        let key = Event::Key {
            key: Key::F10,
            physical_key: Some(Key::F10),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        };
        let (_, actions) = self.frame(vec![key]);
        self.dispatch(actions);
        let (tree, actions) = self.frame(vec![]);
        self.dispatch(actions);
        tree
    }

    fn choose(&mut self, item: &str) {
        let (_, id) = self.until_visible(item);
        let actions = self.press(id);
        self.dispatch(actions);
        for _ in 0..2 {
            let (_, actions) = self.frame(vec![]);
            self.dispatch(actions);
        }
    }

    fn select_master(&mut self) {
        let workspace = self.app.workspace.as_mut().unwrap();
        workspace.arrangement.select_master();
    }

    fn lanes(&self, track: usize) -> Value {
        self.session().document().manifest()["tracks"][track]["automation"].clone()
    }

    fn write(&mut self, commands: Vec<Command>) {
        let stamp = self.session().stamp();
        self.dispatch(vec![Action::PanelCommands(stamp, commands)]);
        self.frame(vec![]);
    }
}

fn automated(tree: &TreeUpdate, label: &str) -> bool {
    tree.nodes
        .iter()
        .filter(|(id, _)| Some(*id) == number(tree, label))
        .any(|(_, node)| node.description() == Some("Automated"))
}

/// Exercise the whole menu of one open child window.
fn check_menu(
    test: &mut DesktopTest,
    track: usize,
    label: &str,
    target: AutomationTarget,
    parameter: impl Fn(&ProjectSession) -> f32,
    (value, default): (f64, f32),
) {
    let tree = test.menu(label);
    for item in [SHOW, RESET] {
        assert!(control(&tree, item).is_some(), "{label}: {item}");
    }
    assert!(control(&tree, DELETE).is_none());
    test.choose(SHOW);
    let workspace = test.app.workspace.as_mut().unwrap();
    let owner = workspace.session.track_id(track);
    assert!(workspace.arrangement.reveal_automation_control(
        &workspace.session,
        &workspace.song,
        owner,
        target
    ));

    let point = AutomationPoint { value, curve: 0. };
    test.write(vec![Command::SetAutomationPoint {
        target,
        beat: 0.,
        point: Some(point),
    }]);
    let saved = test.lanes(track);
    assert_eq!(saved.as_array().unwrap().len(), 1);
    test.until_visible(OPEN);
    let (tree, _) = test.until_number(label);
    assert!(automated(&tree, label), "{label} has no marker");

    test.menu(label);
    test.choose(DELETE);
    assert_eq!(test.lanes(track), json!([]));
    test.until_visible(OPEN);
    let (tree, _) = test.until_number(label);
    assert!(!automated(&tree, label));
    test.dispatch(vec![Action::Undo]);
    assert_eq!(test.lanes(track), saved);
    test.until_visible(OPEN);
    test.dispatch(vec![Action::Redo]);
    assert_eq!(test.lanes(track), json!([]));

    test.menu(label);
    test.choose(RESET);
    assert_eq!(parameter(test.session()), default);
    test.until_visible(OPEN);
}

fn rack_project() -> ProjectDocument {
    let utility = || Child {
        kind: 4,
        params: vec![-6.],
        ..Child::default()
    };
    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains.push(Chain {
        name: "Lead FX".into(),
        effects: vec![utility()],
        ..Chain::default()
    });
    let mut instrument = RackState::empty(RackKind::Instrument);
    instrument.chains.push(Chain {
        name: "Lead synth".into(),
        effects: vec![utility()],
        midi: vec![Child {
            kind: 2,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(Chain {
        name: "Lead notes".into(),
        midi: vec![Child {
            kind: 2,
            params: vec![0., 1., 5.],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut document = project();
    let [audio, instrument, midi] = [audio, instrument, midi].map(|rack| {
        let (next, state) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        state
    });
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind": 5, "state": audio}]);
    manifest["tracks"].as_array_mut().unwrap().extend([
        json!({"type": 1, "name": "Keys", "instrument": {"kind": 3, "state": instrument}}),
        json!({"type": 1, "name": "Melody", "midiEffects": [{"kind": 6, "state": midi}]}),
    ]);
    document.with_manifest(manifest).unwrap()
}

#[test]
fn f1009_rack_effect_windows_show_delete_and_reset_their_lane() {
    for (index, stage, rack_name, chain) in [
        (0, DeviceKind::Audio, "Audio Effect Rack", "Lead FX"),
        (2, DeviceKind::Instrument, "Instrument Rack", "Lead synth"),
    ] {
        for (mode, label) in [
            ("Utility: Dedicated device editor", "Gain dB"),
            ("Utility: Device parameters", "Gain"),
        ] {
            let mut test = DesktopTest::with_project(rack_project());
            test.app.settings.current.language = Language::English;
            let track = test.session().track_id(index).unwrap();
            test.dispatch(vec![Action::SelectTrack(track)]);
            let rack = test.session().device_id(track, stage, 0).unwrap();
            test.open_control(rack_name);
            test.open_control(chain);
            test.open_control(mode);
            test.until_visible(OPEN);
            if label == "Gain dB" {
                test.open_control("Small device view");
            }
            let target = AutomationTarget::RackAudio {
                rack,
                chain: 0,
                slot: 0,
                param: 0,
            };
            let gain = |session: &ProjectSession| {
                session.rack_state(rack).unwrap().chains[0].effects[0].params[0]
            };
            check_menu(&mut test, index, label, target, gain, (-12., 0.));
        }
    }
}

#[test]
fn f1009_midi_rack_windows_show_delete_and_reset_their_lane() {
    let mut test = DesktopTest::with_project(rack_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(3).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    let rack = test
        .session()
        .device_id(track, DeviceKind::Midi, 0)
        .unwrap();
    test.open_control("MIDI Effect Rack");
    test.open_control("Lead notes");
    test.open_control("Scale: Device parameters");
    test.until_visible(OPEN);
    let target = AutomationTarget::RackMidi {
        rack,
        chain: 0,
        slot: 0,
        param: 2,
    };
    let transpose =
        |session: &ProjectSession| session.rack_state(rack).unwrap().chains[0].midi[0].params[2];
    check_menu(&mut test, 3, TRANSPOSE, target, transpose, (7., 0.));
}

/// The reference leaves these to the rack macros, or has no lane address for them.
#[test]
fn f1009_rack_children_without_a_lane_address_have_no_automation_menu() {
    let mut test = DesktopTest::with_project(rack_project());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    test.open_control("Lead synth");
    test.open_control("Scale: Device parameters");
    test.until_visible(OPEN);
    let tree = test.menu(TRANSPOSE);
    assert_eq!(tree.focus, number(&tree, TRANSPOSE).unwrap());
    assert!(control(&tree, SHOW).is_none());
    assert!(control(&tree, RESET).is_none());
}

#[test]
fn f1009_touching_a_rack_child_leaves_the_shown_lane_alone() {
    let mut test = DesktopTest::with_project(rack_project());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    test.open_control("Utility: Dedicated device editor");
    test.open_control("Small device view");
    let (_, gain) = test.until_number("Gain dB");
    let (_, actions) = test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: gain,
        data: None,
    })]);
    let (_, later) = test.frame(vec![]);
    assert!(
        !actions
            .iter()
            .chain(&later)
            .any(|action| matches!(action, Action::ControlAutomation(..)))
    );
}

#[test]
fn f1009_rack_cards_offer_the_lane_menu_on_tracks_and_the_master() {
    let document = rack_project();
    let mut manifest = document.manifest().clone();
    manifest["master"]["devices"] = json!([manifest["tracks"][0]["devices"][0]]);
    let document = document.with_manifest(manifest).unwrap();
    for (index, stage, name, chain) in [
        (Some(0), DeviceKind::Audio, "Audio Effect Rack", "Lead FX"),
        (
            Some(2),
            DeviceKind::Instrument,
            "Instrument Rack",
            "Lead synth",
        ),
        (None, DeviceKind::Audio, "Audio Effect Rack", "Lead FX"),
    ] {
        let mut test = DesktopTest::with_project(document.clone());
        test.app.settings.current.language = Language::English;
        let track = index.map_or(TrackId::MASTER, |index| {
            test.session().track_id(index).unwrap()
        });
        match index {
            Some(_) => test.dispatch(vec![Action::SelectTrack(track)]),
            None => test.select_master(),
        }
        let rack = test.session().device_id(track, stage, 0).unwrap();
        test.open_control(name);
        test.open_control(chain);
        test.open_control("Utility");
        test.menu("Gain");
        test.choose(RESET);
        let state = test.session().rack_state(rack).unwrap();
        assert_eq!(state.chains[0].effects[0].params[0], 0., "{index:?}");
        test.menu("Gain");
        let (_, show) = test.until_visible(SHOW);
        let actions = test.press(show);
        let (_, later) = test.frame(vec![]);
        let target = AutomationTarget::RackAudio {
            rack,
            chain: 0,
            slot: 0,
            param: 0,
        };
        assert!(
            actions.iter().chain(&later).any(|action| matches!(
                action,
                Action::ControlAutomation(_, crate::control_automation::Request::Show(owner, shown))
                    if *owner == index.map(|_| track) && *shown == target
            )),
            "{index:?}"
        );
    }
}
