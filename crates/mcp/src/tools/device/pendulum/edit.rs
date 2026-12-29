// SPDX-License-Identifier: AGPL-3.0-only
// SetPendulum adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::units::pendulum::ball_count_norm;

use super::super::{instrument::index, raw};
use super::{DIVISIONS, FREE_SECONDS, MODES, MOTIONS, NAMES, QUANTIZATIONS, Value, WAVES, json};

#[derive(Clone, Copy)]
enum Control {
    Balls,
    Rate,
    Toggle(&'static str),
    Choice(&'static str, &'static [&'static str]),
    FreeTime,
    Spread,
    Scale,
    Restart,
}

// Apply in the setter's order even when the client orders the fields differently.
const VALUES: [(&str, Control); 14] = [
    ("balls", Control::Balls),
    ("ratePercent", Control::Rate),
    ("sync", Control::Toggle("sync")),
    ("division", Control::Choice("division", DIVISIONS)),
    ("freeSeconds", Control::FreeTime),
    ("motion", Control::Choice("motion", MOTIONS)),
    ("quantize", Control::Choice("quantize", QUANTIZATIONS)),
    ("sort", Control::Choice("chordsort", &["up", "down"])),
    ("spreadPercent", Control::Spread),
    ("hold", Control::Toggle("hold")),
    ("firstNote", Control::Toggle("firstnote")),
    ("wave", Control::Choice("wave", WAVES)),
    ("scale", Control::Scale),
    ("restart", Control::Restart),
];

pub(super) fn specs() -> Value {
    let values = VALUES.map(|(name, control)| {
        let kind = match control {
            Control::Balls => "integer",
            Control::Rate | Control::FreeTime | Control::Spread => "number",
            Control::Toggle(_) | Control::Restart => "boolean",
            Control::Choice(..) | Control::Scale => "string",
        };
        json!({"name":name,"type":kind,"description":null,"required":false})
    });
    json!(values)
}

fn choice(names: &[&str], label: &str) -> Result<f64, &'static str> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(label))
        .map(|i| i as f64 / (names.len() - 1) as f64)
        .ok_or("unknown choice")
}

impl Control {
    fn apply(
        self,
        input: &Value,
        values: &Value,
        mut set: impl FnMut(&str, f64),
    ) -> Result<(), &'static str> {
        let boolean = || input.as_bool().ok_or("expected a boolean");
        let label = || input.as_str().ok_or("expected a string");
        let number = || {
            input
                .as_f64()
                .or_else(|| input.as_str()?.parse().ok())
                .filter(|v| v.is_finite())
                .ok_or("expected a finite number")
        };
        match self {
            Self::Balls => {
                let count = input
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .or_else(|| input.as_str()?.parse().ok())
                    .ok_or("expected an integer")?;
                set("balls", ball_count_norm(count));
            }
            Self::Rate => set("rate", 0.5 + number()?.clamp(-100., 100.) / 200.),
            Self::Toggle(id) => set(id, f64::from(boolean()?)),
            Self::Choice(id, names) => {
                let name = label()?;
                set(
                    id,
                    choice(names, if id == "chordsort" { name } else { name.trim() })?,
                );
                if id == "division" {
                    set("sync", 1.);
                }
            }
            Self::FreeTime => {
                set("freerate", FREE_SECONDS.normalize(number()?));
                if values["sync"].is_null() {
                    set("sync", 0.);
                }
            }
            Self::Spread => set("spread", number()?.clamp(0., 100.) / 100.),
            Self::Scale => {
                let text = label()?.trim();
                if text.eq_ignore_ascii_case("off") {
                    set("scalemode", 0.);
                } else {
                    let (root, mode) = text.split_once(' ').ok_or("expected a root and mode")?;
                    let root = choice(&NAMES, root)?;
                    let mode = choice(MODES, mode.trim())?;
                    if mode == 0. {
                        return Err("expected a scale mode after the root");
                    }
                    set("root", root);
                    set("scalemode", mode);
                }
            }
            Self::Restart => {
                if boolean()? {
                    set("reset", 1.);
                }
            }
        }
        Ok(())
    }
}

pub(in crate::tools::device) fn changes(
    parameters: &[Value],
    values: &Value,
    raw: &Value,
) -> Result<Vec<(usize, f64)>, String> {
    let fields = values.as_object().ok_or("values: expected an object")?;
    let mut errors: Vec<_> = fields
        .keys()
        .filter(|key| !VALUES.iter().any(|(name, _)| name == key))
        .map(|name| format!("values.{name}: unknown field"))
        .collect();
    let mut edits = vec![None; parameters.len()];
    for (name, control) in VALUES {
        let input = &values[name];
        if !input.is_null()
            && let Err(error) = control.apply(input, values, |id, v| {
                edits[index(parameters, id)] = Some(f64::from(v as f32));
            })
        {
            errors.push(format!("values.{name}: {error}"));
        }
    }
    if !errors.is_empty() {
        return Err(format!("Nothing changed. {}", errors.join("; ")));
    }
    // Each automation lane gets one final value, with explicit raw edits taking precedence.
    if !raw.is_null() {
        for (i, v) in raw::parse(raw, parameters)? {
            edits[i] = Some(v);
        }
    }
    Ok(edits
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| Some((i, v?)))
        .collect())
}
