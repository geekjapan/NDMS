// SPDX-License-Identifier: AGPL-3.0-only
// Guided controller setup adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui;
use ndms_custom::ProgramDigest;
use serde_json::{Value, json};

use super::classifier::{Candidate, Capture};
use super::command_picker::covers;
use super::functions::{Pair, function};
use super::high_resolution::Address;
use super::{
    Catalog, Declaration, Editor, Encoder, MAX_CONTROLS, MAX_FILES, Mode, ProfileAction as Action,
    ProfileFiles, Role, parse, text,
};
use crate::midi_monitor::mapping::{Control, Kind, Port, Signal};

#[derive(Clone, Copy)]
struct Step {
    role: Role,
    group: &'static str,
}

impl Step {
    fn continuous(self) -> bool {
        continuous(self.role)
    }
}

pub(super) fn continuous(role: Role) -> bool {
    matches!(
        role,
        Role::Fader(_) | Role::Knob(_) | Role::MasterFader | Role::Action(Action::Jog(_))
    )
}

pub(super) const GROUPS: [&str; 6] = [
    "Faders",
    "Knobs",
    "Transport",
    "Navigation",
    "Session",
    "Extra",
];

/// Every function a controller can have, in the order the setup asks for them.
fn steps() -> Vec<Step> {
    let mut steps = Vec::new();
    let mut add = |group, role| steps.push(Step { role, group });
    for index in 0..8 {
        add("Faders", Role::Fader(index));
    }
    add("Faders", Role::MasterFader);
    for index in 0..8 {
        add("Knobs", Role::Knob(index));
    }
    for action in [Action::Play, Action::Stop, Action::Record, Action::Loop] {
        add("Transport", Role::Action(action));
    }
    add("Transport", Role::Pair(Pair::Wind));
    for pair in [Pair::Tracks, Pair::Banks, Pair::Pages, Pair::Devices] {
        add("Navigation", Role::Pair(pair));
    }
    add("Navigation", Role::Mode(Mode::Volume));
    add("Navigation", Role::Mode(Mode::Pan));
    add("Navigation", Role::CycleSends);
    for pair in [Pair::Scenes, Pair::SessionTracks] {
        add("Session", Role::Pair(pair));
    }
    for action in [
        Action::ToggleSlot,
        Action::StopTrack,
        Action::LaunchScene,
        Action::StopAll,
    ] {
        add("Session", Role::Action(action));
    }
    for pair in [Pair::History, Pair::Tempo] {
        add("Extra", Role::Pair(pair));
    }
    for action in [
        Action::Metronome,
        Action::Save,
        Action::TapTempo,
        Action::Jog(0),
    ] {
        add("Extra", Role::Action(action));
    }
    steps
}

pub(super) fn functions() -> Vec<(&'static str, Role)> {
    let steps = steps().into_iter();
    steps.map(|step| (step.group, step.role)).collect()
}

