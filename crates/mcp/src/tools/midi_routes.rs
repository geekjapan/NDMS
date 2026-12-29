// SPDX-License-Identifier: AGPL-3.0-only
// MCP names and routing fields follow Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use ndms_session::{
    Command, ExternalMidiDestination, MidiInputPort, MidiInputRouting, MidiOutputRoleEdit,
    ProjectSession, Stamp, TrackId, external_midi_role, external_midi_route,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub struct MidiRouteView {
    pub generation: u64,
    pub selected_inputs: Vec<SelectedMidiInput>,
    pub selected_outputs: Vec<SelectedMidiOutput>,
    pub allow_input_edit: bool,
    pub allow_role_edit: bool,
    pub allow_role_delete: bool,
}

#[derive(Clone, Debug)]
pub struct SelectedMidiInput {
    /// Server-side project identifier. Never serialized in an MCP payload.
    pub project_uid: String,
    pub handle: u64,
    pub name: String,
    pub availability: MidiInputAvailability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MidiInputAvailability {
    Available,
    OverLimit,
    Missing,
    Ambiguous,
}

/// Use the same display rules for explicitly shared routes and activity.
pub fn midi_input_name(name: &str) -> &str {
    port_label(name, "Selected MIDI input")
}

impl SelectedMidiInput {
    fn name(&self) -> &str {
        midi_input_name(&self.name)
    }

    fn handle(&self) -> String {
        format!("midi-input-{}", self.handle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScriptMidiAccess {
    #[default]
    None,
    List,
    /// Keep the owner’s read grant while transport or a modal prevents edits.
    Suspended,
    Edit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedMidiOutput {
    /// Stable host identifier kept inside the project and host.
    pub project_uid: String,
    pub handle: u64,
    pub name: String,
    pub allow_edit: bool,
}

impl SelectedMidiOutput {
    fn name(&self) -> &str {
        port_label(&self.name, OUTPUT_NAME)
    }

    // Local scripts have a separate grant that never includes hardware names.
    pub(crate) fn listing(&self) -> Value {
        json!([{"uid":self.handle(),"name":OUTPUT_NAME}])
    }

    pub(crate) fn handle(&self) -> String {
        format!("midi-output-{}", self.handle)
    }
}

const OUTPUT_NAME: &str = ExternalMidiDestination::SELECTED_OUTPUT;

fn view_is_current(view: &MidiRouteView, session: &ProjectSession) -> bool {
    view.generation == session.stamp().generation
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

fn label(value: &Value, fallback: &str) -> String {
    port_label(value.as_str().unwrap_or_default(), fallback).to_owned()
}

fn port_label<'a>(name: &'a str, fallback: &'a str) -> &'a str {
    if name.trim().is_empty()
        || name.len() > 120
        || name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
    {
        fallback
    } else {
        name
    }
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

struct PortView<'a> {
    handle: Option<String>,
    name: Option<&'a str>,
    availability: MidiInputAvailability,
}

fn port_view<'a>(view: &'a MidiRouteView, uid: &str) -> PortView<'a> {
    if let Some(port) = view
        .selected_inputs
        .iter()
        .find(|port| port.project_uid == uid)
    {
        return PortView {
            handle: Some(port.handle()),
            name: Some(port.name()),
            availability: port.availability,
        };
    }
    PortView {
        handle: None,
        name: None,
        availability: MidiInputAvailability::Missing,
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
                    "availability":public.availability})
            }).collect::<Vec<_>>();
            json!({
                "uid":first.as_ref().and_then(|port| port.handle.as_deref()),
                "channel":ports.first().map_or(0, |port| primary_channel(port.channels)),
                "connected":first.is_some_and(|port| port.availability == MidiInputAvailability::Available),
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

fn visible_output<'a>(
    view: &'a MidiRouteView,
    destination: &Value,
) -> Option<&'a SelectedMidiOutput> {
    view.selected_outputs
        .iter()
        .find(|port| destination["outputUid"].as_str() == Some(&port.project_uid))
}

fn bound_output_status(
    view: &MidiRouteView,
    destination: &Value,
    empty: &'static str,
) -> &'static str {
    if visible_output(view, destination).is_some() {
        "available"
    } else if destination["outputUid"]
        .as_str()
        .is_some_and(|uid| !uid.is_empty())
    {
        "missing"
    } else {
        empty
    }
}

fn external_status(view: &MidiRouteView, manifest: &Value, external: &Value) -> &'static str {
    if external["roleId"].as_str().is_some_and(|id| !id.is_empty()) {
        external_midi_role(manifest, external)
            .map_or("missing", |role| bound_output_status(view, role, "unbound"))
    } else {
        bound_output_status(view, external, "none")
    }
}

fn role_handle(generation: u64, id: &str) -> String {
    let mut scope = DefaultHasher::new();
    (generation, id).hash(&mut scope);
    format!("midi-output-role-{:016x}", scope.finish())
}

