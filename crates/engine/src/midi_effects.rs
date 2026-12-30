// SPDX-License-Identifier: AGPL-3.0-only

// Rack child CC routing follows Nota DAW ea4778c2's RenderLiveMidi.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi_effects::StepCc;
use ndms_mixer::EffectId;
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
use serde_json::Value;

use crate::{
    MidiEffectObserver, NodeId, RenderError, Renderer, TrackSource, effects::Effects,
    instrument::PlayedInstrument, rack, track_cell::AppliedValue,
};

const _: () = assert!(crate::MIX_FRAMES <= StepCc::HISTORY_FRAMES);

enum CcSource {
    Leaf(usize),
    MidiRack(usize, usize, usize),
    InstrumentRack(Option<usize>, usize, usize),
}

impl CcSource {
    fn order(&self) -> (bool, usize, usize, usize) {
        match *self {
            Self::Leaf(index) => (false, index, 0, 0),
            Self::MidiRack(index, chain, slot) => (false, index, chain, slot),
            Self::InstrumentRack(outer, chain, slot) => {
                (true, outer.map_or(0, |i| i + 1), chain, slot)
            }
        }
    }

    fn steps<'a>(&self, source: &'a PlayedInstrument) -> Option<&'a StepCc> {
        match *self {
            Self::Leaf(index) => source.chain.step_cc(index),
            Self::MidiRack(index, chain, slot) => source.chain.child_step_cc(index, chain, slot),
            Self::InstrumentRack(..) => None,
        }
    }

    fn read(&self, source: &PlayedInstrument) -> Option<f32> {
        match *self {
            Self::InstrumentRack(outer, chain, slot) => {
                source.instrument.rack(outer)?.child_cc_value(chain, slot)
            }
            _ => self.steps(source).map(StepCc::latest),
        }
    }
}

#[derive(Clone, Copy)]
enum Destination {
    Insert {
        slot: usize,
        child: Option<(usize, usize)>,
    },
    RackChild {
        outer: Option<usize>,
        chain: usize,
        slot: usize,
    },
}

pub(crate) struct CcRoute {
    source: CcSource,
    destination: Destination,
    pub parameter: u32,
    min: f32,
    width: f32,
    depth: f32,
    pub value: AppliedValue,
}

impl CcRoute {
    fn scale(&self, lane: f32) -> f32 {
        self.min + self.width * (lane * self.depth).clamp(0., 1.)
    }

    pub(crate) fn insert_value(
        &self,
        source: &TrackSource,
        frame: u64,
        span: &mut usize,
    ) -> Option<f32> {
        if let TrackSource::Instrument(instrument) = source
            && let Some(steps) = self.source.steps(instrument)
        {
            return Some(self.scale(steps.at(frame, span)));
        }
        self.value.get()
    }

    pub(crate) fn insert_child(&self, insert: usize) -> Option<Option<(usize, usize)>> {
        match self.destination {
            Destination::Insert { slot, child } if slot == insert => Some(child),
            _ => None,
        }
    }

