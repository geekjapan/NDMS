// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools and DeviceProfiles at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Command, DeviceKind, MidiEffectKind, Resolved, Value, json, raw};
use std::collections::BTreeMap;

mod arp;
mod chord;
mod length;
mod random;
mod scale;
mod velocity;

pub(super) fn profile(target: &Resolved<'_>) -> Option<&'static Profile> {
    if target.address.chain != DeviceKind::Midi || target.address.rack.is_some() {
        return None;
    }
    match MidiEffectKind::ALL.get(target.kind as usize)? {
        MidiEffectKind::Chord => Some(&chord::PROFILE),
        MidiEffectKind::Scale => Some(&scale::PROFILE),
        MidiEffectKind::NoteLength => Some(&length::PROFILE),
        MidiEffectKind::Random => Some(&random::PROFILE),
        MidiEffectKind::Velocity => Some(&velocity::PROFILE),
        MidiEffectKind::Arpeggiator => Some(&arp::PROFILE),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Text,
    Integer,
    Number,
    Boolean,
    Object,
    Objects,
    Integers,
    Strings,
    Numbers,
}
use Field::*;

impl Field {
    fn name(self) -> &'static str {
        match self {
            Text => "string",
            Integer => "integer",
            Number => "number",
            Boolean => "boolean",
            Object => "object",
            Objects => "object[]",
            Integers => "integer[]",
            Strings => "string[]",
            Numbers => "number[]",
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Text => value.is_string(),
            Integer => value.as_i64().is_some_and(|i| i32::try_from(i).is_ok()),
            Number => value.as_f64().is_some_and(|n| (n as f32).is_finite()),
            Boolean => value.is_boolean(),
            Integers => value
                .as_array()
                .is_some_and(|a| a.iter().all(|x| Integer.accepts(x))),
            Strings => value
                .as_array()
                .is_some_and(|a| a.iter().all(Value::is_string)),
            Numbers => value
                .as_array()
                .is_some_and(|a| a.iter().all(|x| Number.accepts(x))),
            Object | Objects => false,
        }
    }
}

type Fields = &'static [(&'static str, Field)];

const PITCH_CLASSES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

struct Part {
    name: &'static str,
    count: usize,
    index: Field,
    guide: &'static str,
    values: Fields,
    required: bool,
    edit: fn(&mut Patch, &Value, &Value) -> Result<(), String>,
}

pub(super) struct Profile {
    parts: &'static [Part],
    actions: &'static [(&'static str, &'static str)],
    slug: &'static str,
    guide: &'static str,
    set_guide: &'static str,
    values: Fields,
    readouts: Fields,
    read: fn(&[f32], &Reading) -> Value,
    edit: fn(&mut Patch, &Value) -> Result<(), String>,
    view: usize,
}

struct Reading<'a> {
    scope: &'a [f32],
    session: &'a super::ProjectSession,
    beat: f64,
}

impl Reading<'_> {
    fn integer(&self, index: usize, empty: i32) -> i32 {
        self.scope.get(index).map_or(empty, |value| *value as i32)
    }

    fn pitches(&self) -> Vec<i32> {
        self.scope
            .iter()
            .skip(4)
            .take(self.integer(3, 0) as usize)
            .map(|v| *v as i32)
            .collect()
    }
}

impl Profile {
    pub(super) fn identify(&self, identity: &mut Value) {
        identity["profile"] = json!(self.slug);
        identity["profileVersion"] = json!(1);
    }

    pub(super) fn describe(&self) -> Value {
        let readouts = self
            .readouts
            .iter()
            .map(|(name, ty)| json!({"name":name,"type":ty.name()}))
            .collect::<Vec<_>>();
        let parts = self
            .parts
            .iter()
            .map(|part| {
                json!({
                    "name": part.name, "count": part.count, "indexType": part.index.name(),
                    "indexDescription": null, "guide": part.guide,
                    "values": specs(part.values, part.required)
                })
            })
            .collect::<Vec<_>>();
        let actions = self
            .actions
            .iter()
            .map(|(name, description)| json!({"name":name,"description":description}))
            .collect::<Vec<_>>();
        json!({"slug":self.slug,"version":1,"guide":self.guide,"setGuide":self.set_guide,
            "values":specs(self.values,false),"parts":parts,"readouts":readouts,"readOptions":[],"actions":actions})
    }

