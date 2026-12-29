// SPDX-License-Identifier: AGPL-3.0-only
// Routing identity semantics follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use ndms_engine::{GraphSource, StripIds};
use ndms_project::ProjectDocument;
use ndms_racks::{Child, RackKind, RackState};
use serde_json::Value;

use crate::state::{Engine, MASTER_TRACK_ID};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn fresh_id() -> u64 {
    NEXT_ID
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            (next < i64::MAX as u64).then_some(next.saturating_add(1))
        })
        .unwrap_or(0)
}

// NRK1 stores sound state. Explicit edits carry live lineage through identical slots.
#[derive(Clone, Default)]
pub(crate) struct RoutingIdentities(HashMap<i32, Track>);

#[derive(Clone, Default)]
struct Track {
    id: u64,
    instrument: Option<Device>,
    audio: Vec<Option<Device>>,
    midi: Vec<Option<Device>>,
    modulators: HashMap<i32, u64>,
}

#[derive(Clone, PartialEq)]
struct DeviceKey {
    kind: i64,
    plugin: Option<String>,
}

#[derive(Clone)]
struct Device {
    id: u64,
    key: DeviceKey,
    rack: Option<Rack>,
}

#[derive(Clone)]
struct Rack {
    state: Option<String>,
    chains: Vec<Option<Chain>>,
}

#[derive(Clone)]
struct Chain {
    id: u64,
    instrument: Option<Device>,
    audio: Vec<Option<Device>>,
    midi: Vec<Option<Device>>,
}

impl RoutingIdentities {
    pub(crate) fn reconcile(&self, document: &ProjectDocument, ids: &[i32]) -> Self {
        let manifest = document.manifest();
        let tracks = manifest["tracks"].as_array().into_iter().flatten();
        let owners = std::iter::once((MASTER_TRACK_ID, &manifest["master"]))
            .chain(ids.iter().copied().zip(tracks));
        Self(
            owners
                .map(|(id, row)| (id, track(document, row, self.0.get(&id))))
                .collect(),
        )
    }

    /// The project of a graph with these identities. A missing device has the ID 0.
    pub(crate) fn graph_source(&self, document: ProjectDocument, ids: &[i32]) -> GraphSource {
        let slots = |devices: &[Option<Device>]| -> Vec<u64> {
            (devices.iter())
                .map(|device| device.as_ref().map_or(0, |device| device.id))
                .collect()
        };
        let strip = |id: &i32| {
            let Some(track) = self.0.get(id) else {
                return StripIds::default();
            };
            StripIds {
                id: track.id,
                // No device has the ID of a track.
                instrument: track
                    .instrument
                    .as_ref()
                    .map_or(track.id, |device| device.id),
                midi: slots(&track.midi),
                effects: slots(&track.audio),
            }
        };
        GraphSource {
            document,
            tracks: ids.iter().map(strip).collect(),
            master: strip(&MASTER_TRACK_ID).effects,
        }
    }

