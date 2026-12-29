// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota PatchDocument.cs and DevicePatchView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::Pos2;
use ndms_session::device_patch::DevicePatch;
use serde_json::{Value, json};

use super::{Editor, PendingWire};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Side {
    Input,
    Output,
}

pub(super) enum PortChange {
    Add,
    Rename(usize, String),
    Remove(usize),
}

pub(super) enum Edit {
    Parameter(super::parameters::ParameterEdit),
    Value {
        index: usize,
        name: String,
        value: Option<f64>,
    },
    Text {
        index: usize,
        key: &'static str,
        code: String,
        field: eframe::egui::Id,
    },
    Port {
        index: usize,
        side: Side,
        change: PortChange,
    },
    Connect {
        pending: PendingWire,
        to: String,
    },
    Disconnect(usize),
    Place {
        block: Value,
        at: Pos2,
    },
    Move {
        id: String,
        at: Pos2,
    },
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
    pub(super) fn apply(
        &mut self,
        document: &mut Value,
        edit: Edit,
        patch: &DevicePatch,
    ) -> Result<(), String> {
        match edit {
            Edit::Parameter(param) => param.apply(document)?,
            Edit::Text {
                index, key, code, ..
            } => document["blocks"][index][key] = code.into(),
            Edit::Value { index, name, value } => {
                let params = &mut document["blocks"][index]["params"];
                if let Some(value) = value {
                    params[name] = value.into();
                } else if let Some(values) = params.as_object_mut() {
                    values.remove(&name);
                }
            }
            Edit::Port {
                index,
                side,
                change,
            } => {
                formula_port(document, index, side, change)?;
            }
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
                if let Some(layout) = document.get_mut("layout").and_then(Value::as_object_mut) {
                    layout.remove(id);
                }
                if let Some(wires) = document.get_mut("wires").and_then(Value::as_array_mut) {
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
        Ok(())
    }
}

pub(super) fn update_wires(
    document: &mut Value,
    side: Side,
    id: &str,
    old: &str,
    next: Option<&str>,
) {
    let key = if side == Side::Input { "to" } else { "from" };
    let endpoint = format!("{id}.{old}");
    if let Some(wires) = document.get_mut("wires").and_then(Value::as_array_mut) {
        wires.retain_mut(|wire| {
            if wire[key] != endpoint {
                return true;
            }
            let Some(name) = next else {
                return false;
            };
            wire[key] = format!("{id}.{name}").into();
            true
        });
    }
}

fn formula_port(
    document: &mut Value,
    index: usize,
    side: Side,
    change: PortChange,
) -> Result<(), String> {
    let block = &mut document["blocks"][index];
    let (key, stem) = match side {
        Side::Input => ("inputs", "x"),
        Side::Output => ("outputs", "out"),
    };
    let used = |name: &str| {
        ["inputs", "outputs"].iter().any(|key| {
            block[*key]
                .as_array()
                .is_some_and(|ports| ports.iter().any(|p| p == name))
        })
    };
    let (row, next) = match change {
        PortChange::Add => {
            let next = (1..)
                .map(|n| format!("{stem}{n}"))
                .find(|name| !used(name))
                .unwrap();
            array(&mut block[key]).push(next.into());
            return Ok(());
        }
        PortChange::Rename(row, name) => {
            if name.is_empty()
                || name.contains('.')
                || used(&name)
                || block["params"].get(&name).is_some()
            {
                return Err(format!(
                    "Choose an unused port name without a dot for {}.",
                    block["id"]
                ));
            }
            (row, Some(name))
        }
        PortChange::Remove(row) => (row, None),
    };
    let old = block[key][row].as_str().unwrap().to_owned();
    if let Some(next) = &next {
        block[key][row] = next.clone().into();
    } else {
        array(&mut block[key]).remove(row);
    }
    if side == Side::Input
        && let Some(params) = block["params"].as_object_mut()
        && let Some(value) = params.remove(&old)
        && let Some(next) = &next
    {
        params.insert(next.clone(), value);
    }
    let id = block["id"].as_str().unwrap().to_owned();
    update_wires(document, side, &id, &old, next.as_deref());
    Ok(())
}
