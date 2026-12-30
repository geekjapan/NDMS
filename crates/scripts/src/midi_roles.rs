// SPDX-License-Identifier: AGPL-3.0-only
// Project role conventions adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use ndms_session::{MidiOutputRoleEdit, ProjectSession, SessionError, apply_midi_output_role_edit};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{project_view::Track, wire::Edit};

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MidiRoles {
    rows: Option<Vec<Value>>,
    followers: BTreeMap<u32, String>,
    id_prefix: String,
    next_id: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    editable_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    editable_output_name: Option<String>,
    #[serde(skip)]
    native_uid: Option<String>,
}

impl MidiRoles {
    pub(crate) fn capture(session: &ProjectSession, tracks: &[Track]) -> Self {
        let manifest = session.document().manifest();
        let stamp = session.stamp();
        // An unavailable role list must not prevent an unrelated script from running.
        let mut budget = crate::wire::MAX_RESPONSE / 4;
        let saved: &[Value] = match &manifest["midiOutputRoles"] {
            Value::Array(rows) => rows,
            Value::Null => &[],
            _ => return Self::default(),
        };
        let mut rows = Vec::new();
        for row in saved {
            let (Some(id), Some(name)) = (row["id"].as_str(), row["name"].as_str()) else {
                return Self::default();
            };
            if id.len() + name.len() > budget {
                return Self::default();
            }
            let configured = !row["outputUid"].is_null() && row["outputUid"] != "";
            let role = json!({"id":id,"name":name,"configured":configured});
            let Some(remaining) = budget.checked_sub(role.to_string().len() + 1) else {
                return Self::default();
            };
            budget = remaining;
            rows.push(role);
        }
        let mut followers = BTreeMap::new();
        for (track, node) in tracks
            .iter()
            .zip(manifest["tracks"].as_array().into_iter().flatten())
        {
            if node["instrument"]["kind"] == 19
                && let Some(role) = node["instrument"]["externalMidi"]["roleId"].as_str()
                && !role.is_empty()
            {
                // Allow for JSON escaping and the numeric track key.
                let Some(remaining) = budget.checked_sub(role.len() * 6 + 16) else {
                    return Self::default();
                };
                budget = remaining;
                followers.insert(track.id, role.to_owned());
            }
        }
        Self {
            rows: Some(rows),
            followers,
            id_prefix: format!(
                "ndms-script-role-{:x}-{:x}-",
                stamp.generation, stamp.revision
            ),
            next_id: 0,
            editable_output: None,
            editable_output_name: None,
            native_uid: None,
        }
    }

    pub(crate) fn share_output(&mut self, handle: String, uid: String) {
        self.editable_output = Some(handle);
        self.native_uid = Some(uid);
    }

    pub(crate) fn set_shared_output_name(&mut self, name: String) {
        self.editable_output_name = Some(name);
    }

    pub(crate) fn output_name(&self) -> Option<String> {
        self.editable_output_name.clone()
    }

    pub(crate) fn annotate_shared_outputs(
        &mut self,
        manifest: &Value,
        outputs: &[crate::midi_routes::SharedMidiOutput],
    ) {
        let (Some(rows), Some(saved)) = (&mut self.rows, manifest["midiOutputRoles"].as_array())
        else {
            return;
        };
        for (row, source) in rows.iter_mut().zip(saved.iter()) {
            let Some(uid) = source["outputUid"].as_str().filter(|uid| !uid.is_empty()) else {
                continue;
            };
            if let Some(port) = outputs.iter().find(|port| port.project_uid == uid) {
                row["outputUid"] = json!(port.handle);
                row["outputName"] = json!(port.name);
                row["availability"] = json!("available");
            }
        }
    }

    #[cfg(feature = "worker")]
    pub(crate) fn has_output(&self) -> bool {
        self.editable_output.is_some()
    }

