// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use ndms_instruments::aurora_authoring::{self, KIND as AURORA, PresetTables};

use eframe::egui::{self, Ui};
use ndms_session::preset::{self, PresetPatch, PresetTarget, RackPreset};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, Stamp, TrackId};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::{library::normalize, results};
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aurora: Option<PortableAuroraTables>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rack: Option<PortableRack>,
}

#[derive(Clone)]
struct PortableRack(Arc<RackPreset>);

#[derive(Serialize, Deserialize)]
struct RackFile {
    state: String,
    samples: Vec<String>,
    bypassed: bool,
}

impl Serialize for PortableRack {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RackFile {
            state: STANDARD.encode(&self.0.state),
            samples: self
                .0
                .samples
                .iter()
                .map(|sample| STANDARD.encode(sample))
                .collect(),
            bypassed: self.0.bypassed,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PortableRack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = RackFile::deserialize(deserializer)?;
        let mut remaining = ndms_project::MAX_STATE_BYTES;
        let mut decode = |text: &str| {
            if text.len() > remaining.div_ceil(3) * 4 {
                return Err(serde::de::Error::custom(
                    "Rack preset exceeds its size limit",
                ));
            }
            let bytes = STANDARD.decode(text).map_err(serde::de::Error::custom)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| serde::de::Error::custom("Rack preset exceeds its size limit"))?;
            Ok(bytes)
        };
        Ok(Self(Arc::new(RackPreset {
            state: decode(&file.state)?,
            samples: file
                .samples
                .iter()
                .map(|sample| decode(sample))
                .collect::<Result<_, _>>()?,
            bypassed: file.bypassed,
        })))
    }
}

#[derive(Clone)]
struct PortableAuroraTables(PresetTables);

impl Serialize for PortableAuroraTables {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(self.0.bytes()))
    }
}

impl<'de> Deserialize<'de> for PortableAuroraTables {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let encoded = String::deserialize(deserializer)?;
        if encoded.len() > aurora_authoring::MAX_PRESET_BYTES.div_ceil(3) * 4 {
            return Err(serde::de::Error::custom(
                "Aurora preset exceeds the table size limit",
            ));
        }
        let bytes = STANDARD.decode(encoded).map_err(serde::de::Error::custom)?;
        PresetTables::from_bytes(bytes)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl Preset {
    pub(super) fn mcp_publication(&self) -> Option<ndms_mcp::UserPreset> {
        if self.rack.is_some()
            || (self.family == Family::Instrument && self.kind == i64::from(AURORA))
        {
            return None;
        }
        ndms_mcp::UserPreset::new(
            self.name.clone(),
            self.family.kind(),
            i32::try_from(self.kind).ok()?,
            &self.params,
        )
    }

    pub(super) fn mcp_capture(
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
    ) -> Option<Self> {
        let (kind, values) =
            ndms_session::preset::capture(session, save.track, save.kind, save.index).ok()?;
        let family = match save.kind {
            DeviceKind::Audio => Family::Audio,
            DeviceKind::Midi => Family::Midi,
            DeviceKind::Instrument => Family::Instrument,
        };
        let preset = Self {
            name: save.display_name.clone(),
            family,
            kind: i64::from(kind),
            params: values.into_iter().map(f64::from).collect(),
            aurora: None,
            rack: None,
        };
        preset.mcp_publication()?;
        Some(preset)
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    fn label(&self) -> &'static str {
        self.rack
            .as_ref()
            .and_then(|_| self.rack_kind())
            .unwrap_or(self.family.label())
    }

    fn rack_kind(&self) -> Option<&'static str> {
        preset::rack_preset_label(self.family.kind(), i32::try_from(self.kind).ok()?)
    }

    fn rack_command(&self, target: PresetTarget) -> Option<Command> {
        let preset = self.rack.as_ref()?.0.clone();
        self.rack_kind()?;
        Some(Command::ApplyRackPreset {
            target,
            kind: self.family.kind(),
            builtin_kind: i32::try_from(self.kind).ok()?,
            preset,
        })
    }

