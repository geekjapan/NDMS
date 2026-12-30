// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::HashMap, sync::Arc};

use eframe::egui::Ui;
use ndms_effects::{builtin_id, builtin_parameters};
use ndms_session::{
    Command, CvDevice, CvLinkIdentity, CvOwner, CvParameter, CvParameterInfo, ProjectSession,
    Stamp, TrackId,
};
use serde_json::Value;

use crate::devices_editor::{device_name, registered_slug};
use crate::mixer::number;
use crate::song::array;
use crate::theme::{self, PANEL};

use super::{StudioInput, index, label, project_tracks, track_name};

/// One control of a running plug-in that a CV cable can drive.
#[derive(Debug, PartialEq)]
pub(crate) struct CvPort {
    pub(crate) index: usize,
    pub(crate) name: String,
    /// The control's value from 0 to 1, where a cable starts.
    pub(crate) value: f64,
}

const UNKNOWN: &str = "Unknown parameter";

/// The project does not store a plug-in's controls, so they come from the running instance.
pub(crate) type CvPorts = HashMap<CvDevice, Arc<[CvPort]>>;

pub(super) fn port(ports: &CvPorts, target: CvParameter) -> Option<&CvPort> {
    ports
        .get(&target.device)?
        .iter()
        .find(|port| port.index == target.parameter)
}

pub(super) fn show(
    ui: &mut Ui,
    session: &ProjectSession,
    ports: &CvPorts,
    selected: Option<TrackId>,
    input: &mut StudioInput,
) {
    let manifest = session.document().manifest();
    let master = &manifest["master"];
    let selected = selected
        .and_then(|track| Some((track, session.track_index(track)?)))
        .and_then(|(id, index)| Some((id, project_tracks(session).get(index)?)));
    theme::panel(PANEL, 10, 8).show(ui, |ui| {
        ui.label(theme::strong(crate::settings::loc("CV sends"), 13.0));
        let mut displayed = false;
        if let Some((track, node)) = selected {
            displayed |= show_links(ui, session, ports, CvOwner::Track { track }, node, input);
        }
        if !array(&master["cvLinks"]).is_empty() {
            ui.label(theme::secondary(crate::settings::loc("Master CV sends")));
            displayed |= show_links(ui, session, ports, CvOwner::Master, master, input);
        }
        if !displayed {
            ui.label(theme::secondary(crate::settings::loc(
                "No CV sends on this track.",
            )));
        }
    });
}

fn show_links(
    ui: &mut Ui,
    session: &ProjectSession,
    ports: &CvPorts,
    owner: CvOwner,
    node: &Value,
    input: &mut StudioInput,
) -> bool {
    let links = array(&node["cvLinks"]);
    let resolved = resolve(ui, session, owner, links.len());
    for (index, link) in links.iter().enumerate() {
        let resolved = resolved.get(index).and_then(Option::as_ref);
        ui.push_id((owner == CvOwner::Master, index), |ui| {
            let (target, track_name) = target_track(session, node, owner, link);
            let source = resolved
                .and_then(|link| child_name(link.expected.source()?, &link.source.as_ref()?.name))
                .map_or_else(
                    || source_name(node, link),
                    |(device, parameter)| format!("{device} {parameter}"),
                );
            let mut destination = resolved
                .and_then(|link| child_name(link.expected.target(), &link.target.name))
                .unwrap_or_else(|| target_name(target, link));
            if let Some(link) = resolved
                && destination.1 == UNKNOWN
            {
                let label = port(ports, link.expected.target())
                    .map_or(&*link.target.name, |port| &port.name);
                destination.1 = label.to_owned();
            }
            let name = format!(
                "{source} → {track_name} / {} · {}",
                destination.0, destination.1
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::secondary(name));
                ui.label(theme::secondary(match link["mode"].as_i64().unwrap_or(0) {
                    0 => "Add",
                    1 => "Multiply",
                    2 => "Override",
                    _ => "Unknown mode",
                }));
            });
            if let Some(&Resolved {
                expected,
                target: ref parameter,
                ..
            }) = resolved
            {
                let port = port(ports, expected.target());
                let label = port.map_or(&*parameter.name, |port| &port.name);
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::secondary(format!(
                        "Depth ×  ·  {} {:.2}…{:.2}",
                        label, parameter.minimum, parameter.maximum,
                    )));
                    if let Some(depth) = number(
                        ui,
                        link["depth"].as_f64().unwrap_or(1.0),
                        -1.0..=1.0,
                        0.01,
                        2,
                        &format!("CV depth from {source} to {} {label}", destination.0),
                    ) {
                        input.commands.push(Command::SetCvDepth {
                            owner,
                            index,
                            expected,
                            depth,
                        });
                    }
                });
            } else {
                ui.label(
                    theme::secondary(crate::settings::loc(
                        "Routing unavailable for this endpoint.",
                    ))
                    .color(theme::role("Warning")),
                );
            }
        });
    }
    !links.is_empty()
}

