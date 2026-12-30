// SPDX-License-Identifier: AGPL-3.0-only

//! The window that edits the pages a controller's knobs walk on a type of device.

use egui::PointerButton;
use egui::accesskit::Role;
use serde_json::{Value, json};

use super::*;

fn open(manifest: Value) -> DesktopWindows {
    let mut ui = DesktopWindows::new();
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(manifest)
        .unwrap();
    ui.app.replace(document, &ui.ctx);
    ui.app.devices_detail_visible = true;
    draw(&mut ui, vec![]);
    draw(&mut ui, vec![]);
    ui
}

fn draw(ui: &mut DesktopWindows, events: Vec<Event>) {
    let mut input = raw(ROOT, true, events);
    input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1600.0)));
    ui.frame(input);
}

fn nodes(ui: &DesktopWindows) -> &[(NodeId, Node)] {
    let update = ui.root.platform_output.accesskit_update.as_ref().unwrap();
    &update.nodes
}

/// What an assistive technology reads for a control, from its own text or from its label.
fn is_named(ui: &DesktopWindows, node: &Node, name: &str) -> bool {
    let by = node.labelled_by();
    node.label() == Some(name)
        || nodes(ui)
            .iter()
            .any(|(id, label)| by.contains(id) && label.value().or(label.label()) == Some(name))
}

fn find(ui: &DesktopWindows, role: Role, name: &str) -> Option<(NodeId, Rect)> {
    let mut found = nodes(ui)
        .iter()
        .filter(|(_, node)| node.role() == role && is_named(ui, node, name));
    found.next().map(|(id, node)| {
        let bounds = node.bounds().unwrap();
        let corner = |x: f64, y: f64| egui::pos2(x as f32, y as f32);
        let rect = Rect::from_min_max(corner(bounds.x0, bounds.y0), corner(bounds.x1, bounds.y1));
        (*id, rect)
    })
}

fn act(ui: &mut DesktopWindows, role: Role, name: &str, action: AccessAction) {
    let (target, _) = find(ui, role, name).unwrap_or_else(|| panic!("no {role:?} {name}"));
    let request = ActionRequest {
        action,
        target,
        data: None,
    };
    draw(ui, vec![Event::AccessKitActionRequest(request)]);
    draw(ui, vec![]);
}

fn press(ui: &mut DesktopWindows, name: &str) {
    act(ui, Role::Button, name, AccessAction::Click);
}

/// The project has buttons of the same name outside the editor.
fn finish(ui: &mut DesktopWindows, name: &str) {
    finish_dialog(ui, "Compressor", name);
}

fn finish_dialog(ui: &mut DesktopWindows, device: &str, name: &str) {
    let title = format!("Controller pages · {device}");
    let (_, window) = find(ui, Role::Window, &title).unwrap();
    let inside = |(_, node): &&(NodeId, Node)| {
        let Some(bounds) = node.bounds() else {
            return false;
        };
        let at = egui::pos2(bounds.x0 as f32, bounds.y0 as f32);
        node.role() == Role::Button && node.label() == Some(name) && window.contains(at)
    };
    let target = nodes(ui).iter().find(inside).unwrap().0;
    let request = ActionRequest {
        action: AccessAction::Click,
        target,
        data: None,
    };
    draw(ui, vec![Event::AccessKitActionRequest(request)]);
    draw(ui, vec![]);
    assert!(find(ui, Role::Window, &title).is_none());
}

/// Open the menu on a device card and choose the entry for controller pages.
fn edit_pages(ui: &mut DesktopWindows, card: &str) {
    open_menu(ui, card);
    press(ui, "Edit controller pages…");
}

fn open_menu(ui: &mut DesktopWindows, card: &str) {
    let (_, rect) = find(ui, Role::Button, card).unwrap_or_else(|| panic!("no card {card}"));
    let pos = rect.center();
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw(ui, vec![Event::PointerMoved(pos), button(true)]);
    draw(ui, vec![button(false)]);
    draw(ui, vec![]);
}

fn pick(ui: &mut DesktopWindows, knob: usize, parameter: &str) {
    act(
        ui,
        Role::ComboBox,
        &format!("Knob {knob}"),
        AccessAction::Click,
    );
    press(ui, parameter);
}

fn focus(ui: &mut DesktopWindows) -> Value {
    ui.app.poll_midi_controller(&ui.ctx);
    let app = &mut ui.app;
    let workspace = app.workspace.as_ref().unwrap();
    let knobs = crate::midi_monitor::focused_knobs(&app.device_editor, workspace);
    let track = workspace.selected_track();
    let mut focus = app
        .device_editor
        .controller_focus(&workspace.session, track, None);
    app.midi_monitor
        .describe_focus(None, true, &workspace.session, &knobs, &mut focus);
    focus
}

