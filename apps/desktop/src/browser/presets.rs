// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Ui};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::theme;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
enum Family {
    Audio,
    Midi,
    Sampler,
    Instrument,
}

impl Family {
    fn kind(self) -> DeviceKind {
        match self {
            Self::Audio => DeviceKind::Audio,
            Self::Midi => DeviceKind::Midi,
            Self::Sampler | Self::Instrument => DeviceKind::Instrument,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Audio => "Audio effect",
            Self::Midi => "MIDI effect",
            Self::Sampler => "Sampler",
            Self::Instrument => "Instrument",
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Preset {
    name: String,
    family: Family,
    kind: i64,
    params: Vec<f64>,
}

impl Preset {
    pub(super) fn audition_kind(&self) -> Option<(DeviceKind, i32)> {
        if matches!(self.family, Family::Midi | Family::Instrument) {
            Some((self.family.kind(), i32::try_from(self.kind).ok()?))
        } else {
            None
        }
    }

    pub(super) fn parameter_commands(&self, device: DeviceId) -> Vec<Command> {
        self.params
            .iter()
            .enumerate()
            .map(|(index, &value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect()
    }
}

enum Parameters<'a> {
    Inline(&'a [Value]),
    Native(&'a Value, usize),
}

struct Device<'a> {
    id: DeviceId,
    name: &'a str,
    family: Family,
    kind: i64,
    params: Parameters<'a>,
}

impl Device<'_> {
    fn capture(&self, document: &ProjectDocument, name: String) -> Result<Preset, String> {
        let params = match self.params {
            Parameters::Inline(params) => params
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .ok_or("Invalid device parameters".to_owned())?,
            Parameters::Native(instrument, _) => {
                ndms_instruments::read_parameter_values(document, instrument)
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(f64::from)
                    .collect()
            }
        };
        Ok(Preset {
            name,
            family: self.family,
            kind: self.kind,
            params,
        })
    }

    fn accepts(&self, preset: &Preset) -> bool {
        let count = match self.params {
            Parameters::Inline(params) => params.len(),
            Parameters::Native(_, count) => count,
        };
        self.family == preset.family && self.kind == preset.kind && count == preset.params.len()
    }
}

struct Capture {
    stamp: Stamp,
    track: TrackId,
    device: DeviceId,
    name: String,
}

#[derive(Default)]
pub(super) struct PresetState {
    target: Option<DeviceId>,
    active: Option<usize>,
    name: String,
    apply: Option<(Stamp, Vec<Command>)>,
    capture: Option<Capture>,
    pub(super) audition: Option<Preset>,
}

impl PresetState {
    pub(super) fn reset(&mut self) {
        self.target = None;
        self.apply = None;
        self.capture = None;
        self.audition = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        presets: &mut Vec<Preset>,
    ) -> bool {
        ui.label(theme::strong("Device presets", 15.0));
        let available = track.map_or_else(Vec::new, |track| devices(session, track));
        if !available
            .iter()
            .any(|device| Some(device.id) == self.target)
        {
            self.target = available.first().map(|device| device.id);
        }
        let target = available
            .iter()
            .find(|device| Some(device.id) == self.target);
        if available.is_empty() {
            ui.label(theme::secondary(
                "Select a track with a built-in effect or sampler and saved parameters.",
            ));
        } else {
            egui::ComboBox::from_id_salt("preset-target")
                .selected_text(target.map_or("Select device", |device| device.name))
                .width((ui.available_width() - 8.0).max(0.0))
                .show_ui(ui, |ui| {
                    for (index, device) in available.iter().enumerate() {
                        let label =
                            format!("{}  {} · {}", index + 1, device.name, device.family.label());
                        ui.selectable_value(&mut self.target, Some(device.id), label);
                    }
                });
        }
        let target = available
            .iter()
            .find(|device| Some(device.id) == self.target);
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            crate::theme::text_edit(
                ui,
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text("Preset name")
                    .char_limit(80)
                    .desired_width(110.0),
            );
            let name = self.name.trim();
            if ui
                .add_enabled(
                    target.is_some() && !name.is_empty(),
                    theme::quiet_button("Save preset"),
                )
                .clicked()
                && let (Some(track), Some(device)) = (track, target)
            {
                self.capture = Some(Capture {
                    stamp: session.stamp(),
                    track,
                    device: device.id,
                    name: name.to_owned(),
                });
            }
        });

        ui.separator();
        if presets.is_empty() {
            ui.label(theme::secondary("Saved presets appear here."));
        } else {
            egui::ScrollArea::vertical()
                .id_salt("preset-list")
                .max_height((ui.available_height() - 42.0).max(70.0))
                .show(ui, |ui| {
                    for (index, preset) in presets.iter().enumerate() {
                        let label = format!("{}  ·  {}", preset.name, preset.family.label());
                        if ui
                            .selectable_label(self.active == Some(index), label)
                            .clicked()
                        {
                            self.active = Some(index);
                        }
                    }
                });
        }
        if let Some(index) = self.active
            && let Some(preset) = presets.get(index)
        {
            let compatible = target.filter(|device| device.accepts(preset));
            let remove = ui
                .horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(compatible.is_some(), theme::primary_button("Apply preset"))
                        .on_disabled_hover_text("Select a matching device")
                        .clicked()
                        && let Some(device) = compatible
                    {
                        self.apply = Some((session.stamp(), preset.parameter_commands(device.id)));
                    }
                    if preset.audition_kind().is_some()
                        && ui
                            .add(theme::quiet_button("Audition preset"))
                            .on_hover_text("Play a single note through the system default output")
                            .clicked()
                    {
                        self.audition = Some(preset.clone());
                    }
                    ui.add(theme::quiet_button("Remove preset")).clicked()
                })
                .inner;
            if remove {
                presets.remove(index);
                self.active = None;
                changed = true;
            }
        }
        changed
    }

