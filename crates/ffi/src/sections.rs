// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use crate::{NotaEngine, NotaResult, change};

fn index(value: i32) -> Result<usize, NotaResult> {
    usize::try_from(value).map_err(|_| NotaResult::InvalidArg)
}

fn with_bpm(document: &ProjectDocument, bpm: Value) -> Result<ProjectDocument, NotaResult> {
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = bpm;
    document
        .with_manifest(manifest)
        .map_err(|_| NotaResult::InvalidArg)
}

fn apply(
    handle: *mut NotaEngine,
    command: impl FnOnce() -> Result<Command, NotaResult>,
) -> NotaResult {
    change(handle, |engine| {
        let command = command()?;
        // Audio is cut on the tempo that plays. The engine keeps a tempo held by hand outside
        // the project, so the session borrows it for this edit.
        let held = engine.automation_write.held_tempo();
        engine.edit_document(true, |document| {
            let invalid = |_| NotaResult::InvalidArg;
            let mut session = ProjectSession::new(match held {
                Some(bpm) => with_bpm(document, json!(bpm))?,
                None => document.clone(),
            });
            let mut stamp = session.stamp();
            if held.is_some() {
                stamp = session.hold_tempo(stamp).map_err(invalid)?;
            }
            let next = session.apply(stamp, &[command]).map_err(invalid)?;
            if next == stamp {
                return Err(NotaResult::InvalidArg);
            }
            let edited = session.document();
            let edited = match held {
                Some(_) => with_bpm(edited, document.manifest()["transport"]["bpm"].clone())?,
                None => edited.clone(),
            };
            Ok((edited, ()))
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_section_move(handle: *mut NotaEngine, from: i32, to: i32) -> NotaResult {
    apply(handle, || {
        Ok(Command::MoveSectionWithContent {
            index: index(from)?,
            to_boundary: index(to)?,
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_section_duplicate_with_content(
    handle: *mut NotaEngine,
    row: i32,
) -> NotaResult {
    apply(handle, || {
        Ok(Command::DuplicateSectionWithContent { index: index(row)? })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_section_delete_with_content(
    handle: *mut NotaEngine,
    row: i32,
) -> NotaResult {
    apply(handle, || {
        Ok(Command::DeleteSectionWithContent { index: index(row)? })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_arrangement_insert_time(
    handle: *mut NotaEngine,
    at: f64,
    length: f64,
    duplicate: i32,
) -> NotaResult {
    apply(handle, || {
        Ok(Command::InsertArrangementTime {
            at_beat: at,
            length_beats: length,
            duplicate: duplicate != 0,
        })
    })
}
