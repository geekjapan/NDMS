// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{self, Id, Ui};
use ndms_custom::Kind;
use ndms_session::device_patch::DevicePatch;
use serde_json::json;

use super::{Editor, project_focus};

#[derive(Default)]
pub(super) struct History {
    undo: Vec<String>,
    redo: Vec<String>,
    editing: Option<Id>,
    converted: Option<(String, String)>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Shortcut {
    Undo,
    Redo,
    Duplicate,
    Delete,
}

impl Editor {
    pub(in super::super) fn capture(&mut self, ctx: &egui::Context) {
        let Some(area) = self.focus_area.and_then(|id| ctx.read_response(id)) else {
            return;
        };
        let Some(focused) = ctx
            .memory(|m| m.focused())
            .and_then(|id| ctx.read_response(id))
        else {
            return;
        };
        if !focused.enabled()
            || focused.layer_id != area.layer_id
            || !focused.interact_rect.is_positive()
            || !area.interact_rect.contains_rect(focused.interact_rect)
            || egui::TextEdit::load_state(ctx, focused.id).is_some()
            || egui::Popup::is_any_open(ctx)
        {
            return;
        }
        let action = ctx.input_mut(|input| {
            use egui::{Key, Modifiers};
            if !input.focused {
                return None;
            }
            let mut command = |key, modifiers| {
                input.consume_key(Modifiers::COMMAND | modifiers, key)
                    || input.consume_key(Modifiers::CTRL | modifiers, key)
            };
            if command(Key::Z, Modifiers::SHIFT) || command(Key::Y, Modifiers::NONE) {
                Some(Shortcut::Redo)
            } else if command(Key::Z, Modifiers::NONE) {
                Some(Shortcut::Undo)
            } else if self.selected.is_some() && command(Key::D, Modifiers::NONE) {
                Some(Shortcut::Duplicate)
            } else if self.selected.is_some()
                && (input.consume_key(Modifiers::NONE, Key::Delete)
                    || input.consume_key(Modifiers::NONE, Key::Backspace))
            {
                Some(Shortcut::Delete)
            } else {
                None
            }
        });
        if let Some(action) = action {
            self.shortcut = Some(action);
            area.request_focus();
        }
    }
}

impl Editor {
    pub(in super::super) fn show(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        kind: Kind,
        error_line: Option<usize>,
    ) -> bool {
        self.capture(ui.ctx());
        let scope = ui.scope_builder(
            egui::UiBuilder::new().sense(egui::Sense::focusable_noninteractive()),
            |ui| {
                let mut changed = self.toolbar(ui, source, kind);
                if DevicePatch::looks_like(source) {
                    let remaining = ui.clip_rect().bottom() - ui.next_widget_position().y;
                    changed |= egui::ScrollArea::vertical()
                        .id_salt("custom-patch-board")
                        .max_height((remaining - 6.0 * ui.spacing().interact_size.y).max(236.0))
                        .show(ui, |ui| {
                            let mut changed = false;
                            ui.collapsing(loc("Patch JSON"), |ui| {
                                changed |=
                                    super::super::source_text(ui, self, source, kind, error_line);
                            });
                            changed | self.edit(ui, source, kind)
                        })
                        .inner;
                } else {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.collapsing(loc("Show script box"), |ui| {
                            self.script_box(ui, source, kind)
                        });
                        changed |= super::super::source_text(ui, self, source, kind, error_line);
                    });
                }
                changed
            },
        );
        self.shortcut = None;
        let area = scope.response;
        self.focus_area = Some(area.id);
        if let Some(pos) = ui.input(|i| {
            i.pointer
                .primary_clicked()
                .then(|| i.pointer.interact_pos())
                .flatten()
        }) && area.interact_rect.contains(pos)
            && ui.ctx().layer_id_at(pos) == Some(area.layer_id)
            && ui.memory(|m| m.focused()).is_none()
        {
            area.request_focus();
        }
        scope.inner
    }

    fn toolbar(&mut self, ui: &mut Ui, source: &mut String, kind: Kind) -> bool {
        if self.history.editing != ui.memory(|m| m.focused()) {
            self.history.editing = None;
        }
        ui.horizontal_wrapped(|ui| {
            let undo = ui.add_enabled(
                !self.history.undo.is_empty(),
                egui::Button::new(loc("Undo patch edit")),
            );
            let redo = ui.add_enabled(
                !self.history.redo.is_empty(),
                egui::Button::new(loc("Redo patch edit")),
            );
            let history = &mut self.history;
            let step = if project_focus(ui, undo).clicked() || self.shortcut == Some(Shortcut::Undo) {
                history.undo.pop().map(|s| (s, &mut history.redo))
            } else if project_focus(ui, redo).clicked() || self.shortcut == Some(Shortcut::Redo) {
                history.redo.pop().map(|s| (s, &mut history.undo))
            } else {
                None
            };
            if let Some((revision, opposite)) = step {
                opposite.push(std::mem::replace(source, revision));
                history.editing = None;
                self.feedback = None;
                self.pending = None;
                self.error = None;
                self.view = None;
                return true;
            }
            let next = if DevicePatch::looks_like(source) {
                let convert = ui.button(loc("Convert to code")).on_hover_text(
                    loc("Replace the graph with its DSP script. Use Back to the patch to restore the graph before saving.")
                );
                if !project_focus(ui, convert).clicked() {
                    return false;
                }
                match DevicePatch::parse(source).and_then(|patch| patch.to_code()) {
                    Ok(code) => {
                        history.converted = Some((source.clone(), code.clone()));
                        code
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        return false;
                    }
                }
            } else if let Some((patch, code)) = &history.converted && code == source {
                let back = ui.button(loc("Back to the patch"));
                if !project_focus(ui, back).clicked() {
                    return false;
                }
                patch.clone()
            } else {
                let start = ui.button(loc("Start a patch")).on_hover_text(
                    loc("Replace this draft with a starter graph. Undo restores the script.")
                );
                if !project_focus(ui, start).clicked() {
                    return false;
                }
                let name = ndms_custom::compiler::device_name(source).ok().flatten();
                starter(kind, name.as_deref().unwrap_or("Custom"))
            };
            self.view = None;
            self.selected = None;
            self.commit(source, next, None)
        }).inner
    }

    pub(in super::super) fn commit(
        &mut self,
        source: &mut String,
        next: String,
        field: Option<Id>,
    ) -> bool {
        if *source == next {
            return false;
        }
        let before = std::mem::replace(source, next);
        if field.is_none() || self.history.editing != field {
            self.history.undo.push(before);
        }
        self.history.editing = field;
        self.history.redo.clear();
        self.feedback = None;
        self.pending = None;
        self.error = None;
        true
    }
}

