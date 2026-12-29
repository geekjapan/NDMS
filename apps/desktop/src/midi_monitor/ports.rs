// SPDX-License-Identifier: AGPL-3.0-only
// Port selection and labels follow Nota MidiInputPortsWindow and MidiRoutesQuery.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Context, Id, Ui};
use ndms_session::{Command, MidiInputPort, MidiInputRouting, ProjectSession, TrackId};
use serde_json::Value;

use crate::settings::{Language, Settings};
use crate::{Action, record::midi_source_uid};

pub(crate) mod menu;

const PORTS: &str = "midi-track-ports";
const EDITOR: &str = "midi-track-input-editor";
const NAMES: &str = "midi-track-input-names";

#[derive(Clone, Copy, PartialEq)]
enum Availability {
    Available,
    Missing,
    Ambiguous,
    Disabled,
    OverLimit,
    Unknown,
}

struct Endpoint {
    name: String,
    state: Availability,
}

#[derive(Default)]
pub(crate) struct Ports {
    inputs: BTreeMap<String, Endpoint>,
    outputs: BTreeMap<String, Endpoint>,
    known: bool,
    mpe: bool,
    language: Language,
}

impl Ports {
    fn read(settings: &Settings, names: &BTreeMap<String, String>) -> Self {
        let inventory = settings.midi_inventory();
        let known = inventory.is_some_and(|list| list.error.is_none());
        let mut ports = Ports {
            known,
            mpe: settings.current.midi_mpe.enabled,
            language: settings.current.ui_language(),
            ..Default::default()
        };
        for id in settings.current.selected_midi_ports() {
            let uid = midi_source_uid(id);
            ports.inputs.insert(
                uid.clone(),
                Endpoint {
                    name: names.get(&uid).cloned().unwrap_or_default(),
                    state: if known {
                        Availability::Missing
                    } else {
                        Availability::Unknown
                    },
                },
            );
        }
        if let Some(inventory) = inventory.filter(|_| known) {
            for port in &inventory.inputs {
                let uid = midi_source_uid(port.id);
                let Some(endpoint) = ports.inputs.get_mut(&uid) else {
                    ports.inputs.insert(
                        uid,
                        Endpoint {
                            name: String::new(),
                            state: Availability::Disabled,
                        },
                    );
                    continue;
                };
                match endpoint.state {
                    Availability::Missing | Availability::Unknown => {
                        endpoint.name = crate::settings::midi_port_label(&inventory.inputs, port);
                        endpoint.state = if settings
                            .current
                            .approved_midi_ports()
                            .any(|id| id == port.id)
                        {
                            Availability::Available
                        } else {
                            Availability::OverLimit
                        };
                    }
                    Availability::Disabled => {}
                    _ => {
                        endpoint.name.clear();
                        endpoint.state = Availability::Ambiguous;
                    }
                }
            }
            for port in &inventory.outputs {
                ports
                    .outputs
                    .entry(port.id.to_string())
                    .and_modify(|entry| {
                        entry.name.clear();
                        entry.state = Availability::Ambiguous;
                    })
                    .or_insert_with(|| Endpoint {
                        name: port.name.clone(),
                        state: Availability::Available,
                    });
            }
        }
        ports
    }

    fn label(
        &self,
        endpoint: Option<&Endpoint>,
        uid: &str,
        saved: Option<&str>,
        detail: &str,
    ) -> String {
        let name = endpoint
            .map(|port| port.name.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| saved.filter(|s| !s.trim().is_empty()))
            .unwrap_or(uid);
        let state = endpoint.map(|port| port.state).unwrap_or(if self.known {
            Availability::Missing
        } else {
            Availability::Unknown
        });
        let suffix = match state {
            Availability::Available => "",
            Availability::Missing => " · Not connected",
            Availability::Ambiguous => " · Ambiguous",
            Availability::OverLimit => " · Input limit reached",
            Availability::Disabled => " · Not enabled",
            Availability::Unknown => " · Availability unknown",
        };
        format!("{name}{detail}{suffix}")
    }

    pub(crate) fn input(&self, track: &Value, uid: &str, detail: &str) -> String {
        let saved = track["midiInputs"]
            .as_array()
            .and_then(|list| list.iter().find(|entry| entry["uid"] == uid))
            .and_then(|entry| entry["name"].as_str());
        self.label(self.inputs.get(uid), uid, saved, detail)
    }

    pub(crate) fn output(&self, uid: &str, saved: Option<&str>, detail: &str) -> String {
        self.label(self.outputs.get(uid), uid, saved, detail)
    }
}

pub(crate) fn overview(ctx: &Context) -> Arc<Ports> {
    let snapshot = ctx.data_mut(|data| {
        let id = Id::new(PORTS);
        data.insert_temp(id, true);
        data.get_temp(id)
    });
    snapshot.unwrap_or_else(|| {
        ctx.request_repaint();
        Arc::default()
    })
}

