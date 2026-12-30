// SPDX-License-Identifier: AGPL-3.0-only

//! A Rhythm inside a rack opens with its whole card (`InstrumentCardFactory.cs` 30). Its keys
//! edit the machine of the chain, where Nota's keys reach for the track's instrument.

use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{RackRhythm, RhythmEdit, RhythmState};

use super::*;

/// An instrument rack with a Rhythm chain, or one whose drum rack has a Rhythm pad.
fn rhythm_window(nested: bool) -> DesktopTest {
    let chain = |name: &str, instrument| Chain {
        name: name.into(),
        trigger: 36,
        instrument,
        ..Chain::default()
    };
    let rhythm = Child {
        kind: 12,
        payload: Payload::Bytes(Vec::new()),
        ..Child::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(if nested {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(chain("Machine", rhythm));
        let drum = Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        };
        chain("Percussion", drum)
    } else {
        chain("Machine", rhythm)
    });
    let (doc, state) = project()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    let instrument = json!({"kind": 3, "state": state});
    manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": 1, "name": "Keys", "instrument": instrument}));
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    let track = test.session().track_id(2).unwrap();
    test.dispatch(vec![Action::SelectTrack(track)]);
    test.open_control("Instrument Rack");
    if nested {
        test.open_control("Percussion");
        test.open_control("Drum Rack: Dedicated device editor");
        test.until_windows(1);
        test.open_control("Chain");
    } else {
        test.open_control("Machine");
    }
    test.open_control("Rhythm: Dedicated device editor");
    test.until_windows(1 + usize::from(nested));
    test.frame(vec![]);
    test
}

fn state(test: &DesktopTest, nested: bool) -> RhythmState {
    let track = test.session().track_id(2).unwrap();
    let rack = test.session().device_id(track, DeviceKind::Instrument, 0);
    let root = test.session().rack_state(rack.unwrap()).unwrap();
    let rack = match nested {
        true => root.chains[0].instrument.payload.rack().unwrap(),
        false => &root,
    };
    let machine = RackRhythm::read(&rack.chains[0].instrument).unwrap();
    machine.state().unwrap()
}

fn edited(actions: &[Action]) -> Vec<RhythmEdit> {
    let [Action::PanelCommands(_, commands)] = actions else {
        panic!("{} actions", actions.len());
    };
    let edits = commands.iter().map(|command| match command {
        Command::EditRack {
            edit: RackEdit::EditRhythm { chain: 0, edit },
            ..
        }
        | Command::EditNestedDrumRack {
            outer_chain: 0,
            edit: RackEdit::EditRhythm { chain: 0, edit },
            ..
        } => edit.clone(),
        other => panic!("{other:?}"),
    });
    edits.collect()
}

#[test]
fn f2013_a_rhythm_in_a_rack_opens_with_its_whole_card() {
    for nested in [false, true] {
        let mut test = rhythm_window(nested);
        for tab in ["FX", "Macros", "Sound"] {
            assert!(test.click_text(tab).is_empty(), "{tab}");
        }
        test.until_visible("Steps and velocity");
        let actions = test.click_text("Snare");
        let [RhythmEdit::SelectVoice { voice: 1 }] = edited(&actions)[..] else {
            panic!("the pad did not select its voice");
        };
        test.dispatch(actions);
        assert_eq!(state(&test, nested).selected_voice, 1);

        let before = state(&test, nested);
        let bank = test.click_text("C");
        test.dispatch(bank);
        assert_eq!(state(&test, nested).current_bank, 2);
        test.until_windows(1 + usize::from(nested));
        test.dispatch(vec![Action::Undo]);
        assert_eq!(state(&test, nested), before);
        test.until_windows(1 + usize::from(nested));

        // Files, kits and windows of voice effects belong to the machine of a track.
        let (tree, _) = test.frame(vec![]);
        for label in ["Load file…", "Load sample…", "Sample"] {
            assert!(control(&tree, label).is_none(), "{label}");
        }
    }
}

#[test]
fn f2013_the_steps_of_a_rhythm_in_a_rack_can_be_drawn() {
    let mut test = rhythm_window(false);
    let before = state(&test, false);
    let (tree, _) = test.frame(vec![]);
    let steps = (1..=16).map(|number| control(&tree, &format!("Step {number}")));
    let steps: Vec<_> = steps.collect();
    assert!(steps.iter().all(Option::is_some));
    let actions = test.press(steps[1].unwrap());
    let edits = edited(&actions);
    assert!(
        matches!(edits[..], [RhythmEdit::ReplacePattern { .. }]),
        "{edits:?}"
    );
    test.dispatch(actions);
    let after = state(&test, false);
    assert!(!before.banks[0][0][1].on && after.banks[0][0][1].on);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(state(&test, false), before);
}
