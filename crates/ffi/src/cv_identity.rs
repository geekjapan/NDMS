// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use serde_json::Value;

use crate::{NotaResult, state::MASTER_TRACK_ID, tracks::identity::RoutingIdentities};

#[derive(Clone, Copy, Eq, PartialEq)]
struct Endpoint([i32; 12]);

#[derive(Clone, Copy, Eq, PartialEq)]
struct Signature {
    endpoint: Endpoint,
    depth: u64,
    base: u64,
    mode: i32,
}

#[derive(Clone, Copy)]
struct Route {
    signature: Signature,
    id: u64,
}

#[derive(Clone, Default)]
pub(crate) struct CvIdentities(HashMap<i32, Vec<Route>>);

impl CvIdentities {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Retain connection identities when a rack edit moves their logical ports.
    pub(crate) fn rebind_moved(
        &self,
        before: &Value,
        after: &Value,
        ids: &[i32],
        old_routing: &RoutingIdentities,
        new_routing: &RoutingIdentities,
    ) -> Self {
        let mut result = Self::default();
        for (owner, old_routes) in &self.0 {
            let old = owner_routes(before, ids, *owner);
            let mut candidates: HashMap<StablePorts, Vec<Signature>> = HashMap::new();
            for row in owner_routes(after, ids, *owner) {
                if let Some(ports) = stable_ports(row, *owner, ids, new_routing) {
                    candidates
                        .entry(ports)
                        .or_default()
                        .push(signature(row, *owner, ids));
                }
            }
            let rebound = old_routes
                .iter()
                .copied()
                .zip(old)
                .filter_map(|(mut route, row)| {
                    let Some(ports) = stable_ports(row, *owner, ids, old_routing) else {
                        return Some(route);
                    };
                    let matches = candidates.get_mut(&ports)?;
                    let index = matches.iter().position(|next| {
                        next.base == route.signature.base
                            && next.depth == route.signature.depth
                            && next.mode == route.signature.mode
                    })?;
                    route.signature = matches.remove(index);
                    Some(route)
                })
                .collect();
            result.0.insert(*owner, rebound);
        }
        result
    }

    pub(crate) fn get(&self, track: i32, index: usize) -> Option<u64> {
        self.0.get(&track)?.get(index).map(|route| route.id)
    }

    pub(crate) fn rebind(
        &mut self,
        track: i32,
        index: usize,
        row: &Value,
        ids: &[i32],
    ) -> Result<(), NotaResult> {
        let target = self
            .0
            .get_mut(&track)
            .and_then(|routes| routes.get_mut(index))
            .ok_or(NotaResult::InvalidArg)?;
        target.signature = signature(row, track, ids);
        Ok(())
    }

    pub(crate) fn reconcile(
        &self,
        manifest: &Value,
        ids: &[i32],
        mut next: u64,
    ) -> Result<(Self, u64), NotaResult> {
        let tracks = manifest["tracks"]
            .as_array()
            .ok_or(NotaResult::InvalidArg)?;
        if tracks.len() != ids.len() {
            return Err(NotaResult::InvalidArg);
        }
        let owners = std::iter::once((MASTER_TRACK_ID, &manifest["master"]))
            .chain(ids.iter().copied().zip(tracks));
        let mut result = HashMap::new();
        for (track, owner) in owners {
            let Some(links) = owner["cvLinks"]
                .as_array()
                .filter(|links| !links.is_empty())
            else {
                continue;
            };
            let old = self.0.get(&track).map_or(&[][..], Vec::as_slice);
            let signatures = links
                .iter()
                .map(|row| signature(row, track, ids))
                .collect::<Vec<_>>();
            let mut consumed = vec![false; old.len()];
            let mut matches = vec![None; signatures.len()];
            // Match unchanged duplicates first, so inserting a differently configured twin cannot steal an ID.
            for exact in [true, false] {
                for (signature, matched) in signatures.iter().zip(&mut matches) {
                    if matched.is_some() {
                        continue;
                    }
                    if let Some((index, route)) = old.iter().enumerate().find(|(index, route)| {
                        !consumed[*index]
                            && if exact {
                                route.signature == *signature
                            } else {
                                route.signature.endpoint == signature.endpoint
                            }
                    }) {
                        consumed[index] = true;
                        *matched = Some(route.id);
                    }
                }
            }
            let mut routes = Vec::with_capacity(signatures.len());
            for (signature, matched) in signatures.into_iter().zip(matches) {
                let id = if let Some(id) = matched {
                    id
                } else {
                    let id = next;
                    next = next.checked_add(1).ok_or(NotaResult::Unknown)?;
                    id
                };
                routes.push(Route { signature, id });
            }
            result.insert(track, routes);
        }
        Ok((Self(result), next))
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct StablePorts {
    source: (u64, i32),
    target: (u64, i32),
}

fn owner_routes<'a>(manifest: &'a Value, ids: &[i32], owner: i32) -> &'a [Value] {
    let row = if owner == MASTER_TRACK_ID {
        &manifest["master"]
    } else if let Some(index) = ids.iter().position(|&id| id == owner) {
        &manifest["tracks"][index]
    } else {
        return &[];
    };
    row["cvLinks"].as_array().map_or(&[], Vec::as_slice)
}

