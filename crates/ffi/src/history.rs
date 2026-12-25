// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::VecDeque;

use crate::{NotaEngine, NotaResult, access, change};

const LIMIT: usize = 128;

struct Group<T> {
    depth: usize,
    recorded: bool,
    prior_redo: Vec<T>,
}

pub(crate) struct History<T> {
    undo: VecDeque<T>,
    redo: Vec<T>,
    group: Option<Group<T>>,
    suspended: usize,
    edits: u64,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            group: None,
            suspended: 0,
            edits: 0,
        }
    }
}

impl<T: Clone> History<T> {
    pub(crate) fn is_recording(&self) -> bool {
        self.suspended == 0
    }

    pub(crate) fn record(&mut self, previous: T) {
        self.edits = self.edits.saturating_add(1);
        self.redo.clear();
        if let Some(group) = self.group.as_mut() {
            if group.recorded {
                return;
            }
            group.recorded = true;
        }
        self.push_undo(previous);
    }

    pub(crate) fn record_mix(
        &mut self,
        previous: T,
        merge: impl FnOnce(&mut T, T),
        recent_edit: bool,
    ) {
        if !self.is_recording() {
            return;
        }
        self.redo.clear();
        if (self.group.as_ref().is_some_and(|group| group.recorded) || recent_edit)
            && let Some(current) = self.undo.back_mut()
        {
            merge(current, previous);
            return;
        }
        if let Some(group) = self.group.as_mut() {
            group.recorded = true;
        }
        self.push_undo(previous);
    }

    pub(crate) fn edit_count(&self) -> u64 {
        self.edits
    }

    fn push_undo(&mut self, previous: T) {
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(previous);
    }

    pub(crate) fn undo_target(&self) -> Option<&T> {
        self.undo.back()
    }

    pub(crate) fn redo_target(&self) -> Option<&T> {
        self.redo.last()
    }

    pub(crate) fn finish_undo(&mut self, actual: T) {
        self.undo.pop_back();
        self.redo.push(actual);
    }

    pub(crate) fn finish_redo(&mut self, actual: T) {
        self.redo.pop();
        self.push_undo(actual);
    }

    pub(crate) fn begin_group(&mut self) {
        if let Some(group) = self.group.as_mut() {
            group.depth = group.depth.saturating_add(1);
        } else {
            self.group = Some(Group {
                depth: 1,
                recorded: false,
                prior_redo: self.redo.clone(),
            });
        }
    }

    pub(crate) fn end_group(&mut self) {
        if let Some(group) = self.group.as_mut() {
            group.depth -= 1;
            if group.depth == 0 {
                self.group = None;
            }
        }
    }

    pub(crate) fn cancel_target(&mut self) -> Option<&T> {
        let group = self.group.as_ref()?;
        if group.depth == 1 && group.recorded {
            self.undo.back()
        } else {
            self.end_group();
            None
        }
    }

    pub(crate) fn finish_cancel(&mut self) {
        if let Some(group) = self.group.take() {
            self.undo.pop_back();
            self.redo = group.prior_redo;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.group = None;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_undo(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| engine.undo())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_redo(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| engine.redo())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_can_undo(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.history.undo_target().is_some())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_can_redo(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        i32::from(engine.history.redo_target().is_some())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_undo_group_begin(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| engine.history.begin_group());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_undo_group_end(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| engine.history.end_group());
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_undo_group_cancel(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.cancel_group()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_edit_count(handle: *const NotaEngine) -> u64 {
    access(handle, 0, 0, |engine| engine.history.edits)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_history_suspend(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| {
        engine.history.suspended = engine.history.suspended.saturating_add(1);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_history_resume(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| {
        engine.history.suspended = engine.history.suspended.saturating_sub(1);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_clear_undo_history(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| engine.history.clear());
}
