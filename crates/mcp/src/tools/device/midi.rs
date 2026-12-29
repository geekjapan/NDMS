// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota MidiFxTools and DeviceProfiles at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{Command, DeviceKind, MidiEffectKind, Resolved, Value, json, raw};
use std::collections::BTreeMap;

mod length;
mod random;
mod velocity;

pub(super) fn profile(target: &Resolved<'_>) -> Option<&'static Profile> {
    if target.address.chain != DeviceKind::Midi || target.address.rack.is_some() {
        return None;
    }
    match MidiEffectKind::ALL.get(target.kind as usize)? {
        MidiEffectKind::NoteLength => Some(&length::PROFILE),
        MidiEffectKind::Random => Some(&random::PROFILE),
        MidiEffectKind::Velocity => Some(&velocity::PROFILE),
        _ => None,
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
        }
    }

    fn accepts(self, value: &Value) -> bool {
        match self {
            Text => value.is_string(),
            Integer => value.as_i64().is_some_and(|i| i32::try_from(i).is_ok()),
            Number => value.as_f64().is_some_and(|n| (n as f32).is_finite()),
            Boolean => value.is_boolean(),
            Object | Objects | Integers => false,
        }
    }
}

type Fields = &'static [(&'static str, Field)];

pub(super) struct Profile {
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
    session: &'a super::ProjectSession,
    beat: f64,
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
        json!({"slug":self.slug,"version":1,"guide":self.guide,"setGuide":self.set_guide,
            "values":specs(self.values),"parts":[],"readouts":readouts,"readOptions":[],"actions":[]})
    }

    pub(super) fn readouts(
        &self,
        node: &Value,
        session: &super::ProjectSession,
        transport: crate::TransportView,
    ) -> Result<Value, String> {
        let params = ndms_midi_effects::parameter_values(node)
            .map_err(|_| "MIDI effect parameter state could not be read")?;
        let mut state = (self.read)(
            &params,
            &Reading {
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
        if !values.is_null() {
            validate(self.values, values)?;
            (self.edit)(&mut patch, values)?;
            if let Some(view) = values["view"].as_str() {
                patch.set(self.view, f32::from(view.trim().eq_ignore_ascii_case("s")));
            }
        }
        if values.is_null() || !args["raw"].is_null() {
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

fn specs(fields: Fields) -> Vec<Value> {
    fields
        .iter()
        .map(|(name, ty)| json!({"name":name,"type":ty.name(),"description":null,"required":false}))
        .collect()
}

fn validate(fields: Fields, values: &Value) -> Result<(), String> {
    let mut errors = Vec::new();
    for (name, value) in values.as_object().ok_or("values: expected an object")? {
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
