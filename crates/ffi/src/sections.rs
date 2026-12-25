// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, ProjectSession};

use crate::{NotaEngine, NotaResult, change};

fn index(value: i32) -> Result<usize, NotaResult> {
    usize::try_from(value).map_err(|_| NotaResult::InvalidArg)
}

fn apply(
    handle: *mut NotaEngine,
    command: impl FnOnce() -> Result<Command, NotaResult>,
) -> NotaResult {
    change(handle, |engine| {
        let command = command()?;
        engine.edit_document(true, |document| {
            let mut session = ProjectSession::new(document.clone());
            let stamp = session.stamp();
            let next = session
                .apply(stamp, &[command])
                .map_err(|_| NotaResult::InvalidArg)?;
            if next == stamp {
                return Err(NotaResult::InvalidArg);
            }
            Ok((session.document().clone(), ()))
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
