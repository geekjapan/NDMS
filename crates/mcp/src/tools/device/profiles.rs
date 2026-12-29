// SPDX-License-Identifier: AGPL-3.0-only
// Audio device profiles adapted from Nota ea4778c2 (DeviceTools.cs, DeviceInterfaceTools.cs).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{Effect, EffectObserver, EqAnnotations, ProcessContext};
use ndms_session::read_eq_annotation_state;

use super::{
    Command, DeviceKind, EffectReadings, HostPublications, ProjectDocument, ProjectSession,
    Resolved, Value, json, raw, session_error, sidechain_source,
};

mod color;
mod dynamic_eq;
mod dynamics;
mod guides;
mod measure;
mod modulation;
mod reading;
mod rhythmic;
mod units;

use reading::{Reading, Readout};
use units::{Part, Setter, describe, nothing_changed};

const LEVEL: i32 = 18;
const LENS: i32 = 22;
const DYNAMIC_EQ: i32 = 13;

pub(super) struct Profile {
    kind: i32,
    pub slug: &'static str,
    guide: &'static str,
    readouts: &'static [Readout],
    /// How many scope slots the readouts need.
    scope: usize,
    set: Option<Setter>,
    part: Option<Part>,
}

impl Profile {
    const fn read(
        kind: i32,
        slug: &'static str,
        guide: &'static str,
        readouts: &'static [Readout],
        scope: usize,
    ) -> Self {
        Self {
            kind,
            slug,
            guide,
            readouts,
            scope,
            set: None,
            part: None,
        }
    }

    const fn set(self, set: Setter) -> Self {
        Self {
            set: Some(set),
            ..self
        }
    }

    const fn part(self, part: Part) -> Self {
        Self {
            part: Some(part),
            ..self
        }
    }
}

static PROFILES: [Profile; 18] = [
    Profile::read(
        1,
        "nota-compressor",
        guides::COMPRESSOR,
        dynamics::COMPRESSOR,
        dynamics::COMPRESSOR_SCOPE,
    ),
    Profile::read(
        4,
        "nota-utility",
        guides::UTILITY,
        measure::UTILITY,
        measure::UTILITY_SCOPE,
    ),
    Profile::read(
        6,
        "nota-valve",
        guides::VALVE,
        color::VALVE,
        color::VALVE_SCOPE,
    ),
    Profile::read(
        7,
        "nota-auto-filter",
        guides::AUTO_FILTER,
        modulation::AUTO_FILTER,
        modulation::AUTO_FILTER_SCOPE,
    ),
    Profile::read(
        8,
        "nota-vintage",
        guides::VINTAGE,
        color::VINTAGE,
        color::VINTAGE_SCOPE,
    ),
    Profile::read(9, "nota-orbit", guides::ORBIT, modulation::ORBIT, 32),
    Profile::read(
        10,
        "nota-auto-shift",
        guides::AUTO_SHIFT,
        rhythmic::AUTO_SHIFT,
        rhythmic::AUTO_SHIFT_SCOPE,
    ),
    Profile::read(
        11,
        "nota-beat-repeat",
        guides::BEAT_REPEAT,
        rhythmic::BEAT_REPEAT,
        rhythmic::BEAT_REPEAT_SCOPE,
    ),
    Profile::read(
        12,
        "nota-crush",
        guides::CRUSH,
        color::CRUSH,
        color::CRUSH_SCOPE,
    ),
    Profile::read(
        DYNAMIC_EQ,
        "nota-dynamic-eq",
        guides::DYNAMIC_EQ,
        dynamic_eq::READOUTS,
        dynamic_eq::SCOPE,
    )
    .set(dynamic_eq::SET)
    .part(dynamic_eq::BAND),
    Profile::read(
        14,
        "nota-ceiling",
        guides::CEILING,
        dynamics::CEILING,
        dynamics::CEILING_SCOPE,
    ),
    Profile::read(
        17,
        "nota-forge",
        guides::FORGE,
        color::FORGE,
        color::FORGE_SCOPE,
    )
    .set(color::FORGE_SET)
    .part(color::FORGE_STAGE),
    Profile::read(LEVEL, "nota-level", guides::LEVEL, dynamics::LEVEL, 21).set(dynamics::LEVEL_SET),
    Profile::read(
        19,
        "nota-shutter",
        guides::SHUTTER,
        rhythmic::SHUTTER,
        rhythmic::SHUTTER_SCOPE,
    ),
    Profile::read(LENS, "nota-lens", guides::LENS, measure::LENS, 0),
    Profile::read(23, "nota-flanger", guides::FLANGER, modulation::FLANGER, 32)
        .set(modulation::FLANGER_SET),
    Profile::read(24, "nota-phaser", guides::PHASER, modulation::PHASER, 32)
        .set(modulation::PHASER_SET),
    Profile::read(25, "nota-chorus", guides::CHORUS, modulation::CHORUS, 32)
        .set(modulation::CHORUS_SET),
];

