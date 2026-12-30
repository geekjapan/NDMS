// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ThemeFile and en.json at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

mod json;
mod readability;

use serde::Serialize;
use serde_json::{Value, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use self::json::Object;

const MAX_THEME_BYTES: usize = 256 * 1024;
const MAX_NAME: usize = 40;
const MAX_FONT: usize = 100;
const STEP_NAMES: &str = "card, group, field, cell, valueBar, switch, fine";

#[derive(Default, Serialize)]
struct Validation {
    valid: bool,
    problems: Vec<Problem>,
    warnings: Vec<Warning>,
}

#[derive(Serialize)]
struct Problem {
    rule: &'static str,
    field: Option<String>,
    message: String,
}

#[derive(Serialize)]
struct Warning {
    kind: &'static str,
    pairing: Option<&'static str>,
    tokens: Vec<String>,
    measured: f64,
    minimum: f64,
    message: String,
}

impl Validation {
    fn problem(
        &mut self,
        rule: &'static str,
        field: impl Into<String>,
        message: impl Into<String>,
    ) {
        self.problems.push(Problem {
            rule,
            field: Some(field.into()),
            message: message.into(),
        });
    }

    fn json_problem(message: impl Into<String>) -> Self {
        Self {
            problems: vec![Problem {
                rule: "JSON",
                field: None,
                message: message.into(),
            }],
            ..Self::default()
        }
    }
}

pub(crate) fn catalogue() -> &'static Value {
    static CATALOGUE: OnceLock<Value> = OnceLock::new();
    CATALOGUE.get_or_init(|| {
        serde_json::from_str(include_str!("../resources/theme-catalogue.json"))
            .expect("bundled theme catalogue is valid")
    })
}

pub(crate) fn query(input: &str) -> Result<Value, String> {
    serde_json::to_value(validate(input)).map_err(|error| error.to_string())
}

/// Also warns about fonts that are not among the `installed` ones (ThemeFile.cs:131-136).
pub(crate) fn query_with_fonts(input: &str, installed: &[String]) -> Result<Value, String> {
    let theme = match ThemeDraft::parse(input) {
        Ok(theme) => theme,
        Err(validation) => return Ok(validation),
    };
    let mut result = theme.validation().clone();
    let warnings = result["warnings"]
        .as_array_mut()
        .expect("theme validation has a list of warnings");
    for (key, name) in theme.missing_fonts(installed) {
        let message = if key == "values" {
            format!("values font “{name}” is not installed — the look’s own is used instead")
        } else {
            format!("font “{name}” is not installed — Geist is used instead")
        };
        warnings.push(serde_json::json!({
            "kind":"font-missing","pairing":null,"tokens":[name],
            "measured":0.0,"minimum":0.0,"message":message,
        }));
    }
    Ok(result)
}

fn validate(input: &str) -> Validation {
    if input.len() > MAX_THEME_BYTES {
        return Validation::json_problem("the file is larger than 256 KB");
    }
    let normalized = match json::normalize(input) {
        Ok(input) => input,
        Err(message) => return Validation::json_problem(format!("not valid JSON: {message}")),
    };
    let raw: Box<RawValue> = match serde_json::from_slice(&normalized) {
        Ok(value) => value,
        Err(error) => return Validation::json_problem(format!("not valid JSON: {error}")),
    };
    if !raw.get().starts_with('{') {
        return Validation::json_problem("the file must hold one JSON object");
    }
    let root: Object = match serde_json::from_str(raw.get()) {
        Ok(root) => root,
        Err(error) => return Validation::json_problem(format!("not valid JSON: {error}")),
    };
    let mut result = Validation::default();
    let version = root
        .get("formatVersion")
        .and_then(|value| value.get().parse::<i32>().ok())
        .unwrap_or(0);
    if !(1..=3).contains(&version) {
        result.problem("F1", "formatVersion", "formatVersion must be 1, 2 or 3");
    }
    let id = string(root.get("id")).unwrap_or_default();
    if id == "system"
        || !id.split('-').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
    {
        result.problem("F2", "id", format!("invalid id “{id}”: use lower-case letters, digits and single hyphens (not “system”)"));
    }
    let name = string(root.get("name")).unwrap_or_default();
    if name.trim().is_empty() || name.encode_utf16().count() > MAX_NAME {
        result.problem("F3", "name", "name must be 1–40 characters");
    }
    let kind = string(root.get("kind")).unwrap_or_default();
    if !matches!(kind.as_str(), "dark" | "light") {
        result.problem(
            "F4",
            "kind",
            format!("kind must be dark or light, not “{kind}”"),
        );
    }
    let colors = validate_colors(&root, &mut result);
    validate_geometry(&root, version, &mut result);
    if result.problems.is_empty() {
        result.valid = true;
        result.warnings = readability::warnings(&colors);
    }
    result
}

