// SPDX-License-Identifier: AGPL-3.0-only
// Card coordinates and metadata adapted from Nota FreeCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_custom::{Curve, Kind, Parameter, compiler::Diagnostic, intrinsics::MAX_TAPS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{DevicePatch, error};

pub const WIDTH: f32 = 688.0;
pub const HEIGHT: f32 = 224.0;
pub const GRID: f32 = 8.0;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlKind {
    #[default]
    Knob,
    Slider,
    Switch,
    Segments,
    Menu,
    Number,
    Label,
    Section,
    Meter,
    Scope,
}

impl ControlKind {
    pub fn resizable_height(self) -> bool {
        matches!(
            self,
            Self::Slider | Self::Label | Self::Section | Self::Meter | Self::Scope
        )
    }

    pub fn uses_parameter(self) -> bool {
        matches!(
            self,
            Self::Knob | Self::Slider | Self::Switch | Self::Segments | Self::Menu | Self::Number
        )
    }
}

#[derive(Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Control {
    #[serde(rename = "type")]
    pub kind: ControlKind,
    pub x: f32,
    pub y: f32,
    w: f32,
    h: f32,
    pub param: Option<String>,
    pub tap: usize,
    label: Option<String>,
    text: Option<String>,
    title: Option<String>,
    pub size: u8,
    pub show_value: bool,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            kind: ControlKind::Knob,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            param: None,
            tap: 0,
            label: None,
            text: None,
            title: None,
            size: 36,
            show_value: true,
        }
    }
}

impl Control {
    pub fn extent(&self) -> [f32; 2] {
        let [w, h] = match self.kind {
            ControlKind::Knob => {
                let size = f32::from(self.size);
                return [
                    (size + 16.0).max(52.0),
                    size + if self.show_value { 30.0 } else { 18.0 },
                ];
            }
            ControlKind::Switch => [48.0, 30.0],
            ControlKind::Segments => [132.0, 36.0],
            ControlKind::Menu => [112.0, 40.0],
            ControlKind::Number => [64.0, 40.0],
            ControlKind::Slider => [160.0, 32.0],
            ControlKind::Label => [96.0, 24.0],
            ControlKind::Section => [176.0, 104.0],
            ControlKind::Meter => [96.0, 24.0],
            ControlKind::Scope => [160.0, 56.0],
        };
        [
            if self.w > 0.0 { self.w } else { w },
            if self.h > 0.0 && self.kind.resizable_height() {
                self.h
            } else {
                h
            },
        ]
    }

    pub fn place(&mut self, x: f32, y: f32) {
        let [w, h] = self.extent();
        self.x = x.clamp(0.0, WIDTH - w);
        self.y = y.clamp(0.0, HEIGHT - h);
    }

    pub fn size_to(&mut self, width: f32, height: f32) {
        self.w = width.clamp(GRID, WIDTH);
        if self.kind.resizable_height() {
            self.h = height.clamp(GRID, HEIGHT);
        }
        self.place(self.x, self.y);
    }

    pub fn caption(&self) -> &str {
        self.title
            .as_deref()
            .or(self.text.as_deref())
            .or(self.label.as_deref())
            .or(self.param.as_deref())
            .unwrap_or(match self.kind {
                ControlKind::Section => "Section",
                ControlKind::Meter => "Meter",
                ControlKind::Scope => "Scope",
                _ => "Label",
            })
    }

    pub fn snapped(&self, x: f32, y: f32) -> [f32; 2] {
        let [w, h] = self.extent();
        let snap = |value: f32, limit: f32| {
            (value / GRID)
                .round()
                .clamp(0.0, (limit / GRID).floor().max(0.0))
                * GRID
        };
        [snap(x, WIDTH - w), snap(y, HEIGHT - h)]
    }

    pub fn for_parameter(param: &Parameter) -> ControlKind {
        match param.curve {
            Curve::Toggle => ControlKind::Switch,
            _ if param.choices.len() > 4 => ControlKind::Menu,
            _ if !param.choices.is_empty() => ControlKind::Segments,
            _ => ControlKind::Knob,
        }
    }
}

