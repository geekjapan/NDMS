// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Factory kit placement follows DrumKitService.cs at ea4778c2.

use std::sync::{Arc, Mutex};

use ndms_instruments::factory_kits::{Kit, factory_kits};
use ndms_project::PreparedAudio;
use ndms_racks::{
    Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState,
    grouping::DRUM_BASE,
    links::{self, LinkOwner},
};
use serde::{Deserialize, Serialize};

use crate::edit::Candidate;
use crate::{
    ClipKind, Command, DeviceId, DeviceKind, EditPreview, ProjectSession, SessionError, Stamp,
    TrackId, TrackKind, TrackReservation, device, rack_edit,
};

mod sound;
pub(crate) use sound::{KitSound, Surface};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FactoryKitDestination {
    NewDrumRack,
    NewRhythm,
    Existing(TrackId),
}

/// Where a kit goes in the Instrument Rack of an existing track.
#[derive(Clone, Copy)]
enum RackSlot {
    /// The Drum Rack that a chain already holds.
    Nested(usize),
    /// A new Drum Rack in place of a chain's instrument.
    Replace(usize),
    /// A new Drum Rack on a chain after the others.
    Append,
}

pub struct FactoryKitWork {
    snapshot: crate::Snapshot,
    stamp: Stamp,
    destination: FactoryKitDestination,
    rack: Option<(DeviceId, RackSlot)>,
    starter_clip: bool,
}

pub struct FactoryKitPreview {
    pub track: TrackId,
    pub pads: usize,
    preview: EditPreview,
}

impl FactoryKitPreview {
    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        session.commit_preview(self.preview)
    }
}

/// A bundled recipe selected by identifier. Constructing it does not access audio assets.
#[derive(Clone, Copy)]
pub struct FactoryKitRecipe(&'static Kit);

impl FactoryKitRecipe {
    pub fn find(id: &str) -> Option<Self> {
        factory_kits().iter().find(|kit| kit.id == id).map(Self)
    }

    /// Identify a rack by the unique kit that matches at least three quarters of its pads.
    pub fn identify_rack(state: &RackState) -> Option<&'static str> {
        let mut best = None;
        let mut best_score = 0;
        let mut second_score = 0;
        for kit in factory_kits() {
            let score =
                kit.pads
                    .iter()
                    .filter(|pad| {
                        state.chains.iter().any(|chain| {
                            chain.trigger == i32::from(pad.note) && chain.name == pad.name
                        })
                    })
                    .count();
            if score > best_score {
                best = Some(kit);
                second_score = best_score;
                best_score = score;
            } else {
                second_score = second_score.max(score);
            }
        }
        best.filter(|kit| best_score * 4 >= kit.pads.len() * 3 && best_score > second_score)
            .map(|kit| kit.id.as_str())
    }

    pub fn name(self) -> &'static str {
        &self.0.name
    }

    pub fn pad_count(self) -> usize {
        self.0.pads.len()
    }

    pub fn rhythm_voice_count(self) -> usize {
        sound::rhythm_pads(self.0).into_iter().flatten().count()
    }

    pub fn drum_rack_state(self) -> Result<ndms_racks::RackState, SessionError> {
        let mut rack = ndms_racks::RackState::empty(RackKind::Drum);
        configure_rack(&mut rack, self.0)?;
        Ok(rack)
    }

    pub fn rhythm_controls(
        self,
        previous: Option<&crate::ScriptRhythmControls>,
    ) -> Result<crate::ScriptRhythmControls, SessionError> {
        device::rhythm::factory_kit_controls(self.0, &sound::rhythm_pads(self.0), previous)
    }

    /// Prepare private backing on the owner worker without publishing to the global kit cache.
    pub fn prepare(self, cancelled: impl Fn() -> bool) -> Result<PreparedFactoryKit, SessionError> {
        Ok(PreparedFactoryKit {
            recipe: self,
            samples: render_samples(self.0, &cancelled)?,
        })
    }
}

