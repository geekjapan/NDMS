// SPDX-License-Identifier: AGPL-3.0-only
// Project roles adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Command, ProjectSession, SessionError, Stamp, edit::object, identity::next_id};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MidiOutputRoleEdit {
    Create {
        id: String,
        name: String,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    Rebind {
        id: String,
        uid: String,
        name: String,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "target", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExternalMidiDestination {
    None,
    Channel {
        channel: u8,
    },
    Port {
        uid: String,
        name: String,
        channel: u8,
    },
    Role {
        id: String,
    },
}

impl ExternalMidiDestination {
    pub const SELECTED_OUTPUT: &'static str = "Selected MIDI output";

    pub fn parse_channel(raw: &str) -> Result<u8, &'static str> {
        let raw = raw.trim();
        if raw.eq_ignore_ascii_case("keep") {
            return Ok(0);
        }
        raw.parse::<u8>()
            .ok()
            .filter(|channel| (1..=16).contains(channel))
            .ok_or("MIDI channel must be 1 through 16 or keep")
    }
}

pub fn external_midi_role<'a>(manifest: &'a Value, settings: &Value) -> Option<&'a Value> {
    let id = settings["roleId"].as_str().filter(|id| !id.is_empty())?;
    let mut matches = rows(manifest)
        .ok()?
        .iter()
        .filter(|role| matches_id(role, id));
    let role = matches.next()?;
    matches.next().is_none().then_some(role)
}

pub fn external_midi_route<'a>(manifest: &'a Value, settings: &'a Value) -> Option<&'a Value> {
    if settings["roleId"].as_str().is_some_and(|id| !id.is_empty()) {
        external_midi_role(manifest, settings)
    } else {
        Some(settings)
    }
}

pub(crate) fn assign(
    manifest: &mut Value,
    track: usize,
    destination: &ExternalMidiDestination,
) -> Result<(), SessionError> {
    let node = &manifest["tracks"][track];
    if node["type"] != 1 || node["instrument"]["kind"] != 19 {
        return Err(SessionError::InvalidEdit(
            "Track is not an External MIDI track",
        ));
    }
    let settings = &node["instrument"]["externalMidi"];
    let channel = settings["channel"]
        .as_u64()
        .filter(|channel| *channel <= 16)
        .unwrap_or(1);
    let (uid, name, role_id, channel) = match destination {
        ExternalMidiDestination::None => ("", "", "", channel),
        ExternalMidiDestination::Channel { channel } => {
            if *channel > 16 {
                return Err(SessionError::InvalidEdit("Invalid External MIDI channel"));
            }
            let settings = &mut manifest["tracks"][track]["instrument"]["externalMidi"];
            if settings.is_null() {
                *settings = json!({});
            }
            object(settings, "External MIDI settings")?.insert("channel".into(), json!(channel));
            return Ok(());
        }
        ExternalMidiDestination::Port { uid, name, channel } => {
            if *channel > 16 || uid.is_empty() {
                return Err(SessionError::InvalidEdit(
                    "Invalid External MIDI destination",
                ));
            }
            (uid.as_str(), name.as_str(), "", u64::from(*channel))
        }
        ExternalMidiDestination::Role { id } => {
            let role = external_midi_role(manifest, &json!({"roleId":id})).ok_or(
                SessionError::InvalidEdit("Unknown or ambiguous MIDI output role"),
            )?;
            (
                role["outputUid"].as_str().unwrap_or(""),
                role["outputName"].as_str().unwrap_or(""),
                id.as_str(),
                channel,
            )
        }
    };
    let mut updated = settings.as_object().cloned().unwrap_or_default();
    updated.extend([
        ("outputUid".into(), json!(uid)),
        ("outputName".into(), json!(name)),
        ("roleId".into(), json!(role_id)),
        ("channel".into(), json!(channel)),
    ]);
    manifest["tracks"][track]["instrument"]["externalMidi"] = Value::Object(updated);
    Ok(())
}

impl ProjectSession {
    pub fn new_midi_output_role_id(&self) -> Result<String, SessionError> {
        let roles = rows(self.document().manifest())?;
        loop {
            let id = format!("ndms-role-{}", next_id());
            if role_index(roles, &id).is_none() {
                return Ok(id);
            }
        }
    }

