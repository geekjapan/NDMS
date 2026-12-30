// SPDX-License-Identifier: AGPL-3.0-only
// Tool names and parameter vocabulary adapted from Nota DAW Team and contributors (2026).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAccess {
    Read,
    #[default]
    Change,
    Destroy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDeclaration {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub can: ToolAccess,
    #[serde(default)]
    pub params: BTreeMap<String, ToolParameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) first_numeric: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) parameter_order: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolParameter {
    #[serde(rename = "type")]
    pub kind: ParameterKind,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub default: Option<Value>,
    pub options: Option<Vec<String>>,
    pub unit: Option<String>,
    pub description: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterKind {
    Number,
    Int,
    Bool,
    Text,
    Choice,
    Track,
    Clip,
    Device,
}

impl ToolDeclaration {
    pub fn ordered_params(&self) -> impl Iterator<Item = (&String, &ToolParameter)> {
        let mut params: Vec<_> = self.params.iter().collect();
        params.sort_by_key(|(name, _)| {
            self.parameter_order
                .iter()
                .chain(&self.first_numeric)
                .position(|key| key == *name)
                .unwrap_or(usize::MAX)
        });
        params.into_iter()
    }

    pub fn first_numeric_parameter(&self) -> Option<(&str, &ToolParameter)> {
        let name = self.first_numeric.as_deref()?;
        let parameter = self.params.get(name)?;
        matches!(parameter.kind, ParameterKind::Number | ParameterKind::Int)
            .then_some((name, parameter))
    }

    pub fn mcp_name(&self) -> String {
        let mut slug = String::new();
        for c in self.name.trim().to_lowercase().chars() {
            if c.is_ascii_alphanumeric() {
                slug.push(c);
            } else if !slug.is_empty() && !slug.ends_with('_') {
                slug.push('_');
            }
        }
        let slug = slug.trim_end_matches('_');
        format!("user_{}", if slug.is_empty() { "tool" } else { slug })
    }

    /// Why this tool cannot be offered under its name: a built-in operation or another tool has it
    /// (Nota.Scripting/ScriptingService.cs 318-330).
    pub fn name_clash<'a>(
        &self,
        others: impl IntoIterator<Item = &'a ToolDeclaration>,
        mut is_builtin: impl FnMut(&str) -> bool,
    ) -> Option<String> {
        let name = self.mcp_name();
        if [name.as_str(), &name["user_".len()..]]
            .into_iter()
            .any(|name| is_builtin(name) || crate::patch::is_operation(name))
        {
            return Some(format!(
                "\"{}\" is the name of a built-in operation",
                self.name
            ));
        }
        let own = self.name.to_lowercase();
        others
            .into_iter()
            .any(|tool| tool.mcp_name() == name || tool.name.to_lowercase() == own)
            .then(|| format!("There is already a tool called \"{}\"", self.name))
    }

    pub fn published_description(&self) -> String {
        const SUFFIX: &str = "(User tool)";
        let description = self.description.trim().trim_end_matches('.');
        if description.is_empty() {
            return SUFFIX.to_owned();
        }
        let end = description.floor_char_boundary(1024 - 2 - SUFFIX.len());
        format!("{}. {SUFFIX}", &description[..end])
    }

    pub fn input_schema(&self) -> Value {
        let properties: Map<_, _> = self
            .params
            .iter()
            .map(|(name, parameter)| (name.clone(), Value::Object(parameter.schema())))
            .collect();
        json!({"type":"object","properties":properties,"additionalProperties":false})
    }

    pub(crate) fn validate(&self, require_name: bool) -> Result<(), &'static str> {
        if (require_name && self.name.trim().is_empty())
            || self.name.chars().count() > 48
            || self.description.chars().count() > 400
            || self.params.len() > 16
            || (!self.parameter_order.is_empty()
                && (self.parameter_order.len() != self.params.len()
                    || self
                        .params
                        .keys()
                        .any(|key| !self.parameter_order.contains(key))))
        {
            return Err("invalid tool name, description or parameter count");
        }
        for (name, parameter) in &self.params {
            let mut characters = name.chars();
            if !characters
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_')
                || !characters.all(|c| c.is_alphanumeric() || c == '_')
                || name.len() > 128
                || parameter
                    .min
                    .zip(parameter.max)
                    .is_some_and(|(min, max)| min > max)
                || parameter
                    .description
                    .as_ref()
                    .is_some_and(|d| d.len() > 400)
                || parameter.unit.as_ref().is_some_and(|unit| unit.len() > 64)
                || (parameter.kind == ParameterKind::Choice
                    && parameter.options.as_ref().is_none_or(|values| {
                        values.is_empty()
                            || values.len() > 64
                            || values.iter().any(|item| item.len() > 256)
                    }))
                || parameter
                    .default
                    .as_ref()
                    .is_some_and(|value| !parameter.accepts(value))
            {
                return Err("invalid tool parameter declaration");
            }
        }
        Ok(())
    }

    pub fn validate_arguments(&self, arguments: &Map<String, Value>) -> Result<(), &'static str> {
        if arguments.iter().any(|(name, value)| {
            !self
                .params
                .get(name)
                .is_some_and(|parameter| parameter.accepts(value))
        }) {
            return Err("unknown tool argument or invalid value");
        }
        Ok(())
    }
}

