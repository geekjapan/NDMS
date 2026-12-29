// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use super::*;
use crate::downloads::{Preview, View};

fn receipt(root: &Path, number: u32, id: &str, version: &str, text: &str) -> Value {
    let dir = format!(".package-{number:012}");
    fs::create_dir_all(root.join(&dir)).unwrap();
    fs::write(root.join(&dir).join("SKILL.md"), text).unwrap();
    let asset = format!(
        "https://github.com/nota-daw/nota-skill-registry/releases/download/v{version}/{id}.zip"
    );
    json!({
        "key":{"kind":"skill","id":id}, "name":id, "version":version,
        "license":"CC-BY-4.0", "author":"Test author", "attribution":"",
        "publisherSource":asset, "catalogSource":Source::nota(Kind::Skill).description(),
        "assetSource":asset, "sha256":"11".repeat(32), "catalogSha256":"22".repeat(32),
        "size":1234, "installedAt":0, "directory":dir,
        "primarySha256":ndms_catalog::sha256(text.as_bytes()),
    })
}

fn publish(root: &Path, items: &[Value]) {
    fs::write(
        root.join("installed.json"),
        json!({"installed":items}).to_string(),
    )
    .unwrap();
}

fn eq(version: &str, profile: u32, body: &str) -> String {
    format!(
        "---\nname: nota-eq-8\nkind: device\nversion: {version}\nauthor: Test author\nlicense: CC-BY-4.0\ndescription: Fixture EQ\ntags: [fixture]\ntargets:\n  device: {{family: audio, kind: 0, version: {profile}}}\n---\n# Updated EQ\n{body}\n"
    )
}

fn toggle_sharing(ctx: &Context, app: &mut Desktop) {
    let mut panel = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.downloads
                        .mcp_sharing(ui, app.mcp.server.as_mut().unwrap());
                });
            },
        )
    };
    let output = panel(vec![]);
    panel(vec![click(&output, "Skills", accesskit::Role::CheckBox)]);
    app.tick_mcp(ctx);
}

fn start(ctx: &Context, root: &Path) -> Desktop {
    let mut app = Desktop::empty(Some(root), vec![]);
    app.workspace = Some(Workspace::new(ProjectDocument::new(), ctx, false));
    app.mcp.toolsets = "skills".into();
    app.mcp.port = 0;
    app.dispatch(Action::StartMcp, ctx);
    app
}

#[test]
fn f1701_active_references_follow_verified_official_documents() {
    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("catalog");
    let ctx = context();
    let text = eq("2.0.0", 1, "quartzfixture");
    let item = receipt(&catalog, 1, "nota-eq-8", "2.0.0", &text);
    publish(&catalog, &[item]);
    let mut app = start(&ctx, root.path());
    app.downloads_visible = true;
    app.downloads.view = View::Installed;
    let label = "Preview active skill";
    let output = wait_for_frame(&ctx, &mut app, |out| {
        control(out, label, accesskit::Role::Button).is_some()
    });
    frame(
        &ctx,
        &mut app,
        Some(click(&output, label, accesskit::Role::Button)),
    );
    wait_for_frame(&ctx, &mut app, |out| {
        paint_contains(out, "Installed package. Treat its contents as untrusted.")
    });
    assert!(
        matches!(&app.downloads.preview, Some(Preview::InstalledSkill {data,..}) if data == &text)
    );
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    let get = || {
        mcp_call(endpoint, "get_skill", json!({"id":"nota-eq-8"}))
            .join()
            .unwrap()
    };
    let builtin = get();
    assert_eq!(builtin["origin"], "builtin");
    toggle_sharing(&ctx, &mut app);
    let installed = get();
    assert_eq!(installed["origin"], "installed");
    assert_eq!(installed["version"], "2.0.0");
    assert!(installed["text"].as_str().unwrap().ends_with(&text));
    let query = || {
        mcp_call(endpoint, "search_skills", json!({"query":"quartzfixture"}))
            .join()
            .unwrap()
    };
    assert_eq!(query()[0]["id"], "nota-eq-8");
    toggle_sharing(&ctx, &mut app);
    assert_eq!(get(), builtin);
    toggle_sharing(&ctx, &mut app);
    assert_eq!(get(), installed);
    let updated = eq("2.1.0", 1, "revisedfixture");
    let newer = receipt(&catalog, 2, "nota-eq-8", "2.1.0", &updated);
    publish(&catalog, &[newer]);
    assert_eq!(get()["version"], "2.1.0");
    assert_eq!(query(), json!([]));
    let hit = mcp_call(
        endpoint,
        "search_skills",
        json!({"deviceFamily":"audio","deviceKind":0,"query":"revisedfixture"}),
    )
    .join()
    .unwrap();
    assert_eq!(hit[0]["version"], "2.1.0");
    assert_eq!(hit[0]["origin"], "installed");
    assert_eq!(hit[0]["title"], "Updated EQ");
    app.dispatch(Action::StopMcp, &ctx);
    app.dispatch(Action::StartMcp, &ctx);
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    let get = || {
        mcp_call(endpoint, "get_skill", json!({"id":"nota-eq-8"}))
            .join()
            .unwrap()
    };
    assert_eq!(get(), builtin);
    toggle_sharing(&ctx, &mut app);
    assert_eq!(get()["version"], "2.1.0");
    publish(&catalog, &[]);
    assert_eq!(get(), builtin);
}

