// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_session::Stamp;
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectHistoryAction {
    Save {
        note: Option<String>,
    },
    Switch {
        version_id: String,
        discard_unsaved: bool,
    },
    Annotate {
        version_id: String,
        label: Option<String>,
        note: Option<String>,
        starred: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectVersion {
    id: String,
    parent: Option<String>,
    saved_at: Option<String>,
    label: Option<String>,
    note: Option<String>,
    starred: bool,
    current: bool,
    can_open: bool,
    changes: Option<VersionChanges>,
}

/// Public counts and known change categories from a shared history snapshot.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionChanges {
    pub first: bool,
    pub track_count: usize,
    pub tracks_added: usize,
    pub tracks_removed: usize,
    pub tracks_renamed: usize,
    pub tempo_from: Option<f64>,
    pub tempo_to: Option<f64>,
    #[serde(serialize_with = "serialize_meter")]
    pub meter_from: Option<(u32, u32)>,
    #[serde(serialize_with = "serialize_meter")]
    pub meter_to: Option<(u32, u32)>,
    pub edited: usize,
    pub sound: usize,
    pub mix: usize,
    pub new_audio: usize,
    pub other: Vec<VersionSidecar>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub enum VersionSidecar {
    #[serde(rename = "sections")]
    Sections,
    #[serde(rename = "MIDI map")]
    MidiMap,
    #[serde(rename = "modular layout")]
    ModularLayout,
    #[serde(rename = "freeze")]
    Freeze,
}

fn serialize_meter<S: serde::Serializer>(
    meter: &Option<(u32, u32)>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match meter {
        Some((numerator, denominator)) => {
            serializer.collect_str(&format_args!("{numerator}/{denominator}"))
        }
        None => serializer.serialize_none(),
    }
}

pub struct VersionMetadata<'a> {
    pub id: &'a str,
    pub parent: Option<&'a str>,
    pub saved_at: &'a str,
    pub label: Option<&'a str>,
    pub note: Option<&'a str>,
    pub starred: bool,
    pub current: bool,
    pub can_open: bool,
}

impl ProjectVersion {
    pub fn with_changes(mut self, changes: Option<VersionChanges>) -> Self {
        self.changes = changes;
        self
    }

    /// Publish only opaque identities and safe display text, never the bundle or asset paths.
    pub fn from_metadata(metadata: VersionMetadata<'_>) -> Option<Self> {
        if !is_id(metadata.id) || metadata.parent.is_some_and(|id| !is_id(id)) {
            return None;
        }
        let saved_at = metadata.saved_at;
        Some(Self {
            id: metadata.id.into(),
            parent: metadata.parent.map(str::to_owned),
            saved_at: (saved_at.len() <= 40
                && saved_at.contains('T')
                && saved_at
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || b"-:+.TZ".contains(&byte)))
            .then(|| saved_at.into()),
            label: metadata
                .label
                .filter(|value| safe_text(value))
                .map(str::to_owned),
            note: metadata
                .note
                .filter(|value| safe_text(value))
                .map(str::to_owned),
            starred: metadata.starred,
            current: metadata.current,
            can_open: metadata.can_open,
            changes: None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectHistoryView {
    pub stamp: Stamp,
    pub saved: bool,
    pub history_enabled: bool,
    /// The owner can let a save replace the open project's files.
    pub saves_in_place: bool,
    pub allow_requests: bool,
    pub allow_annotation: bool,
    pub versions: Arc<[ProjectVersion]>,
}

impl ProjectHistoryView {
    pub(crate) fn enabled(&self, name: &str) -> bool {
        match name {
            "list_versions" => true,
            // Without version recording Nota saves the project alone (HistoryTools.cs:59).
            "save_version" => {
                self.allow_requests && self.saved && (self.history_enabled || self.saves_in_place)
            }
            "switch_version" => self.allow_requests && self.versions.iter().any(|v| v.can_open),
            "annotate_version" => {
                self.allow_requests && self.allow_annotation && !self.versions.is_empty()
            }
            _ => false,
        }
    }

    pub(crate) fn result(&self, stamp: Stamp, dirty: bool) -> Result<Value, String> {
        if stamp != self.stamp {
            return Err("Project history publication is stale".into());
        }
        Ok(json!({
            "projectPath": null, "historyEnabled": self.history_enabled, "unsavedChanges": dirty,
            "versions": self.versions.as_ref(),
        }))
    }

    pub(crate) fn parse(&self, tool: &str, args: &Value) -> Result<ProjectHistoryAction, String> {
        if !self.enabled(tool) {
            return Err("History operation is unavailable".into());
        }
        let text = |name| match args[name].as_str() {
            Some(value) if !plain_text(value) => Err(format!("Invalid {name} text")),
            value => Ok(value.map(str::to_owned)),
        };
        if tool == "save_version" {
            return Ok(ProjectHistoryAction::Save {
                note: text("note")?
                    .as_deref()
                    .map(str::trim)
                    .filter(|note| !note.is_empty())
                    .map(str::to_owned),
            });
        }
        let id = args["versionId"].as_str().ok_or("Specify a version ID")?;
        let version = self
            .versions
            .iter()
            .find(|version| version.id == id)
            .ok_or("Unknown published version")?;
        match tool {
            "annotate_version" => Ok(ProjectHistoryAction::Annotate {
                version_id: id.into(),
                label: text("label")?,
                note: text("note")?,
                starred: args["starred"].as_bool(),
            }),
            "switch_version" if version.can_open => Ok(ProjectHistoryAction::Switch {
                version_id: id.into(),
                discard_unsaved: args["discardUnsavedChanges"].as_bool().unwrap_or(false),
            }),
            "switch_version" => Err("This version requires a newer project format".into()),
            _ => Err("Unknown history operation".into()),
        }
    }
}

fn is_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

/// Text that the owner can read whole in the review.
fn plain_text(value: &str) -> bool {
    value.len() <= 1024
        && !value.contains(|ch: char| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
}

/// Text to share with clients. A name or note that may hold a path stays private.
fn safe_text(value: &str) -> bool {
    plain_text(value) && !value.contains(['/', '\\', ':', '~'])
}

impl HostRequest {
    /// Finish the owner-reviewed action before changing any publication or retiring its transport.
    /// Only this operation can return a receipt with a new project stamp. A save that recorded
    /// no version has none to return.
    pub fn apply_project_history(
        self,
        stamp: Stamp,
        apply: impl FnOnce() -> Result<(Option<ProjectVersion>, Stamp), HostRequestError>,
    ) {
        if stamp != self.expected_stamp() || self.is_cancelled() {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        let HostAction::ProjectHistory(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        let (result, resulting_stamp) = match apply() {
            Ok((version, resulting_stamp)) => {
                let valid = match (action, &version) {
                    (ProjectHistoryAction::Save { .. }, None) => true,
                    (_, None) => false,
                    (ProjectHistoryAction::Save { .. }, Some(version)) => version.current,
                    (ProjectHistoryAction::Switch { version_id, .. }, Some(version)) => {
                        version.current && &version.id == version_id
                    }
                    (ProjectHistoryAction::Annotate { version_id, .. }, Some(version)) => {
                        &version.id == version_id
                    }
                };
                let result = if valid {
                    Ok(json!(version))
                } else {
                    Err(HostRequestError::Failed.message().into())
                };
                (result, resulting_stamp)
            }
            Err(error) => (Err(error.message().into()), stamp),
        };
        let _ = self.reply.send(protocol::tool_response(
            self.rpc_id,
            result,
            Some(resulting_stamp),
        ));
    }
}

pub(crate) fn is_history_tool(tool: &str) -> bool {
    matches!(
        tool,
        "list_versions" | "save_version" | "switch_version" | "annotate_version"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotation_is_not_implied_by_switch_permission() {
        let version = ProjectVersion::from_metadata(VersionMetadata {
            id: "saved",
            parent: None,
            saved_at: "2026-01-01T00:00:00Z",
            label: None,
            note: None,
            starred: false,
            current: false,
            can_open: true,
        })
        .unwrap();
        assert!(json!(version)["changes"].is_null());
        let mut view = ProjectHistoryView {
            stamp: Stamp {
                generation: 1,
                revision: 0,
            },
            saved: true,
            history_enabled: true,
            saves_in_place: false,
            allow_requests: true,
            allow_annotation: false,
            versions: vec![version].into(),
        };
        let args = json!({"versionId":"saved","label":"take"});
        assert!(view.enabled("switch_version"));
        assert!(!view.enabled("annotate_version"));
        assert!(view.parse("annotate_version", &args).is_err());
        view.allow_annotation = true;
        assert!(view.parse("annotate_version", &args).is_ok());
        // Nota keeps any text (ProjectHistory.cs:171), and reading it back still hides a path.
        let text = "Verse 1/2: ~louder";
        let args = json!({"versionId":"saved","label":text,"note":text});
        assert_eq!(
            view.parse("annotate_version", &args),
            Ok(ProjectHistoryAction::Annotate {
                version_id: "saved".into(),
                label: Some(text.into()),
                note: Some(text.into()),
                starred: None,
            })
        );
        assert!(!safe_text(text));
        let args = json!({"versionId":"saved","label":"take\u{1b}[2J"});
        assert!(view.parse("annotate_version", &args).is_err());
        view.allow_requests = false;
        assert!(view.parse("annotate_version", &args).is_err());
    }
}
