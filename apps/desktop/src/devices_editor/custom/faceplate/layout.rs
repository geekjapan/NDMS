// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota FreeCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Control, ControlKind, GRID, HEIGHT, Parameter, Value, WIDTH, json};
use std::collections::HashSet;

fn up(value: f32) -> f32 {
    (value / GRID).ceil() * GRID
}

fn item(param: &Parameter, size: u8) -> Control {
    let mut c = Control::default();
    c.kind = Control::for_parameter(param);
    c.size = size;
    c.param = Some(param.name.clone());
    c
}

fn flow(items: &[Control], width: f32, height: f32, origin: [f32; 2]) -> Vec<Value> {
    let (mut x, mut y, mut row) = (0.0, 0.0, 0.0_f32);
    let mut placed = Vec::new();
    for item in items {
        let [w, h] = item.extent();
        if x > 0.0 && x + w > width {
            x = 0.0;
            y += up(row + GRID);
            row = 0.0;
        }
        if y + h > height {
            break;
        }
        let mut value =
            json!({"type":item.kind,"param":item.param,"x":origin[0]+x,"y":origin[1]+y});
        if item.kind == ControlKind::Knob {
            value["size"] = item.size.into();
        }
        placed.push(value);
        x += up(w + GRID);
        row = row.max(h);
    }
    placed
}

pub(super) fn arrange(card: &Value, parameters: &[Parameter]) -> Vec<Value> {
    let mut groups = Vec::new();
    let mut seen = HashSet::new();
    for section in card["sections"].as_array().into_iter().flatten() {
        let members = section["params"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|name| parameters.iter().find(|p| p.name == name))
            .filter(|p| seen.insert(p.id))
            .map(|p| item(p, 34))
            .collect::<Vec<_>>();
        groups.push((section["title"].as_str().unwrap_or_default(), members));
    }
    if seen.len() < parameters.len() {
        groups.push((
            "",
            parameters
                .iter()
                .filter(|p| !seen.contains(&p.id))
                .map(|p| item(p, 34))
                .collect(),
        ));
    }
    let mut x = GRID;
    let mut placed = Vec::new();
    let height = HEIGHT - 3.0 * GRID - 24.0;
    for (title, items) in groups {
        let room = WIDTH - 3.0 * GRID - x;
        let mut inner = items
            .iter()
            .map(|c| c.extent()[0])
            .reduce(f32::max)
            .unwrap_or(80.0);
        let contents = loop {
            if up(inner) > room {
                let small = parameters.iter().map(|p| item(p, 24)).collect::<Vec<_>>();
                return flow(
                    &small,
                    WIDTH - GRID * 2.0,
                    HEIGHT - GRID * 2.0,
                    [GRID, GRID],
                );
            }
            let cells = flow(&items, inner, height, [x + GRID, GRID + 24.0]);
            if cells.len() == items.len() {
                break cells;
            }
            inner = up(inner + GRID).min(room + GRID);
        };
        let w = up(inner) + GRID * 2.0;
        placed
            .push(json!({"type":"section","title":title,"x":x,"y":GRID,"w":w,"h":HEIGHT-2.0*GRID}));
        placed.extend(contents);
        x += w + GRID;
    }
    placed
}