    pub(super) fn pump(
        &mut self,
        session: &mut ProjectSession,
        presets: &mut Vec<Preset>,
    ) -> Result<(bool, bool), String> {
        let mut saved = false;
        if let Some(Capture {
            stamp,
            track,
            device,
            name,
        }) = self.capture.take()
        {
            if session.stamp() != stamp {
                return Err("The device changed before saving the preset.".into());
            }
            let devices = devices(session, track);
            let device = devices
                .iter()
                .find(|current| current.id == device)
                .ok_or("The selected device is no longer available.")?;
            self.active = Some(presets.len());
            presets.push(device.capture(session.document(), name)?);
            self.name.clear();
            saved = true;
        }
        let Some((stamp, commands)) = self.apply.take() else {
            return Ok((false, saved));
        };
        session
            .apply(stamp, &commands)
            .map(|now| (now != stamp, saved))
            .map_err(|error| format!("Could not apply preset: {error}"))
    }
}

fn devices(session: &ProjectSession, track: TrackId) -> Vec<Device<'_>> {
    let Some(index) = session.track_index(track) else {
        return Vec::new();
    };
    let value = &session.document().manifest()["tracks"][index];
    let mut devices = Vec::new();
    for (family, field, kind_key) in [
        (Family::Audio, "devices", "builtinKind"),
        (Family::Midi, "midiEffects", "kind"),
    ] {
        if let Some(items) = value[field].as_array() {
            for (index, item) in items.iter().enumerate() {
                let Some(kind) = item[kind_key].as_i64().filter(|kind| *kind >= 0) else {
                    continue;
                };
                if !item["pluginId"].is_null() {
                    continue;
                }
                let registered_name = match family {
                    Family::Audio => u32::try_from(kind).ok().and_then(ndms_effects::builtin_id),
                    Family::Midi => usize::try_from(kind)
                        .ok()
                        .and_then(|kind| ndms_midi_effects::MidiEffectKind::ALL.get(kind))
                        .map(|kind| kind.slug()),
                    _ => None,
                };
                let Some(registered_name) = registered_name else {
                    continue;
                };
                let name = item["name"].as_str().unwrap_or(registered_name);
                if let Some(device) =
                    device(session, track, index, family, kind, name, &item["params"])
                {
                    devices.push(device);
                }
            }
        }
    }
    let instrument = &value["instrument"];
    let kind = instrument["kind"].as_i64();
    if kind == Some(1) && instrument["state"].is_null() {
        if let Some(device) = device(
            session,
            track,
            0,
            Family::Sampler,
            1,
            "Sampler",
            &instrument["sampler"]["params"],
        ) {
            devices.push(device);
        }
    } else if let Some(kind) = kind.and_then(|kind| i32::try_from(kind).ok())
        && let Some(registration) = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind && ["synth", "volt", "bass"].contains(&entry.slug))
        && let Some(id) = session.device_id(track, DeviceKind::Instrument, 0)
    {
        devices.push(Device {
            id,
            name: registration.slug,
            family: Family::Instrument,
            kind: i64::from(kind),
            params: Parameters::Native(instrument, registration.parameters.len()),
        });
    }
    devices
}

fn device<'a>(
    session: &ProjectSession,
    track: TrackId,
    index: usize,
    family: Family,
    kind: i64,
    name: &'a str,
    params: &'a Value,
) -> Option<Device<'a>> {
    let id = session.device_id(track, family.kind(), index)?;
    let params = params
        .as_array()
        .filter(|params| !params.is_empty() && params.iter().all(Value::is_number))?;
    Some(Device {
        id,
        name,
        family,
        kind,
        params: Parameters::Inline(params),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_session::TrackKind;

    #[test]
    fn preset_changes_matching_device_in_one_undo_step() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Audio".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 0,
                    index: 0,
                }],
            )
            .unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let before = session.document().manifest()["tracks"][0]["devices"][0]["params"].clone();
        let mut state = PresetState {
            apply: Some((
                session.stamp(),
                vec![Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.75,
                }],
            )),
            ..Default::default()
        };
        assert!(state.pump(&mut session, &mut Vec::new()).unwrap().0);
        assert_ne!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"],
            before
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["devices"][0]["params"],
            before
        );
    }
}
