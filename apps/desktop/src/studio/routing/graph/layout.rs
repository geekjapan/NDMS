// SPDX-License-Identifier: AGPL-3.0-only
// Bundle sidecar shape follows Nota ModularView.Global.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use eframe::egui::{self, Pos2, Vec2};
use serde_json::{Map, Value, json};

use super::model::{Graph, Node, NodeId};

const SIDECAR: &str = "modular-global-layout.json";
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const TRACK_NODE_GAP: f32 = 20.0;
pub(super) const COORDINATE_LIMIT: f32 = 1_000_000.0;
pub(super) const MIN_SIZE: Vec2 = egui::vec2(144.0, 118.0);
pub(super) const MAX_SIZE: Vec2 = egui::vec2(460.0, 320.0);

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Placement {
    pub(super) position: Pos2,
    pub(super) size: Vec2,
}

impl Placement {
    pub(super) fn default_for(node: &Node, row: usize) -> Self {
        Self {
            position: egui::pos2(18.0 + 200.0 * node.column as f32, 18.0 + 150.0 * row as f32),
            size: egui::vec2(164.0, if node.scope.is_some() { 146.0 } else { 120.0 }),
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub(super) positions: BTreeMap<NodeId, Placement>,
    pub(super) canvas_placements: BTreeSet<NodeId>,
    pub(super) scroll: Vec2,
    pub(super) changed: bool,
    managed: BTreeMap<NodeId, String>,
}

impl Layout {
    pub(super) fn track_nodes<'a>(
        &self,
        nodes: impl Iterator<Item = &'a Node>,
    ) -> Vec<(&'a Node, Placement)> {
        let row = |node: &Node| usize::from(matches!(node.id, NodeId::Modulator(..)));
        let mut nodes: Vec<_> = nodes.collect();
        nodes.sort_by_key(|node| (row(node), node.column));
        let mut next_left = [f32::NEG_INFINITY; 2];
        let mut next_row_top = f32::NEG_INFINITY;
        nodes
            .into_iter()
            .map(|node| {
                let row = row(node);
                let mut placement = Placement::default_for(node, row);
                // Track edits keep offsets relative to the node's current chain position.
                if let Some(edit) = self.positions.get(&node.id) {
                    if self.canvas_placements.contains(&node.id) {
                        return (node, *edit);
                    }
                    placement.position += edit.position.to_vec2();
                    placement.size = edit.size;
                }
                placement.position.x = placement.position.x.max(next_left[row]);
                next_left[row] = placement.position.x + placement.size.x + TRACK_NODE_GAP;
                if row == 0 {
                    next_row_top =
                        next_row_top.max(placement.position.y + placement.size.y + TRACK_NODE_GAP);
                } else {
                    placement.position.y = placement.position.y.max(next_row_top);
                }
                (node, placement)
            })
            .collect()
    }

    pub(super) fn load(root: &Path, graph: impl FnOnce() -> Graph) -> Self {
        let mut layout = Self::default();
        let Ok(Some(saved)) = read(root) else {
            return layout;
        };
        if let Some(scroll) = pair(&saved["NdmsScroll"]) {
            layout.scroll = scroll.max(Vec2::ZERO);
        }
        for node in graph().nodes {
            let Some(position) = pair(&saved["Nodes"][&node.key]) else {
                continue;
            };
            let size = pair(&saved["NdmsSizes"][&node.key])
                .filter(|size| size.min(MIN_SIZE) == MIN_SIZE && size.max(MAX_SIZE) == MAX_SIZE)
                .unwrap_or_else(|| Placement::default_for(&node, node.row).size);
            layout.positions.insert(
                node.id,
                Placement {
                    position: position.to_pos2(),
                    size,
                },
            );
            layout.managed.insert(node.id, node.key);
        }
        layout
    }

    pub(super) fn save(&mut self, root: &Path, graph: &Graph) -> io::Result<()> {
        let managed: BTreeMap<_, _> = graph
            .nodes
            .iter()
            .filter(|node| self.positions.contains_key(&node.id))
            .map(|node| (node.id, node.key.clone()))
            .collect();
        if !self.changed && self.managed == managed {
            return Ok(());
        }
        let previous = read(root)?;
        let mut saved = previous
            .clone()
            .unwrap_or_else(|| json!({ "Nodes": {}, "Scale": 1.0, "PanX": 0.0, "PanY": 0.0 }));
        let object = saved.as_object_mut().ok_or_else(invalid_layout)?;
        for field in ["Nodes", "NdmsSizes"] {
            let values = object
                .entry(field)
                .or_insert_with(|| Value::Object(Map::new()));
            let values = values.as_object_mut().ok_or_else(invalid_layout)?;
            let mut old: BTreeMap<_, _> = self
                .managed
                .iter()
                .filter_map(|(id, key)| values.remove(key).map(|value| (*id, value)))
                .collect();
            for (id, key) in &managed {
                let position = self.positions[id];
                let pair = if field == "Nodes" {
                    [position.position.x, position.position.y]
                } else {
                    [position.size.x, position.size.y]
                };
                let previous = old.remove(id);
                let tail = previous
                    .as_ref()
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .skip(2);
                let value = Value::Array(
                    pair.into_iter()
                        .map(Value::from)
                        .chain(tail.cloned())
                        .collect(),
                );
                if values.insert(key.clone(), value).is_some() {
                    return Err(invalid_layout());
                }
            }
        }
        object.insert("NdmsScroll".into(), json!([self.scroll.x, self.scroll.y]));
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut temporary, &saved)?;
        temporary.write_all(b"\n")?;
        if temporary.as_file().metadata()?.len() > MAX_BYTES {
            return Err(invalid_layout());
        }
        ndms_storage::sync_staged_entry(temporary.as_file())?;
        if read(root)? != previous {
            return Err(io::Error::other("Routing layout changed on disk."));
        }
        let path = root.join(SIDECAR);
        if previous.is_some() {
            temporary.persist(path)?;
        } else {
            temporary.persist_noclobber(path)?;
        }
        self.managed = managed;
        self.changed = false;
        Ok(())
    }
}

fn read(root: &Path) -> io::Result<Option<Value>> {
    if root.as_os_str().is_empty() {
        return Ok(None);
    }
    if root.canonicalize()? != root {
        return Err(invalid_layout());
    }
    let path = root.join(SIDECAR);
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() => {}
        Ok(_) => return Err(invalid_layout()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = File::open(&path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid_layout());
    }
    let mut data = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err(invalid_layout());
    }
    let value: Value = serde_json::from_slice(&data)?;
    if !value["Nodes"].is_object() {
        return Err(invalid_layout());
    }
    Ok(Some(value))
}

fn invalid_layout() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Modular graph layout sidecar.",
    )
}

fn pair(value: &Value) -> Option<Vec2> {
    let x = value[0].as_f64()? as f32;
    let y = value[1].as_f64()? as f32;
    (x.abs() <= COORDINATE_LIMIT && y.abs() <= COORDINATE_LIMIT).then_some(egui::vec2(x, y))
}
