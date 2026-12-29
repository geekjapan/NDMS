// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Id};

use crate::record::RecordingAction;
use crate::settings::{Preferences, Shortcut};
use crate::{Action, WINDOW_SHORTCUTS, arrangement, focused_text, playback::TypingInput};

pub(super) fn transport(
    ctx: &Context,
    prefs: Option<&Preferences>,
    piano_roll: bool,
    actions: &mut Vec<Action>,
) {
    let Some(prefs) = prefs.filter(|_| accepts_shortcuts(ctx)) else {
        return;
    };
    if piano_roll {
        prefs.route_cancel(ctx);
    }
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

pub(super) fn edits(ctx: &Context, prefs: Option<&Preferences>, actions: &mut Vec<Action>) -> bool {
    let id = ime_id(ctx.viewport_id());
    let ime = ctx.data(|data| data.get_temp::<(bool, bool)>(id));
    let Some(prefs) =
        prefs.filter(|_| !ime.is_some_and(|(_, blocked)| blocked) && accepts_shortcuts(ctx))
    else {
        return false;
    };
    ctx.input_mut(|input| {
        for (id, action) in WINDOW_SHORTCUTS {
            if prefs.consume(input, id) {
                actions.push(action);
            }
        }
        if let Some(action) = arrangement::clipboard_shortcut(input) {
            actions.push(Action::ClipClipboard(action));
        }
        if prefs.consume(input, Shortcut::Metronome) {
            actions.push(Action::ToggleMetronome);
        }
    });
    TypingInput::collect_detached(ctx);
    true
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

pub(super) fn set_palette_keys(ctx: &Context, prefs: &Preferences) {
    ctx.data_mut(|data| {
        data.insert_temp(
            Id::new("modular-palette-keys"),
            prefs.bindings(Shortcut::CommandPalette),
        )
    });
}

pub(crate) fn palette_shortcut(ctx: &Context) -> bool {
    let keys = ctx
        .data(|data| data.get_temp(Id::new("modular-palette-keys")))
        .unwrap_or_else(|| Preferences::default().bindings(Shortcut::CommandPalette));
    !ime_for_frame(ctx) && crate::palette::shortcut(ctx, keys)
}

pub(super) fn ime_for_frame(ctx: &Context) -> bool {
    let id = ime_id(ctx.viewport_id());
    let (mut composing, _) = ctx
        .data(|data| data.get_temp::<(bool, bool)>(id))
        .unwrap_or_default();
    // Immediate viewport inputs bypass eframe's root raw-input hook.
    let blocked = ctx.input_mut(|input| {
        let focused = input.focused && !input.events.contains(&Event::WindowFocused(false));
        crate::filter_ime_events(&mut input.events, focused, &mut composing)
    });
    ctx.data_mut(|data| data.insert_temp(id, (composing, blocked)));
    blocked
}
