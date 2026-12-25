// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ndms_instruments::Instrument;
use ndms_project::{ProjectDocument, RackGrainSource};

use crate::state::{Engine, SampleAsset, SampleStorage};
use crate::tracks::identity::RoutingIdentities;
use crate::{NotaEngine, NotaResult, access};

use super::{NotaRackSamplerInfo, read_rack, text_or_empty};

#[derive(Clone)]
struct Binding {
    asset: Arc<SampleAsset>,
    root: i32,
}

#[derive(Clone, Default)]
pub(crate) struct Bindings {
    leaves: HashMap<u64, Binding>,
}

impl Bindings {
    pub(crate) fn reconcile(
        &self,
        routing: &RoutingIdentities,
        tracks: &[i32],
        rate: u32,
        mut next: i64,
    ) -> Result<(Self, i64), NotaResult> {
        if let Some(last) = self.leaves.values().map(|binding| binding.asset.id).max() {
            next = next.max(last.checked_add(1).ok_or(NotaResult::Unknown)?);
        }
        let mut leaves = HashMap::new();
        let mut default_audio = None;
        for (_, leaf) in routing.grain_leaves(tracks) {
            let binding = if let Some(binding) = self.leaves.get(&leaf) {
                binding.clone()
            } else {
                let audio = match &default_audio {
                    Some(audio) => Arc::clone(audio),
                    None => {
                        let audio = Arc::new(
                            Instrument::default_grain_sample(rate)
                                .map_err(|_| NotaResult::InvalidArg)?,
                        );
                        default_audio = Some(Arc::clone(&audio));
                        audio
                    }
                };
                let id = next;
                next = id.checked_add(1).ok_or(NotaResult::Unknown)?;
                Binding {
                    asset: Arc::new(SampleAsset {
                        id,
                        path: PathBuf::new(),
                        storage: SampleStorage::Memory(audio),
                        channels: 1,
                    }),
                    root: 60,
                }
            };
            leaves.insert(leaf, binding);
        }
        Ok((Self { leaves }, next))
    }

    pub(crate) fn replace(
        &mut self,
        leaf: u64,
        asset: SampleAsset,
        root: i32,
    ) -> Result<(), NotaResult> {
        let SampleStorage::Memory(audio) = &asset.storage else {
            return Err(NotaResult::InvalidArg);
        };
        if audio.frames.is_empty() {
            return Err(NotaResult::InvalidArg);
        }
        self.leaves.insert(
            leaf,
            Binding {
                asset: Arc::new(asset),
                root: root.clamp(0, 127),
            },
        );
        Ok(())
    }

    pub(crate) fn sample(&self, id: i64) -> Option<&SampleAsset> {
        self.leaves
            .values()
            .find(|binding| binding.asset.id == id)
            .map(|binding| binding.asset.as_ref())
    }

    pub(crate) fn project(
        &self,
        document: &mut ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
    ) {
        let sources = routing
            .grain_leaves(tracks)
            .filter_map(|(address, leaf)| {
                let binding = self.leaves.get(&leaf)?;
                let SampleStorage::Memory(audio) = &binding.asset.storage else {
                    return None;
                };
                Some((
                    address,
                    RackGrainSource {
                        audio: Arc::clone(audio),
                        root: binding.root,
                    },
                ))
            })
            .collect::<BTreeMap<_, _>>();
        document.set_rack_grain_sources(sources);
    }
}

fn grain_at(engine: &Engine, track: i32, host: i32, chain: i32) -> Option<u64> {
    let rack = read_rack(engine, track, host).ok()?;
    if rack
        .chains
        .get(usize::try_from(chain).ok()?)?
        .instrument
        .kind
        != 10
    {
        return None;
    }
    engine.routing_identities.query(track, host, chain, 0, -1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_grain_set_sample(
    handle: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    path: *const c_char,
    root: i32,
) -> NotaResult {
    let invalid = NotaResult::InvalidArg;
    access(handle, invalid, NotaResult::Unknown, |engine| {
        if grain_at(engine, track, host, chain).is_none() {
            return invalid;
        };
        let Ok(path) = (unsafe { text_or_empty(path) }) else {
            return invalid;
        };
        if path.is_empty() {
            return invalid;
        }
        engine
            .set_rack_grain_sample(track, host, chain, Path::new(path), root)
            .map_or_else(|error| error, |()| NotaResult::Ok)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_grain_info(
    handle: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    out: *mut NotaRackSamplerInfo,
) -> i32 {
    if out.is_null() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(binding) = grain_at(engine, track, host, chain)
            .and_then(|leaf| engine.rack_grains.leaves.get(&leaf))
        else {
            return 0;
        };
        unsafe {
            out.write(NotaRackSamplerInfo {
                sample_id: binding.asset.id,
                root_note: binding.root,
                r#loop: 0,
            });
        }
        1
    })
}
