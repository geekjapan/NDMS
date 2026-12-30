// SPDX-License-Identifier: AGPL-3.0-only
// Bundle sidecar shape follows Nota ModularView.Global.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;

use eframe::egui::{self, Pos2, Vec2};
use serde_json::{Map, Value, json};

use crate::devices_editor::ModularCardSize;
use ndms_session::TrackId;

use super::{
    View,
    model::{Graph, Node, NodeId},
    modulators, scope, zoom,
};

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
            size: egui::vec2(
                164.0,
                node.scope
                    .map_or(120.0, |config| config.height + scope::TRACE_MARGIN),
            ),
        }
    }
}

pub(super) struct Layout {
    pub(super) positions: BTreeMap<NodeId, Placement>,
    pub(super) track_positions: BTreeMap<NodeId, Placement>,
    pub(super) card_sizes: BTreeMap<NodeId, ModularCardSize>,
    pub(super) scope_configs: BTreeMap<NodeId, scope::Config>,
    pub(super) track_scrolls: BTreeMap<TrackId, Vec2>,
    pub(super) canvas_placements: BTreeSet<NodeId>,
    pub(super) scroll: Vec2,
    /// The scale of the overview.
    pub(super) scale: f32,
    pub(super) changed: bool,
    managed: BTreeMap<NodeId, String>,
    track_managed: BTreeMap<NodeId, String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            positions: BTreeMap::new(),
            track_positions: BTreeMap::new(),
            card_sizes: BTreeMap::new(),
            scope_configs: BTreeMap::new(),
            track_scrolls: BTreeMap::new(),
            canvas_placements: BTreeSet::new(),
            scroll: Vec2::ZERO,
            scale: 1.0,
            changed: false,
            managed: BTreeMap::new(),
            track_managed: BTreeMap::new(),
        }
    }
}

