// SPDX-License-Identifier: AGPL-3.0-only
// Unit setters adapted from Nota ea4778c2 (DeviceTools.cs, DeviceProfiles.InvokeAsync).
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde_json::{Map, Value, json};

/// Name, JSON type and description, in the order describe_device lists them.
pub(super) type Spec = (&'static str, &'static str, Option<&'static str>);

/// One named value and how it becomes parameter writes.
pub(super) struct Unit(pub &'static str, pub Law);

pub(super) enum Law {
    Number(usize, fn(f64) -> f64),
    Toggle(usize),
    /// The accepted integers map to a value, or the text is the error.
    Integer(usize, fn(i64) -> Option<f64>, &'static str),
    /// Evenly spaced options with their short names. The characters in `ignored` are dropped first.
    Choice {
        index: usize,
        ignored: &'static [char],
        options: &'static [&'static [&'static str]],
        error: &'static str,
    },
    /// The option's position is the value: a parameter in its own steps.
    Named(usize, &'static [&'static str]),
    /// The first name's position over the last one: a normalized parameter.
    Spread(usize, &'static [&'static str]),
    /// A free rate in Hz: turns Sync off, then writes a log value from the low end over the ratio.
    Rate {
        index: usize,
        sync: usize,
        low: f64,
        ratio: f64,
    },
    /// A note length: turns Sync on, then writes the step.
    Division {
        index: usize,
        sync: usize,
        names: &'static [&'static str],
    },
    Special(fn(&mut Edit<'_>, &Value) -> Result<(), String>),
}
use Law::*;

/// The calls to one pinned setter: its own help, value list and writes in order.
pub(super) struct Setter {
    pub guide: &'static str,
    pub specs: &'static [Spec],
    /// Takes the zero-based part, or 0 for the device's own values.
    pub units: fn(usize) -> Vec<Unit>,
}

/// An indexed part, numbered from 1.
pub(super) struct Part {
    pub name: &'static str,
    pub count: usize,
    pub index_description: &'static str,
    pub range_error: &'static str,
    pub setter: Setter,
}

/// The writes of one call. The last value for a parameter wins, so no beat is recorded twice.
pub(super) struct Edit<'a> {
    pub part: usize,
    pub values: &'a Map<String, Value>,
    parameters: &'a [Value],
    /// The gain Nota Level's Auto mode is riding now.
    pub correction: Option<f32>,
    pub changes: Vec<(usize, f64)>,
}

impl Edit<'_> {
    pub fn parameter(&self, index: usize) -> f32 {
        self.parameters[index]["value"].as_f64().unwrap_or_default() as f32
    }

    pub fn has(&self, name: &str) -> bool {
        self.values.get(name).is_some_and(|value| !value.is_null())
    }

    pub fn set(&mut self, index: usize, value: f64) {
        let parameter = &self.parameters[index];
        let [min, max] = ["min", "max"].map(|end| parameter[end].as_f64().unwrap() as f32);
        self.put(index, f64::from((value as f32).clamp(min, max)));
    }

    pub fn put(&mut self, index: usize, value: f64) {
        self.changes.retain(|&(written, _)| written != index);
        self.changes.push((index, value));
    }

    fn apply(&mut self, name: &str, law: &Law, value: &Value) -> Result<(), String> {
        let number = || number(value).unwrap_or_default();
        let text = || value.as_str().unwrap_or_default();
        match *law {
            Number(index, map) => self.set(index, map(number())),
            Toggle(index) => self.set(index, f64::from(u8::from(value == true))),
            Integer(index, map, error) => {
                let value = integer(value).and_then(map).ok_or(error)?;
                self.set(index, value);
            }
            Choice {
                index,
                ignored,
                options,
                error,
            } => {
                let text = text().trim().to_lowercase().replace(ignored, "");
                let found = options
                    .iter()
                    .position(|names| names.contains(&text.as_str()))
                    .ok_or(error)?;
                self.set(index, found as f64 / (options.len() - 1) as f64);
            }
            Named(index, names) => {
                let found = position(names, text())
                    .ok_or_else(|| format!("{name} must be one of: {}", names.join(", ")))?;
                self.set(index, found as f64);
            }
            Spread(index, names) => {
                let found = position(names, text())
                    .ok_or_else(|| format!("{name} must be one of {}", names.join(", ")))?;
                self.set(index, found as f64 / (names.len() - 1) as f64);
            }
            Rate {
                index,
                sync,
                low,
                ratio,
            } => {
                self.set(sync, 0.);
                self.set(index, log(number(), low, ratio));
            }
            Division { index, sync, names } => {
                let found = position(names, text())
                    .ok_or_else(|| format!("{name} must be one of {}", names.join(", ")))?;
                self.set(sync, 1.);
                self.set(index, found as f64 / (names.len() - 1) as f64);
            }
            Special(write) => write(self, value)?,
        }
        Ok(())
    }
}

/// `value` on a log scale from `low` to `low * ratio`, as 0..1.
pub(super) fn log(value: f64, low: f64, ratio: f64) -> f64 {
    (value.clamp(low, low * ratio) / low).ln() / ratio.ln()
}

pub(super) fn position(names: &[&str], text: &str) -> Option<usize> {
    let text = text.trim();
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(text))
}

