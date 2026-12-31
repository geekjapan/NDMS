// SPDX-License-Identifier: AGPL-3.0-only

//! What a hardware controller is on, as the window shows it.

use std::collections::BTreeSet;

use egui::accesskit::Role;

use super::*;

const MINI: &str = "X-Touch Mini";
const KEYLAB: &str = "KL Essential 61 mk3 MIDI";

fn open(tracks: usize) -> DesktopWindows {
    let mut ui = DesktopWindows::new();
    let track = |number: usize| {
        serde_json::json!({
            "type": 1, "name": format!("Part {number}"), "volume": 1.0,
            "instrument": {"kind": 0}, "devices": [{"builtinKind": 1}],
        })
    };
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": (1..=tracks).map(track).collect::<Vec<_>>(),
        }))
        .unwrap();
    ui.app.replace(document, &ui.ctx);
    ui.idle(ROOT);
    ui
}

/// Connect a synthetic port, or move its controls once it is connected.
fn send(ui: &mut DesktopWindows, port: &str, packets: &[[u8; 3]]) {
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app.midi_monitor.plug_for_test(session, port, packets);
    settle(ui);
}

/// The app polls its controllers at the end of a frame, so the next one shows the result.
fn settle(ui: &mut DesktopWindows) {
    draw(ui);
    ui.app.poll_midi_controller(&ui.ctx);
    draw(ui);
}

/// A window tall enough for every row and control in these songs.
fn draw(ui: &mut DesktopWindows) {
    let mut input = raw(ROOT, true, vec![]);
    let size = vec2(1600.0, 3000.0);
    input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, size));
    ui.frame(input);
}

fn described(output: &FullOutput) -> Vec<(String, String)> {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    nodes
        .iter()
        .filter_map(|(_, node)| {
            Some((
                node.label().unwrap_or_default().to_owned(),
                node.description()?.to_owned(),
            ))
        })
        .collect()
}

fn with_description(ui: &DesktopWindows, text: &str) -> Vec<String> {
    let mut labels = described(&ui.root)
        .into_iter()
        .filter(|(_, description)| description.contains(text))
        .map(|(label, _)| label)
        .collect::<Vec<_>>();
    labels.dedup();
    labels
}

/// Open the chip's menu and pick an entry. A mode shares its name with other labels.
fn choose(ui: &mut DesktopWindows, entry: &str) {
    let label = chip(ui).unwrap();
    ui.click(ROOT, &label);
    let update = ui.root.platform_output.accesskit_update.as_ref().unwrap();
    let mut found = update.nodes.iter().filter(|(_, node)| {
        let role = node.role();
        node.label() == Some(entry) && matches!(role, Role::RadioButton | Role::Button)
    });
    let (target, _) = found.next().unwrap();
    let request = ActionRequest {
        action: AccessAction::Click,
        target: *target,
        data: None,
    };
    let events = vec![Event::AccessKitActionRequest(request)];
    ui.frame(raw(ROOT, true, events));
    settle(ui);
}

fn chip(ui: &DesktopWindows) -> Option<String> {
    let update = ui.root.platform_output.accesskit_update.as_ref().unwrap();
    update.nodes.iter().find_map(|(_, node)| {
        let label = node.label()?;
        (label.contains(" · ") && label.starts_with("Behringer")).then(|| label.to_owned())
    })
}

#[test]
fn f1055_the_bar_names_what_the_knobs_are_on_and_changes_their_mode() {
    let mut ui = open(3);
    assert_eq!(chip(&ui), None);
    send(&mut ui, MINI, &[]);
    let device = "Behringer X-Touch Mini · Part 1 · Synth · 1 / 2";
    assert_eq!(chip(&ui).as_deref(), Some(device));

    choose(&mut ui, "Pan");
    let bank = "Behringer X-Touch Mini · Pan 1–3";
    assert_eq!(chip(&ui).as_deref(), Some(bank));

    choose(&mut ui, "Device");
    assert_eq!(chip(&ui).as_deref(), Some(device));

    ui.app.devices_detail_visible = false;
    choose(&mut ui, "Show device");
    assert!(ui.app.devices_detail_visible);
}

#[test]
fn f1055_the_focused_card_numbers_the_knobs_and_names_the_page() {
    let mut ui = open(1);
    assert!(with_description(&ui, "Controller knob").is_empty());
    send(&mut ui, MINI, &[]);
    choose(&mut ui, "Show device");
    assert!(text_is_painted(&ui.root, "Controller · 1 / 2 · Main"));
    // The small Synth view shows four of the eight parameters on the page.
    let mut numbers = described(&ui.root).into_iter().collect::<BTreeSet<_>>();
    for label in ["Master gain", "Part 1 gain, linear multiplier value"] {
        assert!(numbers.remove(&(
            label.into(),
            "Typed numbers are in dB by default. Add × to enter a multiplier.".into(),
        )));
    }
    let expected = [
        ("Cutoff", 1),
        ("Resonance", 2),
        ("Attack", 5),
        ("Release", 8),
    ]
    .map(|(label, knob)| (label.to_owned(), format!("Controller knob {knob}")));
    assert_eq!(numbers, expected.into());
}

#[test]
fn f1055_the_tracks_under_the_faders_are_marked_in_both_views() {
    let mut ui = open(10);
    send(&mut ui, KEYLAB, &[]);
    let banked = with_description(&ui, "Controller bank")
        .into_iter()
        .collect::<BTreeSet<_>>();
    let expected = (1..=8).map(|n| format!("Part {n}")).collect();
    assert_eq!(banked, expected);
}

#[test]
fn f1055_a_fader_that_has_not_picked_up_shows_where_the_hardware_is() {
    let mut ui = open(1);
    ui.app.show_mixer = true;
    send(&mut ui, KEYLAB, &[]);
    let volume = |ui: &DesktopWindows| {
        let session = &ui.app.workspace.as_ref().unwrap().session;
        session.document().manifest()["tracks"][0]["volume"].clone()
    };
    let before = volume(&ui);
    send(&mut ui, KEYLAB, &[[0xb0, 105, 13]]);
    assert_eq!(volume(&ui), before);
    assert!(!with_description(&ui, "Hardware at 10%").is_empty());

    // The hardware passes the value, so the hint leaves with the first change.
    send(&mut ui, KEYLAB, &[[0xb0, 105, 127]]);
    assert_ne!(volume(&ui), before);
    assert!(with_description(&ui, "Hardware at").is_empty());
}