    pub(crate) fn rack_plugin_instruments<'a>(
        &'a self,
        track: i32,
        plugin: &'a str,
    ) -> impl Iterator<Item = (i32, i32)> + 'a {
        let rack = self.0.get(&track).and_then(|track| rack_at(track, -1));
        rack.into_iter().flat_map(move |rack| {
            rack.chains
                .iter()
                .enumerate()
                .flat_map(move |(chain, row)| {
                    let leaf = row.as_ref().and_then(|row| row.instrument.as_ref());
                    let direct = leaf
                        .filter(|leaf| leaf.key.plugin.as_deref() == Some(plugin))
                        .map(|_| (-1, chain as i32));
                    let drum = leaf.and_then(|leaf| leaf.rack.as_ref());
                    direct
                        .into_iter()
                        .chain(drum.into_iter().flat_map(move |rack| {
                            rack.chains
                                .iter()
                                .enumerate()
                                .filter_map(move |(pad, row)| {
                                    let leaf = row.as_ref()?.instrument.as_ref()?;
                                    (leaf.key.plugin.as_deref() == Some(plugin))
                                        .then_some((-100_000 - chain as i32, pad as i32))
                                })
                        }))
                })
        })
    }

    pub(crate) fn rack_plugin_effects<'a>(
        &'a self,
        track: i32,
        plugin: &'a str,
    ) -> impl Iterator<Item = (i32, i32, i32)> + 'a {
        let track = self.0.get(&track);
        let instrument = track.and_then(|track| rack_at(track, -1));
        let audio = track
            .into_iter()
            .flat_map(|track| track.audio.iter().enumerate())
            .filter_map(|(slot, device)| {
                Some((i32::try_from(slot).ok()?, device.as_ref()?.rack.as_ref()?))
            });
        let nested = instrument
            .into_iter()
            .flat_map(|rack| rack.chains.iter().enumerate())
            .filter_map(|(slot, chain)| {
                Some((
                    -100_000 - i32::try_from(slot).ok()?,
                    chain.as_ref()?.instrument.as_ref()?.rack.as_ref()?,
                ))
            });
        instrument
            .into_iter()
            .map(|rack| (-1, rack))
            .chain(nested)
            .chain(audio)
            .flat_map(move |(host, rack)| {
                rack.chains
                    .iter()
                    .enumerate()
                    .flat_map(move |(chain, row)| {
                        row.iter()
                            .flat_map(|row| row.audio.iter())
                            .enumerate()
                            .filter_map(move |(slot, child)| {
                                let child = child.as_ref()?;
                                if child.key.kind != -1
                                    || child.key.plugin.as_deref() != Some(plugin)
                                {
                                    return None;
                                }
                                Some((host, i32::try_from(chain).ok()?, i32::try_from(slot).ok()?))
                            })
                    })
            })
    }

    pub(crate) fn renew_grain_leaf(&mut self, track: i32, host: i32, chain: i32) -> Option<u64> {
        let leaf = chain_at_mut(self.0.get_mut(&track)?, host, chain)?
            .instrument
            .as_mut()?;
        if leaf.key.kind != 10 {
            return None;
        }
        leaf.id = fresh_id();
        Some(leaf.id)
    }

    pub(crate) fn grain_leaves<'a>(
        &'a self,
        tracks: &'a [i32],
    ) -> impl Iterator<Item = (ndms_project::RackGrainAddress, u64)> + 'a {
        tracks.iter().enumerate().flat_map(move |(track, id)| {
            let root = self.0.get(id).and_then(|tree| rack_at(tree, -1));
            root.into_iter().flat_map(move |rack| {
                rack.chains
                    .iter()
                    .enumerate()
                    .flat_map(move |(outer, chain)| {
                        let leaf = chain.as_ref().and_then(|chain| chain.instrument.as_ref());
                        let direct = leaf.filter(|leaf| leaf.key.kind == 10).map(|leaf| {
                            (
                                ndms_project::RackGrainAddress {
                                    track,
                                    drum: None,
                                    chain: outer,
                                },
                                leaf.id,
                            )
                        });
                        let drum = leaf.and_then(|leaf| leaf.rack.as_ref());
                        direct
                            .into_iter()
                            .chain(drum.into_iter().flat_map(move |rack| {
                                rack.chains
                                    .iter()
                                    .enumerate()
                                    .filter_map(move |(chain, slot)| {
                                        let leaf = slot.as_ref()?.instrument.as_ref()?;
                                        (leaf.key.kind == 10).then_some((
                                            ndms_project::RackGrainAddress {
                                                track,
                                                drum: Some(outer),
                                                chain,
                                            },
                                            leaf.id,
                                        ))
                                    })
                            }))
                    })
            })
        })
    }

    pub(crate) fn direct_device_ids(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.values().flat_map(|track| {
            track
                .instrument
                .iter()
                .chain(track.audio.iter().flatten())
                .map(|device| device.id)
        })
    }

    pub(crate) fn activity_slots(&self, id: i32) -> (usize, usize) {
        self.0
            .get(&id)
            .map_or((0, 0), |track| (track.audio.len(), track.midi.len()))
    }

    pub(crate) fn query(
        &self,
        id: i32,
        host: i32,
        chain: i32,
        kind: i32,
        slot: i32,
    ) -> Option<u64> {
        if chain < -1 || slot < -1 {
            return None;
        }
        let track = self.0.get(&id)?;
        if chain == -1 {
            return match kind {
                0 => Some(track.instrument.as_ref()?.id),
                1 => Some(at(&track.audio, slot)?.id),
                2 => Some(at(&track.midi, slot)?.id),
                4 => Some(track.id),
                5 => track.modulators.get(&slot).copied(),
                _ => None,
            };
        }
        let chain = at(&rack_at(track, host)?.chains, chain)?;
        match kind {
            0 => Some(chain.instrument.as_ref()?.id),
            1 => Some(at(&chain.audio, slot)?.id),
            2 => Some(at(&chain.midi, slot)?.id),
            3 => Some(chain.id),
            _ => None,
        }
    }
}

