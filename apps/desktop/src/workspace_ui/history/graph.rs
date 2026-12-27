// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's HistoryGraph.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use ndms_history::Version;

pub(super) struct Row {
    pub version: usize,
    pub lane: usize,
    pub parent: Option<usize>,
}

pub(super) struct Graph {
    pub rows: Vec<Row>,
    pub lanes: usize,
}

impl Graph {
    pub fn new(versions: &[Version]) -> Self {
        let ids: HashMap<_, _> = versions
            .iter()
            .enumerate()
            .map(|(i, version)| (version.id.as_str(), i))
            .collect();
        let parents: Vec<_> = versions
            .iter()
            .map(|version| {
                version
                    .parent
                    .as_deref()
                    .and_then(|id| ids.get(id).copied())
            })
            .collect();
        let mut pending = vec![0; versions.len()];
        for &parent in parents.iter().flatten() {
            pending[parent] += 1;
        }

        // Both writers save UTC timestamps. Trim their different UTC suffixes before sorting.
        let offer = |i: usize| {
            (
                versions[i]
                    .created_at
                    .trim_end_matches('Z')
                    .trim_end_matches("+00:00"),
                i,
            )
        };
        let mut ready: BinaryHeap<_> = (0..versions.len())
            .filter(|&i| pending[i] == 0)
            .map(offer)
            .collect();
        let mut graph = Self {
            rows: Vec::with_capacity(versions.len()),
            lanes: 0,
        };
        let mut arrived = vec![Vec::new(); versions.len()];
        let mut free = BinaryHeap::new();
        let mut locations = vec![0; versions.len()];

        while let Some((_, version)) = ready.pop() {
            let lane = if let Some(&lane) = arrived[version].iter().min() {
                free.extend(
                    arrived[version]
                        .drain(..)
                        .filter(|&other| other != lane)
                        .map(Reverse),
                );
                lane
            } else if let Some(Reverse(lane)) = free.pop() {
                lane
            } else {
                let lane = graph.lanes;
                graph.lanes += 1;
                lane
            };
            let parent = parents[version];
            locations[version] = graph.rows.len();
            graph.rows.push(Row {
                version,
                lane,
                parent,
            });
            if let Some(parent) = parent {
                arrived[parent].push(lane);
                pending[parent] -= 1;
                if pending[parent] == 0 {
                    ready.push(offer(parent));
                }
            } else {
                free.push(Reverse(lane));
            }
        }

        for row in &mut graph.rows {
            row.parent = row.parent.map(|parent| locations[parent]);
        }
        graph
    }
}