fn string(input: Option<&RawValue>) -> Option<String> {
    serde_json::from_str(input?.get()).ok()
}

fn object(input: &RawValue) -> Option<Object> {
    input
        .get()
        .starts_with('{')
        .then(|| serde_json::from_str(input.get()).ok())
        .flatten()
}

fn validate_colors(root: &Object, result: &mut Validation) -> BTreeMap<String, u32> {
    let mut colors = BTreeMap::new();
    let Some(input) = root.get("colors").and_then(object) else {
        result.problem(
            "F5",
            "colors",
            "colors is missing: an object with one colour per token",
        );
        return colors;
    };
    let tokens = catalogue()["tokens"]
        .as_array()
        .expect("bundled theme token order");
    let catalogue: BTreeMap<_, _> = tokens
        .iter()
        .map(|token| {
            (
                token["name"].as_str().unwrap(),
                token["translucent"] == true,
            )
        })
        .collect();
    let mut mentioned = BTreeSet::new();
    for (token, value) in input.iter() {
        let field = format!("colors.{token}");
        let Some(&translucent) = catalogue.get(token) else {
            result.problem("F5", field, format!("unknown token “{token}”"));
            continue;
        };
        mentioned.insert(token);
        let hex = string(Some(value)).unwrap_or_else(|| display(value));
        let Some(argb) = hex
            .strip_prefix('#')
            .filter(|digits| {
                matches!(digits.len(), 6 | 8) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .and_then(|digits| {
                u32::from_str_radix(digits, 16)
                    .ok()
                    .map(|n| if digits.len() == 6 { n | 0xFF000000 } else { n })
            })
        else {
            result.problem(
                "F6",
                field,
                format!("token “{token}” has an invalid colour “{hex}” (use #RRGGBB or #AARRGGBB)"),
            );
            continue;
        };
        if argb >> 24 != 0xFF && !translucent {
            result.problem("F6", field, format!("token “{token}” must be opaque"));
            continue;
        }
        colors.insert(token.to_owned(), argb);
    }
    for token in tokens {
        let token = token["name"].as_str().unwrap();
        if !mentioned.contains(token) {
            result.problem(
                "F5",
                format!("colors.{token}"),
                format!("missing token “{token}”"),
            );
        }
    }
    colors
}

fn display(value: &RawValue) -> String {
    match value.get() {
        "null" => String::new(),
        "true" => "True".to_owned(),
        "false" => "False".to_owned(),
        raw => raw.to_owned(),
    }
}

fn validate_geometry(root: &Object, version: i32, result: &mut Validation) {
    let font = root.get("font");
    let radius = root.get("radius");
    if version == 1 {
        for (key, value) in [("font", font), ("radius", radius)] {
            if value.is_some() {
                result.problem("V1", key, format!("“{key}” needs formatVersion 2"));
            }
        }
        return;
    }
    if let Some(font) = font {
        validate_font(font, version, result);
    }
    if let Some(radius) = radius {
        validate_radius(radius, result);
    }
}

fn validate_font(input: &RawValue, version: i32, result: &mut Validation) {
    let Some(font) = object(input) else {
        result.problem(
            "V2",
            "font",
            "font must be an object with a “family”: the name of an installed font",
        );
        return;
    };
    for (key, _) in font.iter() {
        match key {
            "values" if version < 3 => {
                result.problem("V1", "font.values", "“font.values” needs formatVersion 3")
            }
            "family" | "values" => {}
            _ => {
                let field = format!("font.{key}");
                result.problem("V2", &field, format!("unknown key “{field}”"));
            }
        }
    }
    let family = font.get("family");
    let values = font.get("values").filter(|_| version >= 3);
    for (key, raw, required) in [
        ("family", family, family.is_some() || values.is_none()),
        ("values", values, values.is_some()),
    ] {
        if !required {
            continue;
        }
        if string(raw).is_none_or(|value| {
            let value = value.trim();
            value.is_empty() || value.encode_utf16().count() > MAX_FONT
        }) {
            result.problem(
                "V2",
                format!("font.{key}"),
                format!("font.{key} must be a font name of 1–100 characters"),
            );
        }
    }
}

fn validate_radius(input: &RawValue, result: &mut Validation) {
    let Some(radius) = object(input) else {
        result.problem(
            "V3",
            "radius",
            "radius must be an object with “scale” and/or “steps”",
        );
        return;
    };
    for (key, _) in radius.iter() {
        if !matches!(key, "scale" | "steps") {
            let field = format!("radius.{key}");
            result.problem("V3", &field, format!("unknown key “{field}”"));
        }
    }
    let in_range = |value: &RawValue, max| {
        value
            .get()
            .parse::<f64>()
            .is_ok_and(|n| (0.0..=max).contains(&n))
    };
    if radius
        .get("scale")
        .is_some_and(|scale| !in_range(scale, 2.))
    {
        result.problem(
            "V3",
            "radius.scale",
            "radius.scale must be a number from 0 to 2",
        );
    }
    let Some(steps) = radius.get("steps") else {
        return;
    };
    let Some(steps) = object(steps) else {
        result.problem("V4", "radius.steps", "radius.steps must be an object");
        return;
    };
    for (name, value) in steps.iter() {
        let field = format!("radius.steps.{name}");
        if !STEP_NAMES.split(", ").any(|step| step == name) {
            result.problem(
                "V4",
                field,
                format!("unknown radius step “{name}” (use {STEP_NAMES})"),
            );
        } else if !in_range(value, 24.) {
            result.problem(
                "V4",
                field,
                format!("radius.steps.{name} must be a number from 0 to 24"),
            );
        }
    }
}

/// A portable theme that has passed every format rule.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeDraft {
    source: String,
    data: Value,
    validation: Value,
}

impl ThemeDraft {
    pub fn parse(source: &str) -> Result<Self, Value> {
        let validated = validate(source);
        let valid = validated.valid;
        let validation =
            serde_json::to_value(validated).expect("theme validation DTO is serializable");
        if !valid {
            return Err(validation);
        }
        let normalized = json::normalize(source).expect("validated theme JSON");
        let data = serde_json::from_slice::<Value>(&normalized).map_err(|error| {
            serde_json::to_value(Validation::json_problem(format!("not valid JSON: {error}")))
                .expect("theme validation DTO is serializable")
        })?;
        Ok(Self {
            source: source.to_owned(),
            data,
            validation,
        })
    }

    pub fn id(&self) -> &str {
        self.data["id"].as_str().expect("validated theme id")
    }

    pub fn data(&self) -> &Value {
        &self.data
    }

    pub fn document_text(&self) -> &str {
        &self.source
    }

    pub fn validation(&self) -> &Value {
        &self.validation
    }

    /// The roles and names of its fonts that are not among the `installed` ones.
    pub(crate) fn missing_fonts(
        &self,
        installed: &[String],
    ) -> impl Iterator<Item = (&'static str, &str)> {
        ["family", "values"].into_iter().filter_map(|role| {
            let name = self.data["font"][role].as_str()?.trim();
            let missing = !installed.iter().any(|font| font.eq_ignore_ascii_case(name));
            missing.then_some((role, name))
        })
    }
}

/// Serialize a built-in host palette in the pinned token order.
pub fn theme_template(mut data: Value) -> Result<ThemeDraft, Value> {
    use serde::{Serializer, ser::SerializeMap};

    struct OrderedTheme<'a> {
        fields: &'a serde_json::Map<String, Value>,
        colors: &'a Value,
    }
    impl Serialize for OrderedTheme<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            struct Colors<'a>(&'a Value);
            impl Serialize for Colors<'_> {
                fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                    let tokens = catalogue()["tokens"]
                        .as_array()
                        .expect("bundled theme token order");
                    let mut map = serializer.serialize_map(Some(tokens.len()))?;
                    for token in tokens {
                        let name = token["name"].as_str().unwrap();
                        map.serialize_entry(name, &self.0[name])?;
                    }
                    map.end()
                }
            }
            let mut map = serializer.serialize_map(Some(self.fields.len() + 1))?;
            for key in ["formatVersion", "id", "name", "kind", "font", "radius"] {
                if let Some(value) = self.fields.get(key) {
                    map.serialize_entry(key, value)?;
                }
            }
            map.serialize_entry("colors", &Colors(self.colors))?;
            map.end()
        }
    }
    let Some(fields) = data.as_object_mut() else {
        return ThemeDraft::parse("null");
    };
    let colors = fields.remove("colors").unwrap_or(Value::Null);
    let text = serde_json::to_string_pretty(&OrderedTheme {
        fields,
        colors: &colors,
    })
    .expect("theme template contains serializable JSON")
        + "\n";
    ThemeDraft::parse(&text)
}