    pub(super) fn readouts(
        &self,
        target: &Resolved<'_>,
        session: &super::ProjectSession,
        transport: crate::TransportView,
    ) -> Result<Value, String> {
        let mut scope = [0.; 40];
        let count = target
            .midi_observer
            .as_ref()
            .map_or(0, |observer| observer.scope(&mut scope));
        let params = ndms_midi_effects::parameter_values(target.node)
            .map_err(|_| "MIDI effect parameter state could not be read")?;
        let mut state = (self.read)(
            &params,
            &Reading {
                scope: &scope[..count],
                session,
                beat: transport.position_beats,
            },
        );
        state["view"] = json!(if params[self.view] >= 0.5 { "S" } else { "L" });
        Ok(state)
    }

    pub(super) fn changes(
        &self,
        target: &Resolved<'_>,
        parameters: &[Value],
        args: &Value,
        transport: crate::TransportView,
    ) -> Result<Vec<Command>, String> {
        let mut patch = Patch {
            parameters,
            writes: BTreeMap::new(),
            beat: transport.position_beats,
        };
        let values = &args["values"];
        if target.kind == MidiEffectKind::Scale as i32
            && let Some(observer) = &target.midi_observer
            && target.node["bypassed"] != true
            && !values.is_null()
        {
            scale::capture(&mut patch, observer, args);
        }
        if let Some(name) = args["part"].as_str() {
            let part = self
                .parts
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .ok_or_else(|| format!("part: unknown {} part {name}", self.slug))?;
            let index = &args["partIndex"];
            if !part.index.accepts(index) {
                return Err(format!("partIndex: expected {}", part.index.name()));
            }
            validate(part.values, values, part.required)?;
            (part.edit)(&mut patch, index, values)?;
        } else if !args["partIndex"].is_null() {
            return Err("partIndex requires part".into());
        } else if !values.is_null() {
            validate(self.values, values, false)?;
            (self.edit)(&mut patch, values)?;
            if let Some(view) = values["view"].as_str() {
                patch.set(self.view, f32::from(view.trim().eq_ignore_ascii_case("s")));
            }
        }
        if (values.is_null() && args["part"].is_null()) || !args["raw"].is_null() {
            patch.writes.extend(raw::parse(&args["raw"], parameters)?);
        }
        Ok(patch
            .writes
            .into_iter()
            .map(|(index, value)| Command::SetDeviceParameter {
                device: target.id,
                index,
                value,
            })
            .collect())
    }
}

fn specs(fields: Fields, required: bool) -> Vec<Value> {
    fields
        .iter()
        .map(|(name, ty)| json!({"name":name,"type":ty.name(),"description":null,"required":required}))
        .collect()
}

fn validate(fields: Fields, values: &Value, required: bool) -> Result<(), String> {
    let mut errors = Vec::new();
    if required {
        for (name, _) in fields {
            if values[*name].is_null() {
                errors.push(format!("values.{name}: required"));
            }
        }
    }
    for (name, value) in values.as_object().into_iter().flatten() {
        match fields.iter().find(|(key, _)| name == key) {
            None => errors.push(format!("values.{name}: unknown parameter")),
            Some((_, ty)) if !value.is_null() && !ty.accepts(value) => {
                errors.push(format!("values.{name}: expected {}", ty.name()))
            }
            _ => {}
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("Nothing changed. {}", errors.join("; ")))
    }
}

// A named value can set a mode implicitly. Explicit modes and then raw edits win.
struct Patch<'a> {
    parameters: &'a [Value],
    writes: BTreeMap<usize, f64>,
    beat: f64,
}

impl Patch<'_> {
    fn get(&self, index: usize) -> f32 {
        self.writes
            .get(&index)
            .copied()
            .unwrap_or_else(|| self.parameters[index]["value"].as_f64().unwrap()) as f32
    }

    fn set(&mut self, index: usize, value: f32) {
        self.writes.insert(index, f64::from(value));
    }

    fn number(&mut self, value: &Value, index: usize, min: f32, max: f32, scale: f32) {
        if let Some(n) = value.as_f64() {
            self.set(index, (n as f32).clamp(min, max) / scale);
        }
    }

    fn toggle(&mut self, value: &Value, index: usize) {
        if let Some(on) = value.as_bool() {
            self.set(index, f32::from(on));
        }
    }

    fn choice(
        &mut self,
        values: &Value,
        key: &str,
        index: usize,
        names: &[&str],
    ) -> Result<(), String> {
        if let Some(value) = values[key].as_str() {
            let input = value.trim().replace([' ', '_'], "-");
            let position = names
                .iter()
                .position(|s| s.eq_ignore_ascii_case(&input))
                .ok_or_else(|| format!("values.{key}: expected {}", names.join(", ")))?;
            self.set(index, position as f32);
        }
        Ok(())
    }
}

fn label<'a>(names: &[&'a str], value: f32) -> &'a str {
    names[(value.round_ties_even() as usize).min(names.len() - 1)]
}