pub(super) fn find(family: DeviceKind, kind: i32) -> Option<&'static Profile> {
    PROFILES
        .iter()
        .find(|profile| family == DeviceKind::Audio && profile.kind == kind)
}

/// Devices in a rack chain have raw parameters only.
pub(super) fn of(device: &Resolved<'_>) -> Option<&'static Profile> {
    find(device.address.chain, device.kind).filter(|_| device.address.rack.is_none())
}

/// Writes of one call, checked in full before the first of them is returned.
struct Plan {
    changes: Vec<(usize, f64)>,
    reference: Option<i64>,
    text: Option<(usize, [Option<String>; 2])>,
}

impl Profile {
    pub fn identify(&self, identity: &mut Value) {
        identity["profile"] = json!(self.slug);
        identity["profileVersion"] = json!(1);
    }

    pub fn describe(&self) -> Value {
        // The compressor has no live line, and Lens reports its texts by name.
        let live = (!matches!(self.kind, 1 | LENS)).then_some(("live", "string"));
        let readouts: Vec<_> = [("summary", "string")]
            .into_iter()
            .chain(live)
            .chain(self.readouts.iter().map(|&(name, kind, _)| (name, kind)))
            .map(|(name, kind)| json!({"name":name,"type":kind}))
            .collect();
        let parts: Vec<_> = self
            .part
            .iter()
            .map(|part| {
                json!({
                    "name":part.name,"count":part.count,"indexType":"integer",
                    "indexDescription":part.index_description,"guide":part.setter.guide,
                    "values":describe(part.setter.specs)
                })
            })
            .collect();
        let actions = if self.kind == LEVEL {
            json!([{"name":"match","description":super::actions::level::MATCH_DESCRIPTION}])
        } else {
            json!([])
        };
        json!({
            "slug":self.slug,"version":1,"guide":self.guide,
            "setGuide":self.set.as_ref().map(|set| set.guide),
            "values":self.set.as_ref().map_or(vec![], |set| describe(set.specs)),
            "parts":parts,"readouts":readouts,"readOptions":[],"actions":actions
        })
    }

    fn read_values(&self, reading: &Reading, summary: &Value, live: &Value) -> Value {
        let mut values = json!({"summary":summary});
        if !matches!(self.kind, 1 | LENS) {
            values["live"] = live.clone();
        }
        for (name, _, value) in self.readouts {
            values[*name] = value(reading);
        }
        values
    }

    fn plan(
        &self,
        name: &str,
        parameters: &[Value],
        args: &Value,
        correction: Option<f32>,
    ) -> Result<Plan, String> {
        let values = match &args["values"] {
            Value::Null => None,
            Value::Object(values) => Some(values),
            _ => return Err("values: expected an object".into()),
        };
        let mut errors = Vec::new();
        let mut setter = None;
        if let Some(part) = args["part"].as_str() {
            let index = &args["partIndex"];
            match self
                .part
                .as_ref()
                .filter(|known| known.name.eq_ignore_ascii_case(part))
            {
                None => errors.push(format!(
                    "part: {name} has no part \"{part}\" (see describe_device parts)"
                )),
                Some(_) if index.is_null() => errors.push("partIndex: required with part".into()),
                Some(part) => match index.as_i64().filter(|&n| i32::try_from(n).is_ok()) {
                    None => errors.push("partIndex: expected integer".into()),
                    Some(index) => {
                        let index = usize::try_from(index - 1)
                            .ok()
                            .filter(|&index| index < part.count);
                        setter = Some((&part.setter, index.ok_or(part.range_error)));
                    }
                },
            }
        } else if values.is_some() {
            match &self.set {
                Some(set) => setter = Some((set, Ok(0))),
                None => errors.push(no_values(name)),
            }
        } else if args["raw"].is_null() {
            errors.push("values, part or raw: nothing to change".into());
        }
        let raw = if args["raw"].is_null() {
            Vec::new()
        } else {
            raw::parse(&args["raw"], parameters).unwrap_or_else(|error| {
                let detail = error.strip_prefix("Nothing changed. ").unwrap_or(&error);
                errors.push(detail.into());
                Vec::new()
            })
        };
        if !errors.is_empty() {
            return Err(nothing_changed(&errors));
        }
        let Some((setter, part)) = setter else {
            return Ok(Plan {
                changes: raw,
                reference: None,
                text: None,
            });
        };
        let empty = Default::default();
        let values = values.unwrap_or(&empty);
        let mut edit = setter.edit(part, parameters, values, correction)?;
        for (index, value) in raw {
            edit.put(index, value);
        }
        let texts = ["label", "note"].map(|name| values.get(name)?.as_str().map(str::to_owned));
        Ok(Plan {
            reference: units::whole(values, "referenceTrackId"),
            text: texts
                .iter()
                .any(Option::is_some)
                .then_some((edit.part, texts)),
            changes: edit.changes,
        })
    }

    /// The parameter writes for a snapshot that has no routes, texts or meters.
    pub fn parameter_changes(
        &self,
        name: &str,
        parameters: &[Value],
        args: &Value,
    ) -> Result<Vec<(usize, f64)>, String> {
        let plan = self.plan(name, parameters, args, None)?;
        if plan.reference.is_some() {
            return Err("referenceTrackId: set the key track of this device instead".into());
        }
        if plan.text.is_some() {
            return Err("label, note: band texts are unavailable here".into());
        }
        Ok(plan.changes)
    }

    pub fn changes(
        &self,
        target: &Resolved<'_>,
        parameters: &[Value],
        args: &Value,
        correction: Option<f32>,
    ) -> Result<Vec<Command>, String> {
        let identity = target.identity();
        let name = identity["name"].as_str().unwrap_or(self.slug);
        let plan = self.plan(name, parameters, args, correction)?;
        let device = target.id;
        let mut commands: Vec<_> = plan
            .changes
            .into_iter()
            .map(|(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect();
        if let Some((band, [label, note])) = plan.text {
            commands.push(Command::SetEqBandText {
                device,
                band,
                label,
                note,
            });
        }
        if let Some(reference) = plan.reference {
            let source = if reference < 0 {
                None
            } else {
                Some(
                    serde_json::from_value(json!(reference))
                        .map_err(|_| "referenceTrackId: unknown track id")?,
                )
            };
            commands.push(Command::SetTrackSidechain {
                track: target.address.track,
                device_index: Some(target.address.index as usize),
                source,
                part: None,
                tap_pre: None,
                gain_db: None,
            });
        }
        Ok(commands)
    }
}

pub(super) fn no_values(name: &str) -> String {
    format!("values: {name} has no values in units; use raw (see describe_device parameters)")
}

/// The meters of an insert that is running in the current graph.
pub(super) fn observer<'a>(
    host: &'a HostPublications,
    device: &Resolved<'_>,
    session: &ProjectSession,
    transport: crate::TransportView,
) -> Option<&'a (f64, EffectObserver)> {
    let readings: &EffectReadings = host.effect_readings.as_deref()?;
    (transport.playing && readings.stamp == session.stamp())
        .then(|| readings.effects.get(&device.id))
        .flatten()
}

/// The gain Nota Level's Auto mode holds. A stopped project restarts it from 0 dB. A playing
/// one whose meters are not published yet has no known gain.
pub(super) fn level_correction(
    device: &Resolved<'_>,
    observed: Option<&(f64, EffectObserver)>,
    playing: bool,
) -> Option<f32> {
    if device.kind != LEVEL {
        return None;
    }
    let mut scope = [0.; 21];
    match observed {
        Some((_, observer)) => (observer.read_scope(&mut scope) > 12).then_some(scope[12]),
        None => (!playing).then_some(0.),
    }
}

/// An idle copy renders one silent block, so its meters hold the values of its settings.
fn idle_observer(effect: &mut Effect, document: &ProjectDocument) -> Option<EffectObserver> {
    let observer = effect.enable_observation()?;
    let transport = &document.manifest()["transport"];
    let number = |key: &str, default| transport[key].as_f64().unwrap_or(default);
    effect.process(
        &mut [[0.; 2]; 128],
        ProcessContext {
            start_frame: 0,
            beat: f64::NAN,
            bpm: number("bpm", 120.),
            playing: false,
            beats_per_bar: number("timeSigNumerator", 4.) * 4. / number("timeSigDenominator", 4.),
            sidechain: None,
        },
    );
    Some(observer)
}

pub(super) struct Context<'a> {
    pub device: &'a Resolved<'a>,
    pub document: &'a ProjectDocument,
    pub session: &'a ProjectSession,
    pub observed: Option<&'a (f64, EffectObserver)>,
    /// The device prepared from its saved state, with the scale it follows.
    pub effect: Option<Effect>,
}