#[derive(Clone)]
pub struct PreparedFactoryKit {
    recipe: FactoryKitRecipe,
    samples: Arc<[PreparedAudio]>,
}

impl std::fmt::Debug for PreparedFactoryKit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PreparedFactoryKit")
            .field(&self.recipe.0.id)
            .finish()
    }
}

impl PartialEq for PreparedFactoryKit {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.samples, &other.samples)
    }
}

impl PreparedFactoryKit {
    pub(crate) fn create_reserved_track(
        &self,
        candidate: &mut Candidate<'_>,
        reservation: TrackReservation,
        rhythm: bool,
    ) -> Result<(), SessionError> {
        let track = reservation.id();
        candidate.create_track_with_id(TrackKind::Instrument, self.recipe.name(), Some(track))?;
        insert_instrument(candidate, track, rhythm)?;
        self.install(candidate, track).map(|_| ())
    }

    pub(crate) fn install(
        &self,
        candidate: &mut Candidate<'_>,
        track: TrackId,
    ) -> Result<usize, SessionError> {
        self.install_on_track(candidate, track, false)
    }

    pub(crate) fn replace_track(
        &self,
        candidate: &mut Candidate<'_>,
        track: TrackId,
    ) -> Result<usize, SessionError> {
        self.install_on_track(candidate, track, true)
    }

    fn install_on_track(
        &self,
        candidate: &mut Candidate<'_>,
        track: TrackId,
        preserve_links: bool,
    ) -> Result<usize, SessionError> {
        let index = candidate.track_index(track)?;
        candidate.clip_track(index, ClipKind::Midi)?;
        let kit = self.recipe.0;
        match kind(&candidate.manifest["tracks"][index])? {
            4 => {
                let rack = candidate.ids.0[index]
                    .devices(DeviceKind::Instrument)
                    .first()
                    .copied()
                    .ok_or(SessionError::InvalidEdit("Drum Rack device is unavailable"))?;
                install_rack(candidate, rack, None, kit, &self.samples, preserve_links)?;
                Ok(kit.pads.len())
            }
            12 => {
                let pads = sound::rhythm_pads(kit);
                device::rhythm::install_factory_kit(candidate, index, kit, &pads, &self.samples)?;
                let selected = pads.into_iter().flatten();
                let count = selected.clone().count();
                candidate
                    .prepared_samples
                    .extend(selected.map(|pad| self.samples[pad].clone()));
                Ok(count)
            }
            _ => unreachable!("validated factory kit destination"),
        }
    }
}

fn insert_instrument(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    rhythm: bool,
) -> Result<(), SessionError> {
    device::apply(
        candidate,
        &Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: if rhythm { 12 } else { 4 },
            index: 0,
        },
    )
}

struct CachedKit {
    id: &'static str,
    pads: Arc<[PreparedAudio]>,
}

static CACHE: Mutex<Option<CachedKit>> = Mutex::new(None);

pub fn rendered_factory_kit() -> Option<&'static str> {
    CACHE
        .lock()
        .expect("factory kit cache")
        .as_ref()
        .filter(|kit| kit.pads.iter().all(|pad| pad.check_backing().is_ok()))
        .map(|kit| kit.id)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryKitRow {
    id: String,
    name: String,
    description: String,
    pads: usize,
    rendered: bool,
}

/// The render status includes the last kit prepared in memory and every kit published on disk.
pub fn factory_kit_catalog() -> Vec<FactoryKitRow> {
    let rendered = rendered_factory_kit();
    factory_kits()
        .iter()
        .map(|kit| FactoryKitRow {
            id: kit.id.clone(),
            name: kit.name.clone(),
            description: kit.blurb.clone(),
            pads: kit.pads.len(),
            rendered: rendered == Some(kit.id.as_str())
                || kit.files().is_some_and(|files| files.is_ready()),
        })
        .collect()
}