    pub(crate) fn resolve_output(
        &self,
        handle: &str,
        stopped_local: bool,
    ) -> Result<String, &'static str> {
        if !stopped_local || self.editable_output.as_deref() != Some(handle) {
            return Err("unknown or unapproved MIDI output for stopped local tool");
        }
        // The worker projects edits using the handle. Only the host knows the project UID.
        Ok(self.native_uid.clone().unwrap_or_else(|| handle.into()))
    }

    pub(crate) fn forget_track(&mut self, track: u32) {
        self.followers.remove(&track);
    }

    fn followed_role<'a>(&'a self, track: &Track) -> Option<&'a str> {
        (track.instrument_kind == 19)
            .then(|| self.followers.get(&track.id).map(String::as_str))
            .flatten()
    }

    pub(crate) fn assign_role(
        &mut self,
        track: &Track,
        role: &str,
    ) -> Result<String, &'static str> {
        let id = self.find(role)?;
        let row = self.by_id(&id)?;
        if row["configured"] == true && row["rebound"] != true {
            return Err("a bound MIDI output role requires the owner outside the script");
        }
        self.followers.insert(track.id, id.clone());
        Ok(id)
    }

    fn by_id(&self, id: &str) -> Result<&Value, &'static str> {
        let rows = self
            .rows
            .as_ref()
            .ok_or("MIDI output role snapshot is unavailable")?;
        let mut matches = rows.iter().filter(|row| id_matches(row, id));
        let role = matches.next().ok_or("unknown MIDI output role")?;
        if matches.next().is_some() {
            return Err("ambiguous MIDI output role");
        }
        Ok(role)
    }

    #[cfg(feature = "worker")]
    pub(crate) fn route_role(
        &self,
        track: &Track,
    ) -> Result<Option<(&str, Option<&Value>)>, &'static str> {
        self.rows
            .as_ref()
            .ok_or("MIDI output role snapshot is unavailable")?;
        Ok(self.followed_role(track).map(|id| {
            let role = self.by_id(id).ok();
            (role.and_then(|row| row["id"].as_str()).unwrap_or(id), role)
        }))
    }

    #[cfg(feature = "worker")]
    pub(crate) fn list(&self, tracks: &[Track]) -> Result<Vec<Value>, &'static str> {
        let rows = self
            .rows
            .as_ref()
            .ok_or("MIDI output role snapshot is unavailable")?;
        let mut followers = BTreeMap::<_, Vec<_>>::new();
        for track in tracks {
            if let Some(role) = self.followed_role(track) {
                followers
                    .entry(role.to_ascii_lowercase())
                    .or_default()
                    .push(&track.name);
            }
        }
        Ok(rows
            .iter()
            .filter_map(|role| {
                let id = role["id"].as_str()?;
                let used_by = followers.get(&id.to_ascii_lowercase()).map(Vec::as_slice).unwrap_or_default();
                let availability = role["availability"].as_str().unwrap_or(
                    if role["configured"] == true {
                        "configured"
                    } else {
                        "unbound"
                    },
                );
                let mut item = json!({"id":id,"name":role["name"],"availability":availability,"usedBy":used_by});
                if let Some(uid) = role
                    .get("outputUid")
                    .and_then(Value::as_str)
                    .filter(|uid| !uid.is_empty())
                {
                    item["outputUid"] = json!(uid);
                    item["outputName"] = role
                        .get("outputName")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map_or(Value::Null, |name| json!(name));
                }
                Some(item)
            })
            .collect())
    }

    #[inline(never)]
    pub(crate) fn stage(
        &mut self,
        tracks: &[Track],
        edit: &Edit,
        stopped_local: bool,
    ) -> Result<Option<(MidiOutputRoleEdit, Value)>, &'static str> {
        let (edit, reply) = match edit {
            Edit::CreateMidiOutputRole { name } => {
                let rows = self
                    .rows
                    .as_ref()
                    .ok_or("MIDI output role snapshot is unavailable")?;
                let id = loop {
                    let id = format!("{}{}", self.id_prefix, self.next_id);
                    self.next_id += 1;
                    if !rows.iter().any(|row| id_matches(row, &id))
                        && !self
                            .followers
                            .values()
                            .any(|role| role.eq_ignore_ascii_case(&id))
                    {
                        break id;
                    }
                };
                let reply = json!(id);
                (
                    MidiOutputRoleEdit::Create {
                        id,
                        name: name.clone(),
                    },
                    reply,
                )
            }
            Edit::RebindMidiOutputRole {
                role,
                output_uid,
                preview,
            } => {
                let uid = self.resolve_output(output_uid, stopped_local)?;
                let id = self.find(role)?;
                let names = tracks
                    .iter()
                    .filter(|track| {
                        self.followed_role(track)
                            .is_some_and(|role| role.eq_ignore_ascii_case(&id))
                    })
                    .map(|track| &track.name)
                    .collect::<Vec<_>>();
                let edit = MidiOutputRoleEdit::Rebind {
                    id,
                    uid,
                    name: ndms_session::ExternalMidiDestination::SELECTED_OUTPUT.into(),
                };
                if *preview {
                    return Ok(Some((edit, json!(names))));
                }
                (edit, json!(names))
            }
            Edit::RenameMidiOutputRole { role, name } => (
                MidiOutputRoleEdit::Rename {
                    id: self.find(role)?,
                    name: name.clone(),
                },
                Value::Null,
            ),
            Edit::DeleteMidiOutputRole { role } => (
                MidiOutputRoleEdit::Delete {
                    id: self.find(role)?,
                },
                Value::Null,
            ),
            _ => return Ok(None),
        };
        let tracks = match &edit {
            MidiOutputRoleEdit::Delete { id }
                if tracks
                    .iter()
                    .filter_map(|track| self.followed_role(track))
                    .any(|role| role.eq_ignore_ascii_case(id)) =>
            {
                json!([{"instrument":{"kind":19,"externalMidi":{"roleId":id}}}])
            }
            _ => json!([]),
        };
        // The same validator runs against the full manifest at commit.
        let mut projection = json!({"midiOutputRoles": self.rows.take(), "tracks": tracks});
        let applied = apply_midi_output_role_edit(&mut projection, &edit);
        self.rows = projection["midiOutputRoles"]
            .as_array_mut()
            .map(std::mem::take);
        applied.map_err(|error| match error {
            SessionError::InvalidEdit(reason) => reason,
            _ => "invalid project MIDI output roles",
        })?;
        if let MidiOutputRoleEdit::Rebind { id, .. } = &edit {
            let handle = self.editable_output.clone();
            let name = self.output_name();
            if let Some(row) = self
                .rows
                .iter_mut()
                .flatten()
                .find(|row| id_matches(row, id))
            {
                row["configured"] = json!(true);
                row["rebound"] = json!(true);
                if let (Some(handle), Some(name)) = (handle, name) {
                    row["outputUid"] = json!(handle);
                    row["outputName"] = json!(name);
                    row["availability"] = json!("available");
                }
            }
        }
        Ok(Some((edit, reply)))
    }

    fn find(&self, role: &str) -> Result<String, &'static str> {
        let rows = self
            .rows
            .as_ref()
            .ok_or("MIDI output role snapshot is unavailable")?;
        if role.is_empty() {
            return Err("invalid MIDI output role identifier");
        }
        let folded = role.to_lowercase();
        let by_name = |row: &Value| {
            row["name"]
                .as_str()
                .is_some_and(|name| name.to_lowercase() == folded)
        };
        // Nota resolves exact IDs before names. Accept a folded ID only as a fallback.
        let exact = rows.iter().any(|row| row["id"] == role);
        let use_name = !exact && rows.iter().any(by_name);
        let mut matches = rows.iter().filter(|row| {
            if exact {
                row["id"] == role
            } else if use_name {
                by_name(row)
            } else {
                id_matches(row, role)
            }
        });
        let row = matches.next().ok_or("unknown MIDI output role")?;
        if matches.next().is_some() {
            return Err("ambiguous MIDI output role");
        }
        row["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or("invalid MIDI output role identifier")
    }
}

fn id_matches(row: &Value, id: &str) -> bool {
    row["id"]
        .as_str()
        .is_some_and(|saved| saved.eq_ignore_ascii_case(id))
}