/// Keeps a port's name in the UI's storage, outside the project, for when the port is away.
fn remember_name(ctx: &Context, ports: &Ports, uid: &str) {
    let Some(endpoint) = ports.inputs.get(uid).filter(|port| !port.name.is_empty()) else {
        return;
    };
    ctx.data_mut(|data| {
        data.get_persisted_mut_or_default::<BTreeMap<String, String>>(Id::new(NAMES))
            .insert(uid.into(), endpoint.name.clone());
    });
}

#[derive(Clone)]
struct Draft {
    generation: u64,
    track: TrackId,
    original: MidiInputRouting,
    input: MidiInputRouting,
}

pub(crate) fn editing(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<Draft>(Id::new(EDITOR)).is_some())
}

pub(crate) fn open(ctx: &Context, session: &ProjectSession, track: TrackId, saved: &Value) {
    let input = MidiInputRouting::from_track(saved);
    let draft = Draft {
        generation: session.stamp().generation,
        track,
        original: input.clone(),
        input,
    };
    ctx.data_mut(|data| data.insert_temp(Id::new(EDITOR), draft));
    ctx.request_repaint();
}

// A visible overview and editor share one listing. Enumeration opens no MIDI connection.
pub(crate) fn prepare(
    ctx: &Context,
    settings: &mut Settings,
    session: Option<&ProjectSession>,
    enumerate: impl FnOnce() -> Result<ndms_io::MidiInventory, ndms_io::IoError>,
) -> Option<Action> {
    let id = Id::new(PORTS);
    let editor = Id::new(EDITOR);
    let (visible, draft) = ctx.data_mut(|data| {
        let visible = data.remove_temp::<bool>(id).unwrap_or_default();
        let draft = data.get_temp::<Draft>(editor);
        data.remove::<Draft>(editor);
        (visible, draft)
    });
    if !visible && draft.is_none() || session.is_none() {
        ctx.data_mut(|data| {
            data.remove::<f64>(id);
            data.remove::<Arc<Ports>>(id);
        });
        return None;
    }
    let now = ctx.input(|i| i.time);
    if ctx
        .data(|data| data.get_temp::<f64>(id))
        .is_none_or(|next| now >= next)
    {
        settings.set_midi_inventory(enumerate().map_err(|e| e.to_string()));
        ctx.data_mut(|data| data.insert_temp(id, now + 1.0));
    }
    ctx.request_repaint_after(Duration::from_secs(1));
    let mut names = ctx
        .data_mut(|data| data.get_persisted::<BTreeMap<String, String>>(Id::new(NAMES)))
        .unwrap_or_default();
    let ports = Arc::new(Ports::read(settings, &names));
    ctx.data_mut(|data| data.insert_temp(id, Arc::clone(&ports)));
    let session = session?;
    let mut draft = draft.filter(|d| d.generation == session.stamp().generation)?;
    let index = session.track_index(draft.track)?;
    let saved = &session.document().manifest()["tracks"][index];
    let mut apply = false;
    let response = egui::Modal::new(editor).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 48.0).clamp(220.0, 645.0));
        ui.heading(format!("MIDI input · {}", saved["name"].as_str().unwrap_or("Instrument")));
        if let Some(error) = settings.midi_inventory_error() {
            ui.label(error);
        }
        let current = MidiInputRouting::from_track(saved);
        let valid = if current == draft.original && draft.editable(saved) {
            draft.controls(ui, &ports, saved);
            let ready = draft.ready(&ports);
            if !ready {
                ui.label("A new MIDI input is unavailable. Reconnect it or clear its channels.");
            }
            ready
        } else {
            ui.label("The saved MIDI inputs changed or cannot be edited safely. Reopen the input settings.");
            false
        };
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add_enabled(valid && draft.input != draft.original, egui::Button::new("Apply MIDI inputs")).clicked() {
                apply = true;
            }
            if ui.button("Cancel").clicked() {
                ui.close();
            }
        });
    });
    if response.should_close() {
        return None;
    }
    if !apply {
        ctx.data_mut(|data| data.insert_temp(editor, draft));
        return None;
    }
    // Newly discovered names stay in local UI storage, outside the project and remote views.
    names.retain(|uid, _| {
        ports
            .inputs
            .get(uid)
            .is_some_and(|p| p.state != Availability::Disabled)
    });
    if let MidiInputRouting::Ports(list) = &draft.input {
        for port in list {
            if let Some(endpoint) = ports.inputs.get(&port.uid)
                && endpoint.state == Availability::Available
                && !endpoint.name.is_empty()
            {
                names.insert(port.uid.clone(), endpoint.name.clone());
            }
        }
    }
    ctx.data_mut(|data| data.insert_persisted(Id::new(NAMES), names));
    Some(Action::PanelCommands(
        session.stamp(),
        vec![Command::SetTrackMidiInput {
            track: draft.track,
            input: draft.input,
        }],
    ))
}

