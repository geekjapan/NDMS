// SPDX-License-Identifier: AGPL-3.0-only
// Section tool conventions adapted from Nota DAW Team and contributors (2026).

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, Section, SessionError};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};

use crate::arrangement::EditResult;
use crate::wire::{Edit, MAX_BATCH_ITEMS};

const MAX_SECTIONS: usize = 1024;
const MAX_SECTION_NAME_BYTES: usize = 32 * 1024;
const SNAPSHOT_LIMIT: &str = "sections exceed the script snapshot limit";

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Sections(Option<Vec<StoredSection>>);

#[derive(Clone, Deserialize, Serialize)]
struct StoredSection {
    start: Option<f64>,
    length: Option<f64>,
    name: Option<String>,
}

impl StoredSection {
    fn display_name(&self, index: usize) -> (String, bool) {
        match self.name.as_deref().filter(|name| !name.trim().is_empty()) {
            Some(name) => (name.to_owned(), false),
            None => (format!("Section {}", index + 1), true),
        }
    }
}

pub fn listener_sections(document: &ProjectDocument) -> Result<Vec<Section>, &'static str> {
    let mut sections = Sections::capture(&document.manifest()["sections"])
        .0
        .ok_or(SNAPSHOT_LIMIT)?;
    sections.retain(|row| row.length.is_some_and(|length| length > 0.0));
    sections.sort_by(|a, b| {
        a.start
            .unwrap_or(0.0)
            .max(0.0)
            .total_cmp(&b.start.unwrap_or(0.0).max(0.0))
    });
    Ok(sections
        .into_iter()
        .enumerate()
        .map(|(index, row)| {
            let (name, automatic) = row.display_name(index);
            Section {
                start_beat: row.start.unwrap_or(0.0).max(0.0),
                length_beats: row.length.unwrap_or(0.0),
                name,
                automatic,
            }
        })
        .collect())
}

impl Default for Sections {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl Sections {
    pub(crate) fn capture(value: &Value) -> Self {
        let rows = value.as_array().map_or(&[][..], Vec::as_slice);
        let mut remaining = MAX_SECTION_NAME_BYTES;
        if rows.len() > MAX_SECTIONS {
            return Self(None);
        }
        let mut sections = Vec::with_capacity(rows.len());
        for row in rows {
            let name = row["name"].as_str();
            let Some(next) = remaining.checked_sub(name.map_or(0, str::len)) else {
                return Self(None);
            };
            remaining = next;
            sections.push(StoredSection {
                start: row["start"].as_f64(),
                length: row["length"].as_f64(),
                name: name.map(str::to_owned),
            });
        }
        Self(Some(sections))
    }

    pub(crate) fn list(&self) -> Result<Value, &'static str> {
        let mut rows = self
            .0
            .as_ref()
            .ok_or(SNAPSHOT_LIMIT)?
            .iter()
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| a.start.unwrap_or(0.).total_cmp(&b.start.unwrap_or(0.)));
        Ok(Value::Array(
            rows.into_iter()
                .enumerate()
                .map(|(index, row)| {
                    let (name, automatic) = row.display_name(index);
                    json!({"startBeat": row.start, "lengthBeats": row.length,
                        "name": name, "automatic": automatic})
                })
                .collect(),
        ))
    }

    pub(crate) fn stage(
        &mut self,
        edit: &Edit,
    ) -> Result<Option<(EditResult, bool)>, &'static str> {
        let command = match edit {
            Edit::SetSections { sections } => Command::SetSections {
                sections: sections.iter().cloned().map(Section::from).collect(),
            },
            Edit::MoveSection { index, to_boundary } => Command::MoveSectionWithContent {
                index: *index,
                to_boundary: *to_boundary,
            },
            Edit::DuplicateSectionWithContent { index } => {
                Command::DuplicateSectionWithContent { index: *index }
            }
            Edit::DeleteSectionWithContent { index } => {
                Command::DeleteSectionWithContent { index: *index }
            }
            _ => return Ok(None),
        };
        let remaps_content = !matches!(command, Command::SetSections { .. });
        if remaps_content && self.0.is_none() {
            return Err(SNAPSHOT_LIMIT);
        }
        // The worker projects only section rows. The owner previews the complete edit against
        // the stamped session, including clip, automation and take validation.
        let base = ProjectDocument::new();
        let mut manifest = base.manifest().clone();
        manifest["sections"] = json!(self.0);
        let document = base
            .with_manifest(manifest)
            .map_err(|_| "section snapshot is invalid")?;
        let mut session = ProjectSession::new(document);
        session
            .apply(session.stamp(), &[command])
            .map_err(|error| match error {
                SessionError::InvalidEdit(reason) => reason,
                _ => "section edit failed validation",
            })?;
        let next = Self::capture(&session.document().manifest()["sections"]);
        let reply = next.list()?;
        *self = next;
        Ok(Some((EditResult::Value(reply), remaps_content)))
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SectionInput {
    start_beat: f64,
    length_beats: f64,
    name: String,
    #[serde(default)]
    automatic: bool,
}

impl From<SectionInput> for Section {
    fn from(entry: SectionInput) -> Self {
        Self {
            start_beat: entry.start_beat,
            length_beats: entry.length_beats,
            name: entry.name,
            automatic: entry.automatic,
        }
    }
}

pub(crate) fn section_arguments<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<SectionInput>, D::Error> {
    let sections = Vec::<SectionInput>::deserialize(deserializer)?;
    if sections.len() > MAX_BATCH_ITEMS {
        return Err(de::Error::custom("too many sections"));
    }
    Ok(sections)
}