pub fn controls(
    card: &Value,
    parameters: &[Parameter],
) -> Result<Option<Vec<Control>>, Diagnostic> {
    let Some(values) = card.get("controls") else {
        return Ok(None);
    };
    let values = values
        .as_array()
        .ok_or_else(|| error("card.controls must be an array"))?;
    values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let invalid = |message| error(format!("Card control {}: {message}", i + 1));
            if !value.is_object() {
                return Err(invalid("expected a supported control object"));
            }
            let control: Control = serde_json::from_value(value.clone())
                .map_err(|_| invalid("expected a supported control object"))?;
            let [w, h] = control.extent();
            if [control.x, control.y, control.w, control.h]
                .iter()
                .any(|n| !n.is_finite() || *n < 0.0)
                || control.x + w > WIDTH
                || control.y + h > HEIGHT
                || w < GRID
                || h < GRID
            {
                return Err(invalid("control must fit within the card body"));
            }
            if control.kind.uses_parameter()
                && !parameters
                    .iter()
                    .any(|p| Some(p.name.as_str()) == control.param.as_deref())
            {
                return Err(invalid("parameter must name a parameter in this device"));
            }
            if matches!(control.kind, ControlKind::Scope | ControlKind::Meter)
                && control.tap >= MAX_TAPS as usize
            {
                return Err(invalid("tap index is outside the DSP tap range"));
            }
            Ok(control)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

pub fn validate(source: &str, parameters: &[Parameter]) -> Result<(), Diagnostic> {
    controls(&read(source)?, parameters)?;
    Ok(())
}

pub fn read(source: &str) -> Result<Value, Diagnostic> {
    let metadata = if DevicePatch::looks_like(source) {
        let patch = DevicePatch::parse(source)?;
        if let Some(card) = patch.card {
            return Ok(Value::Object(card));
        }
        match patch
            .blocks
            .iter()
            .find(|block| block.block_type == "script")
        {
            Some(script) => ndms_custom::compiler::card_metadata(&script.source)?,
            None => None,
        }
    } else {
        ndms_custom::compiler::card_metadata(source)?
    };
    metadata.map_or_else(
        || Ok(json!({})),
        |card| serde_json::from_str(&card).map_err(|e| error(e.to_string())),
    )
}

pub fn write(source: &str, kind: Kind, card: Value) -> Result<String, Diagnostic> {
    let mut document: Value = if DevicePatch::looks_like(source) {
        serde_json::from_str(source).map_err(|e| error(e.to_string()))?
    } else {
        let kind = match kind {
            Kind::Audio => "audioEffect",
            Kind::Midi => "midiEffect",
            Kind::Instrument => "instrument",
        };
        let name = ndms_custom::compiler::device_name(source)?.unwrap_or_else(|| "Custom".into());
        json!({
            "format": "nota.patch", "formatVersion": 1, "kind": kind, "meta": {"name": name},
            "blocks": [{"id": "source", "type": "script", "source": source}]
        })
    };
    document["card"] = card;
    let pretty = serde_json::to_string_pretty(&document).expect("JSON is serializable");
    let source = if pretty.len() <= super::MAX_BYTES {
        pretty
    } else {
        document.to_string()
    };
    DevicePatch::parse(&source)?;
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faceplate_wraps_a_script_without_rewriting_dsp_or_legacy_sections() {
        let script = r#"export default device({
            name: 'Test script',
            params: { gain: percent(25) },
            card: { sections: [{ title: 'Signal', params: ['gain'] }], extra: true },
            process(left, right) { return [left * gain, right * gain]; },
        });"#;
        let mut card = read(script).unwrap();
        assert_eq!(card["sections"][0]["params"][0], "gain");
        assert_eq!(card["extra"], true);
        card["controls"] = json!([
            {"type":"knob","param":"gain","x":8,"y":8},
            {"type":"meter","tap":1,"x":8,"y":80},
            {"type":"scope","tap":3,"x":112,"y":80}
        ]);

        let source = write(script, Kind::Audio, card.clone()).unwrap();
        let patch: Value = serde_json::from_str(&source).unwrap();
        assert_eq!(patch["blocks"][0]["source"], script);
        assert_eq!(patch["meta"]["name"], "Test script");
        assert_eq!(read(&source).unwrap(), card);
        let verify = |source| {
            ndms_custom::inspect_bytes(&super::super::compile(source, &[]).unwrap()).unwrap()
        };
        let original = verify(script);
        let edited = verify(&source);
        assert_eq!(original.parameters, edited.parameters);
        validate(&source, &edited.parameters).unwrap();

        card["controls"][0]["x"] = 680.into();
        let invalid = write(script, Kind::Audio, card.clone()).unwrap();
        assert!(validate(&invalid, &edited.parameters).is_err());
        card["controls"][0]["x"] = 8.into();
        card["controls"][1]["tap"] = MAX_TAPS.into();
        let invalid = write(script, Kind::Audio, card).unwrap();
        assert!(validate(&invalid, &edited.parameters).is_err());
    }
}