    pub(crate) fn drives_insert(
        &self,
        slot: usize,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> bool {
        self.parameter == parameter && self.insert_child(slot) == Some(child)
    }

    pub(crate) fn drives_rack_child(
        &self,
        address: ndms_racks::HostedEffectAddress,
        parameter: u32,
    ) -> bool {
        self.parameter == parameter
            && matches!(
                self.destination,
                Destination::RackChild { outer, chain, slot }
                    if (outer, chain, slot) == (address.drum, address.chain, address.slot)
            )
    }
}

/// A link can outlive its device. Nota plays the song without it (RenderLiveMidi.cpp:211).
struct MissingDevice;

struct CcTarget {
    destination: Destination,
    parameter: u32,
    depth: f32,
}

impl CcTarget {
    fn read(
        value: &Value,
        [device, chain, slot, parameter, depth]: [&str; 5],
    ) -> Result<Option<Self>, MissingDevice> {
        let Some(host) = value[device].as_i64() else {
            return Ok(None);
        };
        let chain = index(&value[chain]);
        let leaf_slot_default = slot == "ccDestSlot" && value[slot].is_null();
        let slot = index(&value[slot]);
        let parameter = value[parameter]
            .as_i64()
            .and_then(|p| u32::try_from(p).ok());
        let depth = (value[depth].as_f64().unwrap_or(1.0) as f32).clamp(0.0, 1.0);
        let destination = if let Ok(insert) = usize::try_from(host) {
            Destination::Insert {
                slot: insert,
                child: chain.zip(slot),
            }
        } else {
            if chain.is_none() && slot.is_none() && matches!(host, -1 | -2) {
                return Ok(None);
            }
            let outer = match host {
                -1 => None,
                ..=-100_000 => {
                    Some(usize::try_from(-100_000_i64 - host).map_err(|_| MissingDevice)?)
                }
                _ => return Err(MissingDevice),
            };
            // Nota's leaf Arp loader uses slot zero when the optional slot is absent.
            let slot = slot.or_else(|| leaf_slot_default.then_some(0));
            let (Some(chain), Some(slot), Some(_)) = (chain, slot, parameter) else {
                return Err(MissingDevice);
            };
            Destination::RackChild { outer, chain, slot }
        };
        Ok(parameter.map(|parameter| Self {
            destination,
            parameter,
            depth,
        }))
    }
}

pub(crate) fn prepare_cc(
    doc: &ProjectDocument,
    effects: &Effects,
    prepared: &[TrackSource],
    notices: &mut Vec<String>,
) -> Result<Vec<Vec<CcRoute>>, RenderError> {
    let tracks = doc.manifest()["tracks"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    tracks
        .iter()
        .zip(prepared)
        .enumerate()
        .map(|(track, (row, prepared))| {
            let TrackSource::Instrument(instrument) = prepared else {
                return Ok(Vec::new());
            };
            let midi = row["midiEffects"].as_array().map_or(&[][..], Vec::as_slice);
            let nested_rows = row["nestedCcRoutes"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            let mut routes = Vec::new();
            let mut add_route = |source, target: Result<Option<CcTarget>, MissingDevice>| {
                let route = match (source, target) {
                    (_, Ok(None)) => return Ok(()),
                    (Some(source), Ok(Some(target))) => {
                        compile_cc(doc, effects, track, row, instrument, source, target)?
                    }
                    (None, Ok(Some(target))) => {
                        if !matches!(target.destination, Destination::RackChild { .. }) {
                            return Ok(());
                        }
                        Err(CcSkip::Missing)
                    }
                    (_, Err(MissingDevice)) => Err(CcSkip::Missing),
                };
                match route {
                    Ok(route) => routes.push(route),
                    Err(CcSkip::Dormant) => {}
                    Err(CcSkip::Missing) => notices.push(crate::skipped::missing(
                        &format!("Track {}", track + 1),
                        CC_LINK,
                    )),
                    Err(CcSkip::Fixed(location, control)) => {
                        notices.push(crate::skipped::fixed(&location, &control, CC_LINK));
                    }
                }
                Ok::<_, RenderError>(())
            };
            for (source, arp) in midi
                .iter()
                .enumerate()
                .filter(|(_, arp)| arp["kind"].as_i64() == Some(0))
            {
                let target = CcTarget::read(
                    arp,
                    [
                        "ccDestDevice",
                        "ccDestChain",
                        "ccDestSlot",
                        "ccDestParam",
                        "ccDepth",
                    ],
                );
                add_route(Some(CcSource::Leaf(source)), target)?;
            }
            for row in nested_rows {
                let target = CcTarget::read(
                    row,
                    ["destDevice", "destChain", "destSlot", "param", "depth"],
                );
                add_route(nested_source(row), target)?;
            }
            routes.sort_by_key(|route| route.source.order());
            Ok(routes)
        })
        .collect()
}

fn nested_source(route: &Value) -> Option<CcSource> {
    let host = route["host"].as_i64()?;
    let chain = index(&route["chain"])?;
    let slot = index(&route["index"])?;
    match host {
        -1 => Some(CcSource::InstrumentRack(None, chain, slot)),
        ..=-100_000 => Some(CcSource::InstrumentRack(
            Some(usize::try_from(-100_000_i64 - host).ok()?),
            chain,
            slot,
        )),
        -99_999..=-1000 => Some(CcSource::MidiRack(
            usize::try_from(-1000_i64 - host).ok()?,
            chain,
            slot,
        )),
        _ => None,
    }
}

fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_i64()?).ok()
}

const CC_LINK: &str = "CC link";

/// Why one CC route stays silent while the rest of the song plays.
enum CcSkip {
    /// The target is bypassed or the chain has no such insert.
    Dormant,
    Missing,
    /// The location and the control that keeps its value.
    Fixed(String, String),
}

fn compile_cc(
    doc: &ProjectDocument,
    effects: &Effects,
    track: usize,
    row: &Value,
    instrument: &PlayedInstrument,
    source: CcSource,
    CcTarget {
        destination,
        parameter,
        depth,
    }: CcTarget,
) -> Result<Result<CcRoute, CcSkip>, RenderError> {
    let (location, kind, range) = match destination {
        Destination::Insert { slot, child } => {
            let device = &row["devices"][slot];
            if device.is_null() || device["bypassed"].as_bool() == Some(true) {
                return Ok(Err(CcSkip::Dormant));
            }
            let location = format!("Track {}, CC target insert {}", track + 1, slot + 1);
            let kind = device["builtinKind"].as_i64().unwrap_or(0);
            let target_kind = if let Some((chain, slot)) = child {
                if kind != 5 {
                    return Ok(Err(CcSkip::Dormant));
                }
                let state = rack::load(doc, device, RackKind::Audio, &location)?;
                let Some(child) = state
                    .chains
                    .get(chain)
                    .and_then(|chain| chain.effects.get(slot))
                else {
                    return Ok(Err(CcSkip::Dormant));
                };
                if child.bypassed {
                    return Ok(Err(CcSkip::Dormant));
                }
                i64::from(child.kind)
            } else {
                kind
            };
            let range = if target_kind == 5 && child.is_none() && parameter < 8 {
                Some((0.0, 1.0))
            } else {
                effect_range(target_kind, parameter)
            };
            let id = EffectId {
                node: NodeId::Track(track),
                slot: Some(slot),
            };
            (
                location,
                target_kind,
                range.filter(|_| effects.supports_cv(id, child, parameter)),
            )
        }
        Destination::RackChild { outer, chain, slot } => {
            let location = format!(
                "Track {}, CC target rack chain {}, audio slot {}",
                track + 1,
                chain + 1,
                slot + 1
            );
            let Some(rack) = instrument
                .instrument
                .rack(outer)
                .filter(|_| source.read(instrument).is_some())
            else {
                return Ok(Err(CcSkip::Missing));
            };
            let device = &row["instrument"];
            let kind = if device["kind"].as_i64() == Some(4) {
                RackKind::Drum
            } else {
                RackKind::Instrument
            };
            let state = rack::load(doc, device, kind, &location)?;
            let state = match outer {
                Some(outer) => state
                    .chains
                    .get(outer)
                    .and_then(|branch| branch.instrument.payload.rack()),
                None => Some(&state),
            };
            let Some(child) = state
                .and_then(|state| state.chains.get(chain))
                .and_then(|chain| chain.effects.get(slot))
            else {
                return Ok(Err(CcSkip::Missing));
            };
            if child.bypassed {
                return Ok(Err(CcSkip::Dormant));
            }
            let range = effect_range(i64::from(child.kind), parameter)
                .filter(|_| rack.supports_chain_parameter(chain, slot, parameter));
            (location, i64::from(child.kind), range)
        }
    };
    let Some((min, max)) = range else {
        let control = crate::skipped::effect_control(kind, parameter);
        return Ok(Err(CcSkip::Fixed(location, control)));
    };
    Ok(Ok(CcRoute {
        source,
        destination,
        parameter,
        min,
        width: max - min,
        depth,
        value: AppliedValue::default(),
    }))
}

fn effect_range(kind: i64, parameter: u32) -> Option<(f32, f32)> {
    u32::try_from(kind)
        .ok()
        .and_then(ndms_effects::builtin_parameters)
        .and_then(|params| params.get(parameter as usize))
        .map(|info| (info.minimum, info.maximum))
}

// Rack MIDI runs during synthesis, so its CC lane here is from the previous pass.
pub(crate) fn update_cc(routes: &[CcRoute], instrument: &mut PlayedInstrument) {
    for route in routes {
        let value = route.source.read(instrument).map(|lane| route.scale(lane));
        route.value.set(value);
        if let (Destination::RackChild { outer, chain, slot }, Some(value)) =
            (route.destination, value)
            && let Some(rack) = instrument.instrument.rack_mut(outer)
        {
            rack.set_chain_parameter(chain, slot, route.parameter, value);
        }
    }
}

pub struct MidiEffectReadback {
    pub track: usize,
    pub slot: usize,
    pub observer: MidiEffectObserver,
}

impl Renderer {
    pub fn applied_midi_cc_parameter(
        &self,
        effect: EffectId,
        child: Option<(usize, usize)>,
        parameter: u32,
    ) -> Option<f32> {
        let NodeId::Track(track) = effect.node else {
            return None;
        };
        let slot = effect.slot?;
        self.midi_cc.get(track)?.iter().rev().find_map(|route| {
            (route.insert_child(slot) == Some(child) && route.parameter == parameter)
                .then(|| route.value.get())
                .flatten()
        })
    }

    pub fn observe_midi_effects(&mut self) -> Vec<MidiEffectReadback> {
        let mut readbacks = Vec::new();
        self.visit_midi_effects(|readback| readbacks.push(readback));
        readbacks
    }

    pub fn enable_midi_effect_observation(&mut self) {
        self.visit_midi_effects(|_| {});
    }

    pub fn midi_effect_observer(&self, track: usize, slot: usize) -> Option<&MidiEffectObserver> {
        let TrackSource::Instrument(source) = self.tracks.get(track)? else {
            return None;
        };
        source.chain.midi_effect_observer(slot)
    }

    fn visit_midi_effects(&mut self, mut register: impl FnMut(MidiEffectReadback)) {
        for (track, source) in self.tracks.iter_mut().enumerate() {
            if let TrackSource::Instrument(source) = source {
                source.chain.observe_leaves(|slot, observer| {
                    register(MidiEffectReadback {
                        track,
                        slot,
                        observer,
                    });
                });
            }
        }
    }
}
