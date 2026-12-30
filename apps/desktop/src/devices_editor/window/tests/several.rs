// SPDX-License-Identifier: AGPL-3.0-only

//! Nota opens a window per device (`DeviceChainView.Window.cs`) and per press inside a rack
//! (`RackCardView.cs` 254, 277, 497, 515). The chain below stays usable, and a window follows
//! its device by identity (`DeviceEditTarget`).

use super::*;

const DOCK: &str = "Dock device editor";

fn english(project: ProjectDocument) -> DesktopTest {
    let mut test = DesktopTest::with_project(project);
    test.app.settings.current.language = Language::English;
    test
}

fn edit(test: &mut DesktopTest, commands: Vec<Command>) {
    let stamp = test.session().stamp();
    test.dispatch(vec![Action::PanelCommands(stamp, commands)]);
    assert!(test.app.notice.is_none(), "the edit was refused");
}

fn move_first_insert(test: &mut DesktopTest) {
    let rack = test.rack;
    edit(
        test,
        vec![Command::MoveRackChild {
            rack,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
            index: 1,
        }],
    );
}

#[test]
fn two_devices_of_a_track_have_a_window_each_and_leave_the_chain_usable() {
    let mut test = english(project());
    test.open_control("Audio Effect Rack: Open this device in a separate window");
    test.open_control("Utility: Open this device in a separate window");
    let (tree, _) = test.until_visible(DOCK);
    assert_eq!(count(&tree, DOCK), 2);
    // Each card says where its editor went and brings the window forward.
    assert_eq!(count(&tree, "Open in its own window"), 2);
    assert_eq!(count(&tree, "Utility: Show the device's window"), 1);
    assert!(control(&tree, "Add audio effect").is_some());

    test.open_control("Utility: Show the device's window");
    let (tree, _) = test.until_visible(DOCK);
    assert_eq!(count(&tree, DOCK), 2, "one window per device of a track");

    // The rack of another track opens beside them, and its card is edited in the dock.
    test.dispatch(vec![Action::SelectTrack(test.other_track)]);
    let (tree, _) = test.until_visible(DOCK);
    assert_eq!(count(&tree, DOCK), 2);
    assert_eq!(count(&tree, "Open in its own window"), 0);
    test.open_control("Audio Effect Rack: Open this device in a separate window");
    let (tree, _) = test.until_visible(DOCK);
    assert_eq!(count(&tree, DOCK), 3);
}

#[test]
fn removing_a_device_closes_its_window_only() {
    let mut test = english(project());
    test.open_control("Audio Effect Rack: Open this device in a separate window");
    test.open_control("Utility: Open this device in a separate window");
    test.until_visible(DOCK);
    let device = test.rack;
    edit(&mut test, vec![Command::RemoveDevice { device }]);
    let (tree, _) = test.until_visible(DOCK);
    assert_eq!(count(&tree, DOCK), 1);
    assert_eq!(count(&tree, "Utility: Show the device's window"), 1);
}

#[test]
fn windows_inside_a_rack_open_beside_each_other_and_follow_their_devices() {
    let mut test = english(child_project());
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    let (tree, _) = test.until_visible("Utility: Dedicated device editor");
    let badges = |tree: &TreeUpdate| ["UTILITY", "DYNAMICS"].map(|badge| count(tree, badge));
    let docked = badges(&tree);
    test.open_control("Utility: Dedicated device editor");
    test.open_control("Compressor: Dedicated device editor");
    let first = "First · Audio Effect Rack · Chain 1 · Lead FX · Effect 1/2";
    let second = "First · Audio Effect Rack · Chain 1 · Lead FX · Effect 2/2";
    let (tree, _) = test.until_visible(first);
    assert_eq!((count(&tree, DOCK), count(&tree, second)), (2, 1));
    assert!((0..2).all(|window| badges(&tree)[window] > docked[window]));
    // The rack below is still the one that opens and edits them.
    assert!(control(&tree, "Utility: Dedicated device editor").is_some());

    let track = test.other_track;
    let name = "Renamed".into();
    edit(&mut test, vec![Command::RenameTrack { track, name }]);
    let (tree, _) = test.until_visible(first);
    assert_eq!((count(&tree, DOCK), count(&tree, second)), (2, 1));

    move_first_insert(&mut test);
    let (tree, _) = test.until_visible(first);
    assert_eq!((count(&tree, DOCK), count(&tree, second)), (2, 1));
    let rack = test.rack;
    let kinds = |test: &DesktopTest| {
        let rack = test.session().rack_state(rack).unwrap();
        let effects = rack.chains[0].effects.iter();
        effects.map(|x| (x.kind, x.bypassed)).collect::<Vec<_>>()
    };
    assert_eq!(kinds(&test), [(1, false), (4, false)]);
    test.dispatch(vec![Action::Undo]);
    assert_eq!(kinds(&test), [(4, false), (1, false)]);
    let (tree, _) = test.until_visible(first);
    assert_eq!((count(&tree, DOCK), count(&tree, second)), (2, 1));
}

