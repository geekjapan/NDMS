// SPDX-License-Identifier: AGPL-3.0-only
//! Nota shows the Master in the same DeviceChainView as a track (DeviceChainView.cs:112-117 at
//! ea4778c2). Every step below runs on a track and on the Master and must show the same names,
//! make the same edit and undo the same way.

use std::collections::HashSet;

use eframe::egui::{
    self, Event, Modifiers, PointerButton,
    accesskit::{NodeId, TreeUpdate},
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

use super::Surface;

/// Built-in tracks also list the approved plug-ins. The Master takes them from the browser.
const TRACK_ONLY: &str = "Native plug-ins";
/// The heading of the Master's chain, where a track shows its name.
const TITLE: &str = "Master · Audio Effects";

fn song() -> ProjectSession {
    let bus = json!({"type":0,"name":"Master",
        "devices":[
            {"builtinKind":3,"params":[0.4]},
            {"builtinKind":7},
            {"builtinKind":2},
            {"builtinKind":7}],
        "automation":[{"target":2,"deviceIndex":2,"paramIndex":0,"points":[{"beat":1,"value":0.5}]}]});
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[bus],"master":bus}))
            .unwrap(),
    )
}

/// One project shown at a track or at the Master.
struct Side {
    song: ProjectSession,
    surface: Surface,
    covered: HashSet<NodeId>,
}

impl Side {
    fn new(master: bool) -> Self {
        let song = song();
        let track = if master {
            TrackId::MASTER
        } else {
            song.track_id(0).unwrap()
        };
        // The four cards stand side by side (DeviceChainView.cs:230).
        let surface = Surface::with_width(&song, track, 3200.0);
        surface.ctx.set_embed_viewports(true);
        Self {
            song,
            surface,
            covered: HashSet::new(),
        }
    }

    fn bus(&self) -> &Value {
        let manifest = self.song.document().manifest();
        if self.surface.track == TrackId::MASTER {
            &manifest["master"]
        } else {
            &manifest["tracks"][0]
        }
    }

    fn device(&self, slot: usize) -> DeviceId {
        self.song
            .device_id(self.surface.track, DeviceKind::Audio, slot)
            .unwrap()
    }

    fn save(&mut self, commands: &[Command]) {
        if !commands.is_empty() {
            let stamp = self.song.stamp();
            self.song.apply_manual(stamp, commands).unwrap();
        }
    }

    fn tree(&mut self) -> TreeUpdate {
        for _ in 0..3 {
            let (_, commands) = self.surface.frame(&self.song, vec![]);
            assert!(commands.is_empty(), "{commands:?}");
        }
        let (output, _) = self.surface.frame(&self.song, vec![]);
        output.platform_output.accesskit_update.unwrap()
    }

    /// Everything the panel names.
    fn names(&mut self) -> Vec<String> {
        let mut names: Vec<_> = self
            .tree()
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
            .filter(|name| name != TRACK_ONLY)
            .map(|name| match name.as_str() {
                TITLE => "Master".into(),
                _ => name,
            })
            .collect();
        names.sort_unstable();
        names
    }

    /// The upper or lower control with this name, without the ones that a menu now covers.
    fn find(&mut self, label: &str, lower: bool) -> egui::Pos2 {
        let tree = self.tree();
        let named = tree.nodes.iter().filter(|(id, node)| {
            (node.label() == Some(label) || node.value() == Some(label))
                && !self.covered.contains(id)
        });
        let mut places: Vec<_> = named.filter_map(|(_, node)| node.bounds()).collect();
        places.sort_by(|a, b| a.y0.total_cmp(&b.y0).then_with(|| a.x0.total_cmp(&b.x0)));
        let place = if lower { places.last() } else { places.first() };
        let bounds = place.unwrap_or_else(|| {
            let names: Vec<_> = tree.nodes.iter().filter_map(|(_, n)| n.label()).collect();
            panic!("missing {label} in {names:?}")
        });
        egui::pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        )
    }

    fn open_menu(&mut self, header: &str) {
        let covered = self.tree().nodes.into_iter().map(|(id, _)| id).collect();
        let edits = self.press(header, PointerButton::Secondary, Modifiers::NONE);
        assert!(edits.is_empty(), "{edits:?}");
        self.covered = covered;
    }

    fn press(&mut self, label: &str, button: PointerButton, modifiers: Modifiers) -> Vec<Command> {
        let at = self.find(label, false);
        self.press_at(at, button, modifiers)
    }

    fn press_at(
        &mut self,
        at: egui::Pos2,
        button: PointerButton,
        modifiers: Modifiers,
    ) -> Vec<Command> {
        self.covered.clear();
        let event = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers,
        };
        let mut commands = Vec::new();
        for events in [
            vec![Event::PointerMoved(at)],
            vec![event(true)],
            vec![event(false)],
        ] {
            commands.extend(self.surface.frame(&self.song, events).1);
        }
        commands
    }
}

