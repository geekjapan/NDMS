// SPDX-License-Identifier: AGPL-3.0-only
// Nota ea4778c2 keeps one pending draft beside each project script.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::Arc;

use ndms_custom::ProgramDigest;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use crate::program_authoring::{SCRIPT_LIMIT, script_rows, unique_row};
use crate::{History, ProjectSession, ScriptAssetKind, SessionError, Snapshot, Stamp};

/// A proposed source that waits beside a project script until its owner decides.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScriptDraft {
    pub id: String,
    pub kind: ScriptAssetKind,
    pub name: String,
    pub source: String,
    pub by: String,
    pub request: String,
    /// The script does not exist yet. An empty item holds the draft in the saved project.
    pub new: bool,
}

/// Read the drafts that a project holds. Rows that Nota could not have written are left alone.
pub fn script_drafts(document: &ProjectDocument) -> Vec<ScriptDraft> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    document.manifest()["scripting"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let draft = &row["draft"];
            let source = draft["source"].as_str()?;
            if source.len() > SCRIPT_LIMIT || source.contains('\0') {
                return None;
            }
            Some(ScriptDraft {
                id: row["id"].as_str()?.to_owned(),
                kind: match row["kind"].as_str() {
                    None | Some("script") => ScriptAssetKind::Script,
                    Some("tool") => ScriptAssetKind::Tool,
                    Some("toolPatch") => ScriptAssetKind::ToolPatch,
                    Some(_) => return None,
                },
                name: text(&row["name"]),
                source: source.to_owned(),
                by: text(&draft["by"]),
                request: text(&draft["request"]),
                new: holder(row),
            })
        })
        .collect()
}

fn empty_digest() -> String {
    ProgramDigest::of(b"").to_string()
}

/// An item that exists only to carry its first draft.
fn holder(row: &Value) -> bool {
    row["draft"]["ndmsNew"] == true && row["fingerprint"].as_str() == Some(&empty_digest())
}

fn item_name(name: &str) -> String {
    let mut units = 0;
    let short: String = name
        .trim()
        .chars()
        .filter(|ch| *ch != '\0')
        .take_while(|ch| {
            units += ch.len_utf16();
            units <= 48
        })
        .collect();
    match short.trim_end() {
        "" => "New script".into(),
        name => name.to_owned(),
    }
}

fn update(
    document: &ProjectDocument,
    put: &[ScriptDraft],
    remove: &[String],
) -> Result<Option<ProjectDocument>, SessionError> {
    let has_items = document.manifest()["scripting"]["items"].is_array();
    if put.is_empty() && (remove.is_empty() || !has_items) {
        return Ok(None);
    }
    let mut manifest = document.manifest().clone();
    let mut next = document.clone();
    let rows = script_rows(&mut manifest, "items")?;
    for id in remove {
        let Some(index) = unique_row(rows, "id", id)? else {
            continue;
        };
        if holder(&rows[index]) && !put.iter().any(|draft| draft.id == *id) {
            rows.remove(index);
            next = next.with_script_removal(id)?;
        } else if let Some(row) = rows[index].as_object_mut() {
            row.remove("draft");
        }
    }
    for draft in put {
        if draft.source.len() > SCRIPT_LIMIT || draft.source.contains('\0') {
            return Err(SessionError::InvalidEdit(
                "script draft is too large or contains NUL",
            ));
        }
        let mut value = json!({"source": draft.source, "by": draft.by, "request": draft.request});
        let index = match unique_row(rows, "id", &draft.id)? {
            Some(index) => index,
            None if draft.new => {
                let (kind, extension) = match draft.kind {
                    ScriptAssetKind::Script => ("script", "js"),
                    ScriptAssetKind::Tool => ("tool", "js"),
                    ScriptAssetKind::ToolPatch => ("toolPatch", "patch.json"),
                };
                let reference = format!("scripting/{}.{extension}", draft.id);
                next = next.with_script_sidecar(&reference, b"")?;
                rows.push(json!({
                    "id": draft.id, "kind": kind, "name": item_name(&draft.name),
                    "file": reference, "fingerprint": empty_digest(), "version": 1,
                    "enabled": true, "author": null, "description": null,
                }));
                rows.len() - 1
            }
            None => continue,
        };
        if draft.new && rows[index]["fingerprint"].as_str() == Some(&empty_digest()) {
            value["ndmsNew"] = json!(true);
        }
        rows[index]
            .as_object_mut()
            .ok_or(SessionError::InvalidEdit("invalid script item"))?
            .insert("draft".into(), value);
    }
    if manifest == *document.manifest() {
        return Ok(None);
    }
    Ok(Some(next.with_same_audio_order(manifest)?))
}

impl ProjectSession {
    /// The document to store while these drafts wait, without touching the open project.
    pub fn document_with_script_drafts(
        &self,
        put: &[ScriptDraft],
        remove: &[String],
    ) -> Result<Option<ProjectDocument>, SessionError> {
        update(self.document(), put, remove)
    }

