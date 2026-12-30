// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ReservedKeys.cs, KeyBindings.cs and KeyTokens.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! Which keys a command may take, and how a pressed key becomes one.

use super::*;

pub(super) const FUNCTION_KEYS: [Key; 12] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// The systems whose own key combinations differ. ⌘ is `command` everywhere: Ctrl on Windows and
/// Linux. The Mac's Control key is `ctrl`, which the other two never store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(super) enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    fn name(self) -> &'static str {
        match self {
            Self::Mac => "macOS",
            Self::Windows => "Windows",
            Self::Linux => "Linux",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The system keeps the combination for itself.
    Reserved(&'static str),
    /// The key moves the selection where the command is live.
    Navigation,
    /// The command's own key belongs to the system.
    Fixed,
}

/// Whether the system keeps this combination for itself.
pub(super) fn reserved(platform: Platform, binding: KeyboardShortcut) -> bool {
    let m = binding.modifiers;
    let held = (m.ctrl, m.alt, m.command, m.shift);
    let key = binding.logical_key;
    match platform {
        Platform::Mac => match held {
            (false, false, true, false) => {
                matches!(key, Key::Q | Key::H | Key::Tab | Key::Space | Key::Backtick)
            }
            (false, true, true, false) => matches!(key, Key::H | Key::Escape),
            (false, false, true, true) => {
                matches!(key, Key::Tab | Key::Num3 | Key::Num4 | Key::Num5)
            }
            (true, false, false, false) => key == Key::Space,
            (true, false, true, false) => key == Key::Q,
            _ => false,
        },
        Platform::Windows => match held {
            (_, true, false, false) => {
                matches!(key, Key::F4 | Key::Tab | Key::Escape | Key::Space)
            }
            (_, true, false, true) => key == Key::Tab,
            (_, false, true, _) => key == Key::Escape,
            (_, true, true, false) => key == Key::Delete,
            _ => false,
        },
        Platform::Linux => match held {
            (_, true, false, false) => matches!(key, Key::F4 | Key::Tab),
            (_, true, false, true) => key == Key::Tab,
            // Ctrl+Alt+F1 to F12 switch virtual terminals.
            (_, true, true, false) => key == Key::Delete || FUNCTION_KEYS.contains(&key),
            _ => false,
        },
    }
}

/// Why this command cannot take this key, whoever uses it now.
pub(super) fn refusal(id: Shortcut, binding: KeyboardShortcut) -> Option<Refusal> {
    let m = binding.modifiers;
    let platform = Platform::CURRENT;
    if id.is_fixed() {
        return Some(Refusal::Fixed);
    }
    if reserved(platform, binding) || m.mac_cmd || m.ctrl && platform != Platform::Mac {
        return Some(Refusal::Reserved(platform.name()));
    }
    let key = binding.logical_key;
    let walks = match id {
        BrowserBack | BrowserForward | BrowserUp | BrowserEditPath => {
            m == Modifiers::NONE && matches!(key, Key::Enter | Key::ArrowUp | Key::ArrowDown)
        }
        ModularFit | ModularBypass => m == Modifiers::NONE && key == Key::Space,
        // The Session grid walks its selection on an arrow with Shift or Alt too.
        LaunchSelection | RenameSession | LaunchScene | StopAll | InsertScene | StopTrack
        | SessionSelectUp | SessionSelectDown | SessionSelectLeft | SessionSelectRight => {
            !m.command
                && !m.ctrl
                && matches!(
                    key,
                    Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
                )
        }
        _ => false,
    };
    walks.then_some(Refusal::Navigation)
}

/// The modifiers as bindings store them: ⌘ or Ctrl as `command`, and only the Mac's own `ctrl`.
pub(super) fn held(modifiers: Modifiers) -> Modifiers {
    let mac = cfg!(target_os = "macos");
    Modifiers {
        alt: modifiers.alt,
        shift: modifiers.shift,
        command: modifiers.command || !mac && modifiers.ctrl,
        ctrl: mac && modifiers.ctrl,
        mac_cmd: false,
    }
}

pub(crate) fn is_pressed(binding: KeyboardShortcut, key: Key, modifiers: Modifiers) -> bool {
    key == binding.logical_key && held(modifiers) == binding.modifiers
}

/// A combination that types nothing, so a text field does not need it.
pub(crate) fn is_chord(binding: KeyboardShortcut) -> bool {
    let m = binding.modifiers;
    m.command || m.ctrl || m.alt
}

/// Removes each key press that `take` wants, with the text it would type into a field that opens
/// in the same frame.
pub(crate) fn take_presses(
    input: &mut InputState,
    mut take: impl FnMut(Key, Modifiers, bool) -> bool,
) {
    let mut taken = false;
    input.events.retain(|event| match event {
        Event::Key {
            key,
            modifiers,
            pressed: true,
            repeat,
            ..
        } => {
            taken = take(*key, *modifiers, *repeat);
            !taken
        }
        Event::Text(_) => !std::mem::take(&mut taken),
        _ => {
            taken = false;
            true
        }
    });
}

/// Gives back the key presses that egui turned into clipboard events: it does so for ⌘X, ⌘C and
/// ⌘V whatever else is held, and drops a paste while the system clipboard is empty. `rebound`
/// tells which of those combinations mean something else here.
pub(crate) fn restore_clipboard_keys(ctx: &Context, rebound: impl Fn(KeyboardShortcut) -> bool) {
    const KEYS: [Key; 3] = [Key::X, Key::C, Key::V];
    let id = egui::Id::new(("ndms.clipboard-keys", ctx.viewport_id()));
    let mut down = ctx
        .data(|data| data.get_temp::<[bool; 3]>(id))
        .unwrap_or_default();
    ctx.input_mut(|input| {
        let modifiers = input.modifiers;
        let press = |index: usize, repeat| {
            let key = KEYS[index];
            let chord = KeyboardShortcut::new(held(modifiers), key);
            (chord.modifiers.command && rebound(chord)).then_some(Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            })
        };
        for event in std::mem::take(&mut input.events) {
            let clipboard = match &event {
                Event::Cut => Some(0),
                Event::Copy => Some(1),
                Event::Paste(_) => Some(2),
                _ => None,
            };
            if let Some(index) = clipboard {
                let repeat = std::mem::replace(&mut down[index], true);
                input.events.push(press(index, repeat).unwrap_or(event));
                continue;
            }
            match &event {
                Event::Key { key, pressed, .. } => {
                    if let Some(index) = KEYS.iter().position(|candidate| candidate == key) {
                        let seen = std::mem::replace(&mut down[index], *pressed);
                        if !pressed && !seen {
                            input.events.extend(press(index, false));
                        }
                    }
                }
                Event::WindowFocused(false) => down = [false; 3],
                _ => {}
            }
            input.events.push(event);
        }
    });
    ctx.data_mut(|data| data.insert_temp(id, down));
}

