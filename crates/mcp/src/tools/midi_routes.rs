// SPDX-License-Identifier: AGPL-3.0-only
// MCP names and routing fields follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::hash::{DefaultHasher, Hash, Hasher};

use ndms_session::{
    Command, MidiInputPort, MidiInputRouting, MidiOutputRoleEdit, ProjectSession, Stamp, TrackId,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct MidiRouteView {
    pub generation: u64,
    pub selected_input: Option<SelectedMidiInput>,
    pub allow_input_edit: bool,
    pub allow_role_edit: bool,
    pub allow_role_delete: bool,
}

#[derive(Clone, Debug)]
pub struct SelectedMidiInput {
    /// Server-side project identifier. Never serialized in an MCP payload.
    pub project_uid: String,
    pub handle: u64,
    pub available: bool,
}

impl SelectedMidiInput {
    fn handle(&self) -> String {
        format!("midi-input-{}", self.handle)
    }
}

fn view_is_current(view: &MidiRouteView, session: &ProjectSession) -> bool {
    view.generation == session.stamp().generation
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

fn label(value: &Value, fallback: &str) -> String {
    value
        .as_str()
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 120
                && !name
                    .chars()
                    .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
        })
        .unwrap_or(fallback)
        .to_owned()
}

fn track_index(session: &ProjectSession, args: &Value) -> Result<(TrackId, usize), String> {
    let id = super::track_id(args)?;
    let index = session.track_index(id).ok_or("Unknown instrument track")?;
    if session.document().manifest()["tracks"][index]["type"] != 1 {
        return Err("MIDI input requires an instrument track".into());
    }
    Ok((id, index))
}

fn primary_channel(mask: u16) -> u32 {
    if mask == 0 || mask == u16::MAX {
        0
    } else {
        mask.trailing_zeros() + 1
    }
}

fn channels(mask: u16) -> Vec<u8> {
    (1..=16)
        .filter(|channel| mask & (1 << (channel - 1)) != 0)
        .collect()
}