struct Resolved {
    expected: CvLinkIdentity,
    source: Option<CvParameterInfo>,
    target: CvParameterInfo,
}

/// The channel's cables, read again only after an edit: a cable into a rack reads the rack.
fn resolve(
    ui: &Ui,
    session: &ProjectSession,
    owner: CvOwner,
    count: usize,
) -> Arc<[Option<Resolved>]> {
    type Cached = (Stamp, CvOwner, Arc<[Option<Resolved>]>);
    let id = ui.id().with(("cv-links", owner == CvOwner::Master));
    let stamp = session.stamp();
    if let Some((.., links)) = ui
        .data(|data| data.get_temp::<Cached>(id))
        .filter(|(at, of, _)| (*at, *of) == (stamp, owner))
    {
        return links;
    }
    let endpoints = session.cv_endpoints();
    let links: Arc<[_]> = (0..count)
        .map(|index| {
            let (expected, target) = endpoints.link(owner, index)?;
            Some(Resolved {
                expected,
                source: endpoints.source_info(expected),
                target,
            })
        })
        .collect();
    ui.data_mut(|data| data.insert_temp::<Cached>(id, (stamp, owner, links.clone())));
    links
}

/// Names a device in a rack chain. Other devices are named from their saved row.
fn child_name(endpoint: CvParameter, parameter: &str) -> Option<(String, String)> {
    let CvDevice::Rack { stage, kind_id, .. } = endpoint.device else {
        return None;
    };
    let device = registered_slug(stage, kind_id).map_or_else(|| "Rack".into(), device_name);
    Some((format!("Rack · {device}"), parameter.to_owned()))
}

fn target_name(node: &Value, link: &Value) -> (String, String) {
    if link["targetChain"].as_i64().is_some_and(|value| value >= 0) {
        return ("Rack".into(), "Nested parameter".into());
    }
    match link["targetKind"].as_i64().unwrap_or(0) {
        0 => effect_parameter(node, &link["device"], &link["param"]),
        1 => ("Instrument".into(), "Parameter".into()),
        2 => ("MIDI effect".into(), "Parameter".into()),
        _ => ("Unknown destination".into(), "Parameter".into()),
    }
}

fn target_track<'a>(
    session: &'a ProjectSession,
    owner: &'a Value,
    owner_id: CvOwner,
    link: &Value,
) -> (&'a Value, String) {
    let master = &session.document().manifest()["master"];
    let tracks = project_tracks(session);
    match link["targetTrack"].as_i64().unwrap_or(-1) {
        -2 => (master, "Master".into()),
        -1 => match owner_id {
            CvOwner::Master => (master, "Master".into()),
            CvOwner::Track { track } => (
                owner,
                track_name(owner, session.track_index(track).unwrap_or(0)),
            ),
        },
        index => usize::try_from(index)
            .ok()
            .and_then(|index| Some((tracks.get(index)?, index)))
            .map_or((&Value::Null, "Unknown track".into()), |(node, index)| {
                (node, track_name(node, index))
            }),
    }
}

fn source_name(node: &Value, link: &Value) -> String {
    if link["sourceKind"].as_u64() == Some(1) {
        let (name, parameter) = effect_parameter(node, &link["sourceDevice"], &link["sourceParam"]);
        return format!("{name} {parameter}");
    }
    let id = link["source"].as_i64().unwrap_or(0);
    let kind = array(&node["modulators"])
        .iter()
        .find(|modulator| modulator["id"].as_i64() == Some(id))
        .and_then(|modulator| modulator["kind"].as_u64())
        .and_then(|index| {
            [
                "LFO",
                "Envelope",
                "MIDI→CV",
                "ADSR",
                "Macro",
                "Math",
                "Scope",
            ]
            .get(index as usize)
        })
        .copied()
        .unwrap_or("Modulator");
    format!("{kind} {id}")
}

fn effect_parameter(node: &Value, slot: &Value, parameter: &Value) -> (String, String) {
    let effect = index(slot).and_then(|index| array(&node["devices"]).get(index));
    let kind = effect
        .and_then(|effect| effect["builtinKind"].as_u64())
        .and_then(|kind| u32::try_from(kind).ok());
    let title = effect
        .and_then(|effect| label(&effect["name"]).or_else(|| label(&effect["pluginName"])))
        .or_else(|| kind.and_then(builtin_id))
        .unwrap_or("Device")
        .to_owned();
    let name = kind
        .and_then(builtin_parameters)
        .and_then(|metadata| metadata.get(index(parameter)?))
        .map_or_else(|| UNKNOWN.into(), |p| p.name.into());
    (title, name)
}
