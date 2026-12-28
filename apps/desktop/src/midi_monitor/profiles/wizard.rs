// SPDX-License-Identifier: AGPL-3.0-only
// Guided controller setup adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui;
use ndms_custom::ProgramDigest;
use serde_json::{Value, json};

use super::{
    Catalog, Declaration, Encoder, MAX_FILES, Mode, ProfileFiles, Role, editor, parse, text,
};
use crate::midi_monitor::mapping::{Control, Kind, Port, Signal};

#[derive(Clone, Copy)]
struct Step {
    role: Role,
    key: &'static str,
    index: usize,
}

impl Step {
    fn continuous(self) -> bool {
        matches!(
            self.role,
            Role::Fader(_) | Role::Knob(_) | Role::MasterFader
        )
    }

    fn definition(self, control: Control, encoder: Encoder) -> Value {
        json!({
            "role": self.key,
            "index": self.index + 1,
            "message": if control.kind == Kind::Cc { "cc" } else { "note" },
            "channel": control.channel + 1,
            "number": control.number,
            "encoder": match encoder {
                Encoder::Absolute => "absolute",
                Encoder::Twos => "relative-twos",
                Encoder::SignBit => "relative-signbit",
                Encoder::Offset => "relative-offset",
                Encoder::OffsetDirection => "relative-offset-direction",
            },
        })
    }
}

#[derive(Default)]
enum Candidate {
    #[default]
    Empty,
    Single(Control),
    Multiple,
    Interrupted,
}

#[derive(Default)]
struct Capture {
    since: u64,
    candidate: Candidate,
    requested: Option<(Control, Encoder)>,
}

pub(in crate::midi_monitor) struct Wizard {
    pub port: Port,
    steps: Vec<Step>,
    assigned: Vec<Option<(Control, Encoder)>>,
    index: usize,
    last_step: usize,
    capture: Option<Capture>,
    encoder: Encoder,
    error: Option<&'static str>,
}

impl Wizard {
    pub fn new(port: Port) -> Self {
        let steps: Vec<_> = (0..8)
            .map(|i| (Role::Fader(i), "fader", i))
            .chain([(Role::MasterFader, "master-fader", 0)])
            .chain((0..8).map(|i| (Role::Knob(i), "knob", i)))
            .chain([
                (Role::Bank(-8), "bank-prev", 0),
                (Role::Bank(8), "bank-next", 0),
                (Role::Mode(Mode::Volume), "mode-volume", 0),
                (Role::Mode(Mode::Pan), "mode-pan", 0),
            ])
            .map(|(role, key, index)| Step { role, key, index })
            .collect();
        Self {
            port,
            assigned: vec![None; steps.len()],
            steps,
            index: 0,
            last_step: 0,
            capture: None,
            encoder: Encoder::Absolute,
            error: None,
        }
    }

    pub fn learning(&self) -> bool {
        self.capture.is_some()
    }

    pub fn capture(&mut self, signal: Signal, timestamp: u64) {
        let Some(capture) = self
            .capture
            .as_mut()
            .filter(|capture| timestamp >= capture.since)
        else {
            return;
        };
        if !signal.learnable() {
            return;
        }
        let control = signal.control;
        capture.candidate = match capture.candidate {
            Candidate::Empty => Candidate::Single(control),
            Candidate::Interrupted => Candidate::Interrupted,
            Candidate::Single(first) if first == control => Candidate::Single(control),
            _ => Candidate::Multiple,
        };
    }

    pub fn interrupt_capture(&mut self) {
        if let Some(capture) = &mut self.capture {
            capture.candidate = Candidate::Interrupted;
            capture.requested = None;
        }
    }

    pub fn finish_capture(&mut self) {
        if let Some(capture) = &mut self.capture
            && let Some((requested, encoder)) = capture.requested.take()
            && matches!(capture.candidate, Candidate::Single(control) if control == requested)
        {
            self.assigned[self.index] = Some((requested, encoder));
            self.go_to(self.index + 1);
        }
    }

    fn go_to(&mut self, index: usize) {
        if index == self.steps.len() {
            self.last_step = self.index.min(self.steps.len() - 1);
        }
        self.index = index;
        self.capture = None;
        self.error = None;
        self.encoder = self
            .assigned
            .get(index)
            .copied()
            .flatten()
            .map_or(Encoder::Absolute, |(_, encoder)| encoder);
    }