fn channel_label(mask: u16) -> String {
    if mask == u16::MAX {
        String::new()
    } else {
        channels(mask)
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

struct PortView {
    handle: Option<String>,
    name: Option<&'static str>,
    available: bool,
}

fn port_view(view: &MidiRouteView, uid: &str) -> PortView {
    if let Some(port) = view
        .selected_input
        .as_ref()
        .filter(|port| port.project_uid == uid)
    {
        return PortView {
            handle: Some(port.handle()),
            name: Some("Selected MIDI input"),
            available: port.available,
        };
    }
    PortView {
        handle: None,
        name: None,
        available: false,
    }
}

fn input(view: &MidiRouteView, track: &Value) -> Value {
    match MidiInputRouting::from_track(track) {
        MidiInputRouting::All(mask) => {
            json!({"uid":null,"channel":primary_channel(mask),"connected":true,"inputs":[]})
        }
        MidiInputRouting::Ports(ports) => {
            let first = ports.first().map(|port| port_view(view, &port.uid));
            let inputs = ports.iter().map(|port| {
                let public = port_view(view, &port.uid);
                json!({"uid":public.handle,"name":public.name,"channels":channels(port.channels),
                    "availability":if public.available { "available" } else { "missing" }})
            }).collect::<Vec<_>>();
            json!({
                "uid":first.as_ref().and_then(|port| port.handle.as_deref()),
                "channel":ports.first().map_or(0, |port| primary_channel(port.channels)),
                "connected":first.is_some_and(|port| port.available),
                "inputs":inputs,
            })
        }
    }
}

fn channel_name(external: &Value) -> String {
    match external["channel"].as_u64() {
        Some(0) => "keep".into(),
        Some(channel @ 1..=16) => channel.to_string(),
        _ => "1".into(),
    }
}

fn role_index(manifest: &Value, external: &Value) -> Option<usize> {
    let id = external["roleId"].as_str().filter(|id| !id.is_empty())?;
    rows(&manifest["midiOutputRoles"]).iter().position(|role| {
        role["id"]
            .as_str()
            .is_some_and(|key| key.eq_ignore_ascii_case(id))
    })
}

fn has_configured_uid(external: &Value) -> bool {
    external["outputUid"]
        .as_str()
        .is_some_and(|uid| !uid.is_empty())
}

fn external_status(manifest: &Value, external: &Value) -> &'static str {
    if let Some(index) = role_index(manifest, external) {
        if has_configured_uid(&manifest["midiOutputRoles"][index]) {
            "missing"
        } else {
            "unbound"
        }
    } else if has_configured_uid(external)
        || external["roleId"]
            .as_str()
            .is_some_and(|role| !role.is_empty())
    {
        "missing"
    } else {
        "none"
    }
}

fn role_handle(generation: u64, id: &str) -> String {
    let mut scope = DefaultHasher::new();
    (generation, id).hash(&mut scope);
    format!("midi-output-role-{:016x}", scope.finish())
}

fn external_view(manifest: &Value, track: &Value) -> Result<Value, String> {
    if track["instrument"]["kind"] != 19 {
        return Err("Track is not an External MIDI track".into());
    }
    let external = &track["instrument"]["externalMidi"];
    let role = role_index(manifest, external)
        .map(|i| label(&manifest["midiOutputRoles"][i]["name"], "Output role"));
    Ok(
        json!({"outputUid":null,"outputName":null,"role":role,"channel":channel_name(external),
        "availability":external_status(manifest, external),"dropped":null}),
    )
}

fn output_roles(manifest: &Value, generation: u64) -> Value {
    json!(
        rows(&manifest["midiOutputRoles"])
            .iter()
            .enumerate()
            .map(|(index, role)| {
                let followers = rows(&manifest["tracks"])
                    .iter()
                    .filter(|track| {
                        track["type"] == 1
                            && track["instrument"]["kind"] == 19
                            && role_index(manifest, &track["instrument"]["externalMidi"])
                                == Some(index)
                    })
                    .map(|track| label(&track["name"], "Instrument track"))
                    .collect::<Vec<_>>();
                let handle = role["id"].as_str().map(|id| role_handle(generation, id));
                json!({"id":handle,"name":label(&role["name"],"Output role"),
            "outputUid":null,"outputName":null,
            "availability":if has_configured_uid(role) { "missing" } else { "unbound" },
            "usedBy":followers})
            })
            .collect::<Vec<_>>()
    )
}

fn routes(session: &ProjectSession, view: &MidiRouteView, args: &Value) -> Value {
    let manifest = session.document().manifest();
    let tracks = rows(&manifest["tracks"]);
    let mut result = Vec::new();
    for (index, track) in tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track["type"] == 1)
    {
        let Some(track_id) = session.track_id(index) else {
            continue;
        };
        let (all, mask, inputs) = match MidiInputRouting::from_track(track) {
            MidiInputRouting::All(mask) => (true, mask, Vec::new()),
            MidiInputRouting::Ports(ports) => (false, 0, ports.iter().map(|port| {
                let public = port_view(view, &port.uid);
                json!({"key":public.handle,"name":public.name,"detail":channel_label(port.channels),
                    "availability":if public.available { "available" } else { "missing" }})
            }).collect()),
        };
        let legacy = [track["midiFrom"].clone()];
        let sources = track["midiFromTracks"]
            .as_array()
            .map_or(&legacy[..], Vec::as_slice);
        let mut midi_sources = Vec::new();
        for source in sources
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|source| usize::try_from(source).ok())
            .filter(|source| *source != index)
        {
            let Some(id) = session.track_id(source) else {
                continue;
            };
            let key = format!("track:{}", json!(id));
            if !midi_sources.iter().any(|prior: &Value| prior["key"] == key) {
                midi_sources.push(json!({"key":key,"name":label(&tracks[source]["name"],"Instrument track"),
                    "detail":"","availability":if tracks[source]["type"] == 1 { "available" } else { "missing" }}));
            }
        }
        if let Some(source) = args["source"].as_str()
            && !inputs.iter().any(|input| input["key"] == source)
            && !midi_sources.iter().any(|input| input["key"] == source)
            && !(all
                && mask != 0
                && view
                    .selected_input
                    .as_ref()
                    .is_some_and(|port| port.handle() == source))
        {
            continue;
        }
        let external = &track["instrument"]["externalMidi"];
        let destination = if track["instrument"]["kind"] == 19 {
            let role = role_index(manifest, external);
            let availability = external_status(manifest, external);
            (availability != "none").then(|| json!({
                "key":role.and_then(|index| manifest["midiOutputRoles"][index]["id"].as_str())
                    .map(|id| format!("role:{}", role_handle(view.generation, id))), "name":role.map(|i| label(&manifest["midiOutputRoles"][i]["name"], "Output role")),
                "detail":channel_name(external), "availability":availability,
            }))
        } else {
            None
        };
        if let Some(filter) = args["destination"].as_str()
            && !destination
                .as_ref()
                .is_some_and(|value| value["key"] == filter)
        {
            continue;
        }
        let instrument = match track["instrument"]["kind"].as_i64() {
            Some(19) => "External MIDI",
            Some(kind) => i32::try_from(kind)
                .ok()
                .and_then(|kind| {
                    super::device::name_for(ndms_session::DeviceKind::Instrument, kind)
                })
                .unwrap_or("Instrument"),
            None => "Instrument",
        };
        result.push(
            json!({"trackId":track_id,"trackName":label(&track["name"],"Instrument track"),
            "allInputs":all,"allInputsChannels":if all {channel_label(mask)} else {String::new()},
            "inputs":inputs, "midiFrom":midi_sources.first(),"midiSources":midi_sources,
            "instrument":instrument, "destination":destination}),
        );
    }
    json!(result)
}

