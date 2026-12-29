// SPDX-License-Identifier: AGPL-3.0-only
// Controller mapping behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::classifier::{Candidate, Capture};
use super::command_picker::{Picker, covers};
use super::functions::{FUNCTIONS, function};
use super::high_resolution::{Address, nrpn_packet};
use super::{Declaration, Encoder, MAX_CONTROLS, MAX_FILES, Mode, Profile, ProfileKey, Role};
use crate::midi_monitor::mapping::{Control, Kind, Signal};

const STORAGE_KEY: &str = "midi-controller-profile-assignments";

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
struct Assignment<T> {
    original: T,
    control: Option<T>,
}

#[derive(Deserialize, Serialize)]
struct AddedCommand {
    id: String,
    control: Address,
}

impl AddedCommand {
    fn declaration(&self) -> Option<Declaration> {
        let f = FUNCTIONS
            .iter()
            .find(|f| f.is_command() && f.id == self.id)?;
        Some(Declaration {
            role: f.role,
            encoder: Encoder::Absolute,
        })
    }
}

#[derive(Deserialize, Serialize)]
struct SavedAssignments {
    definition: String,
    changes: Vec<Assignment<Control>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extended_changes: Vec<Assignment<Address>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    commands: Vec<AddedCommand>,
    // The same declarative format as a locally learned controller profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    learned: Vec<String>,
}

impl SavedAssignments {
    fn added(&self) -> impl Iterator<Item = Option<(Address, Declaration)>> + '_ {
        self.commands
            .iter()
            .map(|command| Some((command.control, command.declaration()?)))
            .chain(self.learned.iter().map(|entry| {
                let (address, declaration) =
                    super::declaration(&serde_json::from_str(entry).ok()?, true).ok()?;
                (!matches!(declaration.role, Role::Free | Role::Mode(Mode::Device)))
                    .then_some((address, declaration))
            }))
    }

    fn changes(&self) -> impl Iterator<Item = Assignment<Address>> {
        self.changes
            .iter()
            .map(|change| Assignment {
                original: change.original.into(),
                control: change.control.map(Address::from),
            })
            .chain(self.extended_changes.iter().copied())
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(in crate::midi_monitor) struct Overrides(BTreeMap<String, SavedAssignments>);

impl Overrides {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|storage| eframe::get_value::<Self>(storage, STORAGE_KEY))
            .filter(|overrides| overrides.0.len() <= MAX_FILES)
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, self);
    }

    fn for_profile(&self, key: &ProfileKey) -> Option<&SavedAssignments> {
        self.0.get(&key.location)
    }

    pub(super) fn apply(&self, profile: &mut Profile) -> Result<(), &'static str> {
        let Some((key, saved)) = profile
            .assignment_key
            .as_ref()
            .and_then(|key| self.for_profile(key).map(|saved| (key, saved)))
        else {
            return Ok(());
        };
        if saved.definition != key.definition {
            return Err("Saved assignments no longer match this profile.");
        }
        let originals = profile
            .original_controls
            .clone()
            .unwrap_or_else(|| profile.assignments().collect());
        let mut assignments = originals.clone();
        let mut assigned = BTreeSet::new();
        if saved
            .changes
            .len()
            .saturating_add(saved.extended_changes.len())
            > MAX_CONTROLS
            || saved.commands.len().saturating_add(saved.learned.len()) > MAX_CONTROLS
        {
            return Err("Saved controller assignments exceed the control limit.");
        }
        for change in saved.changes() {
            if !assigned.insert(change.original) || assignments.remove(&change.original).is_none() {
                return Err("Saved assignments no longer match this profile.");
            }
        }
        for change in saved.changes() {
            if let Some(address) = change.control {
                let declaration = originals[&change.original];
                if !can_assign(address, declaration) || assignments.contains_key(&address) {
                    return Err("Saved assignments contain an invalid or duplicate MIDI address.");
                }
                if assignments.keys().any(|&used| used.conflicts(address)) {
                    return Err("Saved assignments overlap a high-resolution MIDI control.");
                }
                assignments.insert(address, declaration);
            }
        }

        for added in saved.added() {
            let (control, declaration) =
                added.ok_or("Saved assignments contain an unknown function.")?;
            if assignments.len() >= MAX_CONTROLS
                || !can_assign(control, declaration)
                || assignments.iter().any(|(used, existing)| {
                    used.conflicts(control)
                        || covers(existing.role, declaration.role)
                        || covers(declaration.role, existing.role)
                })
            {
                return Err("Added controls conflict with an existing assignment.");
            }
            assignments.insert(control, declaration);
        }

        profile.controls.clear();
        profile.extended.clear();
        for (address, declaration) in assignments {
            match address {
                Address::Plain(control) => profile.controls.insert(control, declaration),
                _ => profile.extended.insert(address, declaration),
            };
        }
        profile.original_controls = Some(originals);
        Ok(())
    }
}

fn can_assign(address: Address, declaration: Declaration) -> bool {
    let absolute = matches!(declaration.encoder, Encoder::Absolute);
    match address {
        Address::Plain(control) => {
            control.channel < 16
                && match control.kind {
                    Kind::Cc => control.number < 120,
                    Kind::Note => {
                        control.number < 128
                            && absolute
                            && !matches!(declaration.role, Role::Pair(_))
                    }
                    _ => false,
                }
        }
        Address::Cc14 { channel, number } => absolute && channel < 16 && number < 32,
        Address::Nrpn { channel, parameter } => absolute && channel < 16 && parameter < 16384,
    }
}

fn needs_confirmation(address: Address) -> bool {
    match address {
        Address::Plain(Control {
            kind: Kind::Cc,
            number,
            ..
        }) => number < 64 || nrpn_packet(number),
        Address::Plain(_) => false,
        _ => true,
    }
}

impl Role {
    pub(super) fn label(self) -> String {
        match self {
            Self::Fader(index) => format!("Fader {}", index + 1),
            Self::Knob(index) => format!("Knob {}", index + 1),
            Self::MasterFader => "Master fader".into(),
            Self::Bank(direction) if direction < 0 => "Previous bank".into(),
            Self::Bank(_) => "Next bank".into(),
            Self::Mode(Mode::Device) => "Device mode".into(),
            Self::Mode(Mode::Volume) => "Volume mode".into(),
            Self::Mode(Mode::Pan) => "Pan mode".into(),
            Self::Mode(Mode::Send(index)) => format!("Send {} mode", index + 1),
            Self::CycleSends => "Cycle sends".into(),
            Self::Action(action) => {
                function(self).map_or_else(|| format!("{action:?}"), |f| f.title.to_owned())
            }
            Self::Pair(pair) => pair.roles().map(Role::label).join(" / "),
            Self::Free => "Button or pad".into(),
        }
    }
}

pub(in crate::midi_monitor) struct Editor {
    id: String,
    key: ProfileKey,
    rows: Vec<(Option<Address>, Declaration)>,
    picker: Option<Picker>,
    reveal: bool,
    assigned: Vec<Option<Address>>,
    selected: usize,
    capture: Option<Capture<Address>>,
    conflict: Option<(usize, Address)>,
    error: Option<&'static str>,
}