fn starter(kind: Kind, name: &str) -> String {
    let mut graph = match kind {
        Kind::Audio => json!({
            "kind":"audioEffect",
            "blocks":[{"id":"in","type":"audio.in"},{"id":"out","type":"audio.out"}],
            "wires":[{"from":"in.out","to":"out.in"}],
            "layout":{"in":[40,60],"out":[340,60]}
        }),
        Kind::Midi => json!({
            "kind":"midiEffect",
            "blocks":[{"id":"in","type":"midi.in"},{"id":"out","type":"midi.out"}],
            "wires":[{"from":"in.note","to":"out.note"}],
            "layout":{"in":[40,60],"out":[340,60]}
        }),
        Kind::Instrument => json!({
            "kind":"instrument",
            "blocks":[
                {"id":"note","type":"voice.note"},{"id":"osc","type":"audio.saw"},
                {"id":"env","type":"voice.adsr","params":{"attack":5,"decay":200,"sustain":0.7,"release":300}},
                {"id":"vca","type":"audio.gain"},{"id":"out","type":"audio.out"}
            ],
            "wires":[
                {"from":"note.hz","to":"osc.hz"},{"from":"note.gate","to":"env.gate"},
                {"from":"osc.out","to":"vca.in"},{"from":"env.out","to":"vca.amount"},
                {"from":"vca.out","to":"out.in"}
            ],
            "layout":{"note":[40,40],"osc":[240,30],"env":[240,130],"vca":[440,60],"out":[640,60]}
        }),
    };
    graph["format"] = "nota.patch".into();
    graph["formatVersion"] = 1.into();
    graph["meta"] = json!({"name":name,"description":""});
    serde_json::to_string_pretty(&graph).expect("JSON starter patch")
}