struct Pair([Side; 2]);

impl Pair {
    fn new() -> Self {
        Self([false, true].map(Side::new))
    }

    /// Both sides show the same names and hold the same devices and lanes.
    fn alike(&mut self, step: &str) -> Vec<String> {
        let [track, master] = &mut self.0;
        let names = track.names();
        assert_eq!(master.names(), names, "{step}");
        for field in ["devices", "automation"] {
            assert_eq!(master.bus()[field], track.bus()[field], "{step} {field}");
        }
        names
    }

    fn press(&mut self, label: &str, button: PointerButton, modifiers: Modifiers) -> Vec<String> {
        for side in &mut self.0 {
            let commands = side.press(label, button, modifiers);
            side.save(&commands);
        }
        self.alike(label)
    }

    fn click_lower(&mut self, label: &str) -> Vec<String> {
        for side in &mut self.0 {
            let at = side.find(label, true);
            let commands = side.press_at(at, PointerButton::Primary, Modifiers::NONE);
            side.save(&commands);
        }
        self.alike(label)
    }

    fn click(&mut self, label: &str) -> Vec<String> {
        self.press(label, PointerButton::Primary, Modifiers::NONE)
    }

    fn open_menu(&mut self, header: &str) {
        for side in &mut self.0 {
            side.open_menu(header);
        }
        self.alike(header);
    }

    /// Open a header's menu, then choose this command.
    fn choose(&mut self, header: &str, command: &str) -> Vec<String> {
        self.open_menu(header);
        self.click(command)
    }

    fn kinds(&self) -> Vec<i64> {
        let rows = self.0[1].bus()["devices"].as_array().unwrap();
        rows.iter()
            .map(|row| row["builtinKind"].as_i64().unwrap())
            .collect()
    }

    /// Undo everything, then redo everything.
    fn history(mut self, edits: usize) {
        for side in &mut self.0 {
            let after = side.song.document().manifest().clone();
            let mut undone = 0;
            while side.song.can_undo() {
                side.song.undo(side.song.stamp()).unwrap();
                undone += 1;
            }
            assert_eq!(undone, edits);
            assert_eq!(
                side.song.document().manifest(),
                song().document().manifest()
            );
            for _ in 0..undone {
                side.song.redo(side.song.stamp()).unwrap();
            }
            assert_eq!(side.song.document().manifest(), &after);
        }
    }
}

#[test]
fn a_master_card_folds_moves_and_leaves_like_a_track_card() {
    let mut pair = Pair::new();
    pair.alike("start");
    pair.click("Delay");
    // Cards stand in a row (DeviceChainView.cs:230), so the menu moves left/right
    // and the header × removes the card (DeviceChainView.Shell.cs:267-274).
    pair.choose("Delay", "Move right");
    assert_eq!(pair.kinds(), [7, 3, 2, 7]);
    pair.choose("Delay", "Move right");
    assert_eq!(pair.kinds(), [7, 2, 3, 7]);
    assert_eq!(pair.0[1].bus()["automation"][0]["deviceIndex"], 1);
    pair.choose("Delay", "Move left");
    pair.choose("Delay", "Fold");
    assert_eq!(pair.0[1].bus()["devices"][1]["folded"], true);
    // A double-click on the header opens it again.
    for side in &mut pair.0 {
        // The click that chose Fold must not count as the first one.
        for _ in 0..8 {
            side.tree();
        }
        let mut commands = side.press("Delay", PointerButton::Primary, Modifiers::NONE);
        commands.extend(side.press("Delay", PointerButton::Primary, Modifiers::NONE));
        side.save(&commands);
    }
    pair.alike("unfold");
    assert_eq!(pair.0[1].bus()["devices"][1]["folded"], false);
    pair.click("Remove Delay");
    assert_eq!(pair.kinds(), [7, 2, 7]);
    pair.history(6);
}