    fn available(&self, index: usize, control: Control) -> bool {
        !self
            .assigned
            .iter()
            .enumerate()
            .any(|(i, assigned)| i != index && assigned.is_some_and(|(used, _)| used == control))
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
            .steps
            .iter()
            .zip(&self.assigned)
            .filter_map(|(step, assignment)| {
                assignment.map(|(control, encoder)| step.definition(control, encoder))
            })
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
        ui.label(format!("Set up {}", self.port.name));
        ui.label("Learn one MIDI CC or note at a time.");
        let Some(&step) = self.steps.get(self.index) else {
            return self.show_review(ui, catalog, files, verify_port);
        };
        ui.label(format!(
            "{} of {} · {}",
            self.index + 1,
            self.steps.len(),
            step.role.label()
        ));
        if let Some((control, _)) = self.assigned[self.index] {
            ui.label(format!("Assigned to {}", control.label()));
        }
        let candidate = self
            .capture
            .as_ref()
            .and_then(|capture| match capture.candidate {
                Candidate::Empty => {
                    ui.label(if step.continuous() {
                        "Move one fader or knob. Turn an encoder in both directions."
                    } else {
                        "Press the button you want to assign."
                    });
                    None
                }
                Candidate::Single(control) => {
                    ui.label(control.label());
                    Some(control)
                }
                Candidate::Multiple => {
                    ui.label("Received multiple MIDI addresses. Retry with a single CC or note.");
                    None
                }
                Candidate::Interrupted => {
                    ui.label("Some MIDI packets were dropped. Select Listen again to retry.");
                    None
                }
            });
        if matches!(step.role, Role::Knob(_))
            && candidate.is_some_and(|control| control.kind == Kind::Cc)
        {
            ui.horizontal_wrapped(|ui| {
                ui.label("Encoder type");
                let encoders = [
                    (Encoder::Absolute, "Absolute"),
                    (Encoder::Twos, "Relative (two's complement)"),
                    (Encoder::SignBit, "Relative (sign bit)"),
                    (Encoder::Offset, "Relative (binary offset)"),
                    (Encoder::OffsetDirection, "Relative (offset direction)"),
                ];
                let label = encoders
                    .iter()
                    .find(|(encoder, _)| *encoder == self.encoder)
                    .unwrap()
                    .1;
                egui::ComboBox::from_id_salt("setup-encoder")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (encoder, label) in encoders {
                            ui.selectable_value(&mut self.encoder, encoder, label);
                        }
                    });
            });
        }
        let declaration = Declaration {
            role: step.role,
            encoder: self.encoder,
        };
        let candidate = candidate.filter(|&control| {
            let valid = editor::can_assign(control, declaration)
                && (!step.continuous() || control.kind == Kind::Cc);
            if !valid {
                ui.label("This step requires a CC from a fader or knob.");
            } else if !self.available(self.index, control) {
                ui.label("This MIDI address is already assigned to another function.");
                return false;
            }
            valid
        });
        ui.horizontal_wrapped(|ui| {
            let listen = if self.learning() {
                "Listen again"
            } else {
                "Listen for control"
            };
            if ui.button(listen).clicked() {
                self.encoder = Encoder::Absolute;
                self.capture = Some(Capture {
                    since: ndms_io::midi_host_time(),
                    ..Capture::default()
                });
            } else if ui
                .add_enabled(candidate.is_some(), egui::Button::new("Use control"))
                .clicked()
            {
                if let Some(capture) = &mut self.capture {
                    // The next input poll may still report another control or dropped packets.
                    capture.requested = candidate.map(|control| (control, self.encoder));
                }
            } else if ui.button("Skip step").clicked() {
                self.assigned[self.index] = None;
                self.go_to(self.index + 1);
            } else if ui
                .add_enabled(self.index > 0, egui::Button::new("Back"))
                .clicked()
            {
                self.go_to(self.index - 1);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Review profile").clicked() {
                self.go_to(self.steps.len());
            }
            ui.button("Cancel setup").clicked().then_some(false)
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
        ui.label("Review learned assignments");
        let complete = self
            .steps
            .iter()
            .zip(&self.assigned)
            .any(|(step, assignment)| step.continuous() && assignment.is_some());
        if !complete {
            ui.label("Learn at least one fader or knob to save this profile.");
        }
        egui::ScrollArea::vertical()
            .id_salt("learned-assignments")
            .max_height(150.0)
            .show(ui, |ui| {
                for (step, assignment) in self.steps.iter().zip(&self.assigned) {
                    if let Some((control, _)) = assignment {
                        ui.label(format!("{} · {}", step.role.label(), control.label()));
                    }
                }
            });
        if let Some(error) = self.error {
            ui.label(error);
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(complete, egui::Button::new("Save profile"))
                .clicked()
            {
                if !verify_port(&self.port) {
                    self.error = Some("The MIDI port changed or is unavailable. Refresh MIDI inputs and set up the controller again.");
                    return None;
                }
                match self.save(catalog, files) {
                    Ok(()) => return Some(true),
                    Err(error) => self.error = Some(error),
                }
            }
            if ui.button("Back to setup").clicked() {
                self.go_to(self.last_step);
            }
            ui.button("Cancel setup").clicked().then_some(false)
        })
        .inner
    }
}