/// Numbers may arrive as text, as the pinned web JSON defaults allow.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => text.parse().ok(),
        _ => value.as_f64(),
    }
    .filter(|value: &f64| value.is_finite())
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::String(text) => text.parse().ok(),
        _ => value.as_i64(),
    }
    .filter(|&value| i32::try_from(value).is_ok())
}

pub(super) fn describe(specs: &[Spec]) -> Vec<Value> {
    specs
        .iter()
        .map(|(name, kind, description)| {
            json!({"name":name,"type":kind,"description":description,"required":false})
        })
        .collect()
}

/// Every unknown name and every wrong type, before anything is written.
fn check(specs: &[Spec], values: &Map<String, Value>) -> Result<(), String> {
    let unknown = values
        .keys()
        .filter(|key| specs.iter().all(|(name, ..)| name != key))
        .map(|key| format!("{key}: not a value of this device (see describe_device)"));
    let mistyped = specs.iter().filter_map(|&(name, kind, _)| {
        let value = values.get(name).filter(|value| !value.is_null())?;
        let valid = match kind {
            "number" => number(value).is_some(),
            "integer" => integer(value).is_some(),
            "boolean" => value.is_boolean(),
            _ => value.is_string(),
        };
        (!valid).then(|| format!("{name}: expected {kind}"))
    });
    let errors: Vec<_> = unknown.chain(mistyped).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(nothing_changed(&errors))
    }
}

pub(super) fn nothing_changed(errors: &[String]) -> String {
    format!("Nothing changed. {}", errors.join("; "))
}

impl Setter {
    /// The writes of the given values, in the pinned order whatever order the caller used.
    /// A part outside its range is refused only after the names and types are checked.
    pub fn edit<'a>(
        &self,
        part: Result<usize, &str>,
        parameters: &'a [Value],
        values: &'a Map<String, Value>,
        correction: Option<f32>,
    ) -> Result<Edit<'a>, String> {
        check(self.specs, values)?;
        let part = part?;
        let mut edit = Edit {
            part,
            values,
            parameters,
            correction,
            changes: Vec::new(),
        };
        for Unit(name, law) in (self.units)(part) {
            if let Some(value) = values.get(name).filter(|value| !value.is_null()) {
                edit.apply(name, &law, value)?;
            }
        }
        Ok(edit)
    }
}

/// An integer in text or JSON form, for values the owner writes outside the parameters.
pub(super) fn whole(values: &Map<String, Value>, name: &str) -> Option<i64> {
    values.get(name).and_then(integer)
}
