// SPDX-License-Identifier: AGPL-3.0-only
// Route field conventions adapted from Nota DAW Team and contributors (2026).

use serde::{Deserialize, Serialize};
use serde_json::Value;
#[cfg(feature = "worker")]
use serde_json::json;

use ndms_session::{ExternalMidiDestination, MidiInputRouting};

use crate::{project_view::ProjectView, wire::Edit};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedMidiInput {
    /// Host-only identifier matched against the project manifest before IPC.
    pub project_uid: String,
    pub handle: String,
    pub name: String,
    pub availability: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedMidiOutput {
    /// Host-only identifier matched against the project manifest before IPC.
    pub project_uid: String,
    pub handle: String,
    pub name: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct MidiInputPort {
    pub(crate) channels: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) availability: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) enum MidiRouteInput {
    All(u16),
    Ports(Vec<MidiInputPort>),
}

impl From<MidiInputRouting> for MidiRouteInput {
    fn from(input: MidiInputRouting) -> Self {
        match input {
            MidiInputRouting::All(channels) => Self::All(channels),
            MidiInputRouting::Ports(ports) => Self::Ports(
                ports
                    .into_iter()
                    .map(|port| MidiInputPort {
                        channels: port.channels,
                        ..Default::default()
                    })
                    .collect(),
            ),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct ExternalMidi {
    channel: Option<u8>,
    configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) output_name: Option<String>,
}

impl ExternalMidi {
    pub(crate) fn capture(settings: &Value) -> Self {
        Self {
            channel: settings["channel"]
                .as_u64()
                .filter(|channel| *channel <= 16)
                .map(|channel| channel as u8),
            configured: settings["outputUid"]
                .as_str()
                .is_some_and(|uid| !uid.is_empty()),
            output_handle: None,
            output_name: None,
        }
    }

    pub(crate) fn share_output(&mut self, handle: String, name: String) {
        self.output_handle = Some(handle);
        self.output_name = Some(name);
    }

    #[cfg(feature = "worker")]
    fn channel(&self) -> String {
        match self.channel.unwrap_or(1) {
            0 => "keep".into(),
            channel => channel.to_string(),
        }
    }
}

pub(crate) fn capture_sources(
    track: &Value,
    track_id: u32,
    budget: &mut usize,
    track_at: impl Fn(usize) -> Option<u32>,
) -> Option<Vec<u32>> {
    let legacy = std::slice::from_ref(&track["midiFrom"]);
    let indexes = track["midiFromTracks"]
        .as_array()
        .map_or(legacy, Vec::as_slice);
    // Budget before parsing imported lists so an oversized route graph does not block scripts.
    *budget = budget.checked_sub(indexes.len().saturating_mul(11))?;
    let mut seen = std::collections::BTreeSet::new();
    Some(
        indexes
            .iter()
            .filter_map(Value::as_u64)
            .filter_map(|index| usize::try_from(index).ok())
            .filter_map(track_at)
            .filter(|source| *source != track_id && seen.insert(*source))
            .collect(),
    )
}

pub(crate) fn stage(
    project: &mut ProjectView,
    edit: &Edit,
    local_run: bool,
) -> Result<Option<(u32, ExternalMidiDestination)>, &'static str> {
    let track_id = match edit {
        Edit::SetExternalMidiRole { track_id, .. } | Edit::SetExternalMidi { track_id, .. } => {
            *track_id
        }
        _ => return Ok(None),
    };
    if !local_run || project.transport.playing {
        return Err("MIDI output role assignment requires a stopped local tool run");
    }
    let track = project
        .tracks
        .iter_mut()
        .find(|track| track.id == track_id && track.instrument_kind == 19)
        .ok_or("Track is not an External MIDI track")?;
    let destination = match edit {
        Edit::SetExternalMidiRole { role, .. } => {
            let id = project.midi_roles.assign_role(track, role)?;
            ExternalMidiDestination::Role { id }
        }
        Edit::SetExternalMidi {
            output_uid,
            channel,
            ..
        } => {
            let uid = project
                .midi_roles
                .resolve_output(output_uid, local_run && !project.transport.playing)?;
            let channel = ExternalMidiDestination::parse_channel(channel)?;
            project.midi_roles.forget_track(track_id);
            let shared_name = project.midi_roles.output_name();
            track.external_midi = ExternalMidi {
                configured: true,
                channel: Some(channel),
                output_handle: shared_name.is_some().then(|| output_uid.clone()),
                output_name: shared_name,
            };
            ExternalMidiDestination::Port {
                uid,
                name: ExternalMidiDestination::SELECTED_OUTPUT.into(),
                channel,
            }
        }
        _ => unreachable!(),
    };
    Ok(Some((track_id, destination)))
}

#[cfg(feature = "worker")]
pub(crate) fn query(
    project: &ProjectView,
    operation: &str,
    args: Value,
) -> Result<Value, &'static str> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct TrackQuery {
        track_id: u32,
    }
    if operation == "get_external_midi" {
        if !args.is_object() {
            return Err("expected a single trackId");
        }
        let TrackQuery { track_id } =
            serde_json::from_value(args).map_err(|_| "expected a single trackId")?;
        let track = project
            .tracks
            .iter()
            .find(|track| track.id == track_id && track.instrument_kind == 19)
            .ok_or("Track is not an External MIDI track")?;
        let destination = destination(project, track)?;
        let (output_uid, output_name, role) = match project.midi_roles.route_role(track)? {
            Some((_, role)) => (
                Value::Null,
                role.and_then(|row| row.get("outputName"))
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .map_or(Value::Null, |name| json!(name)),
                destination["name"].clone(),
            ),
            None => (
                destination["key"].clone(),
                destination["name"].clone(),
                Value::Null,
            ),
        };
        return Ok(json!({
            "outputUid":output_uid, "outputName":output_name, "role":role,
            "channel":destination["detail"], "availability":destination["availability"],
            "dropped":null,
        }));
    }

    if !args.is_object() {
        return Err("expected optional MIDI route filters");
    }
    let filters =
        serde_json::from_value(args).map_err(|_| "expected optional MIDI route filters")?;
    routes(project, filters)
}

