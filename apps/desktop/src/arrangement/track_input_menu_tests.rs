// SPDX-License-Identifier: AGPL-3.0-only

//! The inputs in a track header's menu, as ArrangementView.cs:2948 to 2995 builds them.

use super::*;

fn listed(output: &FullOutput, label: &str) -> bool {
    labels(output)
        .into_iter()
        .any(|name| name.trim_end_matches([' ', '⏵']) == label)
}

/// A menu's own entry ends with an arrow.
fn press_item(ui: &mut Harness, output: &FullOutput, label: &str) -> FullOutput {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let named = |node: &egui::accesskit::Node| {
        node.label()
            .is_some_and(|name| name.trim_end_matches([' ', '⏵']) == label)
    };
    let &(target, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| named(node) && node.bounds().is_some())
        .unwrap_or_else(|| panic!("missing {label:?} in {:#?}", labels(output)));
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target,
            action: egui::accesskit::Action::Click,
            data: None,
        },
    )]);
    ui.frame(vec![]);
    ui.frame(vec![])
}

fn labels(output: &FullOutput) -> Vec<&str> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes
        .iter()
        .filter_map(|(_, node)| node.label().or(node.value()))
        .collect()
}

fn open_menu(ui: &mut Harness, track: &str) -> FullOutput {
    let shown = ui.frame(vec![]);
    let header = title(row(&shown, track));
    right_click(ui, header)
}

#[test]
fn f1933_the_record_input_lists_the_devices_inputs_and_its_setup() {
    let mut ui = project(json!([{"type":0,"name":"Vocals"},{"type":0,"name":"Room"}]));
    ui.app
        .recording
        .set_test_audio_inputs(Some("test:A"), &[("test:A", 4)]);
    let mut setup = crate::settings::input_setup::InputSetup::default();
    setup.disabled.insert(1);
    ui.app
        .settings
        .current
        .audio_input_setups
        .insert("test:A".into(), setup);
    let menu = open_menu(&mut ui, "Vocals");
    let inputs = press_item(&mut ui, &menu, "Record input · In 1/2");
    for label in ["Input 1", "Input 3", "Input 4", "Stereo 3 + 4", "Room"] {
        assert!(listed(&inputs, label), "{label} in {:#?}", labels(&inputs));
    }
    // Input 2 is switched off. The track's own pair stays in the list and says so.
    assert!(!listed(&inputs, "Input 2"));
    assert!(listed(&inputs, "Stereo 1 + 2 · Switched off"));
    press_item(&mut ui, &inputs, "Input 3");
    assert_eq!(track(manifest(&ui), "Vocals")["inputFirst"], 3);
    assert_eq!(track(manifest(&ui), "Vocals")["inputWidth"], 1);
    let menu = open_menu(&mut ui, "Vocals");
    let inputs = press_item(&mut ui, &menu, "Record input · In 3");
    press_item(&mut ui, &inputs, "Audio I/O setup…");
    assert!(ui.app.settings.is_open());
    assert!(
        ui.app.settings.page
            == crate::settings::Page::Connection(crate::settings::ConnectionPage::Inputs)
    );
}

#[test]
fn f1933_a_large_interface_groups_its_inputs() {
    let mut ui = project(json!([{"type":0,"name":"Vocals","inputFirst":3,"inputWidth":2}]));
    ui.app
        .recording
        .set_test_audio_inputs(Some("test:A"), &[("test:A", 18)]);
    let menu = open_menu(&mut ui, "Vocals");
    let inputs = press_item(&mut ui, &menu, "Record input · In 3/4");
    assert!(!listed(&inputs, "Input 1"));
    let pairs = press_item(&mut ui, &inputs, "Stereo pairs");
    press_item(&mut ui, &pairs, "Stereo 1 + 2");
    assert_eq!(track(manifest(&ui), "Vocals")["inputFirst"], 1);
    assert_eq!(track(manifest(&ui), "Vocals")["inputWidth"], 2);
}

