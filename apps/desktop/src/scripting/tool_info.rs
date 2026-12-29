// SPDX-License-Identifier: AGPL-3.0-only
//! What a tool declares, as Nota's inspector lists it (Nota.App/Scripting/ToolInspector.cs 72-175).

use eframe::egui::Ui;
use ndms_scripts::{ParameterKind, ToolAccess, ToolDeclaration, ToolParameter};
use serde_json::Value;

use super::display_source;
use crate::settings::{Translation, loc};
use crate::theme;

/// Where an approved tool can be started from.
pub(super) struct Places {
    pub local: bool,
    pub mcp: bool,
}

pub(super) fn show(ui: &mut Ui, tool: &ToolDeclaration, places: Places) {
    ui.label(theme::strong(display_source(&tool.name), 14.0));
    if tool.description.is_empty() {
        ui.label(theme::secondary(loc("No description")));
    } else {
        ui.label(display_source(&tool.description));
    }
    ui.label(match tool.can {
        ToolAccess::Read => loc("Can: Read"),
        ToolAccess::Change => loc("Can: Change"),
        ToolAccess::Destroy => loc("Can: Destroy"),
    });
    ui.label(theme::secondary(loc("Parameters")));
    if tool.params.is_empty() {
        ui.label(theme::secondary(loc("No parameters")));
    }
    for (name, parameter) in tool.ordered_params() {
        let mut row = format!("{} · {}", display_source(name), kind(parameter));
        if let Some(default) = default(parameter) {
            row = format!("{row} · {default}");
        }
        let row = ui.label(theme::digits(row, 12.0));
        if let Some(description) = &parameter.description {
            row.on_hover_text(display_source(description));
        }
    }
    ui.label(theme::secondary(loc("Run from")));
    ui.label(match (places.local, places.mcp) {
        (_, true) => Translation::shared(ui.ctx())
            .format("Palette, keys, MIDI and MCP as {0}", &[&tool.mcp_name()]),
        (true, false) => loc("Palette, keys and MIDI. Not published to MCP.").into(),
        (false, false) => loc("This panel, after approval").into(),
    });
}

fn number(value: f64, unit: Option<&str>) -> String {
    let value = (value * 1000.0).round() / 1000.0;
    match unit {
        Some(unit) if !unit.is_empty() => format!("{value} {}", display_source(unit)),
        _ => value.to_string(),
    }
}

fn kind(parameter: &ToolParameter) -> String {
    match parameter.kind {
        ParameterKind::Number | ParameterKind::Int => {
            let unit = parameter.unit.as_deref();
            match (parameter.min, parameter.max) {
                (Some(min), Some(max)) => format!("{}–{}", number(min, None), number(max, unit)),
                _ => loc("Number").into(),
            }
        }
        ParameterKind::Bool => loc("Yes/no").into(),
        ParameterKind::Choice => {
            display_source(&parameter.options.as_deref().unwrap_or_default().join(" / "))
        }
        ParameterKind::Text => loc("Text").into(),
        ParameterKind::Track => loc("Track").into(),
        ParameterKind::Clip => loc("Clip").into(),
        ParameterKind::Device => loc("Device").into(),
    }
}

fn default(parameter: &ToolParameter) -> Option<String> {
    Some(match parameter.default.as_ref()? {
        Value::Null => return None,
        Value::Bool(value) => if *value { loc("Yes") } else { loc("No") }.into(),
        Value::Number(value) => number(value.as_f64()?, parameter.unit.as_deref()),
        Value::String(value) => display_source(value),
        other => display_source(&other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // ToolInspector.cs 154-175.
    #[test]
    fn f2310_parameters_show_their_range_unit_and_default() {
        for (parameter, row) in [
            (
                r#"{"type":"number","min":0,"max":100,"unit":"%","default":12.3456}"#,
                ("0–100 %", Some("12.346 %")),
            ),
            (
                r#"{"type":"int","min":1,"default":4}"#,
                ("Number", Some("4")),
            ),
            (r#"{"type":"bool","default":false}"#, ("Yes/no", Some("No"))),
            (
                r#"{"type":"choice","options":["Low","High"],"default":"High"}"#,
                ("Low / High", Some("High")),
            ),
            (r#"{"type":"track"}"#, ("Track", None)),
        ] {
            let parameter: ToolParameter = serde_json::from_str(parameter).unwrap();
            assert_eq!(kind(&parameter), row.0);
            assert_eq!(default(&parameter).as_deref(), row.1);
        }
    }
}
