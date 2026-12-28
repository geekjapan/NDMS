// SPDX-License-Identifier: AGPL-3.0-only
// Controller mapping behavior adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui;
use serde::{Deserialize, Serialize};

use super::high_resolution::Address;
use super::{Declaration, Encoder, MAX_CONTROLS, MAX_FILES, Mode, Profile, ProfileKey, Role};
use crate::midi_monitor::mapping::{Control, Kind, Signal};

const STORAGE_KEY: &str = "midi-controller-profile-assignments";

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Assignment {
    original: Control,
    control: Option<Control>,
}

#[derive(Deserialize, Serialize)]
struct SavedAssignments {
    definition: String,
    changes: Vec<Assignment>,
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
        let controls = remap(&profile.controls, &profile.extended, &saved.changes)?;
        profile.original_controls = Some(std::mem::replace(&mut profile.controls, controls));
        Ok(())
    }
}

fn remap(
    originals: &BTreeMap<Control, Declaration>,
    extended: &BTreeMap<Address, Declaration>,
    changes: &[Assignment],
) -> Result<BTreeMap<Control, Declaration>, &'static str> {
    let mut controls = originals.clone();
    let mut assigned = BTreeSet::new();
    if changes.len() > MAX_CONTROLS {
        return Err("Saved controller assignments exceed the control limit.");
    }
    for change in changes {
        if !assigned.insert(change.original) || controls.remove(&change.original).is_none() {
            return Err("Saved assignments no longer match this profile.");
        }
    }
    for change in changes {
        if let Some(control) = change.control {
            let declaration = originals[&change.original];
            if extended.keys().any(|&used| used.conflicts(control.into())) {
                return Err("Saved assignments overlap a high-resolution MIDI control.");
            }
            if !can_assign(control, declaration) || controls.insert(control, declaration).is_some()
            {
                return Err("Saved assignments contain an invalid or duplicate MIDI address.");
            }
        }
    }
    Ok(controls)
}

pub(super) fn can_assign(control: Control, declaration: Declaration) -> bool {
    control.channel < 16
        && match control.kind {
            Kind::Cc => control.number < 120,
            Kind::Note => control.number < 128 && matches!(declaration.encoder, Encoder::Absolute),
            _ => false,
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
            Self::Action(action) => format!("{action:?}"),
            Self::Free => "Button or pad".into(),
        }
    }
}

pub(in crate::midi_monitor) struct Editor {
    id: String,
    key: ProfileKey,
    rows: Vec<(Control, Declaration)>,
    reserved: Vec<Address>,
    assigned: Vec<Option<Control>>,
    selected: usize,
    learn_since: Option<u64>,
    conflict: Option<(usize, Control)>,
    error: Option<&'static str>,
}

impl Editor {
    pub fn new(profile: &Profile, overrides: &Overrides) -> Option<Self> {
        let originals = profile
            .original_controls
            .as_ref()
            .unwrap_or(&profile.controls);
        if profile.protocol.is_some() || originals.is_empty() {
            return None;
        }
        let rows: Vec<_> = originals.iter().map(|(&key, &decl)| (key, decl)).collect();
        let key = profile.assignment_key.clone()?;
        let changes = profile
            .original_controls
            .as_ref()
            .and_then(|_| overrides.for_profile(&key))
            .map(|saved| saved.changes.as_slice());
        let assigned = rows
            .iter()
            .map(|(original, _)| {
                changes
                    .and_then(|changes| changes.iter().find(|change| change.original == *original))
                    .map_or(Some(*original), |change| change.control)
            })
            .collect();
        Some(Self {
            id: profile.id.clone(),
            key,
            rows,
            reserved: profile.extended.keys().copied().collect(),
            assigned,
            selected: 0,
            learn_since: None,
            conflict: None,
            error: None,
        })
    }

    fn assign(&mut self, control: Control) {
        self.error = None;
        self.conflict = None;
        if !can_assign(control, self.rows[self.selected].1) {
            self.error = Some(
                "This assignment requires a valid CC or note. Relative encoders require a CC.",
            );
            return;
        }
        if self
            .reserved
            .iter()
            .any(|&used| used.conflicts(control.into()))
        {
            self.error = Some("This MIDI address belongs to a high-resolution control.");
            return;
        }
        if let Some(other) = self
            .assigned
            .iter()
            .position(|assigned| *assigned == Some(control))
            && other != self.selected
        {
            self.conflict = Some((other, control));
        } else {
            self.assigned[self.selected] = Some(control);
        }
    }