fn prepare_samples(
    kit: &'static Kit,
    cancelled: &impl Fn() -> bool,
) -> Result<Arc<[PreparedAudio]>, SessionError> {
    let cached = CACHE
        .lock()
        .expect("factory kit cache")
        .as_ref()
        .filter(|entry| entry.id == kit.id)
        .map(|entry| Arc::clone(&entry.pads));
    if let Some(cached) = cached.filter(|pads| pads.iter().all(|pad| pad.check_backing().is_ok())) {
        return Ok(cached);
    }
    let pads = render_samples(kit, cancelled)?;
    *CACHE.lock().expect("factory kit cache") = Some(CachedKit {
        id: &kit.id,
        pads: Arc::clone(&pads),
    });
    Ok(pads)
}

fn render_samples(
    kit: &Kit,
    cancelled: &impl Fn() -> bool,
) -> Result<Arc<[PreparedAudio]>, SessionError> {
    let mut pads = Vec::with_capacity(kit.pads.len());
    for index in 0..kit.pads.len() {
        if cancelled() {
            return Err(SessionError::InvalidEdit("factory kit request cancelled"));
        }
        let (audio, channels) = kit.load_pcm24_pad(index).ok_or(SessionError::InvalidEdit(
            "factory kit pad could not be rendered",
        ))?;
        pads.push(PreparedAudio::stage(Arc::new(audio), channels)?);
    }
    if cancelled() {
        return Err(SessionError::InvalidEdit("factory kit request cancelled"));
    }
    Ok(pads.into())
}

fn kind(track: &serde_json::Value) -> Result<i32, SessionError> {
    let node = &track["instrument"];
    if track["type"] != 1 || (!node["pluginId"].is_null() && node["pluginId"] != "") {
        return Err(SessionError::InvalidEdit(
            "factory kits require a native Drum Rack or Rhythm",
        ));
    }
    match node["kind"].as_i64() {
        Some(4) => Ok(4),
        Some(12) => Ok(12),
        _ => Err(SessionError::InvalidEdit(
            "factory kits require a native Drum Rack or Rhythm",
        )),
    }
}

impl ProjectSession {
    pub fn prepare_factory_kit(
        &self,
        stamp: Stamp,
        destination: FactoryKitDestination,
    ) -> Result<FactoryKitWork, SessionError> {
        self.check_stamp(stamp)?;
        if let FactoryKitDestination::Existing(track) = destination {
            let index = self
                .track_index(track)
                .ok_or(SessionError::UnknownTrack(track))?;
            kind(&self.document().manifest()["tracks"][index])?;
        }
        Ok(FactoryKitWork {
            snapshot: self.current.clone(),
            stamp,
            destination,
            rack: None,
            starter_clip: false,
        })
    }

    pub fn prepare_nested_factory_kit(
        &self,
        stamp: Stamp,
        track: TrackId,
        rack: DeviceId,
        outer_chain: usize,
    ) -> Result<FactoryKitWork, SessionError> {
        self.rack_kit(stamp, track, rack, RackSlot::Nested(outer_chain))
    }

    /// A kit as a nested Drum Rack: in place of the chain's instrument, or on a new chain.
    /// Everything else on the chain stays (RackCard.Chains.cs:383-474).
    pub fn prepare_rack_chain_factory_kit(
        &self,
        stamp: Stamp,
        track: TrackId,
        rack: DeviceId,
        chain: Option<usize>,
    ) -> Result<FactoryKitWork, SessionError> {
        let slot = chain.map_or(RackSlot::Append, RackSlot::Replace);
        self.rack_kit(stamp, track, rack, slot)
    }

    fn rack_kit(
        &self,
        stamp: Stamp,
        track: TrackId,
        rack: DeviceId,
        slot: RackSlot,
    ) -> Result<FactoryKitWork, SessionError> {
        self.check_stamp(stamp)?;
        if self.device_id(track, DeviceKind::Instrument, 0) != Some(rack) {
            return Err(SessionError::InvalidEdit("unknown nested drum rack owner"));
        }
        Ok(FactoryKitWork {
            snapshot: self.current.clone(),
            stamp,
            destination: FactoryKitDestination::Existing(track),
            rack: Some((rack, slot)),
            starter_clip: false,
        })
    }
}