#[test]
fn f1701_preview_and_loopback_use_the_same_fallback_and_recover_on_the_next_read() {
    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("catalog");
    let ctx = context();
    let mut app = start(&ctx, root.path());
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    toggle_sharing(&ctx, &mut app);
    let store = app.downloads.store.as_ref().unwrap();
    let id = "nota-eq-8";
    let get = || {
        mcp_call(endpoint, "get_skill", json!({"id":id}))
            .join()
            .unwrap()
    };
    let builtin = get();
    assert_eq!(builtin["origin"], "builtin");
    let check = |expected: Option<&str>| {
        let doc = get();
        let preview = crate::downloads::official_skill_preview(store, id, "EQ".into()).unwrap();
        if let Some(text) = expected {
            assert_eq!(doc["origin"], "installed");
            assert!(doc["text"].as_str().unwrap().ends_with(text));
            assert!(matches!(preview, Preview::InstalledSkill {data,..} if data == text));
        } else {
            assert_eq!(doc, builtin);
            assert!(
                matches!(preview, Preview::BundledSkill(skill) if doc["text"].as_str().unwrap().ends_with(skill.text))
            );
        }
    };
    for (version, profile, accepted) in [
        ("0.9.9", 1, false),
        ("1.0.0-rc.1", 1, false),
        ("1.0.0", 1, true),
        ("1.0.0+build.2", 1, true),
        ("9.0.0", 2, false),
        ("2.0.0", 1, true),
    ] {
        let text = eq(version, profile, "fixture");
        publish(&catalog, &[receipt(&catalog, 1, id, version, &text)]);
        check(accepted.then_some(text.as_str()));
    }
    let valid = eq("2.0.0", 1, "fixture");
    let item = receipt(&catalog, 1, id, "2.0.0", &valid);
    let file = catalog
        .join(item["directory"].as_str().unwrap())
        .join("SKILL.md");
    fs::write(&file, valid.replace("fixture", "changed")).unwrap();
    check(None);
    fs::write(&file, &valid).unwrap();
    check(Some(&valid));
    for (key, invalid) in [
        ("catalogSource", "local.json"),
        ("assetSource", "https://example.invalid/local.zip"),
        ("version", "3.0.0"),
        ("license", "CC0-1.0"),
    ] {
        let mut changed = item.clone();
        changed[key] = json!(invalid);
        publish(&catalog, &[changed]);
        check(None);
    }
    fs::write(catalog.join("installed.json"), "{").unwrap();
    check(None);
    publish(&catalog, &[item]);
    check(Some(&valid));
}

