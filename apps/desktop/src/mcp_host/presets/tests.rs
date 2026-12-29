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

use crate::mcp_host::appearance::http_tests::click_review;
use ndms_session::{Command, DeviceKind, SampleInstrumentKind};
use std::sync::Arc;

fn save(app: &mut crate::Desktop, ctx: &Context, index: i32, name: &str, decision: &str) -> Value {
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let args = json!({"trackId":track,"deviceIndex":index,"displayName":name});
    call(app, ctx, "save_preset", args, |app| {
        if app.mcp.host.presets.pending.is_some() {
            click_review(app, ctx, decision);
        }
    })
}

fn list(app: &mut crate::Desktop, ctx: &Context) -> Value {
    result(&call(app, ctx, "list_user_presets", json!({}), |_| {}))
}

fn apply(app: &mut crate::Desktop, ctx: &Context, path: &Value, track: Value) -> Value {
    result(&call(
        app,
        ctx,
        "apply_user_preset",
        json!({"path":path,"targetTrackId":track}),
        |_| {},
    ))
}

fn reopen(app: &mut crate::Desktop, root: &std::path::Path) {
    app.browser = BrowserState::default();
    app.browser.configure(Some(root.to_owned()));
}

#[test]
fn f2254_instrument_presets_restore_samples_tables_and_controls_in_one_edit() {
    use ndms_instruments::aurora_authoring::{ImportedTable, TableEdit, read_previews};
    use ndms_project::PreparedAudio;

    for (kind, name) in [(10, "Embedded Grain"), (5, "Dual Aurora")] {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = start(
            &ctx,
            root.path(),
            "library,scripting",
            ProjectDocument::new(),
        );
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
            .unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let mut edits = vec![Command::SetDeviceParameter {
            device,
            index: 1,
            value: 0.75,
        }];
        if kind == 10 {
            let audio = ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..4096)
                    .map(|i| [((i % 87) as f32 - 43.) / 80., -0.25])
                    .collect(),
            };
            let asset = PreparedAudio::stage(Arc::new(audio), 2).unwrap();
            edits.push(Command::load_instrument_sample(
                track,
                SampleInstrumentKind::Grain,
                asset,
                43,
                "Sample 8".into(),
            ));
        } else {
            for (osc, sign) in [(0, 0.5), (1, -1.)] {
                let samples = (0..2048)
                    .map(|i| if i < 1024 { sign } else { -sign })
                    .collect();
                let table =
                    ImportedTable::new(format!("Private table {osc}"), samples, 1, false, false)
                        .unwrap();
                edits.push(Command::EditAuroraWavetable {
                    device,
                    osc,
                    edit: TableEdit::Install(Arc::new(table)),
                });
            }
        }
        session.apply(session.stamp(), &edits).unwrap();
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let file = root.path().join("browser/settings.json");
        app.mcp.host.presets.review = true;
        assert_declined(&save(&mut app, &ctx, -1, name, "Deny"));
        assert!(!file.exists());
        assert_eq!(result(&save(&mut app, &ctx, -1, name, "Save preset")), true);
        let data = fs::read(&file).unwrap();
        assert_declined(&save(
            &mut app,
            &ctx,
            -1,
            &name.to_uppercase(),
            "Save preset",
        ));
        assert_eq!(fs::read(&file).unwrap(), data);
        assert_disabled(&call(
            &mut app,
            &ctx,
            "list_user_presets",
            json!({}),
            |_| {},
        ));
        reopen(&mut app, root.path());
        app.mcp.host.presets.share = true;
        assert_eq!(list(&mut app, &ctx), json!([]));
        app.mcp.host.presets.include_data = true;
        let listed = list(&mut app, &ctx);
        let path = &listed[0]["path"];
        assert!(path.as_str().unwrap().starts_with("preset-"));
        assert_eq!(
            listed,
            json!([{"path":path,"displayName":name,"type":"builtin-instrument"}])
        );
        app.mcp.host.script_catalogs = true;
        app.mcp.host.presets.scripts = true;
        app.sync_mcp_grants().unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let publication = app
            .mcp
            .server
            .as_ref()
            .unwrap()
            .script_live_publication(session)
            .unwrap();
        let (snapshot, offered) = publication
            .snapshot_with_catalog_project_edits(usize::MAX)
            .unwrap();
        assert!(offered);
        assert!(!snapshot.contains(name));
        assert!(
            publication
                .user_preset_patch(path.as_str().unwrap())
                .is_none()
        );
        app.mcp.host.presets.include_data = false;
        assert_ne!(apply(&mut app, &ctx, path, json!(0)), "");
        app.mcp.host.presets.include_data = true;
        let new_path = list(&mut app, &ctx)[0]["path"].clone();
        assert_ne!(new_path, *path);
        assert_ne!(apply(&mut app, &ctx, path, json!(0)), "");
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        assert_eq!(apply(&mut app, &ctx, &new_path, json!(0)), "");
        let session = &mut app.workspace.as_mut().unwrap().session;
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0], original["tracks"][0]);
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let check = |doc: &ProjectDocument| {
            let target = &doc.manifest()["tracks"][1]["instrument"];
            assert_eq!(target["kind"], kind);
            assert_eq!(
                ndms_instruments::read_parameter_values(doc, target).unwrap()[1],
                0.75
            );
            if kind == 10 {
                let source = &doc.manifest()["tracks"][0]["instrument"]["sampler"];
                assert_eq!(target["sampler"]["rootNote"], 43);
                let [saved, restored] =
                    [source, &target["sampler"]].map(|sampler| &sampler["ndmsPreparedSample"]);
                assert!(saved["digest"].is_array());
                for field in ["digest", "frames", "channels", "sampleRate"] {
                    assert_eq!(restored[field], saved[field], "{field}");
                }
            } else {
                let [a, b] = read_previews(doc, target).unwrap();
                assert_eq!((a.plots(0)[0][0], b.plots(0)[0][0]), (0.5, -1.));
                assert!(a.active && b.active);
            }
        };
        check(session.document());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let bundle = root.path().join("reloaded.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        check(&ProjectDocument::open(&bundle).unwrap());
        assert_eq!(fs::read(&file).unwrap(), data);
    }
}