/// InputPickList.cs:34: inputs 1, 2 and 1/2 while the device is unknown.
#[test]
fn f1933_the_record_input_offers_two_inputs_without_a_device() {
    let mut ui = project(json!([{"type":0,"name":"Vocals","inputFirst":7,"inputWidth":1}]));
    let menu = open_menu(&mut ui, "Vocals");
    let inputs = press_item(&mut ui, &menu, "Record input · In 7");
    for label in ["Input 1", "Input 2", "Stereo 1 + 2", "Input 7"] {
        assert!(listed(&inputs, label), "{label} in {:#?}", labels(&inputs));
    }
    press_item(&mut ui, &inputs, "Input 2");
    assert_eq!(track(manifest(&ui), "Vocals")["inputFirst"], 2);
}

/// Shows these ports to the menu, as the window's listing does once a second.
fn publish_ports(ui: &mut Harness, ports: &[(i32, &str)]) {
    let inputs = ports
        .iter()
        .map(|&(id, name)| ndms_io::MidiPortInfo {
            id,
            name: name.into(),
        })
        .collect();
    let session = ui.app.workspace.as_ref().map(|open| &open.session);
    let _ = crate::midi_monitor::ports::overview(&ui.ctx);
    crate::midi_monitor::ports::prepare(&ui.ctx, &mut ui.app.settings, session, || {
        Ok(ndms_io::MidiInventory {
            backend: Some("synthetic"),
            error: None,
            inputs,
            outputs: Vec::new(),
        })
    });
}

#[test]
fn f1933_the_midi_input_picks_a_device_and_a_channel() {
    let mut ui = project(json!([
        {"type":1,"name":"Lead","midiInputs":[{"uid":"gone","name":"Old keys","channels":4}]},
        {"type":0,"name":"Vocals"}
    ]));
    ui.app.settings.current.set_performance_midi_input(42, true);
    let ports = &[(42, "Pads"), (80, "Not enabled")];
    publish_ports(&mut ui, ports);
    let menu = open_menu(&mut ui, "Lead");
    let entry = "MIDI input · Old keys · Ch 3 · Not connected";
    let inputs = press_item(&mut ui, &menu, entry);
    for label in [
        "All inputs",
        "Pads",
        "Old keys · Not connected",
        "Ports and channels…",
        "Channel · 3",
    ] {
        assert!(listed(&inputs, label), "{label} in {:#?}", labels(&inputs));
    }
    assert!(!listed(&inputs, "Not enabled"));
    press_item(&mut ui, &inputs, "Pads");
    // A new device keeps the channel (MidiInputPick.cs:207).
    let pads = crate::record::midi_source_uid(42);
    let lead =
        |ui: &Harness| ndms_session::MidiInputRouting::from_track(track(manifest(ui), "Lead"));
    let port = |channels| {
        ndms_session::MidiInputRouting::Ports(vec![ndms_session::MidiInputPort {
            uid: pads.clone(),
            channels,
        }])
    };
    assert_eq!(lead(&ui), port(4));

    publish_ports(&mut ui, ports);
    let menu = open_menu(&mut ui, "Lead");
    let inputs = press_item(&mut ui, &menu, "MIDI input · Pads · Ch 3");
    let channels = press_item(&mut ui, &inputs, "Channel · 3");
    press_item(&mut ui, &channels, "All channels");
    assert_eq!(lead(&ui), port(u16::MAX));

    publish_ports(&mut ui, ports);
    let menu = open_menu(&mut ui, "Lead");
    let inputs = press_item(&mut ui, &menu, "MIDI input · Pads");
    press_item(&mut ui, &inputs, "All inputs");
    assert_eq!(lead(&ui), ndms_session::MidiInputRouting::All(u16::MAX));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(lead(&ui), port(u16::MAX));
    let menu = open_menu(&mut ui, "Vocals");
    assert!(!listed(&menu, "MIDI input · All inputs"));
}