fn at<T>(list: &[Option<T>], index: i32) -> Option<&T> {
    list.get(usize::try_from(index).ok()?)?.as_ref()
}

fn rack_at(track: &Track, host: i32) -> Option<&Rack> {
    match host {
        -1 => track.instrument.as_ref()?.rack.as_ref(),
        0.. => at(&track.audio, host)?.rack.as_ref(),
        ..=-100_000 => {
            let rack = track.instrument.as_ref()?.rack.as_ref()?;
            at(&rack.chains, -100_000 - host)?
                .instrument
                .as_ref()?
                .rack
                .as_ref()
        }
        -99_999..=-1000 => at(&track.midi, -1000 - host)?.rack.as_ref(),
        _ => None,
    }
}

fn track(document: &ProjectDocument, row: &Value, old: Option<&Track>) -> Track {
    let id = old.map_or_else(fresh_id, |old| old.id);
    let instrument = root_device(
        document,
        &row["instrument"],
        "kind",
        true,
        old.and_then(|old| old.instrument.as_ref()),
    );
    let audio = root_devices(
        document,
        &row["devices"],
        "builtinKind",
        old.map(|old| old.audio.as_slice()),
    );
    let midi = root_devices(
        document,
        &row["midiEffects"],
        "kind",
        old.map(|old| old.midi.as_slice()),
    );
    let modulators = row["modulators"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let id = row["id"].as_i64().and_then(|id| i32::try_from(id).ok())?;
            Some((
                id,
                old.and_then(|old| old.modulators.get(&id))
                    .copied()
                    .unwrap_or_else(fresh_id),
            ))
        })
        .collect();
    Track {
        id,
        instrument,
        audio,
        midi,
        modulators,
    }
}

fn root_devices(
    document: &ProjectDocument,
    rows: &Value,
    field: &str,
    old: Option<&[Option<Device>]>,
) -> Vec<Option<Device>> {
    rows.as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, row)| {
            let prior = old.and_then(|old| old.get(index)).and_then(Option::as_ref);
            root_device(document, row, field, false, prior)
        })
        .collect()
}

fn root_device(
    document: &ProjectDocument,
    row: &Value,
    field: &str,
    instrument: bool,
    old: Option<&Device>,
) -> Option<Device> {
    let plugin = row["pluginId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let kind = row[field]
        .as_i64()
        .or_else(|| plugin.as_ref().map(|_| -1))?;
    if instrument && kind == -2 {
        return None;
    }
    let key = DeviceKey { kind, plugin };
    let old = old.filter(|device| device.key == key);
    let rack_kind = match (instrument, field, kind) {
        (true, _, 3) => Some(RackKind::Instrument),
        (true, _, 4) => Some(RackKind::Drum),
        (false, "builtinKind", 5) => Some(RackKind::Audio),
        (false, "kind", 6) => Some(RackKind::Midi),
        _ => None,
    };
    let rack = rack_kind.and_then(|kind| {
        let previous = old.and_then(|old| old.rack.as_ref());
        let reference = row["state"].as_str();
        if let Some(previous) = previous
            && previous.state.as_deref() == reference
        {
            return Some(previous.clone());
        }
        let state = ndms_racks::read_state(document, kind, reference).ok()?;
        Some(rack(&state, reference.map(str::to_owned), previous))
    });
    Some(Device {
        id: old.map_or_else(fresh_id, |old| old.id),
        key,
        rack,
    })
}

fn rack(state: &RackState, reference: Option<String>, old: Option<&Rack>) -> Rack {
    let chains = state
        .chains
        .iter()
        .enumerate()
        .map(|(index, chain)| {
            let prior = old
                .and_then(|old| old.chains.get(index))
                .and_then(Option::as_ref);
            let instrument = rack_child(
                &chain.instrument,
                prior.and_then(|old| old.instrument.as_ref()),
            );
            let audio = rack_children(&chain.effects, prior.map(|old| old.audio.as_slice()));
            let midi = rack_children(&chain.midi, prior.map(|old| old.midi.as_slice()));
            let prior_id = prior
                .filter(|old| {
                    instrument.as_ref().map(|child| child.id)
                        == old.instrument.as_ref().map(|child| child.id)
                })
                .map(|old| old.id);
            Some(Chain {
                id: prior_id.unwrap_or_else(fresh_id),
                instrument,
                audio,
                midi,
            })
        })
        .collect();
    Rack {
        state: reference,
        chains,
    }
}

fn rack_children(rows: &[Child], old: Option<&[Option<Device>]>) -> Vec<Option<Device>> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            rack_child(
                row,
                old.and_then(|old| old.get(index)).and_then(Option::as_ref),
            )
        })
        .collect()
}