    /// Create an unbound role without selecting or activating an output.
    pub fn create_midi_output_role(
        &mut self,
        expected: Stamp,
        name: &str,
    ) -> Result<String, SessionError> {
        let id = self.new_midi_output_role_id()?;
        self.apply(
            expected,
            &[Command::EditMidiOutputRole {
                edit: MidiOutputRoleEdit::Create {
                    id: id.clone(),
                    name: name.into(),
                },
            }],
        )?;
        Ok(id)
    }
}

fn rows(manifest: &Value) -> Result<&[Value], SessionError> {
    match &manifest["midiOutputRoles"] {
        Value::Null => Ok(&[]),
        Value::Array(roles) => Ok(roles),
        _ => Err(SessionError::MalformedField("midiOutputRoles")),
    }
}

fn matches_id(role: &Value, id: &str) -> bool {
    role["id"]
        .as_str()
        .is_some_and(|value| value.eq_ignore_ascii_case(id))
}

fn role_index(roles: &[Value], id: &str) -> Option<usize> {
    roles.iter().position(|role| matches_id(role, id))
}

fn validate_name(roles: &[Value], name: &str, except: Option<usize>) -> Result<(), SessionError> {
    if name.is_empty()
        || name.encode_utf16().count() > 40
        || name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
    {
        return Err(SessionError::InvalidEdit(
            "MIDI output role names require 1–40 characters",
        ));
    }
    let folded = name.to_lowercase();
    if roles.iter().enumerate().any(|(index, role)| {
        Some(index) != except
            && role["name"]
                .as_str()
                .is_some_and(|name| name.to_lowercase() == folded)
    }) {
        return Err(SessionError::InvalidEdit(
            "MIDI output role name is already used",
        ));
    }
    Ok(())
}

/// Apply a typed role edit to a project manifest or a staged project projection.
pub fn apply(manifest: &mut Value, edit: &MidiOutputRoleEdit) -> Result<(), SessionError> {
    let mut roles = rows(manifest)?.to_vec();
    let index = |id| {
        let mut matches = roles
            .iter()
            .enumerate()
            .filter(|(_, role)| matches_id(role, id));
        let (index, _) = matches
            .next()
            .ok_or(SessionError::InvalidEdit("unknown MIDI output role"))?;
        if matches.next().is_some() {
            return Err(SessionError::InvalidEdit("ambiguous MIDI output role"));
        }
        Ok(index)
    };
    match edit {
        MidiOutputRoleEdit::Create { id, name } => {
            if id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return Err(SessionError::InvalidEdit(
                    "invalid MIDI output role identifier",
                ));
            }
            if roles.len() >= usize::from(u16::MAX) || role_index(&roles, id).is_some() {
                return Err(SessionError::InvalidEdit(
                    "MIDI output role limit or duplicate role",
                ));
            }
            let name = name.trim();
            validate_name(&roles, name, None)?;
            roles.push(json!({"id":id,"name":name,"outputUid":"","outputName":""}));
        }
        MidiOutputRoleEdit::Rename { id, name } => {
            let index = index(id.as_str())?;
            let name = name.trim();
            validate_name(&roles, name, Some(index))?;
            object(&mut roles[index], "MIDI output role")?.insert("name".into(), json!(name));
        }
        MidiOutputRoleEdit::Rebind { id, uid, name } => {
            let index = index(id.as_str())?;
            let role = object(&mut roles[index], "MIDI output role")?;
            role.insert("outputUid".into(), json!(uid));
            role.insert("outputName".into(), json!(name));
            for track in manifest["tracks"].as_array_mut().into_iter().flatten() {
                let instrument = &mut track["instrument"];
                if instrument["kind"] == 19
                    && instrument["externalMidi"]["roleId"]
                        .as_str()
                        .is_some_and(|role| role.eq_ignore_ascii_case(id))
                {
                    instrument["externalMidi"]["outputUid"] = json!(uid);
                    instrument["externalMidi"]["outputName"] = json!(name);
                }
            }
        }
        MidiOutputRoleEdit::Delete { id } => {
            let index = index(id.as_str())?;
            if manifest["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|track| {
                    let instrument = &track["instrument"];
                    instrument["kind"] == 19
                        && instrument["externalMidi"]["roleId"]
                            .as_str()
                            .is_some_and(|role| role.eq_ignore_ascii_case(id))
                })
            {
                return Err(SessionError::InvalidEdit(
                    "an External MIDI track still follows this role",
                ));
            }
            roles.remove(index);
        }
    }
    object(manifest, "project")?.insert("midiOutputRoles".into(), Value::Array(roles));
    Ok(())
}
