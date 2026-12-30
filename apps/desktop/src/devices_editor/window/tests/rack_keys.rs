// SPDX-License-Identifier: AGPL-3.0-only
//! Nota's panels show the same key menus inside a rack (DeviceCards/Bodies at ea4778c2).

use ndms_racks::Child;
use serde_json::{Value, json};

use super::space::ChildEditor;
use crate::devices_editor::tests::{find_text_position, text_position};

fn open(kind: i32) -> ChildEditor {
    ChildEditor::open_beside(
        Child {
            kind,
            ..Child::default()
        },
        json!([{"type":0, "name":"Drum bus"}, {"type":1, "name":"Keyboard"}]),
    )
}

fn key(test: &ChildEditor) -> Value {
    test.session.document().manifest()["tracks"][0]["nestedSidechains"].clone()
}

/// Picks a source from the closed menu, then undoes the one edit that it made.
fn pick(kind: i32, closed: &str, source: (usize, &str), absent: &[&str]) {
    let mut test = open(kind);
    let before = test.session.document().manifest().clone();
    assert!(test.click(closed).is_empty());
    let menu = test.draw(vec![]);
    for name in absent {
        assert!(
            find_text_position(&menu.shapes, name).is_none(),
            "kind {kind} offers {name}"
        );
    }
    let edits = test.click(source.1);
    test.apply(&edits);
    let row = &key(&test)[0];
    assert_eq!(row["source"], source.0, "kind {kind}: {row}");
    test.draw(vec![]);
    text_position(&test.draw(vec![]).shapes, source.1);
    test.session.undo(test.session.stamp()).unwrap();
    assert_eq!(*test.session.document().manifest(), before, "kind {kind}");
}

#[test]
fn effects_inside_a_rack_choose_their_key_from_their_own_panel() {
    // Color takes notes, so only an instrument track can feed it.
    pick(27, "Manual notes", (2, "Keyboard"), &["Drum bus"]);
    pick(30, "Internal", (2, "Keyboard"), &[]);
    pick(0, "Internal", (1, "Drum bus"), &[]);
    pick(26, "None", (1, "Drum bus"), &[]);
}

#[test]
fn a_carrier_track_inside_a_rack_also_switches_the_vocoder_to_it() {
    let mut test = open(26);
    assert!(test.click("None").is_empty());
    let edits = test.click("Drum bus");
    test.apply(&edits);
    let rack = test
        .session
        .rack_state(
            test.session
                .device_id(
                    test.session.track_id(0).unwrap(),
                    ndms_session::DeviceKind::Audio,
                    0,
                )
                .unwrap(),
        )
        .unwrap();
    assert_eq!(rack.chains[0].effects[0].params[8], 1.0);
}

#[test]
fn an_eq_inside_a_rack_offers_its_match() {
    let mut test = open(0);
    text_position(&test.draw(vec![]).shapes, "EQ Match");
}