#[test]
fn a_window_keeps_its_place_while_its_device_is_out_of_the_rack() {
    let mut test = english(child_project());
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    test.open_control("Utility: Dedicated device editor");
    test.until_visible(DOCK);
    move_first_insert(&mut test);
    let moved = "First · Audio Effect Rack · Chain 1 · Lead FX · Effect 2/2";
    test.until_visible(moved);
    let late = test.click_text("Bypass");
    assert_eq!(late.len(), 1);
    let rack = test.rack;
    edit(
        &mut test,
        vec![Command::EditRack {
            rack,
            edit: RackEdit::RemoveChild {
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
            },
        }],
    );
    // The compressor that is left must not be taken for the utility.
    let gone = "This device is no longer in the rack.";
    let (tree, _) = test.until_visible(gone);
    assert_eq!((count(&tree, DOCK), count(&tree, moved)), (0, 0));
    let left = test.session().rack_state(rack).unwrap();
    assert_eq!(left.chains[0].effects.len(), 1);
    test.dispatch(late);
    assert!(test.app.notice.take().unwrap().error);
    assert_eq!(test.session().rack_state(rack).unwrap(), left);

    test.dispatch(vec![Action::Undo]);
    let (tree, _) = test.until_visible(moved);
    assert_eq!((count(&tree, DOCK), count(&tree, gone)), (1, 0));
    let edits = test.click_text("Bypass");
    test.dispatch(edits);
    let state = test.session().rack_state(rack).unwrap();
    let effects = &state.chains[0].effects;
    assert!(!effects[0].bypassed && effects[1].bypassed);
}

#[test]
fn a_chosen_preset_is_named_again_when_the_window_reopens() {
    let mut test = english(child_project());
    test.open_control("Audio Effect Rack");
    test.open_control("Lead FX");
    test.open_control("Utility: Dedicated device editor");
    test.until_visible(DOCK);
    let edits = test.click_text("‹");
    test.dispatch(edits);
    let name = "True-Peak Safety";
    let (_, dock) = test.until_visible(name).0.nodes.iter().fold(
        (0, None),
        |(n, found), (id, node)| match node.label() {
            Some(DOCK) => (n + 1, Some(*id)),
            _ => (n, found),
        },
    );
    test.press(dock.unwrap());
    let (tree, _) = test.until_visible("Utility: Dedicated device editor");
    assert_eq!((count(&tree, DOCK), count(&tree, name)), (0, 0));

    // RackCardView._chainPresetIds keeps the name, whatever is edited in between.
    let track = test.other_track;
    let name_track = "Renamed".into();
    edit(
        &mut test,
        vec![Command::RenameTrack {
            track,
            name: name_track,
        }],
    );
    test.open_control("Utility: Dedicated device editor");
    test.until_visible(DOCK);
    test.until_visible(name);
}