    pub fn learning(&self) -> bool {
        self.learn_since.is_some()
    }

    pub fn capture(&mut self, signal: Signal, timestamp: u64) {
        if self.learn_since.is_some_and(|since| timestamp >= since) && signal.learnable() {
            self.learn_since = None;
            self.assign(signal.control);
        }
    }

    fn changes(&self) -> Vec<Assignment> {
        self.rows
            .iter()
            .zip(&self.assigned)
            .filter(|((original, _), assigned)| Some(*original) != **assigned)
            .map(|(&(original, _), &control)| Assignment { original, control })
            .collect()
    }

    fn save(&self, overrides: &mut Overrides) -> Result<(), &'static str> {
        let changes = self.changes();
        if changes.is_empty() {
            overrides.0.remove(&self.key.location);
        } else {
            if overrides.0.len() >= MAX_FILES && !overrides.0.contains_key(&self.key.location) {
                return Err("At most 16 controller profiles can have saved assignment edits.");
            }
            overrides.0.insert(
                self.key.location.clone(),
                SavedAssignments {
                    definition: self.key.definition.clone(),
                    changes,
                },
            );
        }
        Ok(())
    }

    /// Some(true) requests a rematch after saving; Some(false) cancels.
    pub fn show(&mut self, ui: &mut egui::Ui, overrides: &mut Overrides) -> Option<bool> {
        let title = format!("{} assignments", self.id);
        ui.label(title);
        egui::ScrollArea::vertical()
            .id_salt("profile-assignments")
            .max_height(185.0)
            .show(ui, |ui| {
                for (index, (original, declaration)) in self.rows.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        let assignment = self.assigned[index]
                            .map_or_else(|| "Unassigned".into(), Control::label);
                        let label = format!("{} · {assignment}", declaration.role.label());
                        if ui
                            .selectable_label(self.selected == index, label)
                            .on_hover_text(format!("Original assignment: {}", original.label()))
                            .clicked()
                        {
                            self.selected = index;
                            self.learn_since = None;
                            self.conflict = None;
                            self.error = None;
                        }
                    });
                }
            });
        ui.horizontal_wrapped(|ui| {
            let learning = self.learn_since.is_some();
            if ui
                .button(if learning {
                    "Cancel Learn"
                } else {
                    "Learn assignment"
                })
                .clicked()
            {
                self.learn_since = (!learning).then(ndms_io::midi_host_time);
                self.conflict = None;
                self.error = None;
            }
            if ui.button("Clear assignment").clicked() {
                self.assigned[self.selected] = None;
                self.learn_since = None;
                self.conflict = None;
                self.error = None;
            }
            if ui.button("Restore assignment").clicked() {
                self.learn_since = None;
                self.assign(self.rows[self.selected].0);
            }
        });
        if self.learn_since.is_some() {
            ui.label("Move a control or press a button on this MIDI input.");
        }
        if let Some((other, control)) = self.conflict {
            ui.label(format!(
                "{} is assigned to {}.",
                control.label(),
                self.rows[other].1.role.label()
            ));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Move here").clicked() {
                    self.assigned[other] = None;
                    self.assigned[self.selected] = Some(control);
                    self.conflict = None;
                }
                if ui.button("Keep original assignment").clicked() {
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
                        self.conflict.is_none() && self.learn_since.is_none(),
                        egui::Button::new("Save assignments"),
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
        editor.assign(fine_cc);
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

        editor.assign(other_channel);
        editor.save(&mut overrides).unwrap();
        catalog.apply_assignments(&overrides);
        let profile = catalog.explicit(id).unwrap();
        assert!(profile.controls.contains_key(&other_channel));
        assert!(!profile.controls.contains_key(&original));
        assert!(profile.extended.contains_key(&Address::Cc14 {
            channel: 0,
            number: 7
        }));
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
        editor.assign(assigned);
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
}