/// How many presses can move egui's keyboard focus.
fn focus_steps(ctx: &Context) -> usize {
    ctx.input(|input| {
        let step = |event: &&Event| {
            matches!(
                event,
                Event::Key {
                    key: Key::Tab
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::ArrowLeft
                        | Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        };
        input.events.iter().filter(step).count()
    })
}

/// Runs `commands`. A key that one of them takes no longer moves the keyboard focus.
pub(crate) fn without_moving_focus<R>(ctx: &Context, commands: impl FnOnce() -> R) -> R {
    let before = focus_steps(ctx);
    let result = commands();
    if focus_steps(ctx) < before {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    result
}

/// The views that handle their own keys while they have the keyboard. Nota runs the main
/// window's commands and the typed notes only for a key that the focused view leaves.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layer {
    Window,
    Notes,
    Session,
    Roll,
    Envelope,
    Devices,
    Browser,
    Modular,
}

fn layer(id: Shortcut) -> Layer {
    match id {
        LaunchSelection | RenameSession => Layer::Session,
        GroupDevices | UngroupDevices => Layer::Devices,
        BrowserBack | BrowserForward | BrowserUp | BrowserEditPath => Layer::Browser,
        ModularFit | ModularBypass => Layer::Modular,
        _ if PIANO.iter().any(|row| row.0 == id) => Layer::Notes,
        _ => match editor_keys::row(id) {
            Some(row) if row.3 == editor_keys::Scope::Roll => Layer::Roll,
            Some(_) => Layer::Envelope,
            None => Layer::Window,
        },
    }
}

/// Whether two commands can keep the same key because only one of them hears it at a time.
pub(super) fn separate_views(a: Shortcut, b: Shortcut, binding: KeyboardShortcut) -> bool {
    let layers = [layer(a), layer(b)];
    let tool = |id| editor_keys::row(id).is_some_and(|row| row.2.starts_with("clip.tool."));
    layers[0] != layers[1]
        && !layers.contains(&Layer::Window)
        // The clip tools work in the envelope too.
        && !(layers.contains(&Layer::Envelope) && (tool(a) || tool(b)))
        // Nota's menu carries these, and a menu key reaches every view.
        && !(fits_menu(binding)
            && [a, b].iter().any(|id| {
                matches!(
                    id,
                    RollOctaveUp | RollOctaveDown | RollFitNotes | RollFold | RollQuantize
                )
            }))
}

impl Preferences {
    fn custom_keys(&self) -> impl Iterator<Item = (Shortcut, KeyboardShortcut)> + '_ {
        let alternatives = self.alternate_shortcuts.iter();
        self.shortcuts
            .iter()
            .map(|(&id, &binding)| (id, binding))
            .chain(alternatives.filter_map(|(&id, binding)| Some((id, (*binding)?))))
    }

    /// Gives a clipboard key back to the command that has it now. Paste Bounced reads its own.
    pub(crate) fn restore_rebound_clipboard_keys(&self, ctx: &Context) {
        restore_clipboard_keys(ctx, |chord| {
            let runs = |id| self.bindings(id).contains(&Some(chord));
            ![EditCut, EditCopy, EditPaste, PasteBounced]
                .into_iter()
                .any(|id| {
                    Some(chord) == id.clip_default() && runs(id) || id == PasteBounced && runs(id)
                })
                && (self.custom_keys().any(|(_, binding)| binding == chord)
                    || shortcut_commands().any(|(id, _)| runs(id)))
        });
    }

    /// The key that opens the menu. One that types something stays with a text field.
    pub(crate) fn consume_menu_key(&self, ctx: &Context) -> bool {
        let typing = crate::focused_text(ctx).is_some();
        let keys = self.bindings(OpenMenu).into_iter().flatten();
        (!typing || keys.clone().all(fits_menu))
            && ctx.input_mut(|input| self.consume(input, OpenMenu))
    }

    /// The bare keys that the user gave to a command and that a menu or a focused control needs
    /// first. The transport's own keys are not among them.
    pub(crate) fn yields_key(&self, key: Key, modifiers: Modifiers, menu_open: bool) -> bool {
        (menu_open || matches!(key, Key::Enter | Key::Space))
            && self.custom_keys().any(|(id, binding)| {
                !matches!(id, Play | PlayPause | Stop)
                    && !fits_menu(binding)
                    && is_pressed(binding, key, modifiers)
            })
    }
}

/// The key under a shifted symbol: egui names Shift+1 after the "!" it types.
pub(super) fn unshifted(key: Key) -> Option<Key> {
    Some(match key {
        Key::Exclamationmark => Key::Num1,
        Key::Questionmark => Key::Slash,
        Key::Colon => Key::Semicolon,
        Key::Pipe => Key::Backslash,
        Key::OpenCurlyBracket => Key::OpenBracket,
        Key::CloseCurlyBracket => Key::CloseBracket,
        Key::Plus => Key::Equals,
        _ => return None,
    })
}

/// Names shifted symbols after their key, as bindings do.
pub(crate) fn name_shifted_keys(events: &mut [Event]) {
    for event in events {
        if let Event::Key {
            key,
            physical_key,
            modifiers,
            ..
        } = event
            && modifiers.shift
            && let Some(plain) = unshifted(*key)
        {
            *key = physical_key.unwrap_or(plain);
        }
    }
}

#[cfg(test)]
mod tests;
