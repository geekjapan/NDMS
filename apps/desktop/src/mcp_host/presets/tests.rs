// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::mcp_host::appearance::http_tests::{
    assert_declined, assert_disabled, call, result, start,
};

#[test]
fn desktop_preset_save_http_requires_review_and_persists_the_preset() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"name":"Fixture","instrument":{"kind":0}}]);
    let document = document.with_manifest(manifest).unwrap();
    let manifest = document.manifest().clone();
    let mut app = start(&ctx, fixture.path(), "library", document);
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let track = session.track_id(0).unwrap();
    let path = fixture.path().join("browser/settings.json");
    let args = json!({"trackId":track,"deviceIndex":-1,"displayName":"Synthetic Preset"});
    let no_review = |app: &mut crate::Desktop| assert!(app.mcp.host.presets.pending.is_none());
    assert_disabled(&call(
        &mut app,
        &ctx,
        "save_preset",
        args.clone(),
        no_review,
    ));
    app.mcp.host.presets.review = true;
    assert_declined(&call(&mut app, &ctx, "save_preset", args.clone(), |app| {
        if let Some(request) = app.mcp.host.presets.pending.take() {
            request.finish(Err(HostRequestError::Denied), stamp);
        }
    }));
    assert!(!path.exists());

    let accepted = |app: &mut crate::Desktop, args| {
        call(app, &ctx, "save_preset", args, |app| {
            if let Some(request) = app.mcp.host.presets.pending.take() {
                let session = &app.workspace.as_ref().unwrap().session;
                approve(request, session, &mut app.browser);
            }
        })
    };
    assert_eq!(result(&accepted(&mut app, args)), true);
    assert_disabled(&call(
        &mut app,
        &ctx,
        "list_user_presets",
        json!({}),
        no_review,
    ));

    let original = fs::read(&path).unwrap();
    let stored: Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(stored["presets"][0]["name"], "Synthetic Preset");
    assert_eq!(stored["presets"][0]["kind"], 0);
    assert_declined(&accepted(
        &mut app,
        json!({"trackId":track,"deviceIndex":-1,"displayName":"synthetic preset"}),
    ));
    assert_eq!(fs::read(&path).unwrap(), original);

    app.browser = BrowserState::default();
    app.browser.configure(Some(fixture.path().to_owned()));
    app.mcp.host.presets.share = true;
    let listed = result(&call(
        &mut app,
        &ctx,
        "list_user_presets",
        json!({}),
        no_review,
    ));
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["displayName"], "Synthetic Preset");
    assert_eq!(listed[0]["type"], "builtin-instrument");
    assert!(listed[0]["path"].as_str().unwrap().starts_with("preset-"));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
}

impl crate::Desktop {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn review_script_preset_saves(&mut self, enabled: bool) {
        self.mcp.host.presets.review = enabled;
    }
}