    /// Store pending drafts with their scripts. A proposal is not an edit, so there is no Undo
    /// step, and a decided draft does not return when an earlier edit is undone.
    pub fn set_script_drafts(
        &mut self,
        expected: Stamp,
        put: &[ScriptDraft],
        remove: &[String],
    ) -> Result<Stamp, SessionError> {
        self.check_stamp(expected)?;
        let next = update(self.document(), put, remove)?;
        let revision = self.next_revision()?;
        if !remove.is_empty() {
            let map = |snapshot: &Snapshot| -> Result<History, SessionError> {
                let mut snapshot = snapshot.clone();
                if let Some(document) = update(&snapshot.document, &[], remove)? {
                    snapshot.document = Arc::new(document);
                }
                Ok(History::snapshot(snapshot))
            };
            let undo = History::map_snapshots(&self.current, self.undo.iter(), map)?.into();
            let redo = History::map_snapshots(&self.current, self.redo.iter(), map)?;
            self.undo = undo;
            self.redo = redo;
        } else if next.is_some() {
            self.materialize_note_history()?;
        }
        let Some(document) = next else {
            return Ok(self.stamp);
        };
        self.saved.consolidate(&self.current.document)?;
        self.current.document = Arc::new(document);
        self.stamp.revision = revision;
        Ok(self.stamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, ScriptAsset};

    const ID: &str = "5c88e6e8-fd2c-49c6-b5a5-3a0a87eeb769";
    const OTHER: &str = "0d9a1c1e-7b1f-4e0f-9f43-6c5a4b8f2a10";

    fn draft(id: &str, source: &str, new: bool) -> ScriptDraft {
        ScriptDraft {
            id: id.into(),
            kind: ScriptAssetKind::Script,
            name: "Proposed".into(),
            source: source.into(),
            by: "MCP".into(),
            request: "Synthetic".into(),
            new,
        }
    }

    fn put(session: &mut ProjectSession, id: &str, source: &str) {
        let asset = ScriptAsset {
            id: id.into(),
            kind: ScriptAssetKind::Script,
            name: "Mine".into(),
            source: source.into(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        };
        session
            .apply(session.stamp(), &[Command::PutScript { asset }])
            .unwrap();
    }

    #[test]
    fn f2331_drafts_reopen_with_their_scripts_and_are_not_undo_steps() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        put(&mut session, ID, "// mine\n");
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 131. }])
            .unwrap();
        session.mark_saved();
        let drafts = [
            draft(ID, "// theirs\n", false),
            draft(OTHER, "// new\n", true),
        ];
        session
            .set_script_drafts(session.stamp(), &drafts, &[])
            .unwrap();
        assert!(session.is_dirty());

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Drafts.nota");
        let saved = ndms_storage::save_as(session.document(), &path).unwrap();
        session.mark_saved_as(saved).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let mut expected = drafts.to_vec();
        expected[0].name = "Mine".into();
        assert_eq!(script_drafts(&reopened), expected);
        // Nota drops an item whose source file is missing.
        for id in [ID, OTHER] {
            assert!(path.join(format!("scripting/{id}.js")).is_file());
        }
        assert_eq!(
            reopened.manifest()["scripting"]["items"][0]["draft"],
            json!({"source":"// theirs\n","by":"MCP","request":"Synthetic"})
        );

        session.undo(session.stamp()).unwrap();
        assert_ne!(
            session.document().manifest()["transport"]["bpm"],
            json!(131.)
        );
        session.redo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["transport"]["bpm"],
            json!(131.)
        );
    }

    #[test]
    fn f2331_a_decided_draft_leaves_the_file_and_the_retained_revisions() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        put(&mut session, ID, "// mine\n");
        let drafts = [
            draft(ID, "// theirs\n", false),
            draft(OTHER, "// new\n", true),
        ];
        session
            .set_script_drafts(session.stamp(), &drafts, &[])
            .unwrap();
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 131. }])
            .unwrap();
        session
            .set_script_drafts(session.stamp(), &[], &[ID.into(), OTHER.into()])
            .unwrap();
        for _ in 0..2 {
            assert_eq!(script_drafts(session.document()), []);
            let rows = session.document().manifest()["scripting"]["items"].clone();
            assert_eq!(rows.as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["name"], "Mine");
            if session.document().manifest()["transport"]["bpm"] == json!(131.) {
                session.undo(session.stamp()).unwrap();
            }
        }
    }

    #[test]
    fn f2331_an_accepted_new_script_survives_the_end_of_its_draft() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .set_script_drafts(session.stamp(), &[draft(OTHER, "// new\n", true)], &[])
            .unwrap();
        put(&mut session, OTHER, "// new\n");
        session
            .set_script_drafts(session.stamp(), &[], &[OTHER.into()])
            .unwrap();
        let rows = &session.document().manifest()["scripting"]["items"];
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert!(rows[0].get("draft").is_none());
    }

    #[test]
    fn f2331_a_stored_draft_that_nobody_decided_is_left_as_found() {
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"scripting":{"items":[
                {"id":ID,"kind":"script","name":"A","file":format!("scripting/{ID}.js"),
                 "draft":{"source":"x","by":"Assistant","request":"y","later":1}},
                {"id":OTHER,"kind":"future","name":"B","draft":{"source":"z"}}
            ]}}))
            .unwrap();
        let before = document.manifest().clone();
        let mut session = ProjectSession::new(document);
        assert_eq!(script_drafts(session.document()).len(), 1);
        let stamp = session.stamp();
        assert_eq!(session.set_script_drafts(stamp, &[], &[]).unwrap(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.is_dirty());
    }
}