impl Editor {
    pub fn new(profile: &Profile, overrides: &Overrides) -> Option<Self> {
        if !profile.has_editable_assignments() {
            return None;
        }
        let mut rows: Vec<_> = if let Some(originals) = &profile.original_controls {
            originals
                .iter()
                .map(|(&address, &declaration)| (Some(address), declaration))
                .collect()
        } else {
            profile.assignments().map(|(a, d)| (Some(a), d)).collect()
        };
        let key = profile.assignment_key.clone()?;
        let saved = profile
            .original_controls
            .as_ref()
            .and_then(|_| overrides.for_profile(&key))
            .filter(|saved| saved.definition == key.definition);
        let changes: BTreeMap<_, _> = saved
            .into_iter()
            .flat_map(SavedAssignments::changes)
            .map(|change| (change.original, change.control))
            .collect();
        let mut assigned: Vec<_> = rows
            .iter()
            .map(|(original, _)| original.and_then(|a| changes.get(&a).copied().unwrap_or(Some(a))))
            .collect();
        if let Some(saved) = saved {
            for added in saved.added() {
                let (control, declaration) = added?;
                rows.push((None, declaration));
                assigned.push(Some(control));
            }
        }
        Some(Self {
            id: profile.id.clone(),
            key,
            rows,
            picker: None,
            reveal: false,
            assigned,
            selected: 0,
            capture: None,
            conflict: None,
            error: None,
        })
    }

