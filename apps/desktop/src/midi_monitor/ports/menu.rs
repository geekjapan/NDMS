// SPDX-License-Identifier: AGPL-3.0-only
// The entries follow Nota MidiInputPick.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! "MIDI input" in an instrument track's menu: one device or all of them, and one channel.

use eframe::egui::{self, Ui};
use ndms_session::{Command, MidiInputPort, MidiInputRouting, ProjectSession, TrackId};
use serde_json::Value;

use super::{Availability, Ports, open, overview, remember_name};
use crate::settings::Language;

/// What the track listens to, as far as one device and one channel can say it.
struct Current {
    uid: Option<String>,
    /// 0 for all of them.
    channel: u32,
    /// Several ports, several channels or no input: the dialog's to edit.
    listed: bool,
}

impl Current {
    fn of(input: &MidiInputRouting) -> Self {
        let (uid, channels, ports) = match input {
            MidiInputRouting::All(channels) => (None, *channels, 1),
            MidiInputRouting::Ports(ports) => (
                ports.first().map(|port| port.uid.clone()),
                ports.first().map_or(0, |port| port.channels),
                ports.len(),
            ),
        };
        let every = channels == u16::MAX || channels == 0;
        Self {
            uid,
            channel: if every {
                0
            } else {
                channels.trailing_zeros() + 1
            },
            listed: ports != 1 || channels == 0 || !every && !channels.is_power_of_two(),
        }
    }
}

fn routing(uid: Option<&str>, channel: u32) -> MidiInputRouting {
    let channels = match channel {
        0 => u16::MAX,
        channel => 1 << (channel - 1),
    };
    match uid {
        None => MidiInputRouting::All(channels),
        Some(uid) => MidiInputRouting::Ports(vec![MidiInputPort {
            uid: uid.into(),
            channels,
        }]),
    }
}

fn summary(input: &MidiInputRouting, current: &Current, ports: &Ports, track: &Value) -> String {
    let device = |uid: Option<&str>, detail: &str| match uid {
        Some(uid) => ports.input(track, uid, detail),
        None => format!("{}{detail}", ports.language.text("All inputs")),
    };
    let channels = |mask| format!(" · {}", crate::mixer::midi_channels(mask));
    match input {
        MidiInputRouting::Ports(list) if list.is_empty() => {
            ports.language.text("No input").to_owned()
        }
        MidiInputRouting::Ports(list) if list.len() > 1 => ports
            .language
            .text("{count} ports")
            .replace("{count}", &list.len().to_string()),
        _ if !current.listed && current.channel == 0 => device(current.uid.as_deref(), ""),
        MidiInputRouting::All(mask) => device(None, &channels(*mask)),
        MidiInputRouting::Ports(list) => {
            device(current.uid.as_deref(), &channels(list[0].channels))
        }
    }
}

pub(crate) fn show(
    ui: &mut Ui,
    session: &ProjectSession,
    track: TrackId,
    saved: &Value,
    language: Language,
    commands: &mut Vec<Command>,
) {
    let ports = overview(ui.ctx());
    let input = MidiInputRouting::from_track(saved);
    let current = Current::of(&input);
    let mut pick = |ui: &Ui, uid: Option<&str>, channel| {
        let input = routing(uid, channel);
        if let Some(uid) = uid {
            remember_name(ui.ctx(), &ports, uid);
        }
        commands.push(Command::SetTrackMidiInput { track, input });
        ui.close();
    };
    let caption = summary(&input, &current, &ports, saved);
    ui.menu_button(
        format!("{} · {caption}", language.text("MIDI input")),
        |ui| {
            let chosen = |uid: Option<&str>| !current.listed && current.uid.as_deref() == uid;
            if ui
                .radio(chosen(None), language.text("All inputs"))
                .clicked()
            {
                pick(ui, None, current.channel);
            }
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    let own = current.uid.as_deref();
                    let connected = |uid: &str| {
                        ports
                            .inputs
                            .get(uid)
                            .is_some_and(|port| port.state == Availability::Available)
                    };
                    let available = ports.inputs.keys().map(String::as_str);
                    let devices = available.filter(|uid| connected(uid));
                    for uid in devices.chain(own.filter(|uid| !connected(uid))) {
                        // The track's own device stays in the list while it is away.
                        let label = ports.input(saved, uid, "");
                        if ui.radio(chosen(Some(uid)), label).clicked() {
                            pick(ui, Some(uid), current.channel);
                        }
                    }
                });
            if ui
                .radio(current.listed, language.text("Ports and channels…"))
                .clicked()
            {
                open(ui.ctx(), session, track, saved);
                ui.close();
            }
            ui.separator();
            let all = language.text("All channels");
            let channel = match current.channel {
                0 => all.to_owned(),
                channel => channel.to_string(),
            };
            ui.menu_button(format!("{} · {channel}", language.text("Channel")), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for channel in 0..=16 {
                            let label = match channel {
                                0 => all.to_owned(),
                                _ => format!("{} {channel}", language.text("Channel")),
                            };
                            if ui.radio(channel == current.channel, label).clicked() {
                                pick(ui, current.uid.as_deref(), channel);
                            }
                        }
                    });
            });
            if current.channel > 0 && ports.mpe {
                // An MPE controller plays each note on a channel of its own.
                ui.label(language.text("MPE controller? Pick All channels"));
            }
        },
    );
}