    pub(super) fn palette_patch(&self) -> Option<PresetPatch> {
        if self.rack.is_some() {
            return None;
        }
        preset::valid_preset_name(&self.name).then_some(())?;
        let builtin = i32::try_from(self.kind).ok()?;
        PresetPatch::from_values(self.family.kind(), builtin, &self.params)
    }

    pub(super) fn audition_patch(&self) -> Option<PresetPatch> {
        let kind = self.family.kind();
        let builtin = i32::try_from(self.kind).ok()?;
        if !super::audition::DevicePreview::supports(kind, builtin) {
            return None;
        }
        self.load_patch()
    }

    fn load_patch(&self) -> Option<PresetPatch> {
        if self.rack.is_some() {
            return None;
        }
        preset::valid_preset_name(&self.name).then_some(())?;
        let patch = PresetPatch::from_values(
            self.family.kind(),
            i32::try_from(self.kind).ok()?,
            &self.params,
        )?;
        match &self.aurora {
            Some(tables) => patch.with_aurora_tables(tables.0.clone()),
            None => Some(patch),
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

struct Device<'a> {
    id: DeviceId,
    track: TrackId,
    index: usize,
    name: &'a str,
    family: Family,
    kind: i32,
    shared_count: Option<usize>,
    inline: Option<&'a [Value]>,
}

impl Device<'_> {
    fn rack_label(&self) -> Option<&'static str> {
        preset::rack_preset_label(self.family.kind(), self.kind)
    }

