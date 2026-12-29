// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota KeyActionCatalog.cs and MainWindow.Input.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

const SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

#[rustfmt::skip]
pub(super) const KEYS: &[(Shortcut, KeyboardShortcut)] = &[
    (EditDuplicate, KeyboardShortcut::new(Modifiers::COMMAND, Key::D)),
    (EditSplit, KeyboardShortcut::new(Modifiers::COMMAND, Key::E)),
    (EditDuplicateTime, KeyboardShortcut::new(SHIFT, Key::D)),
    (EditInsertSilence, KeyboardShortcut::new(SHIFT, Key::I)),
    (EditCut, KeyboardShortcut::new(Modifiers::COMMAND, Key::X)),
    (EditCopy, KeyboardShortcut::new(Modifiers::COMMAND, Key::C)),
    (EditPaste, KeyboardShortcut::new(Modifiers::COMMAND, Key::V)),
    (EditCopyAcross, KeyboardShortcut::new(SHIFT, Key::C)),
    (EditDelete, KeyboardShortcut::new(Modifiers::NONE, Key::Backspace)),
    (EditSelectAll, KeyboardShortcut::new(Modifiers::COMMAND, Key::A)),
    (EditToggleActive, KeyboardShortcut::new(Modifiers::NONE, Key::Num0)),
    (NudgeLeft, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowLeft)),
    (NudgeRight, KeyboardShortcut::new(Modifiers::NONE, Key::ArrowRight)),
    (NudgeFineLeft, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowLeft)),
    (NudgeFineRight, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowRight)),
    (MoveToTrackUp, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowUp)),
    (MoveToTrackDown, KeyboardShortcut::new(Modifiers::ALT, Key::ArrowDown)),
];

impl Shortcut {
    pub(crate) fn clip_default(self) -> Option<KeyboardShortcut> {
        KEYS.iter()
            .find_map(|&(id, binding)| (self == id).then_some(binding))
    }
}

pub(super) fn separate(a: Shortcut, b: Shortcut) -> bool {
    let local = |id: Shortcut| {
        id.clip_default().is_some() && !matches!(id, EditDuplicate | EditDelete | EditSelectAll)
    };
    let other = |id| {
        editor_keys::row(id).is_some() || matches!(id, BrowserBack | BrowserForward | BrowserUp)
    };
    (local(a) && other(b)) || (local(b) && other(a))
}

impl Preferences {
    pub(crate) fn focused_clip_key(&self, ctx: &Context, selected: bool) -> Option<Shortcut> {
        let pressed = ctx.input_mut(|input| {
            let mut pressed = None;
            input.events.retain(|event| {
                let id = match event {
                    Event::Cut => EditCut,
                    Event::Copy => EditCopy,
                    Event::Paste(_) => EditPaste,
                    _ => return true,
                };
                self.bindings(id).contains(&id.clip_default())
            });
            for &(id, _) in KEYS {
                if !self.is_edited(id) || id == EditSplit && !selected {
                    continue;
                }
                if self.consume(input, id) {
                    pressed.get_or_insert(id);
                }
            }
            if pressed.is_none()
                && selected
                && self.is_edited(EditSplit)
                && self.consume(input, Export)
            {
                return Some(Export);
            }
            if self.consume(input, EditPasteLinked) {
                pressed.get_or_insert(EditPasteLinked);
            }
            pressed
        });
        if ctx.input(|input| {
            [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
            ]
            .into_iter()
            .any(|key| input.key_pressed(key))
        }) || matches!(
            pressed,
            Some(
                NudgeLeft
                    | NudgeRight
                    | NudgeFineLeft
                    | NudgeFineRight
                    | MoveToTrackUp
                    | MoveToTrackDown
            )
        ) {
            ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
        pressed
    }

    pub(crate) fn discard_replaced_clip_keys(&self, input: &mut InputState) {
        input.events.retain(|event| {
            let Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            else {
                return true;
            };
            let replaced = |id, default: KeyboardShortcut| {
                *key == default.logical_key
                    && modifiers.matches_exact(default.modifiers)
                    && !self.bindings(id).contains(&Some(default))
            };
            !KEYS.iter().any(|&(id, default)| replaced(id, default))
                && !replaced(
                    EditDelete,
                    KeyboardShortcut::new(Modifiers::NONE, Key::Delete),
                )
        });
    }
}
