// SPDX-License-Identifier: AGPL-3.0-only
// The order follows Nota MainWindow.Input.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! Lets a command have any key: a menu, a focused control and a text field keep the keys they
//! need, and the commands get the rest.

use eframe::egui::{Context, Event};

use crate::settings::{Preferences, keys};
use crate::{Action, Desktop, focused_text};

impl Desktop {
    pub(crate) fn shortcuts(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        if focused_text(ctx).is_none() && !self.settings.is_open() {
            self.settings.current.restore_rebound_clipboard_keys(ctx);
        }
        let kept = self.keep_control_keys(ctx);
        let mut cancel = None;
        keys::without_moving_focus(ctx, || self.command_shortcuts(ctx, actions, &mut cancel));
        Preferences::finish_cancel(ctx, cancel);
        if !kept.is_empty() {
            // In front, so that a quick tap still ends after it began.
            ctx.input_mut(|input| {
                input.events.splice(0..0, kept);
            });
        }
    }

    /// Takes out the bare keys that an open menu or the focused control answers first.
    fn keep_control_keys(&self, ctx: &Context) -> Vec<Event> {
        if self.settings.is_open() {
            return Vec::new();
        }
        let menu = eframe::egui::Popup::is_any_open(ctx);
        if !menu && !self.control_focused(ctx) {
            return Vec::new();
        }
        let prefs = &self.settings.current;
        ctx.input_mut(|input| {
            input
                .events
                .extract_if(.., |event| {
                    matches!(event, Event::Key { key, modifiers, pressed: true, .. }
                        if prefs.yields_key(*key, *modifiers, menu))
                })
                .collect()
        })
    }

    /// A button, slider or list has the keyboard, not one of the canvases whose keys are commands.
    fn control_focused(&self, ctx: &Context) -> bool {
        let Some(id) = ctx.memory(|memory| memory.focused()) else {
            return false;
        };
        let canvas = self.workspace.as_ref().is_some_and(|ws| {
            ws.arrangement.clip_edit_focused(ctx)
                || ws.arrangement.headers_focused(ctx)
                || ws.editor.roll_grid_id == Some(id)
                || self.studio.session_keys_available(ctx, &ws.session)
        });
        !canvas
            && !self.browser.files_have_focus(ctx)
            && !crate::palette::device_chain_has_focus(ctx, None)
            && ctx
                .read_response(id)
                .is_some_and(|response| response.enabled() && response.sense.senses_click())
    }
}

#[cfg(test)]
mod tests;