#[test]
fn master_cards_copy_duplicate_and_group_like_track_cards() {
    let mut pair = Pair::new();
    pair.choose("Delay", "Duplicate");
    assert_eq!(pair.kinds(), [3, 3, 7, 2, 7]);
    pair.choose("Reverb", "Copy");
    pair.choose("Delay", "Paste");
    assert_eq!(pair.kinds(), [3, 2, 3, 7, 2, 7]);
    pair.choose("Reverb", "Cut");
    assert_eq!(pair.kinds(), [3, 3, 7, 2, 7]);

    pair.click("Delay");
    pair.press("Auto Filter", PointerButton::Primary, Modifiers::SHIFT);
    let names = pair.choose("Delay", "Group into rack");
    assert!(names.iter().any(|name| name == "Audio Effect Rack"));
    assert_eq!(pair.kinds(), [5, 2, 7]);
    for side in &mut pair.0 {
        let rack = side.device(0);
        assert!(side.surface.editor.is_selected(rack));
        let grouped = side.song.rack_state(rack).unwrap();
        assert_eq!(grouped.chains[0].effects.len(), 3);
    }
    pair.choose("Audio Effect Rack", "Ungroup rack");
    assert_eq!(pair.kinds(), [3, 3, 7, 2, 7]);
    pair.history(5);
}

#[test]
fn a_master_card_compares_its_two_settings_like_a_track_card() {
    let mut pair = Pair::new();
    let set = |pair: &mut Pair, value| {
        for side in &mut pair.0 {
            let device = side.device(0);
            let command = Command::SetDeviceParameter {
                device,
                index: 0,
                value,
            };
            side.song
                .apply_manual(side.song.stamp(), &[command])
                .unwrap();
        }
    };
    let switch = |pair: &mut Pair, active: &str, side: &str| {
        pair.open_menu("Delay");
        pair.click(active);
        for shown in &mut pair.0 {
            assert!(
                shown
                    .press(side, PointerButton::Primary, Modifiers::NONE)
                    .is_empty()
            );
            let edit = shown.surface.editor.take_compare_edit().unwrap();
            edit.apply(&mut shown.song).unwrap();
            shown.surface.editor.finish_edit(edit);
        }
        pair.alike(side);
        pair.0[1].bus()["devices"][0]["params"][0].as_f64().unwrap()
    };
    pair.open_menu("Delay");
    // Opening the menu stores A and B. Escape closes it.
    for side in &mut pair.0 {
        let escape = super::key(egui::Key::Escape, Modifiers::NONE);
        side.surface.frame(&side.song, escape);
        side.covered.clear();
    }
    set(&mut pair, 0.8);
    assert_eq!(switch(&mut pair, "Compare: A ⏵", "B"), 0.4);
    assert_eq!(switch(&mut pair, "Compare: B ⏵", "A"), 0.8);
}

#[test]
fn a_master_card_opens_in_its_own_window_and_returns() {
    let mut pair = Pair::new();
    pair.click("Delay");
    let docked = pair.click("Delay: Open this device in a separate window");
    assert!(docked.iter().any(|name| name == "Dock device editor"));
    // DeviceChainView.Window.cs / RackCardView.cs:263: the chain stays usable and the card links to its window.
    assert!(docked.iter().any(|name| name == "Open in its own window"));
    // Both the row placeholder and the separate window have Bypass; click the window's control.
    pair.click_lower("Bypass Delay");
    assert_eq!(pair.0[1].bus()["devices"][0]["bypassed"], true);
    let returned = pair.click("Dock device editor");
    assert!(!returned.iter().any(|name| name == "Dock device editor"));
    pair.history(1);
}

#[test]
fn a_master_xl_card_uses_the_panel_above_the_chain() {
    let mut pair = Pair::new();
    for side in &mut pair.0 {
        let device = side.device(1);
        side.surface.editor.select_one(Some(device));
    }
    let names = pair.click("XL device view");
    assert!(names.iter().any(|name| name == "Show XL editor above"));
    for side in &mut pair.0 {
        let track = Some(side.surface.track);
        assert!(side.surface.editor.has_docked_xl(&side.song, track));
    }
    // The second EQ takes the panel, as DeviceChainView.Xl.cs allows one per chain.
    for side in &mut pair.0 {
        let device = side.device(3);
        side.surface.editor.select_one(Some(device));
    }
    pair.alike("select the other EQ");
    let view = |pair: &Pair, slot: usize| {
        pair.0[1].bus()["devices"][slot]["params"][26]
            .as_f64()
            .unwrap_or(0.)
    };
    pair.click_lower("XL device view");
    assert_eq!([view(&pair, 1), view(&pair, 3)], [0., 2.]);
    pair.click("Close XL");
    assert_eq!([view(&pair, 1), view(&pair, 3)], [0., 0.]);
    for side in &mut pair.0 {
        let track = Some(side.surface.track);
        assert!(!side.surface.editor.has_docked_xl(&side.song, track));
    }
    pair.history(3);
}
