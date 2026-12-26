// SPDX-License-Identifier: AGPL-3.0-only
// Project roles adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Command, ProjectSession, SessionError, Stamp, edit::object, identity::next_id};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum MidiOutputRoleEdit {
    Create { id: String, name: String },
    Rename { id: String, name: String },
    Delete { id: String },
}

impl ProjectSession {
    /// Create an unbound role without selecting or activating an output.
    pub fn create_midi_output_role(
        &mut self,
        expected: Stamp,
        name: &str,
    ) -> Result<String, SessionError> {
        let id = loop {
            let id = format!("ndms-role-{}", next_id());
            if role_index(rows(self.document().manifest())?, &id).is_none() {
                break id;
            }
        };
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

pub(crate) fn apply(manifest: &mut Value, edit: &MidiOutputRoleEdit) -> Result<(), SessionError> {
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