impl Layout {
    pub(super) fn track_nodes<'a>(
        &self,
        nodes: impl Iterator<Item = &'a Node>,
        graph: &Graph,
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
                if let Some((_, device)) = graph.controls(node.id) {
                    placement.size = card_dimensions(self.card_size(node.id, device.has_small));
                }
                if node.scope.is_none()
                    && let Some(&kind) = graph.modulators.get(&node.id)
                {
                    placement.size = modulators::size(node, kind);
                }
                // Track edits keep offsets relative to the node's current chain position.
                if let Some(edit) = self.track_positions.get(&node.id) {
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

    pub(super) fn card_size(&self, id: NodeId, has_small: bool) -> ModularCardSize {
        match self.card_sizes.get(&id).copied() {
            Some(ModularCardSize::Xs) => ModularCardSize::Xs,
            Some(ModularCardSize::Large) => ModularCardSize::Large,
            _ if has_small => ModularCardSize::Small,
            _ => ModularCardSize::Large,
        }
    }

    pub(super) fn load(root: &Path, graph: impl FnOnce() -> Graph) -> Self {
        let mut layout = Self::default();
        let Ok(Some(saved)) = read(root) else {
            return layout;
        };
        if let Some(scroll) = pair(&saved["NdmsScroll"]) {
            layout.scroll = scroll;
        }
        if let Some(scale) = saved["NdmsScale"].as_f64() {
            layout.scale = zoom::limit(View::Global, scale as f32);
        }
        for node in graph().nodes {
            let track = &saved["NdmsTrackNodes"][&node.key];
            if node.scope.is_some() && track["scope"].is_object() {
                layout
                    .scope_configs
                    .insert(node.id, scope::Config::read(&track["scope"]));
            }
            if let Some(position) = pair(&track["offset"])
                && let Some(size) = dimensions(&node, &track["dimensions"])
            {
                layout.track_positions.insert(
                    node.id,
                    Placement {
                        position: position.to_pos2(),
                        size,
                    },
                );
                if track["absolute"].as_bool() == Some(true) {
                    layout.canvas_placements.insert(node.id);
                }
            }
            if let Some(size) = match track["cardSize"].as_str() {
                Some("XS") => Some(ModularCardSize::Xs),
                Some("S") => Some(ModularCardSize::Small),
                Some("L") => Some(ModularCardSize::Large),
                _ => None,
            } {
                layout.card_sizes.insert(node.id, size);
            }
            if layout.track_positions.contains_key(&node.id)
                || layout.card_sizes.contains_key(&node.id)
                || layout.scope_configs.contains_key(&node.id)
            {
                layout.track_managed.insert(node.id, node.key.clone());
            }
            let Some(position) = pair(&saved["Nodes"][&node.key]) else {
                continue;
            };
            let size = dimensions(&node, &saved["NdmsSizes"][&node.key])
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
        let track_managed: BTreeMap<_, _> = graph
            .nodes
            .iter()
            .filter(|node| {
                self.track_positions.contains_key(&node.id)
                    || self.card_sizes.contains_key(&node.id)
                    || self.scope_configs.contains_key(&node.id)
            })
            .map(|node| (node.id, node.key.clone()))
            .collect();
        if !self.changed && self.managed == managed && self.track_managed == track_managed {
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
        if !track_managed.is_empty() || !self.track_managed.is_empty() {
            let tracks = object.entry("NdmsTrackNodes").or_insert_with(|| json!({}));
            let tracks = tracks.as_object_mut().ok_or_else(invalid_layout)?;
            let mut old: BTreeMap<_, _> = self
                .track_managed
                .iter()
                .filter_map(|(id, key)| tracks.remove(key).map(|value| (*id, value)))
                .collect();
            for (id, key) in &track_managed {
                let mut value = old.remove(id).unwrap_or_else(|| json!({}));
                let fields = value.as_object_mut().ok_or_else(invalid_layout)?;
                if let Some(placement) = self.track_positions.get(id) {
                    fields.insert(
                        "offset".into(),
                        json!([placement.position.x, placement.position.y]),
                    );
                    fields.insert(
                        "dimensions".into(),
                        json!([placement.size.x, placement.size.y]),
                    );
                    fields.insert(
                        "absolute".into(),
                        json!(self.canvas_placements.contains(id)),
                    );
                } else {
                    for key in ["offset", "dimensions", "absolute"] {
                        fields.remove(key);
                    }
                }
                if let Some(size) = self.card_sizes.get(id) {
                    fields.insert(
                        "cardSize".into(),
                        json!(match size {
                            ModularCardSize::Xs => "XS",
                            ModularCardSize::Small => "S",
                            ModularCardSize::Large => "L",
                        }),
                    );
                }
                if let Some(config) = self.scope_configs.get(id) {
                    fields.insert("scope".into(), config.to_json());
                }
                if tracks.insert(key.clone(), value).is_some() {
                    return Err(invalid_layout());
                }
            }
        }
        object.insert("NdmsScroll".into(), json!([self.scroll.x, self.scroll.y]));
        // Nota's own view (Scale, PanX, PanY) stays as Nota wrote it.
        object.insert("NdmsScale".into(), json!(self.scale));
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
        self.track_managed = track_managed;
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

pub(super) fn clamp_size(node: &Node, size: Vec2) -> Vec2 {
    if node.scope.is_some() {
        size.clamp(
            egui::vec2(MIN_SIZE.x, scope::MIN_NODE_HEIGHT),
            egui::vec2(MAX_SIZE.x, scope::MAX_NODE_HEIGHT),
        )
    } else {
        size.clamp(MIN_SIZE, MAX_SIZE)
    }
}

fn dimensions(node: &Node, value: &Value) -> Option<Vec2> {
    pair(value).filter(|size| *size == clamp_size(node, *size))
}

pub(super) fn card_dimensions(size: ModularCardSize) -> Vec2 {
    match size {
        ModularCardSize::Xs => egui::vec2(176.0, 162.0),
        ModularCardSize::Small => egui::vec2(204.0, 234.0),
        ModularCardSize::Large => egui::vec2(288.0, 294.0),
    }
}