impl ToolParameter {
    fn schema(&self) -> Map<String, Value> {
        use ParameterKind::*;
        let kind = match self.kind {
            Number => "number",
            Int | Track | Clip | Device => "integer",
            Bool => "boolean",
            Text | Choice => "string",
        };
        let mut schema = Map::from_iter([("type".into(), kind.into())]);
        for (key, value) in [
            ("minimum", self.min.map(Value::from)),
            ("maximum", self.max.map(Value::from)),
            ("default", self.default.clone()),
            ("enum", self.options.as_ref().map(|values| json!(values))),
            (
                "description",
                self.description
                    .clone()
                    .or_else(|| match self.kind {
                        Track => Some("Track id".into()),
                        Clip => Some("Clip index".into()),
                        Device => Some("Device index".into()),
                        _ => match self.unit.as_deref()? {
                            "%" => Some("Percent".into()),
                            "ms" => Some("Milliseconds".into()),
                            "" => None,
                            unit => Some(unit.to_owned()),
                        },
                    })
                    .map(Value::from),
            ),
        ] {
            if let Some(value) = value {
                schema.insert(key.into(), value);
            }
        }
        schema
    }

    fn accepts(&self, value: &Value) -> bool {
        use ParameterKind::*;
        let number = |value: f64| {
            value.is_finite()
                && self.min.is_none_or(|min| value >= min)
                && self.max.is_none_or(|max| value <= max)
        };
        match self.kind {
            Number => value.as_f64().is_some_and(number),
            Int | Track | Clip | Device => value.as_f64().is_some_and(|value| {
                number(value) && value.fract() == 0. && value.abs() <= 9_007_199_254_740_991.
            }),
            Bool => value.is_boolean(),
            Text => value.is_string(),
            Choice => value.as_str().is_some_and(|value| {
                self.options
                    .as_ref()
                    .is_some_and(|options| options.iter().any(|option| option == value))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ScriptingService.cs 318-330: the names of built-in operations and of other tools are taken.
    #[test]
    fn f2331_a_tool_cannot_take_the_name_of_an_operation_or_of_another_tool() {
        let tool = |name: &str| ToolDeclaration {
            name: name.into(),
            ..serde_json::from_value(json!({"name":"Tool"})).unwrap()
        };
        let clash = |name: &str, others: &[ToolDeclaration]| {
            tool(name).name_clash(others, |builtin| builtin == "extra_builtin")
        };
        assert_eq!(
            clash("Set tempo", &[]).as_deref(),
            Some("\"Set tempo\" is the name of a built-in operation")
        );
        assert!(clash("get_overview", &[]).is_some());
        assert!(clash("extra_builtin", &[]).is_some());
        let others = [tool("Warm up"), tool("曲")];
        for name in ["Warm up", "warm UP", "Warm-up!"] {
            assert_eq!(
                clash(name, &others),
                Some(format!("There is already a tool called \"{name}\"")),
            );
        }
        assert!(clash("曲", &others).is_some());
        assert_eq!(clash("Warm up 2", &others), None);
    }

    #[test]
    fn legacy_declarations_keep_the_first_numeric_binding_and_all_form_fields() {
        let declaration: ToolDeclaration = serde_json::from_value(json!({
            "name":"Legacy", "first_numeric":"z",
            "params":{"z":{"type":"int"},"a":{"type":"number"}}
        }))
        .unwrap();
        declaration.validate(true).unwrap();
        assert_eq!(declaration.first_numeric_parameter().unwrap().0, "z");
        let keys: Vec<_> = declaration
            .ordered_params()
            .map(|(k, _)| k.as_str())
            .collect();
        assert_eq!(keys, ["z", "a"]);
        assert!(
            serde_json::to_value(declaration)
                .unwrap()
                .get("parameter_order")
                .is_none()
        );
    }
}