    pub(super) fn controls(&self) -> impl Iterator<Item = (usize, Address, Declaration)> + '_ {
        self.assigned
            .iter()
            .enumerate()
            .filter_map(|(index, address)| Some((index, (*address)?, self.rows[index].1)))
    }

    pub(super) fn replace(
        &mut self,
        retained: impl Iterator<Item = usize>,
        learned: impl Iterator<Item = (Role, Address, Encoder)>,
    ) {
        // Keep the original rows so a reset can still recover the shipped addresses.
        let retained: BTreeSet<_> = retained.collect();
        for index in (0..self.rows.len()).rev() {
            if retained.contains(&index) {
                continue;
            }
            if self.rows[index].0.is_some() {
                self.assigned[index] = None;
            } else {
                self.rows.remove(index);
                self.assigned.remove(index);
            }
        }
        for (role, address, encoder) in learned {
            if let Some(index) = self.rows.iter().enumerate().position(|(index, (_, d))| {
                self.assigned[index].is_none() && d.role == role && d.encoder == encoder
            }) {
                self.assigned[index] = Some(address);
            } else {
                self.rows.push((None, Declaration { role, encoder }));
                self.assigned.push(Some(address));
            }
        }
        self.selected = self.assigned.iter().position(Option::is_some).unwrap_or(0);
        self.reveal = true;
        self.error = None;
        self.capture = None;
    }

    pub fn can_relearn(&self) -> bool {
        self.picker.is_none() && !self.learning() && self.conflict.is_none()
    }

    fn assign(&mut self, address: Address) {
        self.error = None;
        self.conflict = None;
        if !can_assign(address, self.rows[self.selected].1) {
            self.error = Some(
                "This assignment requires a valid MIDI address. Relative encoders require a 7-bit CC.",
            );
            return;
        }
        if self.assigned.iter().enumerate().any(|(index, used)| {
            index != self.selected
                && used.is_some_and(|used| used != address && used.conflicts(address))
        }) {
            self.error = Some("This MIDI address overlaps another control.");
            return;
        }
        if let Some(other) = self.assigned.iter().position(|&used| used == Some(address))
            && other != self.selected
        {
            self.conflict = Some((other, address));
        } else {
            self.assigned[self.selected] = Some(address);
        }
    }

    fn resolve_conflict(&mut self, swap: bool) {
        if let Some((other, address)) = self.conflict.take() {
            self.assigned[other] = if swap {
                self.assigned[self.selected]
            } else {
                None
            };
            self.assigned[self.selected] = Some(address);
        }
    }

    pub fn learning(&self) -> bool {
        self.capture.as_ref().is_some_and(Capture::active)
    }

    pub fn capture(&mut self, signal: Signal, timestamp: u64) {
        if let Some(capture) = &mut self.capture {
            capture.record(signal, timestamp);
        }
    }

    pub fn interrupt_capture(&mut self) {
        if let Some(capture) = &mut self.capture {
            capture.interrupt();
        }
    }

    fn candidate(&self) -> Candidate {
        let Some(capture) = &self.capture else {
            return Candidate::Empty;
        };
        // The role retains its encoder mode, so only the classified address is used.
        let candidate = capture.candidate("");
        if let Candidate::Single(address @ Address::Plain(_), _) = candidate
            && self
                .assigned
                .iter()
                .flatten()
                .copied()
                .any(|used| used != address && used.conflicts(address))
        {
            return Candidate::Empty;
        }
        candidate
    }

    pub fn finish_capture(&mut self) {
        let candidate = self.candidate();
        let Some(capture) = &mut self.capture else {
            return;
        };
        let requested = capture.requested.take();
        if let Candidate::Single(address, _) = candidate
            && (requested == Some(address) || (requested.is_none() && !needs_confirmation(address)))
        {
            self.capture = None;
            self.assign(address);
        } else if requested.is_some() {
            capture.interrupt();
        }
    }

    fn save(&self, overrides: &mut Overrides) -> Result<(), &'static str> {
        if self.controls().count() > MAX_CONTROLS {
            return Err("At most 128 assigned controls can be saved.");
        }
        for (index, _, declaration) in self
            .controls()
            .filter(|(i, _, _)| self.rows[*i].0.is_none())
        {
            if self.controls().any(|(other, _, d)| {
                other != index
                    && (covers(d.role, declaration.role) || covers(declaration.role, d.role))
            }) {
                return Err("Clear the other assignment for this function before saving.");
            }
        }
        let mut saved = SavedAssignments {
            definition: self.key.definition.clone(),
            changes: Vec::new(),
            extended_changes: Vec::new(),
            commands: Vec::new(),
            learned: Vec::new(),
        };
        for (&(original, declaration), &control) in self.rows.iter().zip(&self.assigned) {
            let Some(original) = original else {
                if let Some(control) = control {
                    if let Some(command) = function(declaration.role).filter(|f| f.is_command())
                        && declaration.encoder == Encoder::Absolute
                    {
                        saved.commands.push(AddedCommand {
                            id: command.id.to_owned(),
                            control,
                        });
                    } else {
                        saved.learned.push(
                            super::wizard::definition(
                                declaration.role,
                                control,
                                declaration.encoder,
                            )
                            .to_string(),
                        );
                    }
                }
                continue;
            };
            if control == Some(original) {
                continue;
            }
            match (original, control) {
                (Address::Plain(original), None) => {
                    saved.changes.push(Assignment {
                        original,
                        control: None,
                    });
                }
                (Address::Plain(original), Some(Address::Plain(control))) => {
                    saved.changes.push(Assignment {
                        original,
                        control: Some(control),
                    });
                }
                _ => saved
                    .extended_changes
                    .push(Assignment { original, control }),
            }
        }
        if saved.changes.is_empty()
            && saved.extended_changes.is_empty()
            && saved.commands.is_empty()
            && saved.learned.is_empty()
        {
            overrides.0.remove(&self.key.location);
        } else {
            if overrides.0.len() >= MAX_FILES && !overrides.0.contains_key(&self.key.location) {
                return Err("At most 16 controller profiles can have saved assignment edits.");
            }
            overrides.0.insert(self.key.location.clone(), saved);
        }
        Ok(())
    }

    /// Some(true) requests a rematch after saving; Some(false) cancels.
    pub fn show(&mut self, ui: &mut egui::Ui, overrides: &mut Overrides) -> Option<bool> {
        let title = format!("{} assignments", self.id);
        ui.label(title);
        if let Some(picker) = &mut self.picker {
            if let Some(role) = picker.show(
                ui,
                self.rows.iter().map(|(_, declaration)| declaration.role),
            ) {
                self.selected = self.rows.len();
                self.reveal = true;
                self.rows.push((
                    None,
                    Declaration {
                        role,
                        encoder: Encoder::Absolute,
                    },
                ));
                self.assigned.push(None);
                self.capture = Some(Capture::new(ndms_io::midi_host_time()));
                self.picker = None;
            } else if ui.button("Cancel command").clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                self.picker = None;
            }
            return None;
        }
        if ui
            .add_enabled(
                self.rows.len() < MAX_CONTROLS && !self.learning() && self.conflict.is_none(),
                egui::Button::new("+ Command…"),
            )
            .clicked()
        {
            self.error = None;
            self.capture = None;
            self.picker = Some(Picker::default());
        }
        egui::ScrollArea::vertical()
            .id_salt("profile-assignments")
            .max_height(185.0)
            .show(ui, |ui| {
                for (index, (original, declaration)) in self.rows.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        let assignment = self.assigned[index]
                            .map_or_else(|| "Unassigned".into(), Address::label);
                        let label = format!("{} · {assignment}", declaration.role.label());
                        let row = ui.selectable_label(self.selected == index, label);
                        if self.reveal && self.selected == index {
                            row.scroll_to_me(Some(egui::Align::Center));
                            self.reveal = false;
                        }
                        if row
                            .on_hover_text(original.map_or_else(
                                || "Added assignment".into(),
                                |a| format!("Original assignment: {}", a.label()),
                            ))
                            .clicked()
                        {
                            self.selected = index;
                            self.capture = None;
                            self.conflict = None;
                            self.error = None;
                        }
                    });
                }
            });
        ui.horizontal_wrapped(|ui| {
            let learning = self.learning();
            if ui
                .button(if learning {
                    "Cancel Learn"
                } else {
                    "Learn assignment"
                })
                .clicked()
            {
                self.capture = (!learning).then(|| Capture::new(ndms_io::midi_host_time()));
                self.conflict = None;
                self.error = None;
            }
            if ui.button(loc("Clear assignment")).clicked() {
                self.assigned[self.selected] = None;
                self.capture = None;
                self.conflict = None;
                self.error = None;
            }
            if let Some(original) = self.rows[self.selected].0 {
                if ui.button(loc("Restore assignment")).clicked() {
                    self.capture = None;
                    self.assign(original);
                }
            } else if ui
                .button(
                    if function(self.rows[self.selected].1.role).is_some_and(|f| f.is_command()) {
                        "Remove command"
                    } else {
                        "Remove control"
                    },
                )
                .clicked()
            {
                self.capture = None;
                self.conflict = None;
                self.error = None;
                self.rows.remove(self.selected);
                self.assigned.remove(self.selected);
                self.selected = self.selected.min(self.rows.len() - 1);
            }
        });
        if self.capture.is_some() {
            match self.candidate() {
                Candidate::Empty => {
                    ui.label(loc("Move a control or press a button on this MIDI input."));
                }
                Candidate::Single(address, _) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(address.label());
                        let label = match address {
                            Address::Plain(Control { kind: Kind::Cc, .. }) => "Use 7-bit CC",
                            _ => "Use control",
                        };
                        if ui.button(label).clicked()
                            && let Some(capture) = &mut self.capture
                        {
                            capture.requested = Some(address);
                        }
                    });
                }
                Candidate::Multiple => {
                    ui.label(loc(
                        "Received multiple MIDI addresses. Cancel Learn and try again.",
                    ));
                }
                Candidate::Interrupted => {
                    ui.label(loc(
                        "MIDI capture was interrupted. Select Learn assignment to retry.",
                    ));
                }
            }
        }
        if let Some((other, control)) = self.conflict {
            ui.label(format!(
                "{} is assigned to {}.",
                control.label(),
                self.rows[other].1.role.label()
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button(loc("Move here")).clicked() {
                    self.resolve_conflict(false);
                }
                if self.conflict.is_some()
                    && self.assigned[self.selected]
                        .is_some_and(|address| can_assign(address, self.rows[other].1))
                    && ui.button(loc("Swap assignments")).clicked()
                {
                    self.resolve_conflict(true);
                }
                if ui.button(loc("Keep original assignment")).clicked() {
                    self.conflict = None;
                }
            });
        }
        if let Some(error) = self.error {
            ui.label(error);
        }
        let id = ui.make_persistent_id("profile-editor-actions");
        ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.conflict.is_none() && !self.learning(),
                        egui::Button::new(loc("Save assignments")),
                    )
                    .clicked()
                {
                    match self.save(overrides) {
                        Ok(()) => return Some(true),
                        Err(error) => self.error = Some(error),
                    }
                }
                if ui.button("Cancel editing").clicked() {
                    return Some(false);
                }
                None
            })
            .inner
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_monitor::profiles::Catalog;
    use serde_json::json;

    #[derive(Default)]
    struct TestStorage(BTreeMap<String, String>);

    impl eframe::Storage for TestStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }

        fn flush(&mut self) {}
    }

    fn click(ctx: &egui::Context, label: &str, mut show: impl FnMut(&mut egui::Ui)) {
        let frame = |events, show: &mut dyn FnMut(&mut egui::Ui)| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(280.0, 420.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| show(ui));
                },
            )
        };
        let action = egui::accesskit::Action::Click;
        let output = frame(Vec::new(), &mut show);
        let target = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| panic!("Missing action: {label}"));
        frame(
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action,
                    target,
                    data: None,
                },
            )],
            &mut show,
        );
    }

    fn signal(number: u8, value: u8) -> Signal {
        Signal {
            control: Control {
                kind: Kind::Cc,
                channel: 0,
                number,
            },
            value: f64::from(value) / 127.0,
        }
    }

    #[test]
    fn f1055_high_resolution_remap_wizard_profile_swaps_clears_and_reopens() {
        use crate::midi_monitor::mapping::{Edits, Parameter, Port};
        use crate::midi_monitor::profiles::{ProfileFiles, Runtime, Target, Wizard};
        use ndms_project::ProjectDocument;
        use ndms_session::ProjectSession;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let port = Port {
            id: 8,
            name: "Synthetic high-resolution controller".into(),
        };
        let mut wizard = Wizard::new(port.clone());
        let defaults = Catalog::default();
        let mut files = ProfileFiles::default();
        let cc14 = [(7, 70), (39, 10)];
        let nrpn = [(99, 2), (98, 44), (6, 127), (38, 127)];
        for packets in [cc14.as_slice(), nrpn.as_slice()] {
            click(&ctx, "Listen for control", |ui| {
                assert!(wizard.show(ui, &defaults, &mut files, |_| true).is_none());
            });
            for &(number, value) in packets {
                wizard.capture(signal(number, value), ndms_io::midi_host_time());
            }
            click(&ctx, "Use control", |ui| {
                assert!(wizard.show(ui, &defaults, &mut files, |_| true).is_none());
            });
            wizard.finish_capture();
        }
        click(&ctx, "Review profile", |ui| {
            assert!(wizard.show(ui, &defaults, &mut files, |_| true).is_none());
        });
        let mut completed = None;
        click(&ctx, "Save profile", |ui| {
            completed = wizard.show(ui, &defaults, &mut files, |_| true);
        });
        assert_eq!(completed, Some(true));

        let mut overrides = Overrides::default();
        let catalog = Catalog::load(&files);
        let profile = catalog.matched_port(&port).unwrap();
        assert!(profile.controls.is_empty());
        let mut editor = Editor::new(profile, &overrides).unwrap();
        let mut action = |label, editor: &mut Editor| {
            let mut result = None;
            click(&ctx, label, |ui| result = editor.show(ui, &mut overrides));
            result
        };
        action("Learn assignment", &mut editor);
        for (number, value) in nrpn {
            editor.capture(signal(number, value), ndms_io::midi_host_time());
            editor.finish_capture();
            assert!(editor.learning());
        }
        action("Use control", &mut editor);
        editor.finish_capture();
        action("Swap assignments", &mut editor);
        assert_eq!(action("Save assignments", &mut editor), Some(true));

        let mut storage = TestStorage::default();
        files.save_learned(&mut storage);
        overrides.save(&mut storage);
        let mut reopened = Catalog::load(&ProfileFiles::load_learned(Some(&storage)));
        let mut overrides = Overrides::load(Some(&storage));
        reopened.apply_assignments(&overrides);
        assert!(reopened.warnings.is_empty(), "{:?}", reopened.warnings);
        let session = ProjectSession::new(ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39, "tracks": [{"type": 0, "name": "One"}, {"type": 0, "name": "Two"}]
            })).unwrap());
        let mut runtime = Runtime::default();
        let target = |runtime: &mut Runtime, number, value| {
            let input = runtime.decode(signal(number, value), false, |_| false)?;
            runtime.apply(input, &session, &mut Edits::default(), |_| false)
        };
        assert!(runtime.rematch_input(&reopened, &port.name, true, Some(&port)));
        for (number, value) in nrpn {
            let expected =
                (number < 98).then(|| Target::Track(session.track_id(0).unwrap(), Parameter::Gain));
            assert!(target(&mut runtime, number, value) == expected);
        }
        for (number, value) in cc14 {
            assert!(
                target(&mut runtime, number, value)
                    == Some(Target::Track(session.track_id(1).unwrap(), Parameter::Gain))
            );
        }

        let mut editor = Editor::new(reopened.matched_port(&port).unwrap(), &overrides).unwrap();
        click(&ctx, "Fader 1 · NRPN 300 · Ch 1", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Clear assignment", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Save assignments", |ui| {
            editor.show(ui, &mut overrides);
        });
        overrides.save(&mut storage);
        let mut reopened = Catalog::load(&ProfileFiles::load_learned(Some(&storage)));
        reopened.apply_assignments(&Overrides::load(Some(&storage)));
        assert!(reopened.warnings.is_empty(), "{:?}", reopened.warnings);
        assert!(runtime.rematch_input(&reopened, &port.name, true, Some(&port)));
        for (number, value) in nrpn {
            assert!(target(&mut runtime, number, value).is_none());
        }
        assert!(
            target(&mut runtime, 7, 127)
                == Some(Target::Track(session.track_id(1).unwrap(), Parameter::Gain))
        );
    }

    #[test]
    fn f1055_profile_learning_remap_respects_high_resolution_addresses() {
        let config = json!({
            "format": 1, "id": "synthetic.hires", "name": "Synthetic high resolution",
            "match": {"portNames": ["^Synthetic Mixer$"]},
            "controls": [
                {"message": "cc14", "role": "fader", "index": 1, "channel": 1, "number": 7},
                {"message": "cc", "role": "fader", "index": 2, "channel": 1, "number": 74}
            ]
        });
        let id = "synthetic.hires";
        let original = Control {
            kind: Kind::Cc,
            channel: 0,
            number: 74,
        };
        let fine_cc = Control {
            number: 39,
            ..original
        };
        let other_channel = Control {
            channel: 1,
            ..fine_cc
        };
        let mut catalog = Catalog {
            profiles: vec![],
            warnings: vec![],
        };
        catalog.add(
            config.to_string().as_bytes(),
            "test.json",
            true,
            "managed:synthetic".into(),
            false,
        );
        let profile = catalog.explicit(id).unwrap();
        let mut overrides = Overrides::default();
        let mut editor = Editor::new(profile, &overrides).unwrap();
        editor.assign(fine_cc.into());
        assert!(editor.error.is_some());
        editor.save(&mut overrides).unwrap();
        assert!(overrides.0.is_empty());

        let key = profile.assignment_key.as_ref().unwrap();
        overrides.0.insert(
            key.location.clone(),
            SavedAssignments {
                definition: key.definition.clone(),
                changes: vec![Assignment {
                    original,
                    control: Some(fine_cc),
                }],
                extended_changes: Vec::new(),
                commands: Vec::new(),
                learned: Vec::new(),
            },
        );
        catalog.apply_assignments(&overrides);
        assert!(
            catalog
                .warnings
                .iter()
                .any(|message| message.contains("overlap a high-resolution MIDI control"))
        );
        let profile = catalog.explicit(id).unwrap();
        assert!(profile.controls.contains_key(&original));
        assert!(!profile.controls.contains_key(&fine_cc));

        editor.assign(other_channel.into());
        editor.save(&mut overrides).unwrap();
        catalog.apply_assignments(&overrides);
        let profile = catalog.explicit(id).unwrap();
        assert!(profile.controls.contains_key(&other_channel));
        assert!(!profile.controls.contains_key(&original));
        let cc14 = Address::Cc14 {
            channel: 0,
            number: 7,
        };
        assert!(profile.extended.contains_key(&cc14));

        editor.assign(cc14);
        assert!(editor.conflict.is_some());
        editor.resolve_conflict(true);
        editor.save(&mut overrides).unwrap();
        let mut storage = TestStorage::default();
        overrides.save(&mut storage);
        catalog.apply_assignments(&Overrides::load(Some(&storage)));
        let profile = catalog.explicit(id).unwrap();
        assert!(matches!(profile.extended[&cc14].role, Role::Fader(1)));
        assert!(matches!(
            profile.controls[&other_channel].role,
            Role::Fader(0)
        ));
    }

    #[test]
    fn f1055_high_resolution_remap_rechecks_late_partial_and_stale_packets() {
        let config = json!({
            "format": 1, "id": "synthetic.hires", "name": "Synthetic high resolution",
            "match": {"portNames": ["^Synthetic Mixer$"]},
            "controls": [
                {"message": "cc14", "role": "fader", "index": 1, "channel": 1, "number": 7},
                {"message": "cc", "role": "fader", "index": 2, "channel": 1, "number": 74}
            ]
        });
        let mut catalog = Catalog {
            profiles: vec![],
            warnings: vec![],
        };
        catalog.add(
            config.to_string().as_bytes(),
            "test.json",
            true,
            "managed:synthetic".into(),
            false,
        );
        let overrides = Overrides::default();
        let mut editor =
            Editor::new(catalog.explicit("synthetic.hires").unwrap(), &overrides).unwrap();
        editor.capture = Some(Capture::new(100));
        editor.capture(signal(7, 64), 99);
        assert_eq!(editor.candidate(), Candidate::Empty);
        editor.capture(signal(39, 64), 100);
        assert_eq!(editor.candidate(), Candidate::Empty);
        editor.finish_capture();
        assert!(editor.learning());

        editor.capture = Some(Capture::new(100));
        editor.capture(signal(10, 10), 100);
        let Candidate::Single(plain, _) = editor.candidate() else {
            panic!("Standalone CC candidate unavailable");
        };
        editor.capture.as_mut().unwrap().requested = Some(plain);
        editor.capture(signal(42, 64), 101);
        editor.finish_capture();
        assert_eq!(editor.candidate(), Candidate::Interrupted);
        assert_eq!(editor.assigned[0], editor.rows[0].0);

        editor.capture = Some(Capture::new(100));
        editor.capture(signal(99, 2), 100);
        editor.capture(signal(98, 44), 101);
        assert_eq!(editor.candidate(), Candidate::Empty);
        editor.capture(signal(6, 127), u64::MAX / 16);
        assert!(matches!(
            editor.candidate(),
            Candidate::Single(Address::Plain(Control { number: 6, .. }), _)
        ));
        editor.interrupt_capture();
        editor.finish_capture();
        assert!(!editor.learning());
        assert_eq!(editor.candidate(), Candidate::Interrupted);
        assert_eq!(editor.assigned[0], editor.rows[0].0);

        editor.capture = Some(Capture::new(100));
        for (number, value) in [
            (99, 2),
            (98, 44),
            (6, 10),
            (98, 45),
            (6, 20),
            (98, 44),
            (99, 2),
            (6, 30),
        ] {
            editor.capture(signal(number, value), 100);
        }
        assert_eq!(editor.candidate(), Candidate::Multiple);

        for number in 98..=101 {
            editor.capture = Some(Capture::new(100));
            editor.capture(signal(number, 127), 100);
            let Candidate::Single(address, _) = editor.candidate() else {
                panic!("Standalone selector CC unavailable");
            };
            editor.capture.as_mut().unwrap().requested = Some(address);
            editor.finish_capture();
            assert_eq!(editor.assigned[0], Some(address));
        }

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut overrides = overrides;
        click(&ctx, "Fader 1 · 14-bit CC 7 · Ch 1", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Clear assignment", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Learn assignment", |ui| {
            editor.show(ui, &mut overrides);
        });
        editor.capture(signal(39, 127), ndms_io::midi_host_time());
        click(&ctx, "Use 7-bit CC", |ui| {
            editor.show(ui, &mut overrides);
        });
        editor.finish_capture();
        editor.save(&mut overrides).unwrap();
        let mut storage = TestStorage::default();
        overrides.save(&mut storage);
        catalog.apply_assignments(&Overrides::load(Some(&storage)));
        let profile = catalog.explicit("synthetic.hires").unwrap();
        assert!(catalog.warnings.is_empty());
        assert!(profile.extended.is_empty());
        assert!(matches!(
            profile.controls[&signal(39, 127).control].role,
            Role::Fader(0)
        ));
    }

    #[test]
    fn f1055_cc14_remap_routes_ordered_transport_and_focused_device() {
        use crate::Action;
        use crate::midi_monitor::{
            hardware_for_test, keylab_for_test,
            mapping::{LearnTarget, Parameter, Port},
            poll_hardware_for_test,
        };
        use ndms_io::{MidiEvent, midi_host_time};
        use ndms_session::Command;

        let reassign = |catalog: &Catalog, port: &str, role: fn(Role) -> bool, address| {
            let mut overrides = Overrides::default();
            let mut editor = Editor::new(catalog.matched(port).unwrap(), &overrides).unwrap();
            editor.selected = editor
                .rows
                .iter()
                .position(|(_, declaration)| role(declaration.role))
                .unwrap();
            editor.assign(address);
            assert!(editor.error.is_none());
            assert!(editor.conflict.is_none());
            editor.save(&mut overrides).unwrap();
            let mut storage = TestStorage::default();
            overrides.save(&mut storage);
            Overrides::load(Some(&storage))
        };

        let (mut app, ctx) = keylab_for_test(json!({"formatVersion": 39, "tracks": [{"type": 0}]}));
        let monitor = &mut app.midi_monitor;
        let overrides = reassign(
            &monitor.profiles,
            "KL Essential 61 mk3 MIDI",
            |role| matches!(role, Role::Action(super::super::ProfileAction::Play)),
            Address::Cc14 {
                channel: 1,
                number: 7,
            },
        );
        monitor.profiles.apply_assignments(&overrides);
        monitor.controller.rematch_profile(&monitor.profiles);
        let session = &app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0);
        monitor.controller.queue_timed_for_test(session, [], true);
        monitor.controller.profile_actions_enabled = true;
        let poll = |monitor: &mut crate::midi_monitor::Monitor,
                    [status, number, value]: [u8; 3]| {
            let word = u32::from_be_bytes([0x20, status, number, value]);
            let packet = MidiEvent::new(midi_host_time(), &[word]).unwrap();
            monitor
                .controller
                .input_for_test()
                .queue_packet_for_test(packet);
            let commands = monitor
                .controller
                .poll_with_hosted(
                    &ctx,
                    (Some(session), track),
                    (true, false),
                    (None, None),
                    &mut |_, _, _, _| {},
                    None,
                )
                .0;
            let action = monitor.take_profile_action().map(|(action, _, _)| action);
            (action, commands)
        };
        let action = |monitor: &mut crate::midi_monitor::Monitor, packet| poll(monitor, packet).0;
        let port = monitor.controller.preferences.source.clone().unwrap();
        let bind =
            |monitor: &mut crate::midi_monitor::Monitor, port: Port, channel, number, parameter| {
                monitor
                    .controller
                    .preferences
                    .bind(
                        port,
                        Control {
                            kind: Kind::Cc,
                            channel,
                            number,
                        },
                        LearnTarget::Selected(parameter),
                        session,
                        None,
                    )
                    .unwrap();
            };

        bind(
            monitor,
            Port {
                id: 11,
                name: "Other synthetic port".into(),
            },
            1,
            39,
            Parameter::Pan,
        );
        bind(monitor, port.clone(), 2, 39, Parameter::Gain);
        use super::super::ProfileAction;
        assert_eq!(action(monitor, [0xB0, 21, 127]), None);
        assert_eq!(action(monitor, [0xB1, 39, 127]), None);
        assert_eq!(action(monitor, [0xB1, 7, 127]), Some(ProfileAction::Play));
        assert_eq!(action(monitor, [0xB1, 39, 127]), None);
        assert_eq!(action(monitor, [0xB1, 7, 0]), None);
        assert_eq!(action(monitor, [0xB1, 7, 127]), Some(ProfileAction::Play));
        assert_eq!(action(monitor, [0xB0, 20, 127]), Some(ProfileAction::Stop));

        bind(monitor, port.clone(), 1, 39, Parameter::Pan);
        assert_eq!(poll(monitor, [0xB1, 7, 127]), (None, vec![]));
        assert_eq!(
            poll(monitor, [0xB1, 39, 127]),
            (
                None,
                vec![Command::SetPan {
                    track: track.unwrap(),
                    value: 1.0
                }]
            )
        );
        assert_eq!(poll(monitor, [0xB1, 7, 127]), (None, vec![]));

        let overrides = reassign(
            &monitor.profiles,
            &port.name,
            |role| matches!(role, Role::Action(ProfileAction::Play)),
            Address::Nrpn {
                channel: 1,
                parameter: 300,
            },
        );
        monitor.profiles.apply_assignments(&overrides);
        monitor.controller.rematch_profile(&monitor.profiles);
        for packet in [[0xB1, 99, 2], [0xB1, 98, 44]] {
            assert_eq!(poll(monitor, packet), (None, vec![]));
        }
        assert_eq!(action(monitor, [0xB1, 6, 127]), Some(ProfileAction::Play));
        assert_eq!(action(monitor, [0xB1, 6, 0]), None);
        bind(monitor, port, 1, 38, Parameter::Gain);
        for packet in [[0xB1, 99, 2], [0xB1, 98, 44], [0xB1, 6, 127]] {
            assert_eq!(poll(monitor, packet), (None, vec![]));
        }
        assert_eq!(
            poll(monitor, [0xB1, 38, 127]),
            (
                None,
                vec![Command::SetVolume {
                    track: track.unwrap(),
                    value: 1.5
                }]
            )
        );

        let (mut app, ctx) = hardware_for_test(json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "devices": [{"builtinKind": 4, "params": [0.8]}]}],
        }));
        let monitor = &mut app.midi_monitor;
        let port = "MiniLab 3 MIDI";
        let overrides = reassign(
            &monitor.profiles,
            port,
            |role| matches!(role, Role::Knob(0)),
            Address::Cc14 {
                channel: 1,
                number: 7,
            },
        );
        monitor.profiles.apply_assignments(&overrides);
        monitor.controller.preferences.source = Some(Port {
            id: 71,
            name: port.into(),
        });
        monitor.controller.rematch_profile(&monitor.profiles);
        monitor.controller.profile.pickup_choice = Some(true);
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        app.dispatch(Action::SelectTrack(track), &ctx);
        let value = |app: &crate::Desktop| {
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest()["tracks"][0]["devices"][0]["params"][0]
                .as_f64()
                .unwrap()
        };
        poll_hardware_for_test(
            &mut app,
            &ctx,
            &[[0xB0, 86, 127], [0xB1, 7, 0], [0xB1, 39, 0]],
            false,
        );
        assert!((value(&app) - 0.8).abs() < 1e-8);
        poll_hardware_for_test(&mut app, &ctx, &[[0xB1, 7, 121], [0xB1, 39, 30]], false);
        let normalized = f64::from(121 * 128 + 30) / 16383.0;
        let expected_gain = -24.0 + normalized * 48.0;
        let actual_gain = value(&app);
        assert!(
            (actual_gain - expected_gain).abs() < 1e-8,
            "expected {expected_gain} dB, got {actual_gain} dB"
        );
    }

    #[test]
    fn f1055_user_profile_edits_use_the_definition_and_origin() {
        let config = json!({
            "format": 1, "id": "behringer.x-touch-mini", "name": "Synthetic",
            "match": {"portNames": ["^Synthetic Mixer$"]},
            "controls": [{"role": "knob", "index": 1, "message": "cc", "channel": 11, "number": 1}]
        });
        let id = "behringer.x-touch-mini";
        let original = Control {
            kind: Kind::Cc,
            channel: 10,
            number: 1,
        };
        let assigned = Control {
            number: 33,
            ..original
        };
        let catalog = |config: serde_json::Value, location: &str| {
            let mut catalog = Catalog {
                profiles: vec![],
                warnings: vec![],
            };
            catalog.add(
                config.to_string().as_bytes(),
                "test.json",
                true,
                location.into(),
                false,
            );
            catalog
        };
        let mut overrides = Overrides::default();
        let mut managed = catalog(config.clone(), "managed:first");
        let mut editor = Editor::new(managed.explicit(id).unwrap(), &overrides).unwrap();
        editor.assign(assigned.into());
        editor.save(&mut overrides).unwrap();
        managed.apply_assignments(&overrides);
        assert!(
            managed
                .explicit(id)
                .unwrap()
                .controls
                .contains_key(&assigned)
        );

        // The bundled fallback uses the same ID, MIDI address and role.
        let mut shipped = Catalog::default();
        shipped.apply_assignments(&overrides);
        let shipped = shipped.explicit(id).unwrap();
        assert!(shipped.controls.contains_key(&original));
        assert!(!shipped.controls.contains_key(&assigned));

        let mut other_location = catalog(config.clone(), "managed:second");
        other_location.apply_assignments(&overrides);
        assert!(
            other_location
                .explicit(id)
                .unwrap()
                .controls
                .contains_key(&original)
        );

        let mut config = config;
        config["match"]["portNames"][0] = json!("^Another Mixer$");
        let mut changed = catalog(config, "managed:first");
        changed.apply_assignments(&overrides);
        assert!(
            changed
                .explicit(id)
                .unwrap()
                .controls
                .contains_key(&original)
        );
        assert_eq!(
            changed.warnings,
            ["behringer.x-touch-mini: Saved assignments no longer match this profile."]
        );
    }

    #[test]
    fn f1055_setup_distinguishes_two_buttons_and_a_turn_and_persists_history() {
        use super::super::{ProfileAction, ProfileFiles, Runtime, Wizard};
        use crate::midi_monitor::mapping::Port;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let port = Port {
            id: 91,
            name: "Synthetic paired controls".into(),
        };
        let catalog = Catalog::default();
        let mut files = ProfileFiles::default();
        let mut wizard = Wizard::new(port.clone());
        let mut click_setup = |wizard: &mut Wizard, label| {
            let mut result = None;
            click(&ctx, label, |ui| {
                result = wizard.show(ui, &catalog, &mut files, |_| true)
            });
            result
        };
        let press = |wizard: &mut Wizard, number| {
            for value in [127, 0] {
                wizard.capture(signal(number, value), ndms_io::midi_host_time());
            }
        };
        click_setup(&mut wizard, "Extra");
        click_setup(&mut wizard, "Listen for control");
        press(&mut wizard, 73);
        click_setup(&mut wizard, "Use control");
        wizard.finish_capture();
        assert!(wizard.learning());
        press(&mut wizard, 73);
        wizard.finish_capture();
        assert!(wizard.learning());
        click_setup(&mut wizard, "Back");
        click_setup(&mut wizard, "Listen for control");
        press(&mut wizard, 74);
        click_setup(&mut wizard, "Use control");
        wizard.finish_capture();
        press(&mut wizard, 74);
        press(&mut wizard, 75);
        click_setup(&mut wizard, "Use control");
        wizard.finish_capture();
        assert!(!wizard.learning());
        click_setup(&mut wizard, "Listen for control");
        for value in [1, 1, 127, 127] {
            wizard.capture(signal(76, value), ndms_io::midi_host_time());
        }
        click_setup(&mut wizard, "Use control");
        wizard.finish_capture();
        assert!(!wizard.learning());
        click_setup(&mut wizard, "Review profile");
        assert_eq!(click_setup(&mut wizard, "Save profile"), Some(true));
        let mut storage = TestStorage::default();
        files.save_learned(&mut storage);
        let catalog = Catalog::load(&ProfileFiles::load_learned(Some(&storage)));
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let mut runtime = Runtime::default();
        assert!(runtime.rematch_input(&catalog, &port.name, true, Some(&port)));
        let mut run = |number, value, held| {
            runtime
                .decode(signal(number, value), held, |_| false)
                .and_then(|x| x.action())
        };
        assert_eq!(run(73, 127, false), None);
        assert_eq!(run(74, 127, false), Some(ProfileAction::Undo));
        assert_eq!(run(74, 127, true), None);
        assert_eq!(run(75, 127, false), Some(ProfileAction::Redo));
        assert_eq!(run(76, 1, false), Some(ProfileAction::Tempo(1)));
        assert_eq!(run(76, 127, false), Some(ProfileAction::Tempo(-1)));
    }

    #[test]
    fn f1055_relearning_switches_buttons_to_an_encoder_and_back_without_losing_a_pad() {
        use super::super::{ProfileAction, ProfileFiles, Runtime, Wizard};
        use crate::midi_monitor::mapping::Port;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let port = Port {
            id: 13,
            name: "Synthetic re-learn".into(),
        };
        let mut files = ProfileFiles::default();
        files.learned.push(
            serde_json::json!({
                "format": 1, "id":"learned.synthetic", "name":port.name,
                "match":{"portNames":[],"exactPortName":port.name,"portId":port.id},
                "controls":[
                    {"message":"cc","channel":1,"number":71,"role":"command","command":"edit.undo"},
                    {"message":"cc","channel":1,"number":72,"role":"command","command":"edit.redo"},
                    {"message":"note","channel":1,"number":42,"role":"pad","index":1}
                ]
            })
            .to_string(),
        );
        let original = files.learned.clone();
        let mut storage = TestStorage::default();
        for encoder in [true, false] {
            let mut catalog = Catalog::load(&files);
            let mut overrides = Overrides::load(Some(&storage));
            catalog.apply_assignments(&overrides);
            let editor = Editor::new(catalog.matched_port(&port).unwrap(), &overrides).unwrap();
            let mut wizard = Wizard::relearn(port.clone(), editor);
            let mut setup = |wizard: &mut Wizard, label| {
                let mut result = None;
                click(&ctx, label, |ui| {
                    result = wizard.show(ui, &catalog, &mut files, |_| true)
                });
                result
            };
            setup(&mut wizard, "Extra");
            setup(&mut wizard, "Listen for control");
            let gestures: &[(u8, &[u8])] = if encoder {
                &[(74, &[1, 1, 127, 127])]
            } else {
                &[(75, &[127, 0]), (76, &[127, 0])]
            };
            for &(number, values) in gestures {
                for &value in values {
                    wizard.capture(signal(number, value), ndms_io::midi_host_time());
                }
                setup(&mut wizard, "Use control");
                wizard.finish_capture();
            }
            setup(&mut wizard, "Review profile");
            assert_eq!(setup(&mut wizard, "Apply to assignments"), Some(true));
            let editor = wizard.finish_edit(true).unwrap();
            editor.save(&mut overrides).unwrap();
            overrides.save(&mut storage);
            assert_eq!(files.learned, original);
            let mut reloaded = Catalog::load(&files);
            reloaded.apply_assignments(&Overrides::load(Some(&storage)));
            assert!(reloaded.warnings.is_empty(), "{:?}", reloaded.warnings);
            let profile = reloaded.matched_port(&port).unwrap();
            let pad = Control {
                kind: Kind::Note,
                channel: 0,
                number: 42,
            };
            assert!(matches!(profile.controls[&pad].role, Role::Free));
            let mut runtime = Runtime::default();
            assert!(runtime.rematch_input(&reloaded, &port.name, true, Some(&port)));
            let mut run = |number, value| {
                runtime
                    .decode(signal(number, value), false, |_| false)
                    .and_then(|x| x.action())
            };
            assert_eq!(run(71, 127), None);
            assert_eq!(run(72, 127), None);
            if encoder {
                assert_eq!(run(74, 1), Some(ProfileAction::Redo));
                assert_eq!(run(74, 127), Some(ProfileAction::Undo));
            } else {
                assert_eq!(run(74, 1), None);
                assert_eq!(run(75, 127), Some(ProfileAction::Undo));
                assert_eq!(run(76, 127), Some(ProfileAction::Redo));
            }
        }
    }

    #[test]
    fn f1055_command_picker_learns_nrpn_reopens_and_removes_only_the_added_command() {
        use super::super::{ProfileAction, Runtime};
        let port = "MiniLab 3 MIDI";
        let mut catalog = Catalog::default();
        let mut overrides = Overrides::default();
        let mut editor = Editor::new(catalog.matched(port).unwrap(), &overrides).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        click(&ctx, "+ Command…", |ui| {
            editor.show(ui, &mut overrides);
        });
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, &mut overrides);
            });
        });
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        for caption in ["Command", "Category", "Session", "Launch scene"] {
            assert!(nodes.iter().any(|(_,node)|node.label()==Some(caption) || node.value()==Some(caption)), "{caption}");
        }
        click(&ctx, "Launch scene", |ui| {
            editor.show(ui, &mut overrides);
        });
        assert!(editor.learning());
        let packets = [(99, 2), (98, 44), (6, 127), (38, 2)];
        for (n, v) in packets {
            editor.capture(signal(n, v), ndms_io::midi_host_time());
        }
        click(&ctx, "Use control", |ui| {
            editor.show(ui, &mut overrides);
        });
        editor.finish_capture();
        click(&ctx, "Save assignments", |ui| {
            editor.show(ui, &mut overrides);
        });
        let mut storage = TestStorage::default();
        overrides.save(&mut storage);
        let mut overrides = Overrides::load(Some(&storage));
        catalog.apply_assignments(&overrides);
        let mut runtime = Runtime::default();
        assert!(runtime.rematch(&catalog, port, true));
        let received = |runtime: &mut Runtime| {
            packets
                .into_iter()
                .filter_map(|(n, v)| runtime.decode(signal(n, v), false, |_| false)?.action())
                .collect::<Vec<_>>()
        };
        assert_eq!(received(&mut runtime), [ProfileAction::LaunchScene]);
        let mut editor = Editor::new(catalog.matched(port).unwrap(), &overrides).unwrap();
        click(&ctx, "Launch scene · NRPN 300 · Ch 1", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Remove command", |ui| {
            editor.show(ui, &mut overrides);
        });
        click(&ctx, "Save assignments", |ui| {
            editor.show(ui, &mut overrides);
        });
        overrides.save(&mut storage);
        let mut restored = Catalog::default();
        restored.apply_assignments(&Overrides::load(Some(&storage)));
        assert!(runtime.rematch(&restored, port, true));
        assert!(received(&mut runtime).is_empty());
        assert_eq!(
            runtime
                .decode(signal(29, 65), false, |_| false)
                .unwrap()
                .action(),
            Some(ProfileAction::Track(1))
        );
    }

    #[test]
    fn f1055_profile_pickup_checkbox_reloads_and_rearms_after_learn() {
        use super::super::{ProfileFiles, Runtime};
        use crate::midi_monitor::{
            controller::Controller,
            mapping::{Edits, Port},
        };
        use ndms_project::ProjectDocument;
        use ndms_session::ProjectSession;
        let port = Port {
            id: 95,
            name: "Synthetic pickup".to_owned(),
        };
        let files = ProfileFiles {
            learned: vec![json!({
            "format":1, "name":port.name, "id":"learned.pickup","pickup":false,
            "match":{"portNames":[],"portId":port.id,"exactPortName":port.name},
            "controls":[{"role":"fader","index":1,"message":"cc14","number":7,"channel":1},
                        {"role":"fader","index":1,"message":"nrpn","number":300,"channel":1}]
        }).to_string()],
            ..Default::default()
        };
        let catalog = Catalog::load(&files);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut controller = Controller::default();
        controller.preferences.source = Some(port.clone());
        controller.verified_profile_port = Some(port.clone());
        controller.rematch_profile(&catalog);
        assert!(controller.profile.active.is_some());
        assert!(!controller.profile.pickup_enabled());
        click(&ctx, "Fader pickup", |ui| {
            controller.show_profile(ui, &catalog)
        });
        let mut storage = TestStorage::default();
        controller.save(&mut storage);
        let mut restored = Controller::load(Some(&storage));
        restored.verified_profile_port = Some(port);
        restored.rematch_profile(&catalog);
        assert!(restored.profile.pickup_enabled());

        let session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":0,"volume":0.75}]
                }))
                .unwrap(),
        );
        let apply = |runtime: &mut Runtime, packets: &[(u8, u8)]| {
            let mut edits = Edits::default();
            for &(number, value) in packets {
                if let Some(input) = runtime.decode(signal(number, value), false, |_| false) {
                    runtime.apply(input, &session, &mut edits, |_| false);
                }
            }
            edits.commands()
        };
        let runtime = &mut restored.profile;
        for (selector, coarse, fine) in [(&[][..], 7, 39), (&[(99, 2), (98, 44)][..], 6, 38)] {
            assert!(apply(runtime, selector).is_empty());
            assert!(apply(runtime, &[(coarse, 1), (fine, 0)]).is_empty());
            assert!(!apply(runtime, &[(coarse, 64), (fine, 0)]).is_empty());
            runtime.discard_extended_packet(signal(fine, 1).control);
            assert!(apply(runtime, selector).is_empty());
            assert!(apply(runtime, &[(coarse, 1), (fine, 60)]).is_empty());
            assert!(!apply(runtime, &[(coarse, 90), (fine, 12)]).is_empty());
        }
    }

    #[test]
    fn f1055_imported_lamps_only_follow_locally_assigned_transport_buttons() {
        use crate::midi_monitor::profiles::{ProfileAction, ProfileFiles, Runtime, Transport};
        let path = tempfile::tempdir().unwrap();
        let file = path.path().join("buttons.json");
        std::fs::write(
            &file,
            json!({
                "format":1,"id":"test.buttons","name":"Test buttons",
                "match":{"portNames":["^Buttons$"]},
                "controls":[
                    {"role":"fader","index":1,"message":"cc","channel":1,"number":7},
                    {"role":"button","index":1,"message":"cc","channel":1,"number":40,
                        "feedback":{"on":"B3 10 7F","off":"B3 10 00"}},
                    {"role":"play","message":"cc","channel":1,"number":41,
                        "feedback":{"on":"B3 11 7F","off":"B3 11 00"}}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let mut files = ProfileFiles::default();
        files.select(vec![file]);
        let catalog = Catalog::load(&files);
        assert_eq!(catalog.warnings.len(), 1);
        let mut runtime = Runtime::default();
        assert!(runtime.rematch(&catalog, "Buttons", true));
        let session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        let lamps = |runtime: &Runtime, claimed: Option<Control>| {
            let mut values = BTreeMap::new();
            runtime.transport_feedback(
                &session,
                Transport {
                    playing: true,
                    recording: false,
                },
                |c| Some(c) == claimed,
                &mut values,
            );
            values
        };
        assert!(lamps(&runtime, None).is_empty());
        let mut overrides = Overrides::default();
        let mut editor = Editor::new(runtime.active.as_ref().unwrap(), &overrides).unwrap();
        let button = signal(40, 127).control;
        let fader = editor
            .controls()
            .find(|(_, _, d)| matches!(d.role, Role::Fader(_)))
            .unwrap()
            .0;
        editor.replace(
            std::iter::once(fader),
            std::iter::once((
                Role::Action(ProfileAction::Play),
                Address::Plain(button),
                Encoder::Absolute,
            )),
        );
        let ctx = egui::Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut result = None;
        click(&ctx, "Save assignments", |ui| {
            result = editor.show(ui, &mut overrides)
        });
        assert_eq!(result, Some(true));
        let mut storage = TestStorage::default();
        overrides.save(&mut storage);
        let mut reopened = Catalog::load(&files);
        reopened.apply_assignments(&Overrides::load(Some(&storage)));
        assert!(runtime.rematch(&reopened, "Buttons", true));
        let output = Control {
            kind: Kind::Cc,
            channel: 3,
            number: 16,
        };
        assert_eq!(lamps(&runtime, None), BTreeMap::from([(output, 127)]));
        assert!(lamps(&runtime, Some(button)).is_empty());
        assert!(lamps(&runtime, Some(output)).is_empty());
    }
}
