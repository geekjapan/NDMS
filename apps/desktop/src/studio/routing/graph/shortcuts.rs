// SPDX-License-Identifier: AGPL-3.0-only
// Root Modular shortcuts and fit limits follow Nota ModularView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::{Preferences, Shortcut};
use egui::emath::TSTransform;

impl crate::studio::StudioState {
    pub(crate) fn modular_shortcut(
        &mut self,
        ctx: &egui::Context,
        prefs: &Preferences,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) -> Option<Vec<Command>> {
        let editor = &mut self.routing;
        if editor.detached
            || ctx.viewport_id() != egui::ViewportId::ROOT
            || editor.view == View::Routes
            || editor.view == View::Global && editor.summaries
            || editor.patch.is_some()
            || (editor.view == View::Track && (selected.is_none() || editor.scope != selected))
            || ctx.input(|i| i.pointer.any_down())
        {
            return None;
        }
        let (stamp, graph) = editor.projection.as_ref()?;
        if *stamp != session.stamp() {
            return None;
        }
        if ctx.input_mut(|i| prefs.consume(i, Shortcut::ModularFit)) {
            editor.fit = true;
            return Some(Vec::new());
        }
        let focused = editor.focused?;
        let (device, controls) = graph.controls(focused)?;
        let node = graph.nodes.iter().find(|node| node.id == focused)?;
        if !editor.signals.shows_node(node)
            || editor.scope.is_some() && editor.scope != node.track()
        {
            return None;
        }
        ctx.input_mut(|i| prefs.consume(i, Shortcut::ModularBypass))
            .then(|| controls.toggle_bypass(device).into_iter().collect())
    }
}

// Keep the saved node geometry and scroll offset in world coordinates. The layer
// transform applies the same scale to painting and pointer hit testing.
pub(super) fn fitted_canvas(ui: &mut Ui, view: View, bounds: Rect) -> (Ui, TSTransform) {
    let outer = ui.available_rect_before_wrap();
    let pad = Vec2::splat(120.);
    let ratio = (outer.size() - pad) / bounds.size();
    let scale = ratio.x.min(ratio.y).clamp(zoom::minimum(view), 1.4);
    zoom::canvas(ui, scale)
}

/// The middle button, or Space with the left button, moves the canvas from anywhere on it.
/// ModularView.cs 2077-2099, 2194 and 2221.
pub(super) fn pan(ui: &Ui, viewport: Rect, panning: &mut bool) -> Vec2 {
    let typing = ui.ctx().wants_keyboard_input();
    let over = ui.rect_contains_pointer(viewport);
    ui.input(|input| {
        let pointer = &input.pointer;
        if pointer.any_pressed() {
            *panning = over
                && (pointer.middle_down()
                    || pointer.primary_down() && !typing && input.key_down(egui::Key::Space));
        }
        let moved = if *panning {
            pointer.delta()
        } else {
            Vec2::ZERO
        };
        if !pointer.any_down() && !pointer.any_released() || !input.focused {
            *panning = false;
        }
        moved
    })
}
