// SPDX-License-Identifier: AGPL-3.0-only
// Instrument profile contract adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{DeviceKind, Resolved, Value, json, keys, pendulum, physical};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Profile {
    Physical,
    Pendulum,
    Keys,
    Twin,
}

impl Resolved<'_> {
    pub(super) fn instrument_profile(&self) -> Option<Profile> {
        if self.address.chain != DeviceKind::Instrument || self.address.rack.is_some() {
            return None;
        }
        match self.kind {
            2 => Some(Profile::Physical),
            8 => Some(Profile::Pendulum),
            16 => Some(Profile::Keys),
            18 => Some(Profile::Twin),
            _ => None,
        }
    }
}

impl Profile {
    pub(super) fn slug(self) -> &'static str {
        match self {
            Self::Physical => "nota-physical",
            Self::Pendulum => "nota-pendulum",
            Self::Keys => "nota-keys",
            Self::Twin => "nota-twin",
        }
    }

    pub(super) fn describe(self) -> Value {
        match self {
            Self::Physical => physical::profile(),
            Self::Pendulum => pendulum::profile(),
            Self::Keys => keys::profile(),
            Self::Twin => self.info(
                super::twin::READ_GUIDE,
                None,
                json!([]),
                &[
                    ("summary", "string"),
                    ("morphPercent", "number"),
                    ("voiceMode", "string"),
                    ("voices", "integer"),
                    ("activeVoices", "integer"),
                    ("parts", "object"),
                    ("sound", "object[]"),
                    ("routes", "object[]"),
                    ("guide", "string"),
                ],
                json!([{"name":"part","type":"string","description":null,"required":false}]),
            ),
        }
    }

    pub(super) fn info(
        self,
        guide: &str,
        set_guide: Option<&str>,
        values: Value,
        readouts: &[(&str, &str)],
        options: Value,
    ) -> Value {
        let readouts: Vec<_> = readouts
            .iter()
            .map(|(name, kind)| json!({"name":name,"type":kind}))
            .collect();
        json!({"slug":self.slug(),"version":1,"guide":guide,"setGuide":set_guide,
            "values":values,"parts":[],"readouts":readouts,"readOptions":options,"actions":[]})
    }
}

pub(super) fn index(parameters: &[Value], id: &str) -> usize {
    parameters
        .iter()
        .position(|p| p["id"] == id)
        .expect("registered instrument parameter")
}

pub(super) fn value(parameters: &[Value], id: &str) -> f64 {
    parameters[index(parameters, id)]["value"]
        .as_f64()
        .unwrap_or_default()
}

pub(super) fn seconds(s: f64) -> String {
    if s < 1. {
        format!("{} ms", (s * 1000.).round())
    } else {
        format!("{s:.2} s")
    }
}

pub(super) fn rounded(value: f64, scale: f64) -> f64 {
    (value * scale).round_ties_even() / scale
}
