// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PatchDocument.cs and DevicePatchView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Pos2;
use ndms_session::device_patch::DevicePatch;
use serde_json::{Value, json};

use super::{Editor, PendingWire};

pub(super) enum Edit {
    Connect { pending: PendingWire, to: String },
    Disconnect(usize),
    Place { block: Value, at: Pos2 },
    Move { id: String, at: Pos2 },
    Remove(usize),
}

pub(super) fn array(value: &mut Value) -> &mut Vec<Value> {
    if value.is_null() {
        *value = json!([]);
    }
    value.as_array_mut().expect("parsed patch array")
}

pub(super) fn position(document: &mut Value, id: &str, at: Pos2) {
    let xy = &mut document["layout"][id];
    if !xy.is_array() || xy.as_array().is_some_and(|a| a.len() < 2) {
        *xy = json!([0, 0]);
    }
    xy[0] = (at.x.round().clamp(-8192.0, 8192.0) as i32).into();
    xy[1] = (at.y.round().clamp(-8192.0, 8192.0) as i32).into();
}

impl Editor {
    pub(super) fn apply(&mut self, document: &mut Value, edit: Edit, patch: &DevicePatch) {
        match edit {
            Edit::Connect { pending, to } => match pending.moving {
                Some(index) => document["wires"][index]["to"] = to.into(),
                None => array(&mut document["wires"]).push(json!({"from": pending.from, "to": to})),
            },
            Edit::Disconnect(index) => {
                array(&mut document["wires"]).remove(index);
            }
            Edit::Move { id, at } => position(document, &id, at),
            Edit::Place { mut block, at } => {
                let stem: String = block["type"]
                    .as_str()
                    .unwrap()
                    .rsplit('.')
                    .next()
                    .unwrap()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect();
                let id = (1..)
                    .map(|n| format!("{stem}{n}"))
                    .find(|id| {
                        !patch.layout.contains_key(id) && !patch.blocks.iter().any(|b| b.id == *id)
                    })
                    .unwrap();
                block["id"] = id.clone().into();
                array(&mut document["blocks"]).push(block);
                position(document, &id, at);
                self.selected = Some(id);
            }
            Edit::Remove(index) => {
                let id = &patch.blocks[index].id;
                array(&mut document["blocks"]).remove(index);
                if let Some(layout) = document["layout"].as_object_mut() {
                    layout.remove(id);
                }
                if let Some(wires) = document["wires"].as_array_mut() {
                    wires.retain(|wire| {
                        !["from", "to"].iter().any(|side| {
                            wire[*side]
                                .as_str()
                                .and_then(|s| s.rsplit_once('.'))
                                .is_some_and(|(name, _)| name == id)
                        })
                    });
                }
                self.selected = None;
            }
        }
    }
}