/// `DeviceCardFactory.cs` 48: a Custom Audio Effect opens like every other effect of a rack.
#[test]
fn f2013_a_custom_effect_in_a_rack_opens_in_its_own_window() {
    use crate::custom_devices::{Action as Custom, Target};
    let mut test = english(project());
    let rack = test.rack;
    let change = |edit| Command::EditRack { rack, edit };
    edit(
        &mut test,
        vec![
            change(RackEdit::AddChain {
                instrument_kind: None,
            }),
            change(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 28,
            }),
        ],
    );
    test.open_control("Audio Effect Rack");
    test.open_control("Chain 1");
    let key = "Custom Audio Effect: Dedicated device editor";
    test.open_control(key);
    let tree = test.until_windows(1);
    assert!(control(&tree, key).is_some());
    assert_eq!(count(&tree, "Inactive until approved"), 1);

    // The window reviews the source before anything runs, as the card in the rack does.
    test.open_control("Review saved source");
    test.until_visible("Approve this version");
    assert!(test.app.device_editor.poll_custom_action().is_none());
    test.open_control("Approve this version");
    let Some(Custom::Approve { stamp, review }) = test.app.device_editor.poll_custom_action()
    else {
        panic!("no approval");
    };
    assert_eq!(stamp, test.session().stamp());
    let Target::Rack {
        outer_chain: None,
        chain: 0,
        slot: 0,
        ..
    } = review.target
    else {
        panic!("another device");
    };

    let bypassed = |test: &DesktopTest| {
        let state = test.session().rack_state(rack).unwrap();
        state.chains[0].effects[0].bypassed
    };
    for expected in [true, false] {
        let edits = test.click_text("Bypass");
        test.dispatch(edits);
        assert_eq!(bypassed(&test), expected);
        test.until_windows(1);
    }
}

#[test]
fn two_custom_devices_shown_together_keep_their_own_drafts() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                { "type": 0, "name": "First", "devices": [{ "builtinKind": 28 }, { "builtinKind": 28 }] },
                { "type": 0, "name": "Second", "devices": [{ "builtinKind": 24 }] }
            ]
        }))
        .unwrap();
    let mut test = english(doc);
    let key = "Custom Audio Effect: Open this device in a separate window";
    test.open_control(key);
    test.until_windows(1);
    test.open_control("Write source");
    let (tree, _) = test.until_visible("Validate draft");
    // Type into the popped-out custom device's draft while another custom device is drawn in the dock.
    let draft_node = tree
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.role() == egui::accesskit::Role::MultilineTextInput).then_some(*id)
        })
        .expect("window source editor");
    test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: draft_node,
        data: None,
    })]);
    test.frame(vec![Event::Text("// keep-me".into())]);
    // Also select the second custom device in the dock on the same track.
    let second = test
        .session()
        .device_id(test.track, DeviceKind::Audio, 1)
        .unwrap();
    test.app.device_editor.select_one(Some(second));
    for _ in 0..3 {
        let (tree, _) = test.frame(vec![]);
        let has_marker = tree.nodes.iter().any(|(_, node)| {
            node.value()
                .is_some_and(|value| value.contains("// keep-me"))
        });
        assert!(has_marker, "second custom device wiped the first draft");
    }
}

#[test]
fn rack_custom_effect_draft_survives_edits_elsewhere_in_the_rack() {
    let mut test = english(project());
    let rack = test.rack;
    let change = |edit| Command::EditRack { rack, edit };
    edit(
        &mut test,
        vec![
            change(RackEdit::AddChain {
                instrument_kind: None,
            }),
            change(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 2,
            }),
            change(RackEdit::AddChild {
                chain: 0,
                kind: DeviceKind::Audio,
                builtin_kind: 28,
            }),
        ],
    );
    test.open_control("Audio Effect Rack");
    test.open_control("Chain 1");
    test.open_control("Custom Audio Effect: Dedicated device editor");
    test.until_windows(1);
    test.open_control("Edit source");
    let (tree, _) = test.until_visible("Save rack source");
    let editor_id = tree
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.role() == egui::accesskit::Role::MultilineTextInput).then_some(*id)
        })
        .expect("rack custom source editor");
    test.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Focus,
        target: editor_id,
        data: None,
    })]);
    test.frame(vec![Event::Text("// rack-draft".into())]);

    // Remove the Utility before the Custom Audio Effect so its slot index shifts from 1 to 0.
    edit(
        &mut test,
        vec![change(RackEdit::RemoveChild {
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 0,
        })],
    );
    let (tree, _) = test.until_visible("Save rack source");
    let has_marker = tree.nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|value| value.contains("// rack-draft"))
    });
    assert!(
        has_marker,
        "rack structural edit reset the open custom draft"
    );
}
