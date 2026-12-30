// SPDX-License-Identifier: AGPL-3.0-only
// Device tools adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::{
    HostAction, HostRequest, HostRequestError,
    plugin_tools::PluginPublication,
    tools::{integer, track_id},
};
use ndms_session::{PluginId, RackHostedAddress, RackMappingTarget};

#[derive(Clone, Debug, PartialEq)]
enum Operation {
    Describe {
        offset: usize,
        limit: usize,
        group: Option<String>,
    },
    Read {
        raw: bool,
    },
    Write(Value),
    Map {
        address: RackHostedAddress,
        parameter: usize,
        knob: usize,
        min: f64,
        max: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PluginParameterRequest {
    pub track: TrackId,
    pub device: DeviceId,
    pub plugin: PluginId,
    pub instrument: bool,
    pub rack: Option<DeviceId>,
    name: String,
    live: bool,
    operation: Operation,
    mapped: Vec<(usize, f32)>,
}

impl PluginParameterRequest {
    pub(crate) fn resolve(
        tool: &str,
        args: &Value,
        session: &ProjectSession,
        catalog: &PluginPublication,
        live: bool,
    ) -> Option<Self> {
        if catalog.generation != session.stamp().generation || !catalog.enabled(tool) {
            return None;
        }
        let (track, root, child, operation) = match tool {
            "add_macro_mapping" | "add_effect_rack_mapping" => {
                let track = track_id(args).ok()?;
                let (kind, key) = if tool == "add_macro_mapping" {
                    (DeviceKind::Instrument, "deviceIndex")
                } else {
                    (DeviceKind::Audio, "targetDevice")
                };
                let target = Target::resolve(session, track, kind, args).ok()??;
                let address = RackHostedAddress {
                    drum: target.outer_chain,
                    chain: index(args, "chain").ok()?,
                    slot: match integer(args, key).ok()? {
                        -1 => None,
                        slot => Some(usize::try_from(slot).ok()?),
                    },
                };
                let operation = Operation::Map {
                    address,
                    parameter: index(args, "paramIndex").ok()?,
                    knob: index(args, "macro").ok()?,
                    min: args["rangeMin"].as_f64().unwrap_or(0.),
                    max: args["rangeMax"].as_f64().unwrap_or(1.),
                };
                (track, target.root, Some(address), operation)
            }
            "describe_device" | "get_device_state" | "set_device_params" => {
                let address = device_ref(args).ok()?;
                let slot = match address.chain {
                    DeviceKind::Instrument => 0,
                    DeviceKind::Audio => usize::try_from(address.index).ok()?,
                    DeviceKind::Midi => return None,
                };
                let root = session.device_id(address.track, address.chain, slot)?;
                let child = match address.rack {
                    None => None,
                    Some(child) => Some(RackHostedAddress {
                        drum: None,
                        chain: child.chain,
                        slot: match child.kind {
                            DeviceKind::Instrument => {
                                child.slot().ok()?;
                                None
                            }
                            DeviceKind::Audio => Some(child.slot().ok()?),
                            DeviceKind::Midi => return None,
                        },
                    }),
                };
                let op = match tool {
                    "describe_device" => {
                        let field = |key: &str, default| {
                            if args[key].is_null() {
                                Some(default)
                            } else {
                                index(args, key).ok()
                            }
                        };
                        let limit = field("limit", 64)?;
                        if !(1..=256).contains(&limit) {
                            return None;
                        }
                        Operation::Describe {
                            offset: field("offset", 0)?,
                            limit,
                            group: args["group"].as_str().map(str::to_owned),
                        }
                    }
                    "get_device_state" => {
                        if !text::parse(&args["text"]).ok()?.is_empty()
                            || args["options"].as_object().is_some_and(|o| !o.is_empty())
                        {
                            return None;
                        }
                        Operation::Read {
                            raw: args["raw"] == true,
                        }
                    }
                    _ => {
                        if ["part", "partIndex", "values"]
                            .iter()
                            .any(|key| !args[*key].is_null())
                            || args["raw"].as_array()?.is_empty()
                        {
                            return None;
                        }
                        Operation::Write(args["raw"].clone())
                    }
                };
                (address.track, root, child, op)
            }
            _ => return None,
        };
        let mut mapped = Vec::new();
        let (device, plugin, instrument) = if let Some(address) = child {
            let device = session.rack_hosted_id(root, address)?;
            let rack = session.rack_state(root).ok()?;
            let plugin = address.child(&rack)?.plugin_id.parse().ok()?;
            let checked = session.hosted_rack_child(track, root, device, plugin)?;
            if checked.address != address {
                return None;
            }
            let rack = Target {
                root,
                outer_chain: address.drum,
            }
            .select(&rack)
            .ok()?;
            let slot = address.slot.map_or(-1, |s| s as i32);
            for item in &rack.mappings {
                // A value written past the macro stays until the macro moves (RackCore.cpp:333).
                if item.chain == address.chain as i32
                    && item.device == slot
                    && !session.keeps_direct_parameter(root, device, item.parameter as usize)
                {
                    let knob = rack.macro_values.get(item.macro_index as usize)?;
                    mapped.push((item.parameter as usize, item.value(*knob)));
                }
            }
            (device, plugin, address.slot.is_none())
        } else {
            let plugin = session.plugin_id(root).ok()??;
            let (slot, _) = session.hosted_device(track, root, plugin)?;
            (root, plugin, slot.is_none())
        };
        let entry = catalog.entry_for(plugin, instrument)?;
        entry.shares_parameters(device).then(|| Self {
            track,
            device,
            plugin,
            instrument,
            rack: child.map(|_| root),
            name: entry.name().to_owned(),
            live,
            operation,
            mapped,
        })
    }

    pub fn changes_project(&self) -> bool {
        matches!(self.operation, Operation::Write(_) | Operation::Map { .. })
    }
}

/// A private worker loaded with the device's current state. No calls reach the playback instance.
pub trait PluginParameterHost {
    fn parameters(&self) -> impl Iterator<Item = (u32, &str, f32, f32)>;
    fn set(&mut self, id: u32, value: f32) -> Result<(), HostRequestError>;
    fn read(&mut self, id: u32) -> Result<(f32, String), HostRequestError>;
    fn save(&mut self) -> Result<Vec<u8>, HostRequestError>;
}

pub struct PreparedPluginParameters {
    response: Value,
    bytes: Option<Vec<u8>>,
    written: Vec<usize>,
    count: usize,
}

/// A raw edit may name a control of the profile instead of a parameter ID.
fn with_named_controls(
    raw: &Value,
    rows: &[Value],
    profile: Option<&adapter::Profile>,
) -> Result<Value, String> {
    let mut raw = raw.clone();
    let (Some(profile), Some(edits)) = (profile, raw.as_array_mut()) else {
        return Ok(raw);
    };
    let field = |row: &'_ Value, key: &str| row[key].as_str().unwrap_or_default().to_owned();
    let live: Vec<_> = rows
        .iter()
        .map(|row| (field(row, "id"), field(row, "name")))
        .collect();
    for (i, edit) in edits.iter_mut().enumerate() {
        let Some(name) = edit["id"]
            .as_str()
            .filter(|id| !id.trim().is_empty() && edit["index"].is_null())
            .filter(|id| live.iter().all(|(known, _)| known != id))
        else {
            continue;
        };
        let index = profile
            .resolve(name, live.iter().map(|(id, name)| (&**id, &**name)))
            .map_err(|error| format!("Nothing changed. raw[{i}].id: {error}"))?;
        edit["id"] = Value::Null;
        edit["index"] = json!(index);
    }
    Ok(raw)
}

impl PluginParameterRequest {
    pub fn prepare(
        &self,
        host: &mut impl PluginParameterHost,
    ) -> Result<PreparedPluginParameters, String> {
        let failed = |error: HostRequestError| error.message().to_owned();
        let mut ids = Vec::new();
        let mut rows = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (index, (id, name, min, max)) in host.parameters().enumerate() {
            if !seen.insert(id) || !min.is_finite() || !max.is_finite() || min > max {
                return Err("Invalid plug-in parameter list".into());
            }
            ids.push(id);
            rows.push(json!({
                "index":index, "id":self.plugin.automation_parameter_id(id),
                "name":name, "min":min, "max":max
            }));
        }
        let count = rows.len();
        // Nota names controls only on a track instrument.
        let profile = (self.instrument && self.rack.is_none())
            .then(|| adapter::find(self.plugin, &self.name))
            .flatten();
        let control = |row: &Value| {
            profile?.category(row["id"].as_str().unwrap(), row["name"].as_str().unwrap())
        };
        let mut bytes = None;
        let mut written = Vec::new();
        let selected: Vec<usize> = match &self.operation {
            Operation::Map { parameter, .. } => {
                if *parameter >= count {
                    return Err("Unknown plug-in parameter".into());
                }
                return Ok(PreparedPluginParameters {
                    response: Value::Null,
                    bytes: None,
                    written,
                    count,
                });
            }
            Operation::Describe {
                offset,
                limit,
                group,
            } => {
                // A category narrows the list before it is cut into pages.
                (0..count)
                    .filter(|&index| {
                        group.as_deref().is_none_or(|group| {
                            control(&rows[index])
                                .unwrap_or("other")
                                .eq_ignore_ascii_case(group)
                        })
                    })
                    .skip(*offset)
                    .take(*limit)
                    .collect()
            }
            Operation::Read { raw } => (0..if *raw { count } else { 0 }).collect(),
            Operation::Write(raw) => {
                let changes = raw::parse(&with_named_controls(raw, &rows, profile)?, &rows)?;
                for (index, value) in changes {
                    host.set(ids[index], value as f32).map_err(failed)?;
                    written.push(index);
                }
                bytes = Some(host.save().map_err(failed)?);
                (0..count).collect()
            }
        };
        // Apply mappings after taking the snapshot. They belong to the rack, not the opaque state.
        for &(index, value) in &self.mapped {
            if selected.contains(&index) && !written.contains(&index) {
                let min = rows[index]["min"].as_f64().unwrap() as f32;
                let max = rows[index]["max"].as_f64().unwrap() as f32;
                host.set(ids[index], value.clamp(min, max))
                    .map_err(failed)?;
            }
        }
        for &index in &selected {
            let (value, display) = host.read(ids[index]).map_err(failed)?;
            if !value.is_finite() {
                return Err("Invalid plug-in parameter value".into());
            }
            rows[index]["value"] = json!(value);
            let category = control(&rows[index]);
            rows[index]["details"] = json!({
                "category":category.unwrap_or("other"),"display":display,"namedEdit":category.is_some()
            });
        }
        let mut identity = identity(
            if self.instrument {
                DeviceKind::Instrument
            } else {
                DeviceKind::Audio
            },
            -1,
            Some(&self.name),
        );
        identity["kind"] = Value::Null;
        identity["plugin"] = json!({"id":self.plugin,"name":self.name});
        let mut listed =
            || -> Vec<Value> { selected.iter().map(|&index| rows[index].take()).collect() };
        let response = match &self.operation {
            Operation::Describe { offset, group, .. } => {
                let end = offset.saturating_add(selected.len());
                let mut notes = Vec::new();
                if count == 0 {
                    notes.push("The plug-in reports no parameters.".to_owned());
                } else if group.is_none() && end < count {
                    notes.push(format!(
                        "Pass offset {end} to read the next page of {count} parameters."
                    ));
                }
                if self.rack.is_some() {
                    notes.push("Use raw edits for rack chain devices.".to_owned());
                }
                json!({
                    "identity":identity,"profile":null,"parameterCount":count,
                    "parameters":listed(),"notes":notes,"skill":null
                })
            }
            Operation::Read { raw: false } => state(identity, None, self.live),
            _ => state(identity, Some(listed()), self.live),
        };
        if response.to_string().len() > 1024 * 1024 {
            return Err("Plug-in state is too large. Use describe_device with paging.".into());
        }
        Ok(PreparedPluginParameters {
            response,
            bytes,
            written,
            count,
        })
    }

    fn commit(
        &self,
        session: &mut ProjectSession,
        prepared: PreparedPluginParameters,
    ) -> Result<Value, String> {
        let stamp = session.stamp();
        if let Operation::Map {
            address,
            parameter,
            knob,
            min,
            max,
        } = self.operation
        {
            let target = Target {
                root: self.rack.ok_or("Unknown rack")?,
                outer_chain: address.drum,
            };
            let command = target.command(RackEdit::AddMapping {
                macro_index: knob,
                target: RackMappingTarget::Hosted {
                    chain: address.chain,
                    slot: address.slot,
                    plugin_id: self.plugin,
                    parameter,
                    parameter_count: prepared.count,
                },
                min,
                max,
            });
            return super::super::rack::commit_mapping(
                session,
                stamp,
                target,
                command,
                address.chain as i32,
                address.slot.map_or(-1, |s| s as i32),
                parameter as i32,
            );
        }
        if let Some(bytes) = prepared.bytes {
            let command = if let Some(rack) = self.rack {
                let leaf = session
                    .hosted_rack_child(self.track, rack, self.device, self.plugin)
                    .ok_or("Rack plug-in changed")?;
                Command::EditRack {
                    rack,
                    edit: RackEdit::SetHostedEffectState {
                        device: self.device,
                        plugin_id: self.plugin,
                        expected_state: leaf.state,
                        bytes,
                    },
                }
            } else {
                let (_, node) = session
                    .hosted_device(self.track, self.device, self.plugin)
                    .ok_or("Plug-in changed")?;
                Command::SetHostedPluginState {
                    device: self.device,
                    expected_state: node["state"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    bytes,
                }
            };
            session.apply(stamp, &[command]).map_err(session_error)?;
            if let Some(rack) = self.rack {
                session
                    .keep_direct_parameters(rack, self.device, prepared.written)
                    .map_err(session_error)?;
            }
        }
        Ok(prepared.response)
    }
}

impl HostRequest {
    pub fn finish_plugin_parameters(
        self,
        session: &mut ProjectSession,
        prepared: Result<PreparedPluginParameters, String>,
    ) {
        let HostAction::PluginParameters(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), session.stamp());
            return;
        };
        let published = self.publications.lock().expect("MCP catalog lock");
        let mut owner = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = if self.reply.is_closed()
            || session.stamp() != self.stamp
            || *owner != Some(self.stamp)
            || self.version != published.host.version
            || !published.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected.message().into())
        } else {
            let result = prepared.and_then(|prepared| action.commit(session, prepared));
            *owner = Some(session.stamp());
            result
        };
        let _ = self.reply.send(crate::protocol::tool_response(
            self.rpc_id,
            result,
            Some(session.stamp()),
        ));
    }
}