pub(super) fn definition(role: Role, address: Address, encoder: Encoder) -> Value {
    let (message, channel, number) = address.fields();
    let mut entry = json!({
        "message": message, "channel": channel + 1, "number": number,
        "encoder": match encoder {
            Encoder::Absolute => "absolute",
            Encoder::Twos => "relative-twos",
            Encoder::SignBit => "relative-signbit",
            Encoder::Offset => "relative-offset",
            Encoder::OffsetDirection => "relative-offset-direction",
        },
    });
    match role {
        Role::Fader(index) | Role::Knob(index) => {
            entry["role"] = if matches!(role, Role::Fader(_)) {
                "fader"
            } else {
                "knob"
            }
            .into();
            entry["index"] = (index + 1).into();
        }
        Role::MasterFader => entry["role"] = "master-fader".into(),
        Role::Mode(Mode::Volume) => entry["role"] = "mode-volume".into(),
        Role::Mode(Mode::Pan) => entry["role"] = "mode-pan".into(),
        Role::CycleSends => entry["role"] = "mode-send".into(),
        Role::Pair(pair) => {
            let [left, right] = pair.roles();
            function(right).unwrap().write(&mut entry, false);
            function(left).unwrap().write(&mut entry, true);
        }
        _ => function(role).unwrap().write(&mut entry, false),
    }
    entry
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Learned {
    Single(Address, Encoder),
    Buttons(Address, Address),
}

impl Learned {
    fn controls(self, step: Step) -> impl Iterator<Item = (Role, Address, Encoder)> {
        match (self, step.role) {
            (Self::Buttons(left, right), Role::Pair(pair)) => {
                let [l, r] = pair.roles();
                [
                    Some((l, left, Encoder::Absolute)),
                    Some((r, right, Encoder::Absolute)),
                ]
            }
            (Self::Single(address, encoder), role) => [Some((role, address, encoder)), None],
            _ => unreachable!(),
        }
        .into_iter()
        .flatten()
    }
}

struct Seed {
    row: usize,
    step: Option<usize>,
    address: Address,
    declaration: Declaration,
}

pub(in crate::midi_monitor) struct Wizard {
    original: Option<Box<Editor>>,
    retained: Vec<Seed>,
    pub port: Port,
    steps: Vec<Step>,
    assigned: Vec<Option<Learned>>,
    pending_left: Option<Address>,
    index: usize,
    last_step: usize,
    capture: Option<Capture<(Address, Encoder)>>,
    encoder_override: Option<Encoder>,
    error: Option<&'static str>,
}

impl Wizard {
    pub fn new(port: Port) -> Self {
        let steps = steps();
        Self {
            port,
            original: None,
            retained: Vec::new(),
            assigned: vec![None; steps.len()],
            pending_left: None,
            steps,
            index: 0,
            last_step: 0,
            capture: None,
            encoder_override: None,
            error: None,
        }
    }

    pub fn relearn(port: Port, editor: Editor) -> Self {
        let mut wizard = Self::new(port);
        wizard.retained = editor
            .controls()
            .map(|(row, address, declaration)| Seed {
                row,
                step: wizard
                    .steps
                    .iter()
                    .position(|step| covers(step.role, declaration.role)),
                address,
                declaration,
            })
            .collect();
        wizard.original = Some(Box::new(editor));
        wizard
    }

    pub fn editing(&self) -> bool {
        self.original.is_some()
    }

    pub fn finish_edit(&mut self, apply: bool) -> Option<Editor> {
        let mut editor = self.original.take()?;
        if apply {
            editor.replace(self.retained.iter().map(|seed| seed.row), self.learned());
        }
        Some(*editor)
    }

    fn skip_to(&mut self, end: usize) {
        self.assigned[self.index..end].fill(None);
        self.retained.retain(|seed| {
            !seed
                .step
                .is_some_and(|step| (self.index..end).contains(&step))
        });
        self.go_to(end);
    }

    pub fn learning(&self) -> bool {
        self.capture.is_some()
    }

    pub fn capture(&mut self, signal: Signal, timestamp: u64) {
        if let Some(capture) = &mut self.capture {
            if self.pending_left == Some(Address::Plain(signal.control)) {
                self.error = Some("Press a different button for the right side.");
                return;
            }
            self.error = None;
            capture.record(signal, timestamp);
        }
    }

    pub fn interrupt_capture(&mut self) {
        if let Some(capture) = &mut self.capture {
            capture.interrupt();
        }
    }

    fn encoder(&self, address: Address, suggestion: Option<Encoder>) -> Encoder {
        if (self.steps[self.index].continuous()
            || matches!(self.steps[self.index].role, Role::Pair(_)) && self.pending_left.is_none())
            && matches!(address, Address::Plain(Control { kind: Kind::Cc, .. }))
        {
            self.encoder_override
                .or(suggestion)
                .unwrap_or(Encoder::Absolute)
        } else {
            Encoder::Absolute
        }
    }

    pub fn finish_capture(&mut self) {
        let Some(capture) = &mut self.capture else {
            return;
        };
        let Some((requested, encoder)) = capture.requested.take() else {
            return;
        };
        let Candidate::Single(address, suggestion) = capture.candidate(&self.port.name) else {
            capture.interrupt();
            return;
        };
        let pair = matches!(self.steps[self.index].role, Role::Pair(_));
        let button = pair && !capture.looks_like_encoder(address, encoder);
        if requested != address
            || encoder != self.encoder(address, suggestion)
            || !self.available(self.index, address)
        {
            self.interrupt_capture();
            return;
        }
        if self.pending_left.is_none()
            && self
                .retained
                .iter()
                .any(|seed| seed.step == Some(self.index) && seed.address == address)
        {
            self.go_to(self.index + 1);
            return;
        }
        let learned = if let Some(left) = self.pending_left {
            Learned::Buttons(left, address)
        } else if button {
            self.pending_left = Some(address);
            self.capture = Some(Capture::new(ndms_io::midi_host_time()));
            self.encoder_override = None;
            return;
        } else {
            Learned::Single(address, encoder)
        };
        // Only supersede the prior assignment once both sides have been captured.
        self.retained.retain(|seed| {
            seed.step != Some(self.index)
                && !learned
                    .controls(self.steps[self.index])
                    .any(|(_, a, _)| a == seed.address)
        });
        self.assigned[self.index] = Some(learned);
        self.go_to(self.index + 1);
    }

    fn go_to(&mut self, index: usize) {
        if index == self.steps.len() {
            self.last_step = self.index.min(self.steps.len() - 1);
        }
        self.index = index;
        self.pending_left = None;
        self.capture = None;
        self.error = None;
        self.encoder_override = None;
    }

    fn available(&self, index: usize, address: Address) -> bool {
        !self
            .pending_left
            .is_some_and(|left| left.conflicts(address))
            && !self.retained.iter().any(|seed| {
                seed.step != Some(index)
                    && seed.address.conflicts(address)
                    && !(seed.address == address && seed.step.is_some_and(|i| i > index))
            })
            && !self.assigned.iter().enumerate().any(|(i, assigned)| {
                i != index
                    && assigned.is_some_and(|assignment| {
                        assignment
                            .controls(self.steps[i])
                            .any(|(_, used, _)| used.conflicts(address))
                    })
            })
    }

    fn controls(&self) -> impl Iterator<Item = (Role, Address, Encoder)> + '_ {
        self.retained
            .iter()
            .map(|seed| {
                (
                    seed.declaration.role,
                    seed.address,
                    seed.declaration.encoder,
                )
            })
            .chain(self.learned())
    }

    fn learned(&self) -> impl Iterator<Item = (Role, Address, Encoder)> + '_ {
        self.steps
            .iter()
            .zip(&self.assigned)
            .filter_map(|(&step, assigned)| assigned.map(|a| a.controls(step)))
            .flatten()
    }

    fn save(&self, catalog: &Catalog, files: &mut ProfileFiles) -> Result<(), &'static str> {
        let name = json!(self.port.name);
        let name = text(&name, 128).ok_or("This MIDI port name cannot be saved as a profile.")?;
        let id = format!(
            "learned.{}",
            ProgramDigest::of(format!("{}/{name}", self.port.id).as_bytes())
        );
        if catalog.matched_port(&self.port).is_some() || catalog.explicit(&id).is_some() {
            return Err("This MIDI port already has a controller profile.");
        }
        if files.learned.len() >= MAX_FILES {
            return Err("At most 16 learned controller profiles can be saved.");
        }
        let controls: Vec<_> = self
            .controls()
            .map(|(role, address, encoder)| definition(role, address, encoder))
            .collect();
        let definition = json!({
            "format": 1,
            "id": id,
            "name": name,
            "match": {"portNames": [], "exactPortName": name, "portId": self.port.id},
            "controls": controls,
        })
        .to_string();
        let mut warned = false;
        parse(definition.as_bytes(), true, id, true, &mut |_| {
            warned = true
        })?;
        if warned {
            return Err("The learned profile has an invalid assignment.");
        }
        files.learned.push(definition);
        Ok(())
    }

    /// Some(true) requests a rematch; Some(false) discards the draft.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        catalog: &Catalog,
        files: &mut ProfileFiles,
        verify_port: impl FnOnce(&Port) -> bool,
    ) -> Option<bool> {
        ui.label(crate::settings::loc_format(
            "Set up {0}",
            &[&self.port.name],
        ));
        ui.label(loc("Learn one MIDI control at a time."));
        let Some(&step) = self.steps.get(self.index) else {
            return self.show_review(ui, catalog, files, verify_port);
        };
        ui.label(format!(
            "{} of {} · {}",
            self.index + 1,
            self.steps.len(),
            step.role.label()
        ));
        ui.horizontal_wrapped(|ui| {
            for group in GROUPS {
                if ui.selectable_label(group == step.group, group).clicked() {
                    self.go_to(self.steps.iter().position(|s| s.group == group).unwrap());
                }
            }
        });
        let step = self.steps[self.index];
        let mut seeded = false;
        for seed in self
            .retained
            .iter()
            .filter(|seed| seed.step == Some(self.index))
        {
            seeded = true;
            ui.label(format!(
                "{} · {}",
                seed.declaration.role.label(),
                seed.address.label()
            ));
        }
        if seeded && self.pending_left.is_none() && ui.button(loc("Keep assignment")).clicked() {
            self.go_to(self.index + 1);
            return None;
        }
        if let Some(assignment) = self.assigned[self.index] {
            for (role, address, _) in assignment.controls(step) {
                ui.label(format!("{} · {}", role.label(), address.label()));
            }
        }
        if let Role::Pair(pair) = step.role {
            let [left, right] = pair.roles().map(Role::label);
            if let Some(address) = self.pending_left {
                ui.label(format!(
                    "{left} · {}. Press the right button for {right}.",
                    address.label()
                ));
            } else {
                ui.label(format!(
                    "Turn one encoder right, then left, or press the left button for {left}."
                ));
            }
        }
        if let Some(error) = self.error {
            ui.label(error);
        }
        let candidate =
            self.capture
                .as_ref()
                .and_then(|capture| match capture.candidate(&self.port.name) {
                    Candidate::Empty => {
                        ui.label(if step.continuous() {
                            "Move one fader or knob. Turn an encoder right, then left."
                        } else {
                            "Press the button you want to assign."
                        });
                        None
                    }
                    Candidate::Single(address, suggestion) => {
                        ui.label(address.label());
                        Some((address, suggestion))
                    }
                    Candidate::Multiple => {
                        ui.label(loc(
                            "Received multiple MIDI addresses. Retry with one control.",
                        ));
                        None
                    }
                    Candidate::Interrupted => {
                        ui.label(loc(
                            "MIDI capture was interrupted. Select Listen again to retry.",
                        ));
                        None
                    }
                });
        if (step.continuous() || matches!(step.role, Role::Pair(_)) && self.pending_left.is_none())
            && let Some((address @ Address::Plain(Control { kind: Kind::Cc, .. }), suggestion)) =
                candidate
        {
            if suggestion.is_none() && self.encoder_override.is_none() {
                ui.label(loc(
                    "Encoder type unclear. Turn right, then left, or choose a type.",
                ));
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(loc("Encoder type"));
                let encoders = [
                    (Encoder::Absolute, "Absolute"),
                    (Encoder::Twos, "Relative (two's complement)"),
                    (Encoder::SignBit, "Relative (sign bit)"),
                    (Encoder::Offset, "Relative (binary offset)"),
                    (Encoder::OffsetDirection, "Relative (offset direction)"),
                ];
                let encoder = self.encoder(address, suggestion);
                let label = encoders
                    .iter()
                    .find(|(value, _)| *value == encoder)
                    .unwrap()
                    .1;
                egui::ComboBox::from_id_salt("setup-encoder")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (value, label) in encoders {
                            if ui.selectable_label(value == encoder, label).clicked() {
                                self.encoder_override = Some(value);
                            }
                        }
                    });
            });
        }
        let candidate = candidate.and_then(|(address, suggestion)| {
            if step.continuous()
                && matches!(
                    address,
                    Address::Plain(Control {
                        kind: Kind::Note,
                        ..
                    })
                )
            {
                ui.label(loc("Move a fader or knob for this step."));
                None
            } else if matches!(step.role, Role::Action(Action::Jog(_)))
                && self.encoder(address, suggestion) == Encoder::Absolute
            {
                ui.label(loc("Turn a relative encoder for the jog wheel."));
                None
            } else if !self.available(self.index, address) {
                ui.label(loc(
                    "This MIDI address is already assigned to another function.",
                ));
                None
            } else {
                Some((address, self.encoder(address, suggestion)))
            }
        });
        if let Some((address, encoder)) = candidate
            && let Some(capture) = &mut self.capture
            && step.role != Role::Action(Action::Jog(0))
            && capture.settled(ndms_io::midi_host_time())
            && matches!(
                capture.candidate(&self.port.name),
                Candidate::Single(_, Some(_))
            )
        {
            capture.requested = Some((address, encoder));
        }
        ui.horizontal_wrapped(|ui| {
            let listen = if self.learning() {
                "Listen again"
            } else {
                "Listen for control"
            };
            if ui.button(listen).clicked() {
                self.encoder_override = None;
                self.capture = Some(Capture::new(ndms_io::midi_host_time()));
            } else if ui
                .add_enabled(candidate.is_some(), egui::Button::new(loc("Use control")))
                .clicked()
            {
                if let Some(capture) = &mut self.capture {
                    // The next input poll may still report another control or dropped packets.
                    capture.requested = candidate;
                }
            } else if ui.button(loc("Skip step")).clicked() {
                self.skip_to(self.index + 1);
            } else if ui.button(loc("Skip group")).clicked() {
                let end = self.steps[self.index..]
                    .iter()
                    .take_while(|s| s.group == step.group)
                    .count()
                    + self.index;
                self.skip_to(end);
            } else if ui
                .add_enabled(
                    self.index > 0 || self.pending_left.is_some(),
                    egui::Button::new(loc("Back")),
                )
                .clicked()
            {
                self.go_to(if self.pending_left.is_some() {
                    self.index
                } else {
                    self.index - 1
                });
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button(loc("Review profile")).clicked() {
                self.go_to(self.steps.len());
            }
            ui.button(loc("Cancel setup")).clicked().then_some(false)
        })
        .inner
    }

    fn show_review(
        &mut self,
        ui: &mut egui::Ui,
        catalog: &Catalog,
        files: &mut ProfileFiles,
        verify_port: impl FnOnce(&Port) -> bool,
    ) -> Option<bool> {
        ui.label(loc("Review learned assignments"));
        let count = self.controls().count();
        let complete = (self.editing() || count > 0) && count <= MAX_CONTROLS;
        let submit = if self.editing() {
            ui.label(loc(
                "Apply changes to the draft, then save them in the assignment editor.",
            ));
            "Apply to assignments"
        } else {
            "Save profile"
        };
        if count > MAX_CONTROLS {
            ui.label(loc("At most 128 assigned controls can be saved."));
        } else if !complete {
            ui.label(loc("Learn at least one control to save this profile."));
        }
        egui::ScrollArea::vertical()
            .id_salt("learned-assignments")
            .max_height(150.0)
            .show(ui, |ui| {
                for (role, address, _) in self.controls() {
                    ui.label(format!("{} · {}", role.label(), address.label()));
                }
            });
        if let Some(error) = self.error {
            ui.label(error);
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(complete, egui::Button::new(submit))
                .clicked()
            {
                if !verify_port(&self.port) {
                    self.error = Some("The MIDI port changed or is unavailable. Refresh MIDI inputs and set up the controller again.");
                    return None;
                }
                if self.editing() {
                    return Some(true);
                }
                match self.save(catalog, files) {
                    Ok(()) => return Some(true),
                    Err(error) => self.error = Some(error),
                }
            }
            if ui.button(loc("Back to setup")).clicked() {
                self.go_to(self.last_step);
            }
            ui.button(loc("Cancel setup")).clicked().then_some(false)
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use eframe::egui::Context;
    use ndms_io::{MidiEvent, MidiInputPoll, MidiPortInfo, midi_host_time};
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, ProjectSession};

    use super::*;
    use crate::midi_monitor::{
        controller::Controller,
        mapping::{LearnTarget, Parameter},
    };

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

    fn event(at: u64, packet: [u8; 3]) -> MidiEvent {
        let [status, number, value] = packet;
        MidiEvent::new(at, &[u32::from_be_bytes([0x20, status, number, value])]).unwrap()
    }

    fn record(wizard: &mut Wizard, packets: &[[u8; 3]]) -> Candidate {
        let capture = wizard.capture.get_or_insert_with(|| Capture::new(2));
        let mut at = capture.timestamp();
        for &packet in packets {
            at += 1;
            wizard.capture(Signal::decode(event(at, packet)).unwrap(), at);
        }
        wizard
            .capture
            .as_ref()
            .unwrap()
            .candidate(&wizard.port.name)
    }

    fn use_control(wizard: &mut Wizard, candidate: Candidate) {
        let Candidate::Single(address, suggestion) = candidate else {
            panic!("Expected one control, got {candidate:?}");
        };
        assert!(wizard.available(wizard.index, address));
        let encoder = wizard.encoder(address, suggestion);
        wizard.capture.as_mut().unwrap().requested = Some((address, encoder));
        wizard.finish_capture();
    }

    #[test]
    fn f1055_profile_learning_reopens_hires_controls_and_routes_them() {
        let port = Port {
            id: 407,
            name: "Synthetic high-resolution controller".into(),
        };
        let mut wizard = Wizard::new(port.clone());
        let stale = Signal::decode(event(1, [0xb2, 99, 2])).unwrap();
        wizard.capture(stale, 1);
        assert!(!wizard.learning());

        let cc14 = record(&mut wizard, &[[0xb2, 39, 11], [0xb2, 7, 4]]);
        assert_eq!(
            cc14,
            Candidate::Single(
                Address::Cc14 {
                    channel: 2,
                    number: 7
                },
                Some(Encoder::Absolute)
            )
        );
        use_control(&mut wizard, cc14);

        let nrpn = record(
            &mut wizard,
            &[
                [0xb2, 6, 64],
                [0xb2, 99, 1],
                [0xb2, 98, 5],
                [0xb2, 99, 2],
                [0xb2, 98, 44],
                [0xb2, 6, 14],
                [0xb2, 38, 127],
            ],
        );
        assert_eq!(
            nrpn,
            Candidate::Single(
                Address::Nrpn {
                    channel: 2,
                    parameter: 300
                },
                Some(Encoder::Absolute)
            )
        );
        use_control(&mut wizard, nrpn);

        wizard.go_to(9);
        let relative = record(&mut wizard, &[[0xb3, 16, 1], [0xb3, 16, 65]]);
        wizard.encoder_override = Some(Encoder::Twos);
        use_control(&mut wizard, relative);

        let suggested = record(&mut wizard, &[[0xb3, 17, 65], [0xb3, 17, 63]]);
        use_control(&mut wizard, suggested);

        wizard.go_to(
            wizard
                .steps
                .iter()
                .position(|s| s.role == Role::Mode(Mode::Pan))
                .unwrap(),
        );
        let pan_mode = record(&mut wizard, &[[0x94, 80, 127], [0x84, 80, 0]]);
        use_control(&mut wizard, pan_mode);
        assert!(wizard.steps[wizard.index].role == Role::CycleSends);
        let send_mode = record(&mut wizard, &[[0x94, 81, 127], [0x84, 81, 0]]);
        use_control(&mut wizard, send_mode);

        let mut files = ProfileFiles::default();
        wizard.save(&Catalog::default(), &mut files).unwrap();
        let mut storage = TestStorage::default();
        files.save_learned(&mut storage);
        let catalog = Catalog::load(&ProfileFiles::load_learned(Some(&storage)));
        let profile = catalog.matched_port(&port).unwrap();
        assert!(
            profile.controls[&Control {
                kind: Kind::Note,
                channel: 4,
                number: 81
            }]
                .role
                == Role::CycleSends
        );
        assert!(
            catalog
                .matched_port(&Port {
                    id: port.id + 1,
                    ..port.clone()
                })
                .is_none()
        );
        assert!(
            catalog
                .matched_port(&Port {
                    name: "Renamed controller".into(),
                    ..port.clone()
                })
                .is_none()
        );
        assert_eq!(
            profile.controls[&Control {
                kind: Kind::Cc,
                channel: 3,
                number: 16
            }]
                .encoder,
            Encoder::Twos
        );

        assert_eq!(
            profile.controls[&Control {
                kind: Kind::Cc,
                channel: 3,
                number: 17
            }]
                .encoder,
            Encoder::Offset
        );

        let session = ProjectSession::new(
            ProjectDocument::new().with_manifest(json!({
                "formatVersion": 39, "tracks": [{"type": 0, "volume": 0.0}, {"type": 0, "volume": 0.0}]
            })).unwrap()
        );
        let mut controller = Controller::default();
        let first = session.track_id(0).unwrap();
        let second = session.track_id(1).unwrap();
        controller.preferences.source = Some(port.clone());
        controller.queue_timed_for_test(&session, [], true);
        controller.verify_profile_port(&[MidiPortInfo {
            id: port.id,
            name: port.name.clone(),
        }]);
        controller.rematch_profile(&catalog);
        let ctx = Context::default();
        let poll = |controller: &mut Controller, packets: &[[u8; 3]]| {
            for &packet in packets {
                controller
                    .input_for_test()
                    .queue_packet_for_test(event(midi_host_time(), packet));
            }
            controller.poll(
                &ctx,
                Some(&session),
                Some(first),
                true,
                &mut |_, _, _, _| {},
            )
        };
        assert!(poll(&mut controller, &[[0xb3, 7, 0], [0xb2, 39, 93]]).is_empty());
        assert_eq!(
            poll(&mut controller, &[[0xb2, 7, 0]]),
            [Command::SetVolume {
                track: first,
                value: 93.0 / 16383.0 * 1.5
            }]
        );
        controller
            .input_for_test()
            .queue_poll_for_test(MidiInputPoll::Overrun);
        assert!(poll(&mut controller, &[]).is_empty());
        assert!(poll(&mut controller, &[[0xb2, 39, 127]]).is_empty());

        assert!(
            poll(
                &mut controller,
                &[[0xb3, 99, 2], [0xb2, 98, 44], [0xb2, 6, 0]]
            )
            .is_empty()
        );
        assert_eq!(
            poll(
                &mut controller,
                &[[0xb2, 99, 2], [0xb2, 6, 0], [0xb2, 38, 97]]
            ),
            [Command::SetVolume {
                track: second,
                value: 97.0 / 16383.0 * 1.5
            }]
        );
        assert!(poll(&mut controller, &[[0xb2, 101, 0], [0xb2, 96, 0]]).is_empty());
        assert_eq!(
            poll(&mut controller, &[[0xb2, 98, 44], [0xb2, 96, 3]]),
            [Command::SetVolume {
                track: second,
                value: 3.0 / 128.0 * 1.5
            }]
        );

        assert!(poll(&mut controller, &[[0x94, 80, 127]]).is_empty());
        assert_eq!(
            poll(&mut controller, &[[0xb3, 16, 127]]),
            [Command::SetPan {
                track: first,
                value: -1.0 / 64.0
            }]
        );

        controller
            .preferences
            .bind(
                port,
                Control {
                    kind: Kind::Cc,
                    channel: 2,
                    number: 7,
                },
                LearnTarget::Selected(Parameter::Mute),
                &session,
                None,
            )
            .unwrap();
        assert_eq!(
            poll(&mut controller, &[[0xb2, 7, 127], [0xb2, 39, 127]]),
            [Command::SetMute {
                track: first,
                value: true
            }]
        );
    }

    #[test]
    fn f1055_profile_learning_keeps_standalone_selector_ccs() {
        let mut wizard = Wizard::new(Port {
            id: 1,
            name: "Synthetic controller".into(),
        });
        for number in 98..=101 {
            let ordinary_cc = record(&mut wizard, &[[0xb0, number, 0], [0xb0, number, 127]]);
            assert_eq!(
                ordinary_cc,
                Candidate::Single(
                    Control {
                        kind: Kind::Cc,
                        channel: 0,
                        number
                    }
                    .into(),
                    Some(Encoder::Absolute),
                )
            );
            use_control(&mut wizard, ordinary_cc);
        }

        wizard.go_to(4);
        let Candidate::Single(address, encoder) = record(&mut wizard, &[[0xb1, 99, 2]]) else {
            panic!("Standalone CC 99 was unavailable");
        };
        wizard.capture.as_mut().unwrap().requested =
            Some((address, wizard.encoder(address, encoder)));
        assert_eq!(record(&mut wizard, &[[0xb1, 98, 44]]), Candidate::Empty);
        wizard.finish_capture();
        assert!(wizard.assigned[4].is_none());
        assert_eq!(
            record(&mut wizard, &[[0xb1, 6, 64]]),
            Candidate::Interrupted
        );
        wizard.go_to(4);
        let nrpn = record(&mut wizard, &[[0xb1, 99, 2], [0xb1, 98, 44], [0xb1, 6, 64]]);
        use_control(&mut wizard, nrpn);
        assert_eq!(
            wizard.assigned[4],
            Some(Learned::Single(
                Address::Nrpn {
                    channel: 1,
                    parameter: 300
                },
                Encoder::Absolute
            ))
        );
    }

    #[test]
    fn f1055_profile_learning_rejects_partial_and_changed_captures() {
        let mut wizard = Wizard::new(Port {
            id: 1,
            name: "Synthetic controller".into(),
        });
        assert_eq!(
            record(&mut wizard, &[[0xb0, 99, 1], [0xb0, 6, 64]]),
            Candidate::Empty
        );
        assert_eq!(
            record(&mut wizard, &[[0xb1, 98, 5], [0xb0, 38, 1]]),
            Candidate::Multiple
        );
        wizard.go_to(0);
        assert_eq!(
            record(&mut wizard, &[[0xb0, 99, 1], [0xb0, 98, 5]]),
            Candidate::Empty
        );
        let later = u64::MAX / 16;
        wizard.capture(Signal::decode(event(later, [0xb0, 6, 60])).unwrap(), later);
        let Candidate::Single(Address::Plain(Control { number: 6, .. }), _) = wizard
            .capture
            .as_ref()
            .unwrap()
            .candidate(&wizard.port.name)
        else {
            panic!("Data entry reused selectors from an expired gesture");
        };
        wizard.go_to(0);

        let Candidate::Single(address, Some(encoder)) = record(&mut wizard, &[[0xb0, 7, 20]])
        else {
            panic!("Ordinary CC candidate missing");
        };
        wizard.capture.as_mut().unwrap().requested = Some((address, encoder));
        record(&mut wizard, &[[0xb0, 39, 60]]);
        wizard.finish_capture();
        assert!(wizard.assigned[0].is_none());
        assert_eq!(record(&mut wizard, &[]), Candidate::Interrupted);
        wizard.go_to(0);
        let candidate = record(&mut wizard, &[[0xb0, 7, 20], [0xb0, 39, 60]]);
        use_control(&mut wizard, candidate);
        assert_eq!(
            wizard.assigned[0],
            Some(Learned::Single(
                Address::Cc14 {
                    channel: 0,
                    number: 7
                },
                Encoder::Absolute
            ))
        );

        assert_eq!(
            record(
                &mut wizard,
                &[[0xb0, 99, 2], [0xb0, 98, 44], [0xb0, 101, 0], [0xb0, 6, 80]]
            ),
            Candidate::Empty
        );
        wizard.interrupt_capture();
        assert_eq!(
            record(&mut wizard, &[[0xb0, 98, 44], [0xb0, 6, 127]]),
            Candidate::Interrupted
        );
    }
}