fn external_view(
    view: &MidiRouteView,
    manifest: &Value,
    track: &Value,
    dropped: u64,
) -> Result<Value, String> {
    if track["instrument"]["kind"] != 19 {
        return Err("Track is not an External MIDI track".into());
    }
    let settings = &track["instrument"]["externalMidi"];
    let role = external_midi_role(manifest, settings);
    let port =
        external_midi_route(manifest, settings).and_then(|route| visible_output(view, route));
    let availability = external_status(view, manifest, settings);
    Ok(json!({
        "outputUid":port.filter(|_| role.is_none()).map(SelectedMidiOutput::handle),
        "outputName":port.map(SelectedMidiOutput::name),
        "role":role.map(|role| label(&role["name"], "Output role")),
        "channel":channel_name(settings),
        "availability":availability,
        // What an output lost stays private with the output.
        "dropped":(availability != "missing").then_some(dropped),
    }))
}

fn followers(manifest: &Value, role: &Value) -> Vec<String> {
    rows(&manifest["tracks"])
        .iter()
        .filter(|track| {
            track["type"] == 1
                && track["instrument"]["kind"] == 19
                && external_midi_role(manifest, &track["instrument"]["externalMidi"])
                    .is_some_and(|target| std::ptr::eq(target, role))
        })
        .map(|track| label(&track["name"], "Instrument track"))
        .collect()
}