fn stable_ports(
    row: &Value,
    owner: i32,
    ids: &[i32],
    routing: &RoutingIdentities,
) -> Option<StablePorts> {
    let target_track = match small(row, "targetTrack", -1) {
        -2 => MASTER_TRACK_ID,
        -1 => owner,
        index => *ids.get(usize::try_from(index).ok()?)?,
    };
    let port = |track, kind, device, chain, slot, parameter| {
        let (object_kind, leaf_slot) = match (kind, chain) {
            (0, -1) => (1, device),
            (0, _) => (1, slot),
            (1, _) => (0, -1),
            (2, -1) => (2, device),
            (2, _) => (2, i32::try_from(-1000i64 - i64::from(slot)).ok()?),
            _ => return None,
        };
        Some((
            routing.query(track, device, chain, object_kind, leaf_slot)?,
            parameter,
        ))
    };
    let source = if small(row, "sourceKind", 0) == 0 {
        (
            routing.query(owner, -1, -1, 5, small(row, "source", -1))?,
            -1,
        )
    } else {
        port(
            owner,
            0,
            small(row, "sourceDevice", -1),
            small(row, "sourceChain", -1),
            small(row, "sourceSlot", -1),
            small(row, "sourceParam", -1),
        )?
    };
    let target = port(
        target_track,
        small(row, "targetKind", 0),
        small(row, "device", -1),
        small(row, "targetChain", -1),
        small(row, "targetSlot", -1),
        small(row, "param", -1),
    )?;
    Some(StablePorts { source, target })
}

fn small(row: &Value, field: &str, default: i32) -> i32 {
    row[field]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(default)
}

fn signature(row: &Value, owner: i32, ids: &[i32]) -> Signature {
    let target = match small(row, "targetTrack", -1) {
        -1 => owner,
        -2 => MASTER_TRACK_ID,
        index if index >= 0 => ids.get(index as usize).copied().unwrap_or(0),
        _ => 0,
    };
    Signature {
        endpoint: Endpoint([
            small(row, "sourceKind", 0),
            small(row, "source", -1),
            small(row, "sourceDevice", -1),
            small(row, "sourceChain", -1),
            small(row, "sourceSlot", -1),
            small(row, "sourceParam", -1),
            small(row, "targetKind", 0),
            target,
            small(row, "device", -1),
            small(row, "targetChain", -1),
            small(row, "targetSlot", -1),
            small(row, "param", -1),
        ]),
        depth: row["depth"].as_f64().unwrap_or(1.0).to_bits(),
        base: row["base"].as_f64().unwrap_or(0.0).to_bits(),
        mode: small(row, "mode", 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn presentation_ids_follow_tracks_and_keep_existing_duplicate_configs() {
        let first = json!({"tracks": [{"cvLinks": [
            {"source":3,"targetTrack":1,"depth":0.25},
            {"source":3,"targetTrack":1,"depth":0.75}
        ]}, {}]});
        let (initial, next) = CvIdentities::default()
            .reconcile(&first, &[8, 9], 1)
            .unwrap();
        assert_eq!(initial.get(8, 0), Some(1));
        assert_eq!(initial.get(8, 1), Some(2));
        let reordered_and_inserted = json!({"tracks": [{}, {"cvLinks": [
            {"source":3,"targetTrack":0,"depth":0.5},
            {"source":3,"targetTrack":0,"depth":0.75},
            {"source":3,"targetTrack":0,"depth":0.25}
        ]}]});
        let (updated, next) = initial
            .reconcile(&reordered_and_inserted, &[9, 8], next)
            .unwrap();
        assert_eq!(updated.get(8, 0), Some(3));
        assert_eq!(updated.get(8, 1), Some(2));
        assert_eq!(updated.get(8, 2), Some(1));
        let edited = json!({"tracks": [{}, {"cvLinks": [
            {"source":3,"targetTrack":0,"depth":0.6},
            {"source":3,"targetTrack":0,"depth":0.25}
        ]}]});
        let (edited, next) = updated.reconcile(&edited, &[9, 8], next).unwrap();
        assert_eq!(edited.get(8, 0), Some(3));
        assert_eq!(edited.get(8, 1), Some(1));
        assert_eq!(next, 4);
    }
}