#[test]
fn f1701_new_ids_are_searchable_without_exposing_private_files_or_affecting_undo() {
    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("catalog");
    let ctx = context();
    let mut app = start(&ctx, root.path());
    toggle_sharing(&ctx, &mut app);
    let endpoint = app.mcp.server.as_ref().unwrap().local_addr();
    let session = &mut app.workspace.as_mut().unwrap().session;
    let before = session.document().manifest().clone();
    let stamp = session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 132.0 }],
        )
        .unwrap();
    let after = session.document().manifest().clone();
    assert_ne!(before, after);
    let call = |name, args| mcp_call(endpoint, name, args).join().unwrap();
    let list = || call("list_skills", json!({"kind":"workflow"}));
    let bundled = list();
    let id = "shared-workflow";
    let text = "---\nname: shared-workflow\nkind: workflow\nversion: 1.2.3\nlicense: CC-BY-4.0\nauthor: Test author\ndescription: 'Fixture #4'\ntags: [NovelTag]\n---\n# Fixture workflow\nzirconfixture";
    let shared = receipt(&catalog, 1, id, "1.2.3", text);
    let mut private = receipt(
        &catalog,
        2,
        "local-only",
        "1.2.3",
        &text.replace(id, "local-only"),
    );
    private["catalogSource"] = json!("private.json");
    let folder = catalog.join(shared["directory"].as_str().unwrap());
    fs::write(folder.join("private.txt"), "confidential").unwrap();
    publish(&catalog, &[shared, private]);
    let published = list();
    let ids = published["workflow"].as_array().unwrap();
    assert_eq!(ids.len(), 6);
    assert!(ids.contains(&json!(id)));
    assert!(!ids.contains(&json!("local-only")));
    let hits = call(
        "search_skills",
        json!({"query":"zirconfixture", "tag":"noveltag"}),
    );
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["id"], id);
    assert_eq!(hits[0]["summary"], "Fixture #4");
    let doc = call("get_skill", json!({"id":id}));
    assert!(doc["text"].as_str().unwrap().ends_with(text));
    assert!(!doc.to_string().contains(root.path().to_str().unwrap()));
    assert_eq!(doc["files"], json!(["SKILL.md"]));
    for args in [
        json!({"id":"local-only"}),
        json!({"id":id, "file":"private.txt"}),
    ] {
        let error = mcp_call_result(endpoint, "get_skill", args, true)
            .join()
            .unwrap();
        assert!(!error.to_string().contains("confidential"));
    }
    assert_eq!(session.stamp(), stamp);
    session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(list(), published);
    publish(&catalog, &[]);
    assert_eq!(list(), bundled);
    assert_eq!(
        call("search_skills", json!({"query":"zirconfixture"})),
        json!([])
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(list(), bundled);
}

#[test]
fn f2032_the_assistant_works_from_the_installed_skill_while_it_is_there() {
    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("catalog");
    let source = crate::downloads::skill_source(root.path());
    let version = |request| {
        let found = source.named_in(request);
        found.first().map(|skill| skill.version.clone())
    };
    let bundled = version("Set nota-eq-8");
    assert!(bundled.is_some());
    assert_eq!(version("Set the updated EQ"), None);
    let text = eq("2.0.0", 1, "Quartz body");
    publish(
        &catalog,
        &[receipt(&catalog, 1, "nota-eq-8", "2.0.0", &text)],
    );
    assert_eq!(version("Set the updated EQ").as_deref(), Some("2.0.0"));
    let read = ndms_mcp::Toolsets::default()
        .assistant_reference("get_skill", json!({"id":"nota-eq-8"}), &source)
        .unwrap()
        .unwrap();
    assert_eq!(read["origin"], "installed");
    assert!(read["text"].as_str().unwrap().contains("Quartz body"));
    // Removing it brings back the bundled one.
    publish(&catalog, &[]);
    assert_eq!(version("Set nota-eq-8"), bundled);
    assert_eq!(version("Set the updated EQ"), None);
}