impl Draft {
    fn editable(&self, saved: &Value) -> bool {
        match &self.original {
            MidiInputRouting::All(mask) => *mask != 0,
            MidiInputRouting::Ports(list) => {
                (saved["midiInputs"].is_null()
                    || saved["midiInputs"]
                        .as_array()
                        .is_some_and(|rows| rows.len() == list.len()))
                    && list.iter().enumerate().all(|(i, port)| {
                        port.channels != 0 && !list[..i].iter().any(|p| p.uid == port.uid)
                    })
            }
        }
    }

    fn saved_port(&self, uid: &str) -> bool {
        matches!(&self.original, MidiInputRouting::Ports(_))
            && self.original.channels_for(Some(uid)) != 0
    }

    fn ready(&self, ports: &Ports) -> bool {
        match &self.input {
            MidiInputRouting::Ports(list) => list.iter().all(|p| {
                self.saved_port(&p.uid)
                    || ports
                        .inputs
                        .get(&p.uid)
                        .is_some_and(|port| port.state == Availability::Available)
            }),
            MidiInputRouting::All(_) => true,
        }
    }

    fn controls(&mut self, ui: &mut Ui, ports: &Ports, saved: &Value) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(self.input == MidiInputRouting::All(u16::MAX), "All inputs")
                .clicked()
            {
                self.input = MidiInputRouting::All(u16::MAX);
            }
            if ui
                .selectable_label(
                    matches!(&self.input, MidiInputRouting::Ports(p) if p.is_empty()),
                    "No input",
                )
                .clicked()
            {
                self.input = MidiInputRouting::Ports(vec![]);
            }
        });
        ui.small("Select channels for each port. Enable performance inputs in Settings.");
        let mut uids: Vec<_> = ports
            .inputs
            .iter()
            .filter(|(_, endpoint)| {
                matches!(
                    endpoint.state,
                    Availability::Available | Availability::OverLimit | Availability::Ambiguous
                )
            })
            .map(|(uid, _)| uid.clone())
            .collect();
        for input in [&self.original, &self.input] {
            if let MidiInputRouting::Ports(list) = input {
                for port in list {
                    if !uids.contains(&port.uid) {
                        uids.push(port.uid.clone());
                    }
                }
            }
        }
        egui::ScrollArea::both()
            .max_height((ui.ctx().content_rect().height() * 0.55).min(420.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let mut all = match self.input {
                    MidiInputRouting::All(mask) => mask,
                    _ => 0,
                };
                if channel_row(ui, "All input channels", &mut all) {
                    self.input = if all == 0 {
                        MidiInputRouting::Ports(vec![])
                    } else {
                        MidiInputRouting::All(all)
                    };
                }
                for uid in uids.iter().map(String::as_str) {
                    let label = ports.input(saved, uid, "");
                    let mut mask = match &self.input {
                        MidiInputRouting::Ports(_) => self.input.channels_for(Some(uid)),
                        _ => 0,
                    };
                    let full =
                        matches!(&self.input, MidiInputRouting::Ports(list) if list.len() == 16);
                    let enabled = mask != 0
                        || self.saved_port(uid)
                        || ports
                            .inputs
                            .get(uid)
                            .is_some_and(|port| port.state == Availability::Available);
                    let changed = ui
                        .push_id(uid, |ui| {
                            ui.add_enabled_ui(enabled && (!full || mask != 0), |ui| {
                                channel_row(ui, &label, &mut mask)
                            })
                            .inner
                        })
                        .inner;
                    if changed {
                        if matches!(self.input, MidiInputRouting::All(_)) {
                            self.input = MidiInputRouting::Ports(vec![]);
                        }
                        if let MidiInputRouting::Ports(list) = &mut self.input {
                            if mask == 0 {
                                list.retain(|port| port.uid != uid);
                            } else if let Some(port) = list.iter_mut().find(|port| port.uid == uid)
                            {
                                port.channels = mask;
                            } else {
                                list.push(MidiInputPort {
                                    uid: uid.into(),
                                    channels: mask,
                                });
                            }
                        }
                    }
                }
            });
    }
}

fn channel_row(ui: &mut Ui, label: &str, mask: &mut u16) -> bool {
    let original = *mask;
    ui.horizontal(|ui| {
        ui.add_sized([170.0, 22.0], egui::Label::new(label).truncate())
            .on_hover_text(label);
        for index in 0..16 {
            let channel = index + 1;
            let selected = *mask & (1 << index) != 0;
            let button = ui.add_sized(
                [25.0, 22.0],
                egui::Button::selectable(selected, channel.to_string()),
            );
            button.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    button.enabled(),
                    selected,
                    format!("{label} · Ch {channel}"),
                )
            });
            if button.clicked() {
                *mask ^= 1 << index;
            }
        }
    });
    original != *mask
}