#[cfg(feature = "worker")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filters {
    source: Option<String>,
    destination: Option<String>,
}

#[cfg(feature = "worker")]
fn routes(project: &ProjectView, filters: Filters) -> Result<Value, &'static str> {
    let tracks = project
        .tracks
        .iter()
        .map(|track| (track.id, track))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut budget = crate::wire::MAX_RESPONSE / 2;
    let mut rows = Vec::new();
    for track in project
        .tracks
        .iter()
        .filter(|track| track.kind == "instrument")
    {
        let sources = track
            .midi_sources
            .as_ref()
            .ok_or("MIDI source snapshot is unavailable")?;
        let (all, channels, inputs) = match &track.inputs.midi_route {
            MidiRouteInput::All(mask) => (*mask != 0, channel_label(*mask), Vec::new()),
            MidiRouteInput::Ports(ports) => (
                false,
                String::new(),
                ports
                    .iter()
                    .map(|port| {
                        let name = port
                            .name
                            .as_deref()
                            .map(|name| label(name, "Selected MIDI input"));
                        let availability = port.availability.as_deref().unwrap_or("configured");
                        json!({
                            "key":port.handle,"name":name,"detail":channel_label(port.channels),
                            "availability":availability,
                        })
                    })
                    .collect(),
            ),
        };
        if let Some(source) = filters
            .source
            .as_deref()
            .filter(|source| !source.is_empty())
            && !(all && source == "all")
            && !inputs.iter().any(|input| input["key"] == source)
            && !sources
                .iter()
                .any(|id| tracks.contains_key(id) && source == format!("track:{id}"))
        {
            continue;
        }
        let destination = if track.instrument_kind == 19 {
            destination(project, track)?
        } else {
            Value::Null
        };
        let role_output_uid = (track.instrument_kind == 19)
            .then(|| {
                project
                    .midi_roles
                    .route_role(track)
                    .ok()
                    .flatten()
                    .and_then(|(_, role)| role?.get("outputUid")?.as_str())
            })
            .flatten();
        if let Some(filter) = filters
            .destination
            .as_deref()
            .filter(|filter| !filter.is_empty())
            && destination["key"] != filter
            && role_output_uid != Some(filter)
        {
            continue;
        }
        let midi_sources = sources.iter().filter_map(|id| tracks.get(id)).map(|source| json!({
            "key":format!("track:{}", source.id),
            "name":label(&source.name, "Instrument track"),
            "detail":"","availability":if source.kind == "instrument" { "available" } else { "missing" },
        })).collect::<Vec<_>>();
        let instrument = ndms_mcp::builtin_device_name(
            ndms_session::DeviceKind::Instrument,
            track.instrument_kind,
        )
        .unwrap_or("Instrument");
        let row = json!({
            "trackId":track.id,"trackName":label(&track.name, "Instrument track"),
            "allInputs":all,"allInputsChannels":channels,"inputs":inputs,
            "midiFrom":midi_sources.first(),"midiSources":midi_sources,
            "instrument":instrument,"destination":destination,
        });
        budget = budget
            .checked_sub(row.to_string().len() + 1)
            .ok_or("MIDI route rows exceed the script size limit")?;
        rows.push(row);
    }
    Ok(Value::Array(rows))
}

#[cfg(feature = "worker")]
fn destination(
    project: &ProjectView,
    track: &crate::project_view::Track,
) -> Result<Value, &'static str> {
    let (key, name, availability) = match project.midi_roles.route_role(track)? {
        Some((id, role)) => {
            let key = id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                .then(|| format!("role:{id}"));
            let name =
                role.map(|role| label(role["name"].as_str().unwrap_or_default(), "Output role"));
            let status = role.map_or("missing", |row| {
                row["availability"]
                    .as_str()
                    .unwrap_or(if row["configured"] == true {
                        "configured"
                    } else {
                        "unbound"
                    })
            });
            (key, name, status)
        }
        None => {
            let key = track.external_midi.output_handle.clone();
            let name =
                track.external_midi.output_name.as_deref().map(|name| {
                    label(name, ndms_session::ExternalMidiDestination::SELECTED_OUTPUT)
                });
            let status = if key.is_some() {
                "available"
            } else if track.external_midi.configured {
                "configured"
            } else {
                "none"
            };
            (key, name, status)
        }
    };
    Ok(json!({
        "key": key, "name": name, "detail":track.external_midi.channel(), "availability":availability,
    }))
}

#[cfg(feature = "worker")]
fn channel_label(mask: u16) -> String {
    if mask == u16::MAX {
        String::new()
    } else {
        (1..=16)
            .filter(|channel| mask & (1 << (channel - 1)) != 0)
            .map(|channel| channel.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[cfg(feature = "worker")]
fn label<'a>(name: &'a str, fallback: &'a str) -> &'a str {
    if name.is_empty()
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
