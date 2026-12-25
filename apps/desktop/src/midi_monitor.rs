// SPDX-License-Identifier: AGPL-3.0-only

use std::time::Duration;

use eframe::egui::{self, RichText, Ui};
use ndms_io::{MidiEvent, MidiInput, MidiInputPoll, MidiInventory, MidiOutput, MidiPortInfo};

use crate::theme::*;

#[derive(Default)]
pub struct Monitor {
    source: Option<i32>,
    destination: Option<i32>,
    input: Option<MidiInput>,
    received: u64,
    last: Option<MidiEvent>,
    error: Option<String>,
    serial: u8,
    channel: u8,
}

impl Monitor {
    pub fn show(&mut self, ui: &mut Ui, devices: &MidiInventory) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            if port(ui, "Input", &mut self.source, &devices.inputs) {
                self.disconnect();
            }
            if self.input.is_some() {
                if ui.add(quiet_button("Disconnect input")).clicked() {
                    self.disconnect();
                }
            } else if ui
                .add_enabled(self.source.is_some(), quiet_button("Monitor input"))
                .clicked()
                && let Some(id) = self.source
            {
                match MidiInput::open(id) {
                    Ok(input) => {
                        self.input = Some(input);
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        self.poll(ui);
        if let Some(last) = self.last {
            let words = last
                .words()
                .iter()
                .map(|word| format!("{word:08X}"))
                .collect::<Vec<_>>()
                .join(" ");
            ui.label(digits(
                format!("{} packets  ·  {}", self.received, words),
                11.0,
            ));
            ui.label(secondary(format!("Host time {}", last.host_time)));
        } else if self.input.is_some() {
            ui.label(secondary("Waiting for MIDI input."));
        }

        ui.horizontal(|ui| {
            port(ui, "Output", &mut self.destination, &devices.outputs);
            let response = ui.add(
                egui::DragValue::new(&mut self.channel)
                    .prefix("Ch ")
                    .range(1..=16),
            );
            response.on_hover_text("MIDI channel for the test packet");
            if ui
                .add_enabled(self.destination.is_some(), quiet_button("Send test CC"))
                .on_hover_text("Send MIDI controller 119 to the selected port")
                .clicked()
                && let Some(id) = self.destination
            {
                let channel = self.channel.clamp(1, 16);
                let value = self.serial % 127 + 1;
                let result = MidiOutput::open(id).and_then(|mut output| {
                    output.send(MidiEvent::new(0, &[test_word(channel, value)])?)
                });
                match result {
                    Ok(()) => {
                        self.serial = value;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error.to_string()),
                }
            }
        });
        if self.serial != 0 {
            ui.label(secondary(format!(
                "Last test sent  ·  CC 119  ·  value {}",
                self.serial
            )));
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).size(12.0).color(DANGER));
        }
    }

    pub fn disconnect(&mut self) {
        self.input = None;
        self.received = 0;
        self.last = None;
    }

    fn poll(&mut self, ui: &Ui) {
        let Some(input) = &mut self.input else { return };
        for _ in 0..128 {
            match input.poll() {
                MidiInputPoll::Event(packet) => {
                    self.last = Some(packet);
                    self.received = self.received.saturating_add(1);
                }
                MidiInputPoll::Empty => break,
                MidiInputPoll::Disconnected => {
                    self.disconnect();
                    self.error = Some(
                        "MIDI input disconnected. Refresh devices before monitoring again.".into(),
                    );
                    break;
                }
                MidiInputPoll::Overrun => {
                    self.last = None;
                    self.error = Some("MIDI input fell behind. Some packets were dropped.".into());
                    break;
                }
            }
        }
        if self.input.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
    }
}

fn port(ui: &mut Ui, label: &str, id: &mut Option<i32>, devices: &[MidiPortInfo]) -> bool {
    ui.label(secondary(label));
    let selected = *id;
    let name = devices
        .iter()
        .find(|port| Some(port.id) == selected)
        .map_or(
            if selected.is_some() {
                "Unavailable"
            } else {
                "Select port"
            },
            |port| port.name.as_str(),
        );
    egui::ComboBox::from_id_salt(("midi-port", label))
        .selected_text(name)
        .width(174.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(id, None, "No port");
            for port in devices {
                ui.selectable_value(id, Some(port.id), &port.name);
            }
        });
    *id != selected
}

fn test_word(channel: u8, value: u8) -> u32 {
    u32::from_be_bytes([0x20, 0xB0 | (channel - 1), 119, value])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_packet_encodes_the_selected_channel_and_cc() {
        assert_eq!(test_word(1, 1), 0x20B0_7701);
        assert_eq!(test_word(16, 127), 0x20BF_777F);
    }
}