    fn capture(&self, session: &ProjectSession, name: String) -> Result<Preset, String> {
        if self.rack_label().is_some() {
            if !preset::valid_preset_name(&name) {
                return Err("Invalid preset name.".into());
            }
            let rack = preset::capture_rack(session, self.track, self.family.kind(), self.index)
                .map_err(|error| format!("Could not save rack preset: {error}"))?;
            return Ok(Preset {
                name,
                family: self.family,
                kind: i64::from(self.kind),
                params: Vec::new(),
                aurora: None,
                rack: Some(PortableRack(Arc::new(rack))),
            });
        }
        let params = if self.shared_count.is_some() {
            preset::capture(session, self.track, self.family.kind(), self.index)
                .map_err(|error| error.to_string())?
                .1
                .into_iter()
                .map(f64::from)
                .collect()
        } else {
            self.inline
                .ok_or("The selected device is no longer available.")?
                .iter()
                .map(Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .ok_or("Invalid device parameters")?
        };
        let aurora = if self.family == Family::Instrument && self.kind == AURORA {
            let doc = session.document();
            let track = session
                .track_index(self.track)
                .ok_or("The selected track is no longer available.")?;
            let instrument = &doc.manifest()["tracks"][track]["instrument"];
            Some(PortableAuroraTables(
                aurora_authoring::capture_tables(doc, instrument)
                    .map_err(|error| error.to_string())?,
            ))
        } else {
            None
        };
        Ok(Preset {
            name,
            family: self.family,
            kind: i64::from(self.kind),
            params,
            aurora,
            rack: None,
        })
    }

    fn commands(&self, preset: &Preset) -> Option<Vec<Command>> {
        if self.family != preset.family || i64::from(self.kind) != preset.kind {
            return None;
        }
        if preset.rack.is_some() {
            return Some(vec![preset.rack_command(PresetTarget::InPlace {
                track: self.track,
                index: self.index,
            })?]);
        }
        if self.shared_count == Some(preset.params.len()) {
            let patch = preset.audition_patch()?;
            return Some(vec![Command::ApplyDevicePreset {
                target: PresetTarget::InPlace {
                    track: self.track,
                    index: self.index,
                },
                patch,
                tag: None,
            }]);
        }
        self.inline
            .filter(|params| params.len() == preset.params.len())?;
        Some(preset.parameter_commands(self.id))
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
    query: String,
    apply: Option<(Stamp, Vec<Command>)>,
    capture: Option<Capture>,
}

impl PresetState {
    pub(super) fn reset(&mut self) {
        self.target = None;
        self.apply = None;
        self.capture = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        presets: &mut Vec<Preset>,
        preview_rows: &mut super::audition::rows::Rows,
    ) -> bool {
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.query).id_salt("preset-search"),
            "Search presets",
            0.0,
        );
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
        results::controls(ui, "preset-capture-controls", |ui| {
            if available.is_empty() {
                ui.label(theme::secondary(
                    "Select a track with a built-in effect, instrument or rack.",
                ));
            } else {
                egui::ComboBox::from_id_salt("preset-target")
                    .selected_text(target.map_or("Select device", |device| device.name))
                    .width((ui.available_width() - 8.0).max(0.0))
                    .show_ui(ui, |ui| {
                        for (index, device) in available.iter().enumerate() {
                            let label = format!(
                                "{}  {} · {}",
                                index + 1,
                                device.name,
                                device.rack_label().unwrap_or_else(|| device.family.label())
                            );
                            ui.selectable_value(&mut self.target, Some(device.id), label);
                        }
                    });
            }
            let target = available
                .iter()
                .find(|device| Some(device.id) == self.target);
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
        });
        let target = available
            .iter()
            .find(|device| Some(device.id) == self.target);
        let query = normalize(&self.query);
        let query = query.trim();
        let rows: Vec<_> = presets
            .iter()
            .enumerate()
            .filter(|(_, preset)| {
                query.is_empty()
                    || normalize(&preset.name).contains(query)
                    || normalize(preset.label()).contains(query)
            })
            .collect();
        results::count(ui, count_rect, rows.len(), "Matching presets");
        results::status(ui, rows.len(), "preset", "presets", "");

        let mut list = egui::ScrollArea::vertical()
            .id_salt("preset-list")
            .min_scrolled_height(0.0)
            .max_height(results::height(ui));
        if rows.is_empty() || search.changed() {
            list = list.vertical_scroll_offset(0.0);
        }
        let mut remove = None;
        list.show_viewport(ui, |ui, viewport| {
            if rows.is_empty() {
                let message = if query.is_empty() {
                    (
                        "No presets yet",
                        "Select a supported device, enter a preset name, then choose Save preset.",
                    )
                } else {
                    results::NO_MATCHES
                };
                results::empty(ui, viewport.height(), message);
            }
            for (index, preset) in rows {
                let label = format!("{}  ·  {}", preset.name, preset.label());
                let row = ui.add(
                    egui::Button::selectable(self.active == Some(index), label)
                        .sense(egui::Sense::click_and_drag())
                        .truncate(),
                );
                if row.drag_started_by(egui::PointerButton::Primary)
                    && let Some(patch) = preset.load_patch()
                {
                    super::device_drop::Source::User(patch, preset.name.clone())
                        .start(&row, session.stamp());
                }
                let row = crate::workspace_ui::project_focus(ui, row);
                if row.clicked() {
                    self.active = Some(index);
                }
                if self.active != Some(index) {
                    preview_rows.record(&row, super::audition::rows::Item::Saved(index), false);
                    continue;
                }
                let mut play = false;
                let commands = target.and_then(|device| device.commands(preset));
                let remove_clicked = ui
                    .horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(commands.is_some(), theme::primary_button("Apply preset"))
                            .on_disabled_hover_text("Select a matching device")
                            .clicked()
                            && let Some(commands) = commands
                        {
                            self.apply = Some((session.stamp(), commands));
                        }
                        if preset.rack.is_some() {
                            let placement = match preset.family {
                                Family::Instrument => {
                                    Some(("Create rack track", PresetTarget::NewTrack))
                                }
                                Family::Audio => track.map(|track| {
                                    ("Add rack to track", PresetTarget::Append(track))
                                }),
                                Family::Midi => track
                                    .filter(|track| {
                                        session.track_index(*track).is_some_and(|index| {
                                            session.document().manifest()["tracks"][index]["type"]
                                                == 1
                                        })
                                    })
                                    .map(|track| {
                                        ("Add rack to track", PresetTarget::Append(track))
                                    }),
                                Family::Sampler => None,
                            };
                            if let Some((label, placement)) = placement
                                && ui.add(theme::quiet_button(label)).clicked()
                                && let Some(command) = preset.rack_command(placement)
                            {
                                self.apply = Some((session.stamp(), vec![command]));
                            }
                        }
                        if let Some(patch) = preset.audition_patch() {
                            play = ui
                                .add_enabled(
                                    super::audition::DevicePreview::unavailable_reason(&patch)
                                        .is_none(),
                                    theme::quiet_button("Audition preset"),
                                )
                                .on_hover_text("Play this preset in the browser")
                                .clicked();
                        }
                        ui.add(theme::quiet_button("Remove preset")).clicked()
                    })
                    .inner;
                preview_rows.record(&row, super::audition::rows::Item::Saved(index), play);
                if remove_clicked {
                    remove = Some(index);
                }
            }
        });
        if let Some(index) = remove {
            presets.remove(index);
            self.active = None;
            preview_rows.items.clear();
        }
        remove.is_some()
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
            let preset = device.capture(session, name)?;
            self.active = Some(presets.len());
            presets.push(preset);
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
                let Some(kind) = item[kind_key]
                    .as_i64()
                    .and_then(|kind| i32::try_from(kind).ok())
                    .filter(|kind| *kind >= 0)
                else {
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
                let registered_name =
                    preset::rack_preset_label(family.kind(), kind).or(registered_name);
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
    if let Some((kind, name)) = kind
        .and_then(|kind| i32::try_from(kind).ok())
        .and_then(|kind| {
            preset::rack_preset_label(DeviceKind::Instrument, kind).map(|name| (kind, name))
        })
        && instrument["pluginId"].is_null()
    {
        if let Some(device) = device(
            session,
            track,
            0,
            Family::Instrument,
            kind,
            name,
            &Value::Null,
        ) {
            devices.push(device);
        }
    } else if kind == Some(1) && instrument["state"].is_null() {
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
    } else if let Ok((kind, count)) =
        preset::capture_target(session, track, DeviceKind::Instrument, 0)
        && let Some(registration) = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
        && let Some(id) = session.device_id(track, DeviceKind::Instrument, 0)
    {
        devices.push(Device {
            id,
            track,
            index: 0,
            name: registration.slug,
            family: Family::Instrument,
            kind,
            shared_count: Some(count),
            inline: None,
        });
    }
    devices
}

