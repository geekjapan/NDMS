// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Key, Modifiers, pos2, vec2};
use serde_json::{Value, json};

use crate::devices_editor::row::tests::{Dock, find, nodes, press};

fn song() -> Value {
    json!({"formatVersion": 39, "tracks": [
        {"type": 0, "name": "Lead", "sends": [0.25, 0, 0, 0], "devices": [{"builtinKind": 4, "folded": true}]},
        {"type": 3, "name": "Band"},
        {"type": 2, "name": "Room", "returnIndex": 1},
        {"type": 2, "name": "Echo", "returnIndex": 0}
    ]})
}

fn levels(dock: &Dock) -> [f64; 2] {
    let sends = &dock.session.document().manifest()["tracks"][0]["sends"];
    [0, 1].map(|bus| sends[bus].as_f64().unwrap_or(0.0))
}

#[test]
fn f0463_the_sends_card_ends_the_row_with_a_column_for_each_return() {
    let mut dock = Dock::new(song(), 1400.0);
    let (output, _) = dock.draw(vec![]);
    // In the order of the tracks, 60 wide and 4 apart, between the last effect and the add key
    // (DeviceChainView.cs:257, 354-424).
    let room = find(&output, "Send B to Room").unwrap().center();
    let echo = find(&output, "Send A to Echo").unwrap().center();
    assert_eq!(echo - room, vec2(64.0, 0.0));
    assert!(room.x > 40.0);
    let add = find(&output, "Add an audio effect").unwrap();
    assert!(echo.x + 30.0 < add.left(), "{echo:?} {add:?}");
    assert!(
        nodes(&output)
            .iter()
            .any(|(_, node)| node.label() == Some("Sends") || node.value() == Some("Sends"))
    );
    // No power, no Remove and no window key of its own.
    for label in ["Bypass Sends", "Remove Sends"] {
        assert!(find(&output, label).is_none());
    }

    for track in [1, 2] {
        dock.track = dock.session.track_id(track).unwrap();
        for _ in 0..2 {
            dock.draw(vec![]);
        }
        let (output, _) = dock.draw(vec![]);
        assert!(find(&output, "Send A to Echo").is_none(), "track {track}");
    }
}

#[test]
fn f0463_a_send_knob_sounds_while_it_moves_and_leaves_the_history_alone() {
    let mut dock = Dock::new(song(), 1400.0);
    let at = dock.rect("Send A to Echo").center();
    dock.edit(vec![Event::PointerMoved(at), press(at, true)]);
    assert_eq!(levels(&dock), [0.25, 0.0], "pressing alone sets nothing");
    dock.edit(vec![Event::PointerMoved(at - vec2(0.0, 35.0))]);
    assert!((levels(&dock)[0] - 0.5).abs() < 1e-6, "{:?}", levels(&dock));
    dock.edit(vec![Event::PointerMoved(pos2(at.x, at.y - 400.0))]);
    assert_eq!(levels(&dock), [1.0, 0.0], "the knob ends at 100 %");
    dock.edit(vec![press(pos2(at.x, at.y - 400.0), false)]);
    assert!(!dock.session.can_undo());

    for _ in 0..2 {
        dock.edit(vec![Event::PointerMoved(at), press(at, true)]);
        dock.edit(vec![press(at, false)]);
    }
    assert_eq!(levels(&dock), [0.0, 0.0], "a double-click resets");

    // Tab reaches the first one, and the arrow keys move it by a hundredth. From an amount, Tab
    // goes to the next amount (ValueEntry.cs:14-15).
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let focused = |dock: &mut Dock| {
        let (output, _) = dock.draw(vec![]);
        let focus = output.platform_output.accesskit_update.as_ref();
        let focus = focus.unwrap().focus;
        let mut all = nodes(&output).iter();
        let (_, node) = all.find(|(id, _)| *id == focus)?;
        node.label().map(str::to_owned)
    };
    for _ in 0..60 {
        if focused(&mut dock).as_deref() == Some("Send B to Room") {
            break;
        }
        dock.edit(vec![key(Key::Tab)]);
    }
    assert_eq!(focused(&mut dock).as_deref(), Some("Send B to Room"));
    dock.edit(vec![key(Key::ArrowUp)]);
    assert!(
        (levels(&dock)[1] - 0.01).abs() < 1e-6,
        "{:?}",
        levels(&dock)
    );
    for amount in ["Send B to Room amount", "Send A to Echo amount"].repeat(2) {
        dock.edit(vec![key(Key::Tab)]);
        dock.draw(vec![]);
        assert_eq!(focused(&mut dock).as_deref(), Some(amount));
    }
}