pub(crate) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    view: Option<&MidiRouteView>,
) -> Result<Value, String> {
    let view = view
        .filter(|view| view_is_current(view, session))
        .ok_or("MIDI route sharing is disabled")?;
    let manifest = session.document().manifest();
    match name {
        "get_track_midi_input" => {
            let mut result = input(view, &manifest["tracks"][track_index(session, args)?.1]);
            result["selectedInput"] = view.selected_input.as_ref().map_or(Value::Null, |port| {
                json!({"uid":port.handle(),"name":"Selected MIDI input","available":port.available})
            });
            Ok(result)
        }
        "get_external_midi" => {
            external_view(manifest, &manifest["tracks"][track_index(session, args)?.1])
        }
        "get_midi_routes" => Ok(routes(session, view, args)),
        "list_midi_output_roles" => Ok(output_roles(manifest, view.generation)),
        _ => Err("Unknown MIDI routing tool".into()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestPort {
    uid: String,
    channels: Vec<u8>,
}

fn requested_input(args: &Value, view: &MidiRouteView) -> Result<MidiInputRouting, String> {
    let resolve = |handle: &str, channels| {
        let selected = view
            .selected_input
            .as_ref()
            .filter(|port| port.handle() == handle)
            .ok_or("Unknown or unapproved MIDI input")?;
        Ok::<_, String>(MidiInputPort {
            uid: selected.project_uid.clone(),
            channels,
        })
    };
    if !args["inputs"].is_null() {
        if !args["uid"].is_null()
            || (!args["channel"].is_null() && args["channel"].as_u64() != Some(0))
        {
            return Err("Use uid and channel or inputs".into());
        }
        let ports: Vec<RequestPort> = serde_json::from_value(args["inputs"].clone())
            .map_err(|_| "Invalid MIDI input list")?;
        if ports.is_empty() {
            return Ok(MidiInputRouting::All(u16::MAX));
        }
        if ports.len() > 16 {
            return Err("Too many MIDI inputs".into());
        }
        let mut selected = Vec::new();
        for port in ports {
            if port.channels.is_empty()
                || port.channels.len() > 16
                || port.channels.iter().any(|ch| !(1..=16).contains(ch))
            {
                return Err("MIDI channels must be between 1 and 16".into());
            }
            let mask = port
                .channels
                .iter()
                .fold(0, |mask, channel| mask | (1 << (channel - 1)));
            selected.push(resolve(&port.uid, mask)?);
        }
        return Ok(MidiInputRouting::Ports(selected));
    }
    let mask = if args["channel"].is_null() || args["channel"].as_u64() == Some(0) {
        u16::MAX
    } else if let Some(channel @ 1..=16) = args["channel"].as_u64() {
        1 << (channel - 1)
    } else {
        return Err("MIDI channel must be 0 through 16".into());
    };
    if let Some(handle) = args["uid"].as_str() {
        Ok(MidiInputRouting::Ports(vec![resolve(handle, mask)?]))
    } else {
        Ok(MidiInputRouting::All(mask))
    }
}

pub(crate) fn edit(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    view: Option<&MidiRouteView>,
) -> Result<Value, String> {
    let view = view
        .filter(|view| view.allow_input_edit && view_is_current(view, session))
        .ok_or("MIDI input editing is disabled")?;
    let track = track_index(session, args)?.0;
    let input = requested_input(args, view)?;
    session
        .apply(stamp, &[Command::SetTrackMidiInput { track, input }])
        .map_err(|_| "MIDI input edit was rejected".to_owned())?;
    Ok(Value::Null)
}

pub(crate) fn edit_role(
    tool: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    view: Option<&MidiRouteView>,
) -> Result<Value, String> {
    let view = view
        .filter(|view| view_is_current(view, session))
        .ok_or("MIDI output role editing is disabled")?;
    if !view.allow_role_edit || (tool == "delete_midi_output_role" && !view.allow_role_delete) {
        return Err("MIDI output role editing is disabled".into());
    }
    if tool == "create_midi_output_role" {
        if !args["outputUid"].is_null() {
            return Err(
                "Only unbound roles can be created without a desktop output adapter".into(),
            );
        }
        let id = session
            .create_midi_output_role(stamp, args["name"].as_str().ok_or("Invalid role name")?)
            .map_err(role_error)?;
        return Ok(json!(role_handle(view.generation, &id)));
    }
    let manifest = session.document().manifest();
    let key = args["role"]
        .as_str()
        .filter(|key| !key.is_empty() && key.len() <= 160)
        .ok_or("Invalid role identifier")?;
    let folded = key.to_lowercase();
    let mut matches = rows(&manifest["midiOutputRoles"])
        .iter()
        .filter_map(|role| {
            let id = role["id"].as_str()?;
            let matched = if key.starts_with("midi-output-role-") {
                role_handle(view.generation, id) == key
            } else {
                role["name"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase() == folded)
            };
            matched.then_some(id)
        });
    let id = matches.next().ok_or("Unknown MIDI output role")?.to_owned();
    if matches.next().is_some() {
        return Err("Ambiguous MIDI output role".into());
    }
    let edit = match tool {
        "rename_midi_output_role" => MidiOutputRoleEdit::Rename {
            id,
            name: args["name"].as_str().ok_or("Invalid role name")?.into(),
        },
        "delete_midi_output_role" => MidiOutputRoleEdit::Delete { id },
        _ => return Err("Unknown MIDI output role tool".into()),
    };
    session
        .apply(stamp, &[Command::EditMidiOutputRole { edit }])
        .map_err(role_error)?;
    Ok(Value::Null)
}

fn role_error(error: ndms_session::SessionError) -> String {
    match error {
        ndms_session::SessionError::InvalidEdit(reason) => reason.into(),
        _ => "MIDI output role edit was rejected".into(),
    }
}
