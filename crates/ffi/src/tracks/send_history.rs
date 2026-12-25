// SPDX-License-Identifier: AGPL-3.0-only
// Send restoration follows Nota's routing history semantics.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;

use serde_json::Value;

use super::{RETURN_BUSES, acyclic, main_edges, return_index, send_level, set_send, tracks};
use crate::NotaResult;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SendChange {
    pub(crate) before: f32,
    pub(crate) after: f32,
}

pub(crate) type SendChanges = BTreeMap<(i32, i32), SendChange>;

pub(crate) fn merge(earlier: &mut SendChanges, later: SendChanges) {
    for (key, change) in later {
        earlier
            .entry(key)
            .and_modify(|entry| entry.after = change.after)
            .or_insert(change);
    }
    earlier.retain(|_, change| change.before != change.after);
}

fn returns(manifest: &Value, ids: &[i32]) -> [Option<i32>; RETURN_BUSES] {
    let mut result = [None; RETURN_BUSES];
    for (row, &id) in tracks(manifest).iter().zip(ids) {
        if let Some(bus) = return_index(row) {
            result[bus] = Some(id);
        }
    }
    result
}

pub(crate) fn inverse(authored: &SendChanges, live: &Value, live_ids: &[i32]) -> SendChanges {
    let layout = returns(live, live_ids);
    authored
        .iter()
        .filter_map(|(&(source, target), change)| {
            current(live, live_ids, &layout, source, target).map(|value| {
                (
                    (source, target),
                    SendChange {
                        before: value,
                        after: change.before,
                    },
                )
            })
        })
        .collect()
}

fn current(
    manifest: &Value,
    ids: &[i32],
    layout: &[Option<i32>; RETURN_BUSES],
    source: i32,
    target: i32,
) -> Option<f32> {
    let index = ids.iter().position(|&id| id == source)?;
    let bus = layout.iter().position(|&id| id == Some(target))?;
    Some(send_level(&tracks(manifest)[index], bus))
}

pub(crate) fn restore(
    manifest: &mut Value,
    snapshot: &Value,
    ids: &[i32],
    live: (&Value, &[i32]),
    authored: &SendChanges,
    inverse: &mut SendChanges,
) -> Result<(), NotaResult> {
    let (live_manifest, live_ids) = live;
    let layout = returns(snapshot, ids);
    let live_layout = returns(live_manifest, live_ids);
    for (index, &source) in ids.iter().enumerate() {
        let live_row = (live_layout == layout)
            .then(|| live_ids.iter().position(|&id| id == source))
            .flatten()
            .and_then(|index| tracks(live_manifest).get(index));
        let prior = live_row.unwrap_or(&snapshot["tracks"][index]);
        for (bus, target) in layout.iter().enumerate() {
            let level = target
                .and_then(|target| authored.get(&(source, target)).map(|change| change.before))
                .unwrap_or_else(|| send_level(prior, bus));
            set_send(&mut manifest["tracks"][index], bus, level)?;
        }
    }

    if layout.iter().all(Option::is_none) {
        return Ok(());
    }

    let mut edges = main_edges(manifest);
    if acyclic(&edges).is_ok() {
        return Ok(());
    }
    for (source, &source_id) in ids.iter().enumerate() {
        for (bus, target_id) in layout.iter().enumerate() {
            let Some(target_id) = target_id else { continue };
            let Some(target) = ids.iter().position(|id| id == target_id) else {
                continue;
            };
            if send_level(&manifest["tracks"][source], bus) == 0.0
                || send_level(&snapshot["tracks"][source], bus) != 0.0
                || !reaches(&edges, target, source)
            {
                continue;
            }
            let level = current(live_manifest, live_ids, &live_layout, source_id, *target_id)
                .unwrap_or(0.0);
            inverse.insert(
                (source_id, *target_id),
                SendChange {
                    before: level,
                    after: 0.0,
                },
            );
            set_send(&mut manifest["tracks"][source], bus, 0.0)?;
            if let Some(edge) = edges[source].iter().rposition(|&index| index == target) {
                edges[source].remove(edge);
            }
        }
    }
    acyclic(&edges)
}

