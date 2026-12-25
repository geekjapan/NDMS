// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Wire shapes follow RemoteHub.State.cs at Nota ea4778c2.

use eframe::egui::Color32;
use ndms_effects::ParameterInfo;
use ndms_remote::{
    ControlBinding, ControlDevice, ControlKnob, ControlPage, RemoteHub, TrackControls,
};
use ndms_session::{DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::{Value, json};

use crate::{studio::StudioRuntime, theme};

const MAX_TRACKS: usize = 128;
const MAX_SCENES: usize = 128;

#[derive(Default)]
pub(super) struct Presentation {
    controls: Option<Stamp>,
    packets: Option<(Stamp, bool, SceneStatus)>,
}

#[derive(Default, PartialEq, Eq)]
struct SceneStatus {
    row: Option<usize>,
    active: Vec<(TrackId, usize)>,
    pending: Vec<(TrackId, usize)>,
}

impl Presentation {
    pub(super) fn update(
        &mut self,
        hub: &RemoteHub,
        session: &ProjectSession,
        runtime: &StudioRuntime,
        classic: bool,
    ) {
        if !hub.has_active_clients() {
            return;
        }
        let stamp = session.stamp();
        if self.controls != Some(stamp) {
            hub.set_controls(stamp, device_controls(session));
            self.controls = Some(stamp);
        }
        let mut status = SceneStatus::default();
        if let Ok(launch) = &runtime.launch {
            status.row = launch.pending_scene;
            if let Some(slots) = &launch.slots {
                status.active.clone_from(&slots.active);
                status.pending.clone_from(&slots.pending);
            }
        }
        if self.packets.as_ref().is_some_and(|previous| {
            previous.0 == stamp && previous.1 == classic && previous.2 == status
        }) {
            return;
        }
        hub.set_presentation(
            stamp.generation,
            &[theme_packet(classic), scene_packet(session, &status)],
        );
        self.packets = Some((stamp, classic, status));
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) fn has_controls(&self) -> bool {
        self.controls.is_some()
    }
}

fn css(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

fn theme_packet(classic: bool) -> Value {
    let palette = |classic| {
        let color = |shade| css(theme::surface(shade, classic));
        json!({
            "name": if classic {"NDMS Classic"} else {"NDMS Studio"}, "dark": true,
            "c": {
                "BgApp":color(theme::BASE), "Panel":color(theme::PANEL), "SurfaceHover":color(theme::SELECTED),
                "BgSunken":color(theme::WELL), "SurfaceRaised":color(theme::CONTROL), "TextPrimary":color(theme::INK),
                "TextHeading":color(theme::INK), "TextStrong":color(theme::INK), "TextSecondary":color(theme::MUTED),
                "TextMuted":color(theme::MUTED), "TextTertiary":color(theme::SUBTLE), "Rule":color(theme::LINE),
                "Accent":color(theme::AMBER), "AccentSoft":color(theme::AMBER_WELL), "Warning":color(theme::WARNING),
                "Danger":color(theme::DANGER), "DangerBright":color(theme::DANGER), "Record":color(theme::DANGER),
                "Success":color(theme::GREEN), "Solo":color(theme::SOLO), "Mute":color(theme::MUTED)
            },
            "r": if classic { json!({"card":1,"group":1,"field":1,"cell":1,"valueBar":1,"switch":1,"fine":1}) }
                 else { json!({"card":8,"group":7,"field":4,"cell":4,"valueBar":4,"switch":3,"fine":2}) }
        })
    };
    let active = if classic {
        "ndms-classic"
    } else {
        "ndms-studio"
    };
    json!({"t":"theme","on":active,"dark":active,"light":active,
        "ink":[css(theme::BASE), css(theme::INK)],
        "th":{"ndms-studio":palette(false),"ndms-classic":palette(true)}})
}

fn scene_packet(session: &ProjectSession, status: &SceneStatus) -> Value {
    let manifest = session.document().manifest();
    let tracks = array(&manifest["tracks"]);
    let count = manifest["sceneCount"]
        .as_u64()
        .unwrap_or(8)
        .min(MAX_SCENES as u64) as usize;
    let mut rows = Vec::new();
    for (index, track) in tracks.iter().take(MAX_TRACKS).enumerate() {
        let Some(id) = session.track_id(index) else {
            continue;
        };
        let kind = track["type"].as_i64().unwrap_or(0);
        if kind == 2 {
            continue;
        }
        if kind == 3 {
            let members: Vec<_> = tracks
                .iter()
                .take(MAX_TRACKS)
                .enumerate()
                .filter(|(_, child)| child["groupId"].as_u64() == Some(index as u64))
                .filter_map(|(index, _)| session.track_id(index))
                .collect();
            rows.push(json!({"id":id,"k":members,"c":[]}));
            continue;
        }
        let waiting = status
            .pending
            .iter()
            .find_map(|&(track, scene)| (track == id && scene < count).then_some(scene));
        let mut slots = vec![(0, 0.0, 0.0); count];
        for slot in array(&track["sessionSlots"]) {
            let Some(scene) = slot["scene"].as_u64().filter(|scene| *scene < count as u64) else {
                continue;
            };
            let scene = scene as usize;
            let state = if status.active.contains(&(id, scene)) {
                3
            } else if waiting == Some(scene) {
                2
            } else {
                1
            };
            let duration = slot["lengthBeats"]
                .as_f64()
                .or_else(|| slot["audio"]["warpBeats"].as_f64())
                .or_else(|| slot["audio"]["loop"]["duration"].as_f64())
                .unwrap_or(0.0);
            slots[scene] = (state, (duration * 100.0).round() / 100.0, 0.0);
        }
        let mut row = json!({"id":id,"c":slots});
        if let Some(scene) = waiting {
            row["w"] = json!(scene);
        }
        rows.push(row);
    }
    let queued: Vec<_> = status.row.filter(|&row| row < count).into_iter().collect();
    json!({"t":"ses","n":count,"tr":rows,"q":queued,"sel":null})
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn knob(
    device: DeviceId,
    parameter: usize,
    name: String,
    value: f64,
    min: f64,
    max: f64,
    automated: bool,
) -> ControlKnob {
    let normalized = ((value - min) / (max - min)).clamp(0.0, 1.0);
    ControlKnob {
        name,
        normalized,
        text: format!("{:.0}%", normalized * 100.0),
        automated,
        binding: ControlBinding::DeviceParameter {
            device,
            parameter,
            min,
            max,
        },
    }
}

fn pages(knobs: Vec<ControlKnob>) -> Vec<ControlPage> {
    let mut result = Vec::new();
    let mut source = knobs.into_iter();
    loop {
        let knobs: Vec<_> = source.by_ref().take(8).collect();
        if knobs.is_empty() {
            break;
        }
        result.push(ControlPage {
            name: format!("Page {}", result.len() + 1),
            knobs,
        });
    }
    result
}

fn rack(session: &ProjectSession, id: DeviceId, name: String) -> Option<ControlDevice> {
    let state = session.rack_state(id).ok()?;
    let knobs = state
        .macro_values
        .into_iter()
        .zip(state.macro_names)
        .enumerate()
        .map(|(index, (value, name))| ControlKnob {
            name: if name.is_empty() {
                format!("Macro {}", index + 1)
            } else {
                name.chars().take(80).collect()
            },
            normalized: f64::from(value),
            text: format!("{:.0}%", value * 100.0),
            automated: false,
            binding: ControlBinding::RackMacro { device: id, index },
        })
        .collect();
    Some(ControlDevice {
        name,
        pages: vec![ControlPage {
            name: "Macros".into(),
            knobs,
        }],
    })
}

fn device_controls(session: &ProjectSession) -> Vec<TrackControls> {
    array(&session.document().manifest()["tracks"])
        .iter()
        .take(MAX_TRACKS)
        .enumerate()
        .filter_map(|(track_index, row)| {
            if matches!(row["type"].as_i64(), Some(2 | 3)) {
                return None;
            }
            let track = session.track_id(track_index)?;
            let mut devices = Vec::new();
            let mut xy = None;
            let instrument = &row["instrument"];
            if let Some(id) = session.device_id(track, DeviceKind::Instrument, 0) {
                if let Some(device) = rack(session, id, "Instrument Rack".into()) {
                    devices.push(device);
                } else if let Some(kind) = instrument["kind"].as_i64()
                    && let Some(registration) = ndms_instruments::REGISTRATIONS
                        .iter()
                        .find(|item| i64::from(item.kind) == kind)
                    && let Ok(values) =
                        ndms_instruments::read_parameter_values(session.document(), instrument)
                {
                    let knobs = registration
                        .parameters
                        .iter()
                        .zip(values)
                        .enumerate()
                        .map(|(index, (parameter, value))| {
                            knob(
                                id,
                                index,
                                parameter.id.into(),
                                f64::from(value),
                                0.0,
                                1.0,
                                false,
                            )
                        })
                        .collect();
                    devices.push(ControlDevice {
                        name: registration.slug.into(),
                        pages: pages(knobs),
                    });
                }
            }
            for (index, effect) in array(&row["devices"]).iter().take(32).enumerate() {
                let Some(id) = session.device_id(track, DeviceKind::Audio, index) else {
                    continue;
                };
                let Some(kind) = effect["builtinKind"]
                    .as_u64()
                    .and_then(|kind| u32::try_from(kind).ok())
                else {
                    continue;
                };
                if kind == 5 {
                    if let Some(device) = rack(session, id, "Effect Rack".into()) {
                        devices.push(device);
                    }
                    continue;
                }
                let Some(metadata) = ndms_effects::builtin_parameters(kind) else {
                    continue;
                };
                let name = effect["name"]
                    .as_str()
                    .filter(|name| !name.trim().is_empty())
                    .or_else(|| ndms_effects::builtin_id(kind))
                    .unwrap_or("Effect")
                    .chars()
                    .take(80)
                    .collect::<String>();
                let knobs: Vec<_> = metadata
                    .iter()
                    .enumerate()
                    .filter(|(_, parameter)| {
                        parameter.flags
                            & (ParameterInfo::EDITOR_VIEW
                                | ParameterInfo::DISPLAY_STATE
                                | ParameterInfo::CONFIG)
                            == 0
                            && parameter.minimum < parameter.maximum
                    })
                    .map(|(parameter, info)| {
                        knob(
                            id,
                            parameter,
                            info.name.into(),
                            effect["params"][parameter]
                                .as_f64()
                                .unwrap_or(f64::from(info.default)),
                            f64::from(info.minimum),
                            f64::from(info.maximum),
                            false,
                        )
                    })
                    .collect();
                if kind == 7 && xy.is_none() {
                    let x = knobs.iter().find(|knob| knob.name == "Freq").cloned();
                    let y = knobs.iter().find(|knob| knob.name == "Res").cloned();
                    if let (Some(x), Some(y)) = (x, y) {
                        xy = Some((name.clone(), [x, y]));
                    }
                }
                if !knobs.is_empty() {
                    devices.push(ControlDevice {
                        name,
                        pages: pages(knobs),
                    });
                }
            }
            Some(TrackControls { track, devices, xy })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;

    use super::*;

    fn project() -> ProjectSession {
        ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,
            "sceneCount":3,
            "tracks":[
                {"type":3,"name":"Group"},
                {"type":1,"name":"Synth","groupId":0,"instrument":{"kind":-2},
                    "devices":[{"builtinKind":7,"params":[0.0,0.6,0.2]}],
                    "sessionSlots":[{"scene":0,"lengthBeats":2,"notes":[]},{"scene":1,"lengthBeats":4,"notes":[]}]},
                {"type":2,"name":"Return"}
            ],
            "transport":{"bpm":120}
        })).unwrap())
    }

    #[test]
    fn scene_wire_follows_runtime_and_does_not_include_returns() {
        let session = project();
        let track = session.track_id(1).unwrap();
        let packet = scene_packet(
            &session,
            &SceneStatus {
                row: Some(1),
                active: vec![(track, 0)],
                pending: vec![(track, 1)],
            },
        );
        assert_eq!(packet["q"], json!([1]));
        assert_eq!(packet["tr"].as_array().unwrap().len(), 2);
        assert_eq!(packet["tr"][0]["k"], json!([track]));
        assert_eq!(packet["tr"][1]["w"], 1);
        assert_eq!(
            packet["tr"][1]["c"],
            json!([[3, 2.0, 0.0], [2, 4.0, 0.0], [0, 0.0, 0.0]])
        );
    }

    #[test]
    fn theme_and_xy_are_derived_from_the_current_host_and_device() {
        let session = project();
        let track = session.track_id(1).unwrap();
        let id = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let grids = device_controls(&session);
        let grid = grids.iter().find(|grid| grid.track == track).unwrap();
        let (name, xy) = grid.xy.as_ref().unwrap();
        assert_eq!(name, "auto-filter");
        assert_eq!(xy[0].name, "Freq");
        assert_eq!(xy[1].name, "Res");
        for knob in xy {
            assert!(
                matches!(knob.binding, ControlBinding::DeviceParameter { device, .. } if device == id)
            );
        }
        assert_eq!(theme_packet(false)["on"], "ndms-studio");
        let classic = theme_packet(true);
        assert_eq!(classic["on"], "ndms-classic");
        assert_eq!(classic["th"]["ndms-classic"]["r"]["card"], 1);
    }
}
