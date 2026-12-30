// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_mcp::{AppearanceLook, ThemeTemplates, theme_template};
use serde_json::{Map, Value, json};

pub fn templates() -> Arc<ThemeTemplates> {
    let catalogue: Value =
        serde_json::from_str(include_str!("../../resources/theme-catalogue.json")).unwrap();
    let draft = |look: AppearanceLook, color: &str| {
        let colors: Map<String, Value> = catalogue["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["name"].as_str().unwrap().to_owned(), json!(color)))
            .collect();
        theme_template(json!({
            "formatVersion":1,"id":look.theme_id(),"name":look.label(),"kind":"dark","colors":colors
        }))
        .unwrap()
    };
    Arc::new(ThemeTemplates {
        studio: draft(AppearanceLook::New, "#65758A"),
        classic: draft(AppearanceLook::Classic, "#6A6251"),
        built_in: Vec::new(),
    })
}