fn reaches(edges: &[Vec<usize>], from: usize, target: usize) -> bool {
    let mut pending = vec![from];
    let mut visited = vec![false; edges.len()];
    visited[from] = true;
    while let Some(at) = pending.pop() {
        if at == target {
            return true;
        }
        for &next in &edges[at] {
            if let Some(seen) = visited.get_mut(next)
                && !std::mem::replace(seen, true)
            {
                pending.push(next);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn remove_only_new_sends_in_feedback_and_capture_inverse() {
        let ids = [11, 12, 13, 14];
        let before = json!({"tracks": [
            {"sends": [0, 0, 0, 0]},
            {"type": 2, "returnIndex": 0, "mainOutput": 0},
            {"type": 2, "returnIndex": 1, "mainOutput": 0},
            {"type": 2, "returnIndex": 2},
        ]});
        let edited = json!({"tracks": [
            {"sends": [0.2, 0.3, 0.4, 0]},
            {"type": 2, "returnIndex": 0, "mainOutput": -2},
            {"type": 2, "returnIndex": 1, "mainOutput": -2},
            {"type": 2, "returnIndex": 2},
        ]});
        let mut manifest = before.clone();
        let mut inverse = SendChanges::new();
        restore(
            &mut manifest,
            &before,
            &ids,
            (&edited, &ids),
            &SendChanges::new(),
            &mut inverse,
        )
        .unwrap();
        assert_eq!(send_level(&manifest["tracks"][0], 0), 0.0);
        assert_eq!(send_level(&manifest["tracks"][0], 1), 0.0);
        assert_eq!(send_level(&manifest["tracks"][0], 2), 0.4);
        assert_eq!(
            inverse,
            SendChanges::from([
                (
                    (11, 12),
                    SendChange {
                        before: 0.2,
                        after: 0.0
                    }
                ),
                (
                    (11, 13),
                    SendChange {
                        before: 0.3,
                        after: 0.0
                    }
                ),
            ])
        );
    }

    #[test]
    fn inverse_target_is_current_fader_and_roundtrip_group_is_empty() {
        let key = (11, 12);
        let mut changes = SendChanges::from([(
            key,
            SendChange {
                before: 0.0,
                after: 0.2,
            },
        )]);
        let live = json!({"tracks": [{"sends": [0.6]}, {"type": 2, "returnIndex": 0}]});
        assert_eq!(
            inverse(&changes, &live, &[11, 12])[&key],
            SendChange {
                before: 0.6,
                after: 0.0
            }
        );
        merge(
            &mut changes,
            SendChanges::from([(
                key,
                SendChange {
                    before: 0.2,
                    after: 0.0,
                },
            )]),
        );
        assert!(changes.is_empty());
    }

    #[test]
    fn restoring_return_layout_cannot_reuse_a_different_returns_bus() {
        let live = json!({"tracks": [
            {"sends": [0.6, 0, 0, 0]},
            {"type": 2, "returnIndex": 0},
        ]});
        let prior = json!({"tracks": [
            {"sends": [0, 0.4, 0, 0]},
            {"type": 2, "returnIndex": 0},
            {"type": 2, "returnIndex": 1},
        ]});
        let mut manifest = prior.clone();
        manifest["tracks"][0] = live["tracks"][0].clone();
        restore(
            &mut manifest,
            &prior,
            &[11, 12, 13],
            (&live, &[11, 13]),
            &SendChanges::new(),
            &mut SendChanges::new(),
        )
        .unwrap();
        assert_eq!(send_level(&manifest["tracks"][0], 0), 0.0);
        assert_eq!(send_level(&manifest["tracks"][0], 1), 0.4);
    }
}