#[test]
fn f1055_a_device_card_edits_the_pages_of_its_type() {
    let mut ui = open(json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "name": "One", "devices": [{"builtinKind": 1}]}],
    }));
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app
        .midi_monitor
        .plug_for_test(session, "X-Touch Mini", &[]);
    let before = focus(&mut ui);

    edit_pages(&mut ui, "Compressor");
    press(&mut ui, "Add page");
    act(&mut ui, Role::TextInput, "Page name", AccessAction::Focus);
    draw(&mut ui, vec![Event::Text(" Glue ".into())]);
    pick(&mut ui, 2, "Ratio");
    pick(&mut ui, 1, "Attack");
    pick(&mut ui, 1, "Empty");
    press(&mut ui, "Move page up");
    assert_eq!(focus(&mut ui), before, "nothing changes before Save");
    finish(&mut ui, "Save");

    let after = focus(&mut ui);
    assert_eq!(after["pageName"], "Glue");
    assert!(after["params"][0]["name"].is_null());
    assert_eq!(after["params"][1]["name"], "Ratio");
    let pages = before["pageCount"].as_u64().unwrap();
    assert_eq!(after["pageCount"], pages + 1);

    edit_pages(&mut ui, "Compressor");
    press(&mut ui, "Remove page");
    finish(&mut ui, "Cancel");
    assert_eq!(focus(&mut ui), after);

    edit_pages(&mut ui, "Compressor");
    finish(&mut ui, "Reset pages");
    assert_eq!(focus(&mut ui), before);
}

/// DeviceChainView.Fold.cs:108 opens the same menu on a folded card.
#[test]
fn f1055_a_folded_card_also_offers_its_controller_pages() {
    let mut ui = open(json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "name": "One", "devices": [{"builtinKind": 1, "folded": true}]}],
    }));
    let before = ui.app.workspace.as_ref().unwrap().session.stamp();
    edit_pages(&mut ui, "Compressor");
    finish(&mut ui, "Cancel");
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
}

/// MainWindow.Controllers.cs:80 shows it as a dialog of the main window.
#[test]
fn f1055_the_page_editor_keeps_the_song_as_it_is_until_it_closes() {
    let mut ui = open(json!({
        "formatVersion": 39,
        "tracks": [{"type": 1, "name": "One", "devices": [{"builtinKind": 1}]}],
    }));
    let menu = "Edit controller pages…";
    edit_pages(&mut ui, "Compressor");
    assert!(find(&ui, Role::Button, menu).is_none());
    open_menu(&mut ui, "Compressor");
    assert!(find(&ui, Role::Button, menu).is_none(), "a card answered");
    finish(&mut ui, "Cancel");
    open_menu(&mut ui, "Compressor");
    assert!(find(&ui, Role::Button, menu).is_some());
}

/// DeviceChainView.Clipboard.cs:629, FocusedDevice.cs:245-263, DevicePageEditor.cs:36-49,134-164:
/// an unloaded plug-in card still opens "Edit controller pages…", shows saved missing parameter
/// references struck through, and lets the user add/rename/save/reset its pages.
#[test]
fn f1055_an_unloaded_plugin_card_edits_and_resets_its_controller_pages() {
    let mut ui = open(json!({
        "formatVersion": 39,
        "tracks": [{
            "type": 1,
            "name": "One",
            "devices": [{"pluginId": "VST3-unloaded-demo", "pluginName": "Unloaded FX"}]
        }],
    }));
    edit_pages(&mut ui, "Unloaded FX");
    act(&mut ui, Role::TextInput, "Page name", AccessAction::Focus);
    draw(&mut ui, vec![Event::Text(" Main ".into())]);
    press(&mut ui, "Add page");
    finish_dialog(&mut ui, "Unloaded FX", "Save");

    edit_pages(&mut ui, "Unloaded FX");
    assert!(
        nodes(&ui)
            .iter()
            .any(|(_, node)| node.label() == Some("Page 1 — Main"))
    );
    finish_dialog(&mut ui, "Unloaded FX", "Reset pages");
    edit_pages(&mut ui, "Unloaded FX");
    assert!(
        !nodes(&ui)
            .iter()
            .any(|(_, node)| node.label() == Some("Page 1 — Main"))
    );
    finish_dialog(&mut ui, "Unloaded FX", "Cancel");
}

/// ControllerFocusOverlay.cs:117 / LengthMidiBody.cs:130: non-automatable device parameters
/// (e.g. Note Length's Gate, index 1) still draw their controller knob number when focused.
#[test]
fn f1055_non_automatable_device_parameters_still_draw_controller_knob_numbers() {
    let mut ui = open(json!({
        "formatVersion": 39,
        "tracks": [{
            "type": 1,
            "name": "One",
            "midiEffects": [{"kind": 3}]
        }],
    }));
    {
        let session = &ui.app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        let midi_fx = session
            .device_id(track, ndms_session::DeviceKind::Midi, 0)
            .unwrap();
        ui.app
            .device_editor
            .select_palette_device(session.stamp(), track, midi_fx);
        ui.app
            .midi_monitor
            .plug_for_test(session, "X-Touch Mini", &[]);
    }
    draw(&mut ui, vec![]);
    ui.app.poll_midi_controller(&ui.ctx);
    draw(&mut ui, vec![]);
    let descriptions: Vec<_> = nodes(&ui)
        .iter()
        .filter_map(|(_, node)| node.description())
        .collect();
    assert!(
        descriptions
            .iter()
            .any(|text| text.contains("Controller knob 1")),
        "expected 'Controller knob 1' on Note Length non-automatable Gate, got {descriptions:?}"
    );
}