fn device<'a>(
    session: &ProjectSession,
    track: TrackId,
    index: usize,
    family: Family,
    kind: i32,
    name: &'a str,
    params: &'a Value,
) -> Option<Device<'a>> {
    let id = session.device_id(track, family.kind(), index)?;
    let inline = params
        .as_array()
        .filter(|params| !params.is_empty() && params.iter().all(Value::is_number))
        .map(Vec::as_slice);
    let shared_count = preset::capture_target(session, track, family.kind(), index)
        .ok()
        .map(|(_, count)| count);
    if preset::rack_preset_label(family.kind(), kind).is_none()
        && inline.is_none()
        && shared_count.is_none()
    {
        return None;
    }
    Some(Device {
        id,
        track,
        index,
        name,
        family,
        kind,
        shared_count,
        inline,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    #[test]
    fn aurora_browser_preset_restores_both_waveforms_and_parameters_in_one_edit() {
        use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, read_previews};
        use std::sync::Arc;

        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 5 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let table = |name: &str, sign: f32| {
            let samples = (0..2048)
                .map(|index| if index < 1024 { sign } else { -sign })
                .collect();
            TableEdit::Install(Arc::new(
                ImportedTable::new(name.into(), samples, 1, false, false).unwrap(),
            ))
        };
        session
            .apply(
                session.stamp(),
                &[
                    Command::EditAuroraWavetable {
                        device,
                        osc: 0,
                        edit: table("First", 0.5),
                    },
                    Command::EditAuroraWavetable {
                        device,
                        osc: 1,
                        edit: table("Second", -1.0),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value: 0.75,
                    },
                ],
            )
            .unwrap();

        let saved = devices(&session, track)
            .pop()
            .unwrap()
            .capture(&session, "Two Tables".into())
            .unwrap();
        let saved = serde_json::from_slice::<Preset>(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(saved.mcp_publication().is_none());
        session
            .apply(
                session.stamp(),
                &[
                    Command::EditAuroraWavetable {
                        device,
                        osc: 0,
                        edit: TableEdit::Clear,
                    },
                    Command::EditAuroraWavetable {
                        device,
                        osc: 1,
                        edit: TableEdit::UseCustom(false),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value: 0.25,
                    },
                ],
            )
            .unwrap();
        let commands = devices(&session, track)
            .pop()
            .unwrap()
            .commands(&saved)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();

        let read = |session: &ProjectSession| {
            let doc = session.document();
            let instrument = &doc.manifest()["tracks"][0]["instrument"];
            (
                read_previews(doc, instrument).unwrap(),
                ndms_instruments::read_parameter_values(doc, instrument).unwrap()[1],
            )
        };
        let ([first, second], position) = read(&session);
        assert_eq!(
            (&*first.name, first.plots(0)[0][0], first.active),
            ("First", 0.5, true)
        );
        assert_eq!(
            (&*second.name, second.plots(0)[0][0], second.active),
            ("Second", -1.0, true)
        );
        assert_eq!(position, 0.75);
        session.undo(session.stamp()).unwrap();
        let ([first, second], position) = read(&session);
        assert_eq!(first.frames, 0);
        assert!(!second.active);
        assert_eq!(position, 0.25);
    }

    #[test]
    fn mcp_preset_store_operator_capture_applies_in_the_browser() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 9 }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let change = |session: &mut ProjectSession, value| {
            session
                .apply(
                    session.stamp(),
                    &[Command::SetDeviceParameter {
                        device,
                        index: 1,
                        value,
                    }],
                )
                .unwrap();
        };
        change(&mut session, 0.25);
        let saved = Preset::mcp_capture(
            &session,
            &ndms_mcp::PresetSave {
                track,
                kind: DeviceKind::Instrument,
                index: 0,
                display_name: "Synthetic Operator".into(),
            },
        )
        .unwrap();
        change(&mut session, 0.75);
        let commands = devices(&session, track)
            .into_iter()
            .next()
            .unwrap()
            .commands(&saved)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        assert_eq!(
            preset::capture(&session, track, DeviceKind::Instrument, 0)
                .unwrap()
                .1[1],
            0.25
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            preset::capture(&session, track, DeviceKind::Instrument, 0)
                .unwrap()
                .1[1],
            0.75
        );
    }

    #[test]
    fn mcp_preset_store_browser_apply_preserves_editor_controls() {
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
        let params = ndms_effects::builtin_parameters(0).unwrap();
        let view = params
            .iter()
            .position(|control| {
                control.flags & ndms_effects::ParameterInfo::EDITOR_VIEW != 0
                    && control.default != control.maximum
            })
            .unwrap();
        let save = Preset::mcp_capture(
            &session,
            &ndms_mcp::PresetSave {
                track,
                kind: DeviceKind::Audio,
                index: 0,
                display_name: "Synthetic effect".into(),
            },
        )
        .unwrap();
        let sound = 0;
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetDeviceParameter {
                        device,
                        index: sound,
                        value: f64::from(params[sound].maximum),
                    },
                    Command::SetDeviceParameter {
                        device,
                        index: view,
                        value: f64::from(params[view].maximum),
                    },
                ],
            )
            .unwrap();
        let commands = devices(&session, track)
            .into_iter()
            .next()
            .unwrap()
            .commands(&save)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        let values = preset::capture(&session, track, DeviceKind::Audio, 0)
            .unwrap()
            .1;
        assert_eq!(values[sound], params[sound].default);
        assert_eq!(values[view], params[view].maximum);
    }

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

#[cfg(test)]
mod rack_tests;