impl Profile {
    pub fn readouts(
        &self,
        parameters: &[Value],
        summary: &Value,
        live: &Value,
        context: Context<'_>,
    ) -> Result<Value, String> {
        let Context {
            device,
            document,
            session,
            observed,
            mut effect,
        } = context;
        let mut parameters: Vec<f32> = parameters
            .iter()
            .map(|parameter| parameter["value"].as_f64().unwrap_or_default() as f32)
            .collect();
        if let Some(scale) = super::text::followed_scale(device, session) {
            scale.copy_to(|index, value| parameters[index] = value);
        }
        let idle = match (&observed, &mut effect) {
            (None, Some(effect)) => idle_observer(effect, document),
            _ => None,
        };
        let observer = observed.map(|(_, observer)| observer).or(idle.as_ref());
        let mut scope = vec![0.; self.scope];
        let count = observer.map_or(0, |observer| observer.read_scope(&mut scope));
        scope.truncate(count);
        let text = |id| {
            effect
                .as_ref()
                .filter(|_| self.kind == LENS)
                .and_then(|effect| effect.device_text_observed(id, observer))
                .unwrap_or_default()
        };
        let texts = [1, 2, 3, 4].map(text);
        let bands = if self.kind == DYNAMIC_EQ {
            let bytes = read_eq_annotation_state(document, device.node).map_err(session_error)?;
            EqAnnotations::parse(bytes.as_deref())
                .map_err(|_| "Invalid EQ annotations")?
                .iter()
                .map(|(label, note)| (label.to_owned(), note.to_owned()))
                .collect()
        } else {
            Vec::new()
        };
        let reading = Reading {
            parameters,
            scope,
            observed: observed.is_some(),
            bypassed: device.node["bypassed"] == true,
            source_name: source_name(device.node, session),
            source: sidechain_source(device.node, session).0,
            texts,
            bands,
        };
        Ok(self.read_values(&reading, summary, live))
    }
}

/// Nota Level's readouts for a measurement the running insert took.
pub(super) fn measured_level(
    parameters: &[f32; 11],
    scope: &[f32; 21],
    node: &Value,
    session: &ProjectSession,
    live: &Value,
) -> Value {
    let reading = Reading {
        parameters: parameters.to_vec(),
        scope: scope.to_vec(),
        observed: true,
        bypassed: false,
        source: sidechain_source(node, session).0,
        source_name: source_name(node, session),
        texts: Default::default(),
        bands: Vec::new(),
    };
    find(DeviceKind::Audio, LEVEL)
        .expect("Nota Level has a profile")
        .read_values(&reading, &Value::Null, live)
}

fn source_name(node: &Value, session: &ProjectSession) -> String {
    node["sidechainSource"]
        .as_u64()
        .and_then(|index| session.document().manifest()["tracks"][index as usize]["name"].as_str())
        .unwrap_or_default()
        .to_owned()
}

#[cfg(test)]
mod tests;
