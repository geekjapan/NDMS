// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;

use ndms_mixer::EffectId;
use ndms_project::ProjectDocument;
use ndms_racks::RackKind;
use serde_json::Value;

use crate::{
    MidiEffectObserver, NodeId, RenderError, Renderer, TrackSource, effects::Effects,
    instrument::PlayedInstrument, rack,
};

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

    fn read(&self, source: &PlayedInstrument) -> Option<f32> {
        match *self {
            Self::Leaf(index) => source.chain.cc_value(index),
            Self::MidiRack(index, chain, slot) => source.chain.child_cc_value(index, chain, slot),
            Self::InstrumentRack(outer, chain, slot) => {
                source.instrument.rack(outer)?.child_cc_value(chain, slot)
            }
        }
    }
}

pub(crate) struct CcRoute {
    source: CcSource,
    pub slot: usize,
    pub child: Option<(usize, usize)>,
    pub parameter: u32,
    min: f32,
    width: f32,
    depth: f32,
    pub value: Cell<Option<f32>>,
}

struct CcTarget {
    slot: usize,
    child: Option<(usize, usize)>,
    parameter: u32,
    depth: f32,
}

impl CcTarget {
    fn read(value: &Value, fields: [&str; 5]) -> Option<Self> {
        let [device, chain, slot, parameter, depth] = fields;
        Some(Self {
            slot: index(&value[device])?,
            child: index(&value[chain]).zip(index(&value[slot])),
            parameter: u32::try_from(value[parameter].as_i64()?).ok()?,
            depth: (value[depth].as_f64().unwrap_or(1.0) as f32).clamp(0.0, 1.0),
        })
    }
}

pub(crate) fn prepare_cc(
    doc: &ProjectDocument,
    effects: &Effects,
) -> Result<Vec<Vec<CcRoute>>, RenderError> {
    let tracks = doc.manifest()["tracks"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    tracks
        .iter()
        .enumerate()
        .map(|(track, row)| {
            let midi = row["midiEffects"].as_array().map_or(&[][..], Vec::as_slice);
            let nested_rows = row["nestedCcRoutes"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            if nested_rows.iter().any(|route| {
                route["destDevice"].as_i64().is_some_and(|host| host < 0)
                    && index(&route["destChain"]).is_some()
                    && index(&route["param"]).is_some()
            }) {
                return Err(RenderError::Unsupported {
                    location: format!("Track {}", track + 1),
                    feature: "MIDI effect CC destination inside an instrument rack".into(),
                });
            }
            let leaf = midi.iter().enumerate().filter_map(|(source, arp)| {
                if arp["kind"].as_i64() != Some(0) {
                    return None;
                }
                let target = CcTarget::read(
                    arp,
                    [
                        "ccDestDevice",
                        "ccDestChain",
                        "ccDestSlot",
                        "ccDestParam",
                        "ccDepth",
                    ],
                )?;
                Some((CcSource::Leaf(source), target))
            });
            let nested = nested_rows.iter().filter_map(|route| {
                let host = route["host"].as_i64()?;
                let chain = index(&route["chain"])?;
                let slot = index(&route["index"])?;
                let source = match host {
                    -1 => CcSource::InstrumentRack(None, chain, slot),
                    ..=-100_000 => CcSource::InstrumentRack(
                        Some((-100_000_i64).checked_sub(host)? as usize),
                        chain,
                        slot,
                    ),
                    -99_999..=-1000 => {
                        CcSource::MidiRack((-1000_i64).checked_sub(host)? as usize, chain, slot)
                    }
                    _ => return None,
                };
                let target = CcTarget::read(
                    route,
                    ["destDevice", "destChain", "destSlot", "param", "depth"],
                )?;
                Some((source, target))
            });
            let mut routes: Vec<_> = leaf
                .chain(nested)
                .map(|(source, target)| compile_cc(doc, effects, track, row, source, target))
                .filter_map(|route| route.transpose())
                .collect::<Result<_, _>>()?;
            routes.sort_by_key(|route| route.source.order());
            Ok(routes)
        })
        .collect()
}

fn index(value: &Value) -> Option<usize> {
    usize::try_from(value.as_i64()?).ok()
}

fn compile_cc(
    doc: &ProjectDocument,
    effects: &Effects,
    track: usize,
    row: &Value,
    source: CcSource,
    target: CcTarget,
) -> Result<Option<CcRoute>, RenderError> {
    let CcTarget {
        slot,
        child,
        parameter,
        depth,
    } = target;
    let device = &row["devices"][slot];
    if device.is_null() || device["bypassed"].as_bool() == Some(true) {
        return Ok(None);
    }
    let location = format!("Track {}, CC target insert {}", track + 1, slot + 1);
    let kind = device["builtinKind"].as_i64().unwrap_or(0);
    let target_kind = if let Some((chain, slot)) = child {
        if kind != 5 {
            return Ok(None);
        }
        let state = rack::load(doc, device, RackKind::Audio, &location)?;
        let Some(child) = state
            .chains
            .get(chain)
            .and_then(|chain| chain.effects.get(slot))
        else {
            return Ok(None);
        };
        if child.bypassed {
            return Ok(None);
        }
        i64::from(child.kind)
    } else {
        kind
    };
    let metadata = match (target_kind, child) {
        (5, None) if parameter < 8 => Some((0.0, 1.0)),
        (target, _) => u32::try_from(target)
            .ok()
            .and_then(ndms_effects::builtin_parameters)
            .and_then(|params| params.get(parameter as usize))
            .map(|info| (info.minimum, info.maximum)),
    };
    let id = EffectId {
        node: NodeId::Track(track),
        slot: Some(slot),
    };
    let Some((min, max)) = metadata.filter(|_| effects.supports_cv(id, child, parameter)) else {
        return Err(RenderError::Unsupported {
            location,
            feature: "MIDI effect CC destination parameter".into(),
        });
    };
    Ok(Some(CcRoute {
        source,
        slot,
        child,
        parameter,
        min,
        width: max - min,
        depth,
        value: Cell::new(None),
    }))
}

// Instrument-rack MIDI runs after the native render pass reads its CC lane.
pub(crate) fn update_cc(routes: &[CcRoute], instrument: &PlayedInstrument, instrument_rack: bool) {
    for route in routes {
        if matches!(route.source, CcSource::InstrumentRack(..)) != instrument_rack {
            continue;
        }
        route.value.set(
            route
                .source
                .read(instrument)
                .map(|lane| route.min + route.width * (lane * route.depth).clamp(0.0, 1.0)),
        );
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
            (route.slot == slot && route.child == child && route.parameter == parameter)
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
