// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DevicePatchView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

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

impl Editor {
    pub(in super::super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        source: &mut String,
        kind: Kind,
    ) -> bool {
        if self.history.editing != ui.memory(|m| m.focused()) {
            self.history.editing = None;
        }
        ui.horizontal_wrapped(|ui| {
            let undo = ui.add_enabled(!self.history.undo.is_empty(), egui::Button::new("Undo patch edit"));
            let redo = ui.add_enabled(!self.history.redo.is_empty(), egui::Button::new("Redo patch edit"));
            let history = &mut self.history;
            let step = if project_focus(ui, undo).clicked() {
                history.undo.pop().map(|s| (s, &mut history.redo))
            } else if project_focus(ui, redo).clicked() {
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
                let convert = ui.button("Convert to code").on_hover_text(
                    "Replace the graph with its DSP script. Use Back to the patch to restore the graph before saving."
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
                let back = ui.button("Back to the patch");
                if !project_focus(ui, back).clicked() {
                    return false;
                }
                patch.clone()
            } else {
                let start = ui.button("Start a patch").on_hover_text(
                    "Replace this draft with a starter graph. Undo restores the script."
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
