// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Id};

use crate::record::RecordingAction;
use crate::settings::{Preferences, Shortcut, keys};
use crate::{
    Action, WINDOW_SHORTCUTS, arrangement::ClipClipboardAction, focused_text, playback::TypingInput,
};

pub(super) fn transport(
    ctx: &Context,
    prefs: Option<&Preferences>,
    piano_roll: bool,
    actions: &mut Vec<Action>,
) {
    let Some(prefs) = prefs.filter(|_| accepts_shortcuts(ctx)) else {
        return;
    };
    prefs.restore_rebound_clipboard_keys(ctx);
    let cancel = piano_roll.then(|| prefs.take_cancel(ctx)).flatten();
    keys::without_moving_focus(ctx, || main_window(ctx, prefs, piano_roll, actions));
    Preferences::finish_cancel(ctx, cancel);
}

fn main_window(ctx: &Context, prefs: &Preferences, piano_roll: bool, actions: &mut Vec<Action>) {
    ctx.input_mut(|input| {
        if prefs.consume(input, Shortcut::Play) {
            actions.push(Action::PlayStop);
        }
        if prefs.consume(input, Shortcut::PlayPause) {
            actions.push(Action::PlayPause);
        }
        if prefs.consume(input, Shortcut::Stop) {
            actions.push(Action::Stop);
        }
        if prefs.consume(input, Shortcut::Record) {
            actions.push(Action::Recording(RecordingAction::Toggle));
        }
        if prefs.consume(input, Shortcut::RetryTake) {
            actions.push(Action::Recording(RecordingAction::RetryTake));
        }
        if piano_roll && prefs.consume(input, Shortcut::PopOutDetail) {
            actions.push(Action::WindowCommand(Shortcut::PopOutDetail));
        }
        if piano_roll && prefs.consume(input, Shortcut::ShowPlayhead) {
            actions.push(Action::ShowPlayhead);
        }
        if prefs.consume(input, Shortcut::AutomationMode) {
            actions.push(Action::ToggleAutomationMode);
        }
    });
}

fn ready<'a>(ctx: &Context, prefs: Option<&'a Preferences>) -> Option<&'a Preferences> {
    let id = ime_id(ctx.viewport_id());
    let ime = ctx.data(|data| data.get_temp::<(bool, bool)>(id));
    prefs.filter(|_| !ime.is_some_and(|(_, blocked)| blocked) && accepts_shortcuts(ctx))
}

/// The grid is a view setting, so its keys work during a take. Nota's MixerWindow does not have
/// them. The other windows run them from HandleFloatingKeyDown.
pub(super) fn grid(ctx: &Context, prefs: Option<&Preferences>, actions: &mut Vec<Action>) {
    if let Some(prefs) = ready(ctx, prefs) {
        crate::edit_grid::shortcuts(ctx, prefs, actions);
    }
}

/// These keys work during a take too, as from Nota ea4778c2's HandleFloatingKeyDown
/// (MainWindow.Input.cs 139-389). `Desktop::dispatch` refuses the edits that a take cannot follow.
pub(super) fn edits(ctx: &Context, prefs: Option<&Preferences>, actions: &mut Vec<Action>) {
    let Some(prefs) = ready(ctx, prefs) else {
        return;
    };
    ctx.input_mut(|input| {
        for (id, action) in WINDOW_SHORTCUTS {
            if prefs.consume(input, id) {
                actions.push(action);
            }
        }
        let keys = [Shortcut::EditCopy, Shortcut::EditCut, Shortcut::EditPaste];
        if let Some(key) = prefs.cell_key(input, &keys) {
            actions.push(Action::ClipClipboard(match key {
                Shortcut::EditCopy => ClipClipboardAction::Copy,
                Shortcut::EditCut => ClipClipboardAction::Cut,
                _ => ClipClipboardAction::Paste,
            }));
        }
        if prefs.consume(input, Shortcut::Metronome) {
            actions.push(Action::ToggleMetronome);
        }
        for id in [Shortcut::Loop, Shortcut::LoopRecordMode] {
            if prefs.consume(input, id) {
                actions.push(Action::WindowCommand(id));
            }
        }
    });
    TypingInput::collect_detached(ctx);
}

fn accepts_shortcuts(ctx: &Context) -> bool {
    focused_text(ctx).is_none()
        && !egui::Popup::is_any_open(ctx)
        && ctx.memory(|memory| memory.top_modal_layer().is_none())
        && ctx.input(|input| {
            input.focused
                && input.viewport().minimized != Some(true)
                && !input
                    .events
                    .iter()
                    .any(|event| matches!(event, Event::WindowFocused(false)))
        })
}

fn ime_id(viewport: egui::ViewportId) -> Id {
    Id::new(("ndms.detached-ime", viewport))
}

pub(crate) struct ModularKeys<'a> {
    pub(crate) shortcuts: Option<&'a Preferences>,
    pub(crate) actions: Vec<Action>,
}

impl ModularKeys<'_> {
    pub(crate) fn show(&mut self, ctx: &Context, content: impl FnOnce()) -> bool {
        let ime = ime_for_frame(ctx);
        let palette = !ime
            && self.shortcuts.is_some_and(|prefs| {
                crate::palette::shortcut(ctx, prefs.bindings(Shortcut::CommandPalette))
            });
        let prefs = self
            .shortcuts
            .filter(|_| !ime && !palette && accepts_shortcuts(ctx));
        transport(ctx, prefs, false, &mut self.actions);
        content();
        grid(ctx, prefs, &mut self.actions);
        edits(ctx, prefs, &mut self.actions);
        palette
    }
}

pub(super) fn ime_for_frame(ctx: &Context) -> bool {
    let id = ime_id(ctx.viewport_id());
    let (mut composing, _) = ctx
        .data(|data| data.get_temp::<(bool, bool)>(id))
        .unwrap_or_default();
    // Immediate viewport inputs bypass eframe's root raw-input hook.
    let blocked = ctx.input_mut(|input| {
        let focused = input.focused && !input.events.contains(&Event::WindowFocused(false));
        keys::name_shifted_keys(&mut input.events);
        crate::filter_ime_events(&mut input.events, focused, &mut composing)
    });
    ctx.data_mut(|data| data.insert_temp(id, (composing, blocked)));
    blocked
}
