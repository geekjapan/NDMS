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

/// Commands that object menus list beside a key.
const MENU_KEYS: [Shortcut; 18] = [
    EditCopy,
    EditCut,
    EditPaste,
    EditPasteLinked,
    EditDuplicate,
    EditDelete,
    EditSelectAll,
    EditCopyAcross,
    EditSplit,
    EditDuplicateTime,
    EditInsertSilence,
    EditToggleActive,
    Consolidate,
    PasteBounced,
    Loop,
    Rename,
    LaunchScene,
    InsertScene,
];

type Pair = [Option<KeyboardShortcut>; 2];
type MenuBindings = [Pair; MENU_KEYS.len()];

fn menu_bindings() -> egui::Id {
    egui::Id::new("menu keys")
}

pub(super) fn install_menu_keys(ctx: &Context, prefs: &Preferences) {
    let bindings: MenuBindings = MENU_KEYS.map(|id| prefs.bindings(id));
    ctx.data_mut(|data| data.insert_temp(menu_bindings(), bindings));
}

/// The key a menu lists for `id`, as the user bound it; empty when it has none.
pub(crate) fn shown_key(ctx: &Context, id: Shortcut) -> String {
    ctx.data(|data| data.get_temp::<MenuBindings>(menu_bindings()))
        .zip(MENU_KEYS.iter().position(|&key| key == id))
        .map_or_else(
            || default_key(ctx, id),
            |(bindings, index)| shown(ctx, id, bindings[index]),
        )
}

/// The first of `keys`, all in `MENU_KEYS`, that was pressed as the user bound it, for a view
/// that has no preferences. Nota's `Keys.OwnedBy`.
pub(crate) fn pressed(ctx: &Context, keys: &[Shortcut]) -> Option<Shortcut> {
    let installed = ctx.data(|data| data.get_temp::<MenuBindings>(menu_bindings()));
    let bindings = |id| -> Pair {
        installed
            .zip(MENU_KEYS.iter().position(|&key| key == id))
            .map_or_else(
                || Slot::ALL.map(|slot| slot.default_binding(id)),
                |(bindings, index)| bindings[index],
            )
    };
    ctx.input_mut(|input| {
        clipboard_event(input, keys, bindings).or_else(|| {
            keys.iter().copied().find(|&id| {
                let bindings = bindings(id);
                let events = input.events.len();
                input.events.retain(|event| {
                    !matches!(event, Event::Key { key, modifiers, pressed: true, .. }
                    if bindings.into_iter().flatten().any(|binding| {
                        *key == binding.logical_key
                            && modifiers.matches_exact(binding.modifiers)
                    }))
                });
                input.events.len() < events
            })
        })
    })
}

/// Takes the system clipboard's events, which stand for the default keys of `keys`.
fn clipboard_event(
    input: &mut InputState,
    keys: &[Shortcut],
    bindings: impl Fn(Shortcut) -> Pair,
) -> Option<Shortcut> {
    let mut pressed = None;
    input.events.retain(|event| {
        let id = match event {
            Event::Cut => EditCut,
            Event::Copy => EditCopy,
            Event::Paste(_) => EditPaste,
            _ => return true,
        };
        let ours = keys.contains(&id) && bindings(id).contains(&id.clip_default());
        if ours {
            pressed = Some(id);
        }
        !ours
    });
    pressed
}

/// The key a menu lists for a command whose keys are fixed.
pub(crate) fn default_key(ctx: &Context, id: Shortcut) -> String {
    shown(ctx, id, Slot::ALL.map(|slot| slot.default_binding(id)))
}

fn shown(ctx: &Context, id: Shortcut, mut bindings: [Option<KeyboardShortcut>; 2]) -> String {
    // Backspace and Delete both delete: show the one this platform's keyboard calls Delete.
    if id == EditDelete && !cfg!(target_os = "macos") {
        bindings.reverse();
    }
    bindings
        .into_iter()
        .flatten()
        .next()
        .map_or_else(String::new, |binding| ctx.format_shortcut(&binding))
}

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

    /// The first of `keys` pressed, with the system clipboard's events read as their default keys.
    pub(crate) fn cell_key(&self, input: &mut InputState, keys: &[Shortcut]) -> Option<Shortcut> {
        clipboard_event(input, keys, |id| self.bindings(id))
            .or_else(|| keys.iter().copied().find(|&id| self.consume(input, id)))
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