impl FactoryKitWork {
    /// Give a kit track created from the browser a four-beat empty MIDI clip.
    pub fn with_starter_clip(mut self) -> Self {
        self.starter_clip = true;
        self
    }

    /// Render only bundled recipes. No path is accepted from the caller.
    pub fn prepare(
        self,
        id: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<FactoryKitPreview, SessionError> {
        let recipe = FactoryKitRecipe::find(id)
            .ok_or(SessionError::InvalidEdit("unknown factory drum kit"))?;
        let prepared = PreparedFactoryKit {
            recipe,
            samples: prepare_samples(recipe.0, &cancelled)?,
        };
        if cancelled() {
            return Err(SessionError::InvalidEdit("factory kit request cancelled"));
        }
        let mut affected = None;
        let mut count = 0;
        let preview = self.snapshot.build_preview(
            self.stamp,
            |candidate| {
                let track = match self.destination {
                    FactoryKitDestination::Existing(track) => track,
                    FactoryKitDestination::NewDrumRack | FactoryKitDestination::NewRhythm => {
                        candidate.create_track(TrackKind::Instrument, recipe.name())?;
                        let track = candidate.ids.0.last().expect("new kit track").id;
                        insert_instrument(
                            candidate,
                            track,
                            self.destination == FactoryKitDestination::NewRhythm,
                        )?;
                        if self.starter_clip {
                            let index = candidate.track_index(track)?;
                            candidate.insert_clip(index, ClipKind::Midi, serde_json::json!({
                                "startBeat": 0.0, "lengthBeats": 4.0, "active": true, "notes": []
                            }))?;
                        }
                        track
                    }
                };
                count = if let Some((rack, slot)) = self.rack {
                    let chain = open_rack_slot(candidate, rack, slot)?;
                    install_rack(
                        candidate,
                        rack,
                        Some(chain),
                        recipe.0,
                        &prepared.samples,
                        false,
                    )?;
                    recipe.pad_count()
                } else {
                    prepared.install(candidate, track)?
                };
                affected = Some(track);
                Ok(())
            },
            false,
        )?;
        Ok(FactoryKitPreview {
            preview,
            track: affected.expect("kit track selected"),
            pads: count,
        })
    }
}

/// The chain that holds an empty Drum Rack for the kit, or the one it already has.
fn open_rack_slot(
    candidate: &mut Candidate<'_>,
    rack: DeviceId,
    slot: RackSlot,
) -> Result<usize, SessionError> {
    let (chain, edit) = match slot {
        RackSlot::Nested(chain) => return Ok(chain),
        RackSlot::Replace(chain) => (
            chain,
            crate::RackEdit::SetChainInstrument {
                chain,
                instrument_kind: 4,
            },
        ),
        RackSlot::Append => {
            let position = device::position(candidate, rack)?;
            let state = rack_edit::read_at(
                &candidate.document,
                device::get(candidate, position),
                position,
            )?;
            (
                state.chains.len(),
                crate::RackEdit::AddChain {
                    instrument_kind: Some(4),
                },
            )
        }
    };
    crate::rack_transactions::apply(candidate, rack, None, &edit)?;
    Ok(chain)
}

fn install_rack(
    candidate: &mut Candidate<'_>,
    rack: DeviceId,
    outer_chain: Option<usize>,
    kit: &Kit,
    samples: &[PreparedAudio],
    preserve_links: bool,
) -> Result<(), SessionError> {
    let position = device::position(candidate, rack)?;
    let old = device::get(candidate, position);
    let mut root = rack_edit::read_at(&candidate.document, old, position)?;
    let devices = rack_edit::children::Shape::of(&root);
    let previous = old["state"].as_str().map(str::to_owned);
    candidate.state_prune_candidates.extend(previous.clone());
    let (state, host) = if let Some(chain) = outer_chain {
        let Some(child) = root
            .chains
            .get_mut(chain)
            .filter(|_| root.kind == RackKind::Instrument)
            .map(|chain| &mut chain.instrument)
            .filter(|child| child.kind == 4 && child.plugin_id.is_empty())
        else {
            return Err(SessionError::InvalidEdit("unknown nested drum rack"));
        };
        let Payload::Rack(state) = &mut child.payload else {
            return Err(SessionError::InvalidEdit("unknown nested drum rack"));
        };
        (state.as_mut(), DRUM_BASE - chain as i32)
    } else {
        (&mut root, -1)
    };
    if state.kind != RackKind::Drum {
        return Err(SessionError::InvalidEdit("expected a native Drum Rack"));
    }
    let before = preserve_links.then(|| candidate.manifest.clone());
    links::remap_chains(
        &mut candidate.manifest,
        LinkOwner::Track(position.track),
        host,
        &vec![None; state.chains.len()],
    )?;
    if before.is_some_and(|before| before != candidate.manifest) {
        return Err(SessionError::InvalidEdit(
            "factory kit replacement would disconnect rack automation or routing",
        ));
    }
    candidate.sync_track_sidecars()?;
    crate::rack_transactions::midi_learn::remap_chains(
        candidate.document.to_mut(),
        &crate::song_midi::RackScope {
            track: position.track,
            host: -1,
            outer: outer_chain,
        },
        &vec![None; state.chains.len()],
    )?;
    configure_rack(state, kit)?;
    for ((chain, pad), asset) in state.chains.iter_mut().zip(&kit.pads).zip(samples) {
        let audio = asset.audio();
        let channels = asset.channels();
        chain.sampler = Some(EmbeddedSample {
            root: i32::from(pad.note),
            loop_enabled: false,
            channels: i32::from(channels),
            frames: audio.frames.len() as i64,
            sample_rate: f64::from(audio.sample_rate),
            samples: audio
                .frames
                .iter()
                .flat_map(|frame| &frame[..usize::from(channels)])
                .copied()
                .collect(),
        });
    }
    let reference = candidate.stage_rack_state(&root)?;
    if previous.as_ref() != Some(&reference) {
        let after = rack_edit::children::Shape::of(&root);
        rack_edit::children::replace_pads(candidate, rack, &devices, outer_chain, &after);
    }
    crate::edit::object(device::get_mut(candidate, position)?, "rack")?
        .insert("state".into(), serde_json::json!(reference));
    Ok(())
}

fn configure_rack(state: &mut ndms_racks::RackState, kit: &Kit) -> Result<(), SessionError> {
    let selected = (0..kit.pads.len()).map(Some).collect::<Vec<_>>();
    let sound = KitSound::new(kit, &selected)?;
    state.swing = kit.swing;
    state.humanize = kit.humanize;
    state.chains = kit
        .pads
        .iter()
        .zip(sound.effects)
        .map(|(pad, effect)| Chain {
            gain: pad.gain,
            pan: pad.pan,
            trigger: i32::from(pad.note),
            choke_group: i32::from(pad.choke),
            name: pad.name.clone(),
            instrument: Child {
                kind: 1,
                ..Child::default()
            },
            effects: effect
                .into_iter()
                .map(|effect| Child {
                    kind: effect.kind as i32,
                    params: effect.values,
                    ..Child::default()
                })
                .collect(),
            ..Chain::default()
        })
        .collect();
    state.macro_names = sound.names.map(str::to_owned);
    state.macro_values = sound.values;
    state.mappings = sound
        .mappings
        .into_iter()
        .map(|map| {
            let (device, parameter) = match map.surface {
                Surface::Tune => (-2, 2),
                Surface::Decay => (-2, 3),
                Surface::Effect(parameter) => (0, parameter as i32),
            };
            MacroMapping {
                macro_index: map.knob as i32,
                chain: map.slot as i32,
                device,
                parameter,
                min: map.min,
                max: map.max,
                curve: 0,
            }
        })
        .collect();
    state.apply_initial_macros()?;
    Ok(())
}
