// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Factory kit placement follows DrumKitService.cs at ea4778c2.

use std::sync::{Arc, Mutex};

use ndms_instruments::factory_kits::{Kit, factory_kits};
use ndms_project::PreparedAudio;
use ndms_racks::{
    Chain, Child, EmbeddedSample, MacroMapping, RackKind,
    links::{self, LinkOwner},
};
use serde::{Deserialize, Serialize};

use crate::edit::Candidate;
use crate::{
    ClipKind, Command, DeviceKind, EditPreview, ProjectSession, SessionError, Stamp, TrackId,
    TrackKind, device, rack_edit,
};

mod sound;
pub(crate) use sound::{KitSound, Surface};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FactoryKitDestination {
    NewDrumRack,
    NewRhythm,
    Existing(TrackId),
}

pub struct FactoryKitWork {
    snapshot: crate::Snapshot,
    stamp: Stamp,
    destination: FactoryKitDestination,
}

pub struct FactoryKitPreview {
    pub track: TrackId,
    pub pads: usize,
    preview: EditPreview,
    backing: Vec<PreparedAudio>,
}

impl FactoryKitPreview {
    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        for sample in &self.backing {
            sample.check_backing()?;
        }
        session.commit_preview(self.preview)
    }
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryKitRow {
    id: String,
    name: String,
    description: String,
    pads: usize,
    rendered: bool,
}

/// Catalog metadata only. The render status reflects the owner's current cache.
pub fn factory_kit_catalog() -> Vec<FactoryKitRow> {
    let rendered = rendered_factory_kit();
    factory_kits()
        .iter()
        .map(|kit| FactoryKitRow {
            id: kit.id.clone(),
            name: kit.name.clone(),
            description: kit.blurb.clone(),
            pads: kit.pads.len(),
            rendered: rendered == Some(kit.id.as_str()),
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
    let mut pads = Vec::with_capacity(kit.pads.len());
    for index in 0..kit.pads.len() {
        if cancelled() {
            return Err(SessionError::InvalidEdit("factory kit request cancelled"));
        }
        let (mut audio, channels) = kit.render_pad(index).ok_or(SessionError::InvalidEdit(
            "factory kit pad could not be rendered",
        ))?;
        for sample in audio.frames.iter_mut().flatten() {
            *sample = (*sample * 8_388_607.0).round_ties_even() / 8_388_608.0;
        }
        pads.push(PreparedAudio::stage(Arc::new(audio), channels)?);
    }
    let pads: Arc<[PreparedAudio]> = pads.into();
    *CACHE.lock().expect("factory kit cache") = Some(CachedKit {
        id: &kit.id,
        pads: Arc::clone(&pads),
    });
    Ok(pads)
}

fn kind(session: &ProjectSession, track: TrackId) -> Result<i32, SessionError> {
    let index = session
        .track_index(track)
        .ok_or(SessionError::UnknownTrack(track))?;
    let track = &session.document().manifest()["tracks"][index];
    let node = &track["instrument"];
    if track["type"] != 1 || node["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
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
            kind(self, track)?;
        }
        Ok(FactoryKitWork {
            snapshot: self.current.clone(),
            stamp,
            destination,
        })
    }
}

impl FactoryKitWork {
    /// Render only bundled recipes. No path is accepted from the caller.
    pub fn prepare(
        self,
        id: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<FactoryKitPreview, SessionError> {
        let kit = factory_kits()
            .iter()
            .find(|kit| kit.id == id)
            .ok_or(SessionError::InvalidEdit("unknown factory drum kit"))?;
        let samples = prepare_samples(kit, &cancelled)?;
        if cancelled() {
            return Err(SessionError::InvalidEdit("factory kit request cancelled"));
        }
        let mut affected = None;
        let mut count = 0;
        let mut backing = Vec::new();
        let preview = self.snapshot.build_preview(
            self.stamp,
            |candidate| {
                let track = match self.destination {
                    FactoryKitDestination::Existing(track) => track,
                    FactoryKitDestination::NewDrumRack | FactoryKitDestination::NewRhythm => {
                        let builtin_kind = if self.destination == FactoryKitDestination::NewDrumRack
                        {
                            4
                        } else {
                            12
                        };
                        candidate.create_track(TrackKind::Instrument, &kit.name)?;
                        let track = candidate.ids.0.last().expect("new kit track").id;
                        device::apply(
                            candidate,
                            &Command::InsertDevice {
                                track,
                                kind: DeviceKind::Instrument,
                                builtin_kind,
                                index: 0,
                            },
                        )?;
                        track
                    }
                };
                let index = candidate.track_index(track)?;
                candidate.clip_track(index, ClipKind::Midi)?;
                let instrument = &candidate.manifest["tracks"][index]["instrument"];
                match instrument["kind"].as_i64() {
                    Some(4) => {
                        install_rack(candidate, index, kit, &samples)?;
                        count = kit.pads.len();
                    }
                    Some(12) => {
                        let pads = sound::rhythm_pads(kit);
                        let sound = KitSound::new(kit, &pads)?;
                        device::rhythm::install_factory_kit(
                            candidate, index, kit, &pads, &samples, &sound,
                        )?;
                        backing.extend(pads.into_iter().flatten().map(|pad| samples[pad].clone()));
                        count = backing.len();
                    }
                    _ => {
                        return Err(SessionError::InvalidEdit(
                            "factory kits require a native Drum Rack or Rhythm",
                        ));
                    }
                }
                affected = Some(track);
                Ok(())
            },
            false,
        )?;
        Ok(FactoryKitPreview {
            preview,
            track: affected.expect("kit track selected"),
            pads: count,
            backing,
        })
    }
}

fn install_rack(
    candidate: &mut Candidate<'_>,
    track: usize,
    kit: &Kit,
    samples: &[PreparedAudio],
) -> Result<(), SessionError> {
    let rack = candidate.ids.0[track]
        .devices(DeviceKind::Instrument)
        .first()
        .copied()
        .ok_or(SessionError::InvalidEdit("Drum Rack device is unavailable"))?;
    let position = device::position(candidate, rack)?;
    let old = device::get(candidate, position);
    let mut state = rack_edit::read_at(&candidate.document, old, position)?;
    if state.kind != RackKind::Drum {
        return Err(SessionError::InvalidEdit("expected a native Drum Rack"));
    }
    links::remap_chains(
        &mut candidate.manifest,
        LinkOwner::Track(track),
        -1,
        &vec![None; state.chains.len()],
    )?;
    let selected = (0..kit.pads.len()).map(Some).collect::<Vec<_>>();
    let sound = KitSound::new(kit, &selected)?;
    state.swing = kit.swing;
    state.humanize = kit.humanize;
    state.chains = kit
        .pads
        .iter()
        .zip(samples)
        .zip(sound.effects)
        .map(|((pad, asset), effect)| {
            let audio = asset.audio();
            let channels = asset.channels();
            Chain {
                gain: pad.gain,
                pan: pad.pan,
                trigger: i32::from(pad.note),
                choke_group: i32::from(pad.choke),
                name: pad.name.clone(),
                instrument: Child {
                    kind: 1,
                    ..Child::default()
                },
                sampler: Some(EmbeddedSample {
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
                }),
                effects: effect
                    .into_iter()
                    .map(|effect| Child {
                        kind: effect.kind as i32,
                        params: effect.values,
                        ..Child::default()
                    })
                    .collect(),
                ..Chain::default()
            }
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
    rack_edit::stage(candidate, position, &state)
}