fn rack_child(child: &Child, old: Option<&Device>) -> Option<Device> {
    let plugin = (!child.plugin_id.is_empty()).then(|| child.plugin_id.clone());
    if child.kind < 0 && plugin.is_none() {
        return None;
    }
    let key = DeviceKey {
        kind: i64::from(child.kind),
        plugin,
    };
    let old = old.filter(|device| device.key == key);
    let nested = child
        .payload
        .rack()
        .map(|state| rack(state, None, old.and_then(|old| old.rack.as_ref())));
    Some(Device {
        id: old.map_or_else(fresh_id, |old| old.id),
        key,
        rack: nested,
    })
}

#[derive(Clone, Copy)]
pub(crate) enum List {
    Top {
        track: i32,
        midi: bool,
    },
    Chains {
        track: i32,
        host: i32,
    },
    Children {
        track: i32,
        host: i32,
        chain: i32,
        midi: bool,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Edit {
    Remove(usize),
    Insert(usize),
    Move(usize, usize),
}

impl Edit {
    fn apply<T>(&self, list: &mut Vec<Option<T>>) {
        match *self {
            Self::Remove(index) if index < list.len() => {
                list.remove(index);
            }
            Self::Insert(index) if index <= list.len() => list.insert(index, None),
            Self::Move(from, to) if from < list.len() && to < list.len() => {
                let moved = list.remove(from);
                list.insert(to, moved);
            }
            _ => (),
        }
    }
}

impl RoutingIdentities {
    pub(crate) fn edit(&mut self, list: List, edit: Edit) {
        match list {
            List::Top { track, midi } => {
                if let Some(track) = self.0.get_mut(&track) {
                    edit.apply(if midi {
                        &mut track.midi
                    } else {
                        &mut track.audio
                    });
                }
            }
            List::Chains { track, host } => {
                if let Some(rack) = self
                    .0
                    .get_mut(&track)
                    .and_then(|track| rack_at_mut(track, host))
                {
                    edit.apply(&mut rack.chains);
                }
            }
            List::Children {
                track,
                host,
                chain,
                midi,
            } => {
                if let Some(list) = self.children_mut(track, host, chain, midi) {
                    edit.apply(list);
                }
            }
        }
    }

    pub(crate) fn replace_instrument(&mut self, track: i32, child: Option<(i32, i32)>) {
        let Some(track) = self.0.get_mut(&track) else {
            return;
        };
        if let Some((host, chain)) = child {
            if let Some(chain) = chain_at_mut(track, host, chain) {
                chain.instrument = None;
                chain.id = fresh_id();
            }
        } else {
            track.instrument = None;
        }
    }

    pub(crate) fn transfer_child(
        &mut self,
        track: i32,
        host: i32,
        midi: bool,
        from: (i32, usize),
        to: (i32, usize),
    ) {
        let Some(source) = self.children_mut(track, host, from.0, midi) else {
            return;
        };
        if from.1 >= source.len() {
            return;
        }
        let child = source.remove(from.1);
        if let Some(destination) = self.children_mut(track, host, to.0, midi)
            && to.1 <= destination.len()
        {
            destination.insert(to.1, child);
        }
    }

    pub(crate) fn transfer_top(
        &mut self,
        source: i32,
        dest: i32,
        midi: Option<bool>,
        from: usize,
        to: usize,
    ) {
        let Some(source) = self.0.get_mut(&source) else {
            return;
        };
        let device = match midi {
            None => source.instrument.take(),
            Some(midi) => {
                let list = if midi {
                    &mut source.midi
                } else {
                    &mut source.audio
                };
                if from >= list.len() {
                    return;
                }
                list.remove(from)
            }
        };
        let Some(dest) = self.0.get_mut(&dest) else {
            return;
        };
        match midi {
            None => dest.instrument = device,
            Some(midi) => {
                let list = if midi {
                    &mut dest.midi
                } else {
                    &mut dest.audio
                };
                if to <= list.len() {
                    list.insert(to, device);
                }
            }
        }
    }

    pub(crate) fn group(&mut self, track: i32, host: i32, audio: Range<usize>, midi: Range<usize>) {
        let Some(track) = self.0.get_mut(&track) else {
            return;
        };
        if audio.end > track.audio.len() || midi.end > track.midi.len() {
            return;
        }
        let instrument_rack = host == -1;
        let kind = if instrument_rack {
            3
        } else if host < -1 {
            6
        } else {
            5
        };
        let chain = Chain {
            id: fresh_id(),
            instrument: instrument_rack.then(|| track.instrument.take()).flatten(),
            audio: track.audio.drain(audio.clone()).collect(),
            midi: track.midi.drain(midi.clone()).collect(),
        };
        let container = Some(Device {
            id: fresh_id(),
            key: DeviceKey { kind, plugin: None },
            rack: Some(Rack {
                state: None,
                chains: vec![Some(chain)],
            }),
        });
        if instrument_rack {
            track.instrument = container;
        } else if host < -1 {
            track.midi.insert(midi.start, container);
        } else {
            track.audio.insert(audio.start, container);
        }
    }

    pub(crate) fn ungroup(&mut self, track: i32, host: i32, index: usize) {
        let Some(track) = self.0.get_mut(&track) else {
            return;
        };
        let Some(chain) = rack_at_mut(track, host).and_then(|rack| rack.chains.first_mut()?.take())
        else {
            return;
        };
        match host {
            -1 => {
                track.instrument = chain.instrument;
                track.audio.splice(..0, chain.audio);
                track.midi.extend(chain.midi);
            }
            ..=-2 => {
                track.midi.splice(index..=index, chain.midi);
            }
            _ => {
                track.audio.splice(index..=index, chain.audio);
            }
        }
    }

    fn children_mut(
        &mut self,
        track: i32,
        host: i32,
        chain: i32,
        midi: bool,
    ) -> Option<&mut Vec<Option<Device>>> {
        let chain = chain_at_mut(self.0.get_mut(&track)?, host, chain)?;
        Some(if midi {
            &mut chain.midi
        } else {
            &mut chain.audio
        })
    }

    pub(crate) fn install(self, engine: &mut Engine) {
        let ids = (0..engine.track_count() as usize)
            .filter_map(|index| engine.track_id(index))
            .collect::<Vec<_>>();
        engine.routing_identities = Arc::new(self.reconcile(engine.document(), &ids));
    }
}

fn chain_at_mut(track: &mut Track, host: i32, chain: i32) -> Option<&mut Chain> {
    let rack = rack_at_mut(track, host)?;
    rack.chains.get_mut(usize::try_from(chain).ok()?)?.as_mut()
}

fn rack_at_mut(track: &mut Track, host: i32) -> Option<&mut Rack> {
    let rack = match host {
        -1 => track.instrument.as_mut()?.rack.as_mut()?,
        0.. => track
            .audio
            .get_mut(host as usize)?
            .as_mut()?
            .rack
            .as_mut()?,
        ..=-100_000 => {
            let root = track.instrument.as_mut()?.rack.as_mut()?;
            root.state = None;
            let chain = root.chains.get_mut((-100_000 - host) as usize)?.as_mut()?;
            chain.instrument.as_mut()?.rack.as_mut()?
        }
        -99_999..=-1000 => track
            .midi
            .get_mut((-1000 - host) as usize)?
            .as_mut()?
            .rack
            .as_mut()?,
        _ => return None,
    };
    rack.state = None;
    Some(rack)
}
pub(crate) fn with_edit<T>(
    engine: &mut Engine,
    transact: impl FnOnce(&mut Engine) -> Result<T, crate::NotaResult>,
    adjust: impl FnOnce(&mut RoutingIdentities, &T),
) -> Result<T, crate::NotaResult> {
    let mut prior = (*engine.routing_identities).clone();
    let result = transact(engine)?;
    adjust(&mut prior, &result);
    prior.install(engine);
    Ok(result)
}
