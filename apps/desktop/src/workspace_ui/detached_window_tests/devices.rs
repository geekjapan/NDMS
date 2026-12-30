// SPDX-License-Identifier: AGPL-3.0-only

//! Device windows beside each other: DeviceChainView.Window.cs of Nota keeps one per device.

use egui::ViewportCommand;

use super::*;

const SYNTH: &str = "Synth: Open this device in a separate window";
const EQ: &str = "EQ: Open this device in a separate window";

fn windows(ui: &DesktopWindows) -> Vec<ViewportId> {
    ui.children.borrow().output.keys().copied().collect()
}

/// The windows of the synth and of the equalizer.
fn open_both(ui: &mut DesktopWindows) -> [ViewportId; 2] {
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, SYNTH);
    let [synth] = windows(ui)[..] else {
        panic!("{} windows", windows(ui).len());
    };
    ui.click(ROOT, EQ);
    let mut others = windows(ui);
    others.retain(|id| *id != synth);
    let [equalizer] = others[..] else {
        panic!("{} other windows", others.len());
    };
    [synth, equalizer]
}

#[test]
fn f1988_device_windows_edit_side_by_side_and_close_one_by_one() {
    let mut ui = DesktopWindows::new();
    let [synth, equalizer] = open_both(&mut ui);
    let bypass = |ui: &DesktopWindows, id, label| {
        ui.inspect(id, |output| control(output, label).1.toggled())
    };
    ui.click(synth, "Bypass Synth");
    ui.click(equalizer, "Bypass EQ");
    assert_eq!(bypass(&ui, synth, "Bypass Synth"), Some(Toggled::True));
    assert_eq!(bypass(&ui, equalizer, "Bypass EQ"), Some(Toggled::True));
    // Either window undoes the last edit of the song.
    ui.shortcut(synth, Key::Z, Modifiers::COMMAND);
    assert_eq!(bypass(&ui, synth, "Bypass Synth"), Some(Toggled::True));
    assert_eq!(bypass(&ui, equalizer, "Bypass EQ"), Some(Toggled::False));

    // The card in the dock brings its own window forward.
    let commands = |ui: &DesktopWindows, id| ui.root.viewport_output[&id].commands.clone();
    ui.control(
        ROOT,
        "Synth: Show the device's window",
        AccessAction::Click,
        None,
    );
    assert!(commands(&ui, synth).contains(&ViewportCommand::Focus));
    assert!(!commands(&ui, equalizer).contains(&ViewportCommand::Focus));
    assert_eq!(windows(&ui).len(), 2);

    let mut close = raw(synth, true, vec![]);
    let info = close.viewports.get_mut(&synth).unwrap();
    info.events.push(ViewportEvent::Close);
    ui.frame(close);
    ui.idle(ROOT);
    assert_eq!(windows(&ui), [equalizer]);
    control(&ui.root, SYNTH);
    control(&ui.root, "EQ: Show the device's window");
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f1988_the_palette_opens_in_the_device_window_that_has_the_focus() {
    let mut ui = DesktopWindows::new();
    let [synth, equalizer] = open_both(&mut ui);
    for (host, other) in [(equalizer, synth), (synth, equalizer)] {
        ui.frame(raw(host, true, palette_chord()));
        ui.idle(host); // The new viewport measures the modal before painting it.
        ui.idle(host);
        assert!(palette_drawn(&ui, host));
        assert!(!palette_drawn(&ui, other));
        assert!(!palette_drawn(&ui, ROOT));
        ui.shortcut(host, Key::Escape, Modifiers::NONE);
        assert!(!palette_drawn(&ui, host));
    }
}