fn output_roles(manifest: &Value, view: &MidiRouteView) -> Value {
    json!(
        rows(&manifest["midiOutputRoles"])
            .iter()
            .map(|role| {
                let handle = role["id"]
                    .as_str()
                    .map(|id| role_handle(view.generation, id));
                let port = visible_output(view, role);
                json!({"id":handle,"name":label(&role["name"],"Output role"),
            "outputUid":port.map(SelectedMidiOutput::handle),"outputName":port.map(SelectedMidiOutput::name),
            "availability":bound_output_status(view, role, "unbound"),
            "usedBy":followers(manifest, role)})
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
            MidiInputRouting::All(mask) => (mask != 0, mask, Vec::new()),
            MidiInputRouting::Ports(ports) => (false, 0, ports.iter().map(|port| {
                let public = port_view(view, &port.uid);
                json!({"key":public.handle,"name":public.name,"detail":channel_label(port.channels),
                    "availability":public.availability})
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
        if let Some(source) = args["source"].as_str().filter(|source| !source.is_empty())
            && !inputs.iter().any(|input| input["key"] == source)
            && !midi_sources.iter().any(|input| input["key"] == source)
            && !(all && source == "all")
        {
            continue;
        }
        let external = &track["instrument"]["externalMidi"];
        let port =
            external_midi_route(manifest, external).and_then(|route| visible_output(view, route));
        let destination = if track["instrument"]["kind"] == 19 {
            let role = external_midi_role(manifest, external);
            Some(match external_status(view, manifest, external) {
                "none" => json!({
                    "key":"","name":"","detail":channel_name(external),"availability":"unbound",
                }),
                availability => json!({
                    "key":role.and_then(|role| role["id"].as_str())
                        .map(|id| format!("role:{}", role_handle(view.generation, id)))
                        .or_else(|| port.map(SelectedMidiOutput::handle)),
                    "name":role.map(|role| label(&role["name"], "Output role"))
                        .or_else(|| port.map(|port| port.name().to_owned())),
                    "detail":channel_name(external), "availability":availability,
                }),
            })
        } else {
            None
        };
        if let Some(filter) = args["destination"]
            .as_str()
            .filter(|filter| !filter.is_empty())
            && !destination
                .as_ref()
                .is_some_and(|value| value["key"] == filter)
            && !(destination.is_some() && port.is_some_and(|port| port.handle() == filter))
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
    dropped: &BTreeMap<TrackId, u64>,
) -> Result<Value, String> {
    let view = view
        .filter(|view| view_is_current(view, session))
        .ok_or("MIDI route sharing is disabled")?;
    let manifest = session.document().manifest();
    match name {
        "get_track_midi_input" => {
            let mut result = input(view, &manifest["tracks"][track_index(session, args)?.1]);
            let selected = view
                .selected_inputs
                .iter()
                .map(|port| {
                    json!({"uid":port.handle(),"name":port.name(),
                        "available":port.availability == MidiInputAvailability::Available,
                        "availability":port.availability})
                })
                .collect::<Vec<_>>();
            result["selectedInput"] = selected.first().cloned().unwrap_or(Value::Null);
            result["selectedInputs"] = json!(selected);
            Ok(result)
        }
        "get_external_midi" => {
            let (track, index) = track_index(session, args)?;
            let dropped = dropped.get(&track).copied().unwrap_or(0);
            external_view(view, manifest, &manifest["tracks"][index], dropped)
        }
        "get_midi_routes" => Ok(routes(session, view, args)),
        "list_midi_output_roles" => Ok(output_roles(manifest, view)),
        "list_midi_outputs" if !view.selected_outputs.is_empty() => Ok(json!(
            view.selected_outputs
                .iter()
                .map(|port| { json!({"uid":port.handle(),"name":port.name()}) })
                .collect::<Vec<_>>()
        )),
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
            .selected_inputs
            .iter()
            .find(|port| port.handle() == handle)
            .filter(|port| {
                matches!(
                    port.availability,
                    MidiInputAvailability::Available | MidiInputAvailability::OverLimit
                )
            })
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
        let id = session.new_midi_output_role_id().map_err(role_error)?;
        let mut commands = vec![Command::EditMidiOutputRole {
            edit: MidiOutputRoleEdit::Create {
                id: id.clone(),
                name: args["name"].as_str().ok_or("Invalid role name")?.into(),
            },
        }];
        // Binding needs the owner's permission for that output, like a rebind.
        if args["outputUid"]
            .as_str()
            .is_some_and(|uid| !uid.is_empty())
        {
            let selected = editable_output(view, args)?;
            commands.push(Command::EditMidiOutputRole {
                edit: MidiOutputRoleEdit::Rebind {
                    id: id.clone(),
                    uid: selected.project_uid.clone(),
                    name: selected.name().into(),
                },
            });
        }
        session.apply(stamp, &commands).map_err(role_error)?;
        return Ok(json!(role_handle(view.generation, &id)));
    }
    let manifest = session.document().manifest();
    let role = find_role(manifest, view, args)?;
    let id = role["id"].as_str().unwrap().to_owned();
    if tool == "delete_midi_output_role" {
        let followers = followers(manifest, role);
        if !followers.is_empty() {
            return Err(format!(
                "External MIDI tracks still follow this role: {}",
                followers.join(", ")
            ));
        }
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

fn find_role<'a>(
    manifest: &'a Value,
    view: &MidiRouteView,
    args: &Value,
) -> Result<&'a Value, String> {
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
            matched.then_some(role)
        });
    let role = matches.next().ok_or("Unknown MIDI output role")?;
    if matches.next().is_some() {
        return Err("Ambiguous MIDI output role".into());
    }
    Ok(role)
}

pub(crate) fn edit_output(
    tool: &str,
    args: &Value,
    session: &mut ProjectSession,
    view: Option<&MidiRouteView>,
) -> Result<Value, String> {
    let view = view
        .filter(|view| {
            view_is_current(view, session)
                && view.selected_outputs.iter().any(|port| port.allow_edit)
        })
        .ok_or("MIDI output editing is disabled")?;
    // An empty uid clears the destination, as in the original.
    let port = || match args["outputUid"].as_str() {
        Some("") => Ok((String::new(), String::new())),
        _ => editable_output(view, args).map(|port| (port.project_uid.clone(), port.name().into())),
    };
    let manifest = session.document().manifest();
    let mut response = Value::Null;
    let commands = match tool {
        "rebind_midi_output_role" => {
            let role = find_role(manifest, view, args)?;
            let (uid, name) = port()?;
            response = json!(followers(manifest, role));
            if args["preview"] == true {
                return Ok(response);
            }
            vec![Command::EditMidiOutputRole {
                edit: MidiOutputRoleEdit::Rebind {
                    id: role["id"].as_str().unwrap().into(),
                    uid,
                    name,
                },
            }]
        }
        "set_external_midi" => {
            let (uid, name) = port()?;
            let channel =
                ExternalMidiDestination::parse_channel(args["channel"].as_str().unwrap_or("1"))?;
            let track = track_index(session, args)?.0;
            let destinations = if uid.is_empty() {
                vec![
                    ExternalMidiDestination::None,
                    ExternalMidiDestination::Channel { channel },
                ]
            } else {
                vec![ExternalMidiDestination::Port { uid, name, channel }]
            };
            destinations
                .into_iter()
                .map(|destination| Command::SetExternalMidi { track, destination })
                .collect()
        }
        "set_external_midi_role" => {
            let role = find_role(manifest, view, args)?;
            if bound_output_status(view, role, "unbound") == "missing"
                || visible_output(view, role).is_some_and(|port| !port.allow_edit)
            {
                return Err("MIDI output role is bound to an unapproved port".into());
            }
            vec![Command::SetExternalMidi {
                track: track_index(session, args)?.0,
                destination: ExternalMidiDestination::Role {
                    id: role["id"].as_str().unwrap().into(),
                },
            }]
        }
        _ => return Err("Unknown MIDI output tool".into()),
    };
    session
        .apply(session.stamp(), &commands)
        .map_err(role_error)?;
    Ok(response)
}

fn editable_output<'a>(
    view: &'a MidiRouteView,
    args: &Value,
) -> Result<&'a SelectedMidiOutput, String> {
    view.selected_outputs
        .iter()
        .find(|port| port.allow_edit && args["outputUid"] == port.handle())
        .ok_or_else(|| "Unknown or unapproved MIDI output".into())
}

fn role_error(error: ndms_session::SessionError) -> String {
    match error {
        ndms_session::SessionError::InvalidEdit(reason) => reason.into(),
        _ => "MIDI output role edit was rejected".into(),
    }
}
