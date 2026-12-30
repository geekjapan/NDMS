// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    thread,
    time::Duration,
};

use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::{Desktop, Workspace};

pub(in crate::mcp_host) fn start(
    ctx: &Context,
    state: &Path,
    toolsets: &str,
    document: ProjectDocument,
) -> Desktop {
    theme::install_offscreen(ctx, false);
    let mut app = Desktop::empty(Some(state), vec![]);
    app.browser.configure(Some(state.to_owned()));
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.mcp.port = 0;
    app.mcp.toolsets = toolsets.into();
    app.start_mcp(ctx);
    assert!(app.mcp.error.is_none(), "{:?}", app.mcp.error);
    app
}

pub(crate) fn call(
    app: &mut Desktop,
    ctx: &Context,
    tool: &str,
    arguments: Value,
    mut review: impl FnMut(&mut Desktop),
) -> Value {
    // Publish edits the test made directly, or the request can carry the revision before them.
    app.tick_mcp(ctx);
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    thread::scope(|scope| {
        let handle = scope.spawn(move || {
            request(
                address,
                "tools/call",
                json!({"name":tool,"arguments":arguments}),
            )
        });
        while !handle.is_finished() {
            app.tick_mcp(ctx);
            review(app);
            thread::sleep(Duration::from_millis(2));
        }
        handle.join().unwrap()
    })
}

pub(in crate::mcp_host) fn request(address: SocketAddr, method: &str, params: Value) -> Value {
    assert_eq!(address.ip(), std::net::Ipv4Addr::LOCALHOST);
    // The server ends an unanswered owner review after 90 seconds. Wait for that answer.
    let timeout = Duration::from_secs(100);
    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
    let mut stream = TcpStream::connect_timeout(&address, timeout).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
    write!(
        stream,
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{method}: {headers}");
    serde_json::from_str(body).unwrap()
}

pub(in crate::mcp_host) fn publishes(app: &mut Desktop, name: &str) -> bool {
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    request(address, "tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == name)
}

#[track_caller]
pub(in crate::mcp_host) fn result(reply: &Value) -> Value {
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[track_caller]
pub(in crate::mcp_host) fn assert_disabled(reply: &Value) {
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert_eq!(reply["error"]["message"], "Unknown or disabled tool");
}

#[track_caller]
pub(in crate::mcp_host) fn assert_declined(reply: &Value) {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    assert_eq!(
        reply["result"]["content"][0]["text"],
        "The project owner declined the request"
    );
}

fn no_review(app: &mut Desktop) {
    assert!(app.mcp.host.appearance.pending.is_none());
}

pub(crate) fn click_review(app: &mut Desktop, ctx: &Context, button: &str) {
    use egui::accesskit::{Action, ActionRequest};
    ctx.enable_accesskit();
    let mut frame = |events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| app.mcp_reviews(ctx),
        )
    };
    let update = frame(vec![]).platform_output.accesskit_update.unwrap();
    let target = update
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(button)).then_some(*id))
        .unwrap_or_else(|| {
            panic!(
                "No review button {button:?}: {:?}",
                update
                    .nodes
                    .iter()
                    .filter_map(|(_, node)| node.label())
                    .collect::<Vec<_>>()
            )
        });
    frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]);
}

#[test]
fn f2220_save_and_update_reviewed_theme_without_wearing_or_exposing_paths() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, &root, "settings", ProjectDocument::new());
    app.mcp.host.appearance.allow_save = true;
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let mut theme = theme::templates().studio.data().clone();
    theme["id"] = json!("my-skin");
    let path = root.join("Themes/my-skin.json");
    let save = |app: &mut Desktop, theme: &Value, overwrite, button| {
        let args = json!({"theme": theme.to_string(), "overwrite":overwrite});
        let reply = call(app, &ctx, "save_theme", args, |app| {
            if app.mcp.host.appearance.pending.is_some() {
                click_review(app, &ctx, button);
            }
        });
        assert!(!reply.to_string().contains(root.to_str().unwrap()));
        reply
    };
    assert_declined(&save(&mut app, &theme, false, "Decline"));
    assert!(!path.exists());
    let created = result(&save(&mut app, &theme, false, "Save in Themes"));
    assert_eq!(created["file"], "my-skin.json");
    let original = fs::read(&path).unwrap();
    theme["name"] = json!("Second");
    assert_declined(&save(&mut app, &theme, true, "Decline"));
    assert_eq!(fs::read(&path).unwrap(), original);
    let refused = result(&save(&mut app, &theme, false, "Save in Themes"));
    assert_eq!(refused["saved"], false);
    assert_eq!(fs::read(&path).unwrap(), original);
    for name in ["Second", "Third"] {
        theme["name"] = json!(name);
        let updated = result(&save(&mut app, &theme, true, "Replace this theme"));
        assert_eq!(updated["file"], "my-skin.json");
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            theme
        );
    }
    assert_disabled(&call(&mut app, &ctx, "list_themes", json!({}), no_review));
    app.mcp.host.appearance.share = true;
    let listing = result(&call(&mut app, &ctx, "list_themes", json!({}), no_review));
    assert_eq!(listing["worn"], "studio-dark");
    assert_eq!(listing["themes"][4]["name"], "Third");
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2220_only_a_matching_shared_theme_can_be_replaced_after_restart() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let dir = root.join("Themes");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("ocean.json");
    let mut theme = theme::templates().studio.data().clone();
    theme["id"] = json!("ocean");
    let original = theme.to_string();
    fs::write(&path, &original).unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, &root, "settings", ProjectDocument::new());
    app.settings.apply_stored_appearance(&ctx);
    app.mcp.host.appearance.allow_save = true;
    theme["name"] = json!("Updated");
    let args = json!({"theme": theme.to_string(), "overwrite":true});
    let replace = |app: &mut Desktop| {
        result(&call(app, &ctx, "save_theme", args.clone(), |app| {
            if app.mcp.host.appearance.pending.is_some() {
                let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
                if app.mcp.host.appearance.pending.is_some() {
                    click_review(app, &ctx, "Replace this theme");
                }
            }
        }))["saved"]
            .clone()
    };
    assert_eq!(replace(&mut app), false);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    app.mcp.host.appearance.share = true;
    fs::write(&path, original.replace("ocean", "different-id")).unwrap();
    assert_eq!(replace(&mut app), false);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        original.replace("ocean", "different-id")
    );
    fs::write(&path, &original).unwrap();
    assert_eq!(replace(&mut app), true);
    let saved = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap(), theme);
    fs::write(&path, b"changed outside the app").unwrap();
    assert_eq!(replace(&mut app), false);
    assert_eq!(fs::read(&path).unwrap(), b"changed outside the app");
    #[cfg(unix)]
    {
        let other = root.join("other.json");
        fs::write(&other, &saved).unwrap();
        fs::rename(&path, root.join("changed.json")).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert_eq!(replace(&mut app), false);
        assert!(path.is_symlink());
        assert_eq!(fs::read(&other).unwrap(), saved);
    }
}

#[test]
fn live_theme_images_require_a_separate_grant_for_each_project() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, fixture.path(), "settings", ProjectDocument::new());
    app.mcp.host.appearance.allow_render = true;
    let preview = |app: &mut Desktop| {
        let reply = call(
            app,
            &ctx,
            "preview_theme",
            json!({"theme":theme::templates().studio.data().to_string(),"surfaces":["top-bar"]}),
            no_review,
        );
        assert_eq!(result(&reply)["rendered"], json!(["top-bar"]));
        reply["result"]["content"][2]["data"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sample = preview(&mut app);
    app.playback.beat = 16.;
    assert!(sample == preview(&mut app));
    let controls = |app: &mut Desktop, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.mcp
                        .host
                        .appearance
                        .controls(ui, app.mcp.server.as_mut().unwrap());
                });
            },
        )
    };
    let target = controls(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some("Include the current project and browser in theme previews")
        })
        .expect("project-specific sharing switch")
        .0;
    let toggle = |app: &mut Desktop| {
        controls(
            app,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target,
                    data: None,
                },
            )],
        );
    };
    toggle(&mut app);
    let live = preview(&mut app);
    assert!(sample != live);
    app.playback.beat = 24.;
    assert!(live != preview(&mut app));
    toggle(&mut app);
    assert!(sample == preview(&mut app));
    toggle(&mut app);
    assert!(sample != preview(&mut app));
    app.workspace
        .as_mut()
        .unwrap()
        .session
        .replace(ProjectDocument::new());
    assert!(sample == preview(&mut app));
}

#[test]
fn desktop_appearance_http_grants_try_on_and_offscreen_preview() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let document = ProjectDocument::new();
    let initial_manifest = document.manifest().clone();
    let mut app = start(&ctx, fixture.path(), "settings,library", document);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let read = |app: &mut Desktop, tool, args| call(app, &ctx, tool, args, no_review);
    let accept = |app: &mut Desktop, tool, args| {
        result(&call(app, &ctx, tool, args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                app.mcp
                    .host
                    .appearance
                    .approve(&ctx, stamp, &mut app.settings, request, |_| {
                        panic!("unexpected save dialog")
                    });
            }
        }))
    };

    for (tool, args) in [
        ("get_theme", json!({"id":"ndms-studio"})),
        ("apply_theme", json!({"id":"ndms-classic"})),
        ("set_look", json!({"look":"new"})),
        ("preview_theme", json!({"theme":"{}"})),
        ("try_on_theme", json!({"theme":"{}"})),
        ("revert_try_on", json!({})),
    ] {
        assert_disabled(&read(&mut app, tool, args));
    }
    app.mcp.host.appearance.share = true;
    let template = result(&read(&mut app, "get_theme", json!({"id":"ndms-studio"})));
    let mut theme: Value = serde_json::from_str(template.as_str().unwrap()).unwrap();
    assert_eq!(theme["id"], "ndms-studio");
    assert_eq!(theme["radius"]["steps"]["card"], 8);

    app.mcp.host.appearance.allow_changes = true;
    let classic = json!({"id":"ndms-classic"});
    assert_declined(&call(
        &mut app,
        &ctx,
        "apply_theme",
        classic.clone(),
        |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                request.finish(Err(HostRequestError::Denied), stamp);
            }
        },
    ));
    let appearance = |app: &mut Desktop| result(&read(app, "list_themes", json!({})));
    assert_eq!(appearance(&mut app)["worn"], "studio-dark");
    assert_eq!(
        accept(&mut app, "apply_theme", classic),
        json!({"worn":"studio-dark"})
    );
    assert_eq!(appearance(&mut app)["choice"]["single"], "studio-dark");
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 3);
    assert_eq!(ctx.style().visuals.widgets.inactive.corner_radius.nw, 3);
    assert_eq!(
        accept(&mut app, "set_look", json!({"look":"new"})),
        json!({"look":"new","worn":"studio-dark"})
    );
    assert_eq!(appearance(&mut app)["choice"]["look"], "new");

    theme["id"] = json!("synthetic");
    theme["kind"] = json!("light");
    theme["radius"] = json!({"scale":1.5,"steps":{"card":11}});
    theme["colors"]["SurfaceActive"] = json!("#114372");
    theme["colors"]["TextOnAccent"] = json!("#2A0128");
    let private_theme = ndms_mcp::theme_template(theme.clone()).unwrap();
    let lease = std::sync::Arc::new(());
    assert!(
        app.settings
            .try_script_theme(&ctx, &private_theme, std::sync::Arc::downgrade(&lease))
    );
    for (name, args) in [
        ("revert_try_on", json!({})),
        ("apply_theme", json!({"id":"ndms-classic"})),
        ("list_themes", json!({})),
    ] {
        assert_disabled(&read(&mut app, name, args));
        assert!(app.settings.has_script_preview());
    }
    app.settings.revert_script_theme();
    assert_eq!(appearance(&mut app)["tryOn"], false);

    let trial = json!({"theme":theme.to_string()});
    assert_declined(&call(
        &mut app,
        &ctx,
        "try_on_theme",
        trial.clone(),
        |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                request.finish(Err(HostRequestError::Denied), stamp);
            }
        },
    ));
    assert_eq!(
        ctx.style().visuals.widgets.active.bg_fill,
        theme::color(theme::AMBER_WELL)
    );
    assert_eq!(accept(&mut app, "try_on_theme", trial)["wearing"], true);
    let temporary = appearance(&mut app);
    assert_eq!(temporary["worn"], "synthetic");
    assert_eq!(temporary["tryOn"], true);
    assert_eq!(temporary["choice"]["single"], "studio-dark");
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 11);
    assert_eq!(
        ctx.style().visuals.widgets.active.bg_fill,
        egui::Color32::from_rgb(0x11, 0x43, 0x72)
    );
    assert_eq!(ctx.theme(), egui::Theme::Light);
    assert_eq!(
        accept(&mut app, "revert_try_on", json!({})),
        json!({"worn":"studio-dark"})
    );
    assert_eq!(appearance(&mut app)["tryOn"], false);
    assert_eq!(ctx.theme(), egui::Theme::Dark);
    assert_eq!(ctx.style().visuals.window_corner_radius.nw, 8);
    assert_eq!(
        ctx.style().visuals.widgets.active.bg_fill,
        theme::color(theme::AMBER_WELL)
    );

    app.mcp.host.appearance.allow_render = true;
    let rendered = read(
        &mut app,
        "preview_theme",
        json!({"theme":theme.to_string(),"surfaces":["top-bar"]}),
    );
    assert_eq!(result(&rendered)["rendered"], json!(["top-bar"]));
    let content = &rendered["result"]["content"];
    assert_eq!(content.as_array().unwrap().len(), 3);
    assert_eq!(content[2]["type"], "image");
    assert_eq!(content[2]["mimeType"], "image/png");
    assert!(
        content[2]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
    let rendered = read(
        &mut app,
        "preview_theme",
        json!({"theme":theme.to_string(),"surfaces":["mixer"]}),
    );
    assert_eq!(result(&rendered)["rendered"], json!(["mixer"]));
    let image = rendered["result"]["content"][2]["data"].as_str().unwrap();
    let image = base64::Engine::decode(&base64::prelude::BASE64_STANDARD, image).unwrap();
    // The PNG header holds the width and height after the IHDR tag.
    assert_eq!(&image[12..16], b"IHDR");
    let side = |at: usize| u32::from_be_bytes(image[at..at + 4].try_into().unwrap());
    assert_eq!([side(16), side(20)], [1200, 520]);
    assert_eq!(appearance(&mut app)["worn"], "studio-dark");
    assert_disabled(&read(&mut app, "stop_preview", json!({})));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &initial_manifest);
}

#[test]
fn f2220_mcp_lists_wears_and_tries_on_each_built_in_theme() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, fixture.path(), "settings", ProjectDocument::new());
    app.settings.apply_stored_appearance(&ctx);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.mcp.host.appearance.share = true;
    app.mcp.host.appearance.allow_changes = true;
    app.mcp.host.appearance.allow_render = true;
    let read = |app: &mut Desktop, tool, args| result(&call(app, &ctx, tool, args, no_review));
    let accept = |app: &mut Desktop, tool, args| {
        result(&call(app, &ctx, tool, args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                app.mcp
                    .host
                    .appearance
                    .approve(&ctx, stamp, &mut app.settings, request, |_| {
                        panic!("no file dialog")
                    });
            }
        }))
    };
    let shade = |file: &Value, token: &str| {
        let hex = file["colors"][token].as_str().unwrap();
        egui::Color32::from_hex(hex).unwrap()
    };
    // NotaColourTheme.cs:52 and ThemeAccess.cs:26-45, 158-171.
    for (id, name, kind) in [
        ("studio-light", "Studio Light", "light"),
        ("ember-graphite", "Ember Graphite", "dark"),
        ("ember-paper", "Ember Paper", "light"),
        ("studio-dark", "Studio Dark", "dark"),
    ] {
        let listing = read(&mut app, "list_themes", json!({}));
        let row = listing["themes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!([&row["name"], &row["kind"]], [name, kind]);
        assert_eq!(row["source"], "built-in");

        let file = read(&mut app, "get_theme", json!({"id":id}));
        let mut file: Value = serde_json::from_str(file.as_str().unwrap()).unwrap();
        assert_eq!([&file["id"], &file["name"]], [id, name]);
        let applied = accept(&mut app, "apply_theme", json!({"id":id}));
        assert_eq!(applied, json!({"worn":id}));
        let listing = read(&mut app, "list_themes", json!({}));
        assert_eq!(listing["worn"], id);
        assert_eq!(listing["choice"]["single"], id);
        assert_eq!(listing["choice"][kind], id);
        assert_eq!(ctx.theme() == egui::Theme::Light, kind == "light");
        for token in ["Panel", "Record", "TextAxis", "MiniKeyWhite"] {
            assert_eq!(theme::role(token), shade(&file, token), "{id} {token}");
        }

        // Every valid theme is worn whole, also one that changes tokens without a stock name.
        let before = ctx.style().visuals.window_fill;
        file["id"] = json!("edited");
        for (token, hex) in [
            ("Panel", "#7A6A9C"),
            ("Record", "#C01080"),
            ("MiniKeyWhite", "#998877"),
        ] {
            file["colors"][token] = json!(hex);
        }
        let trial = json!({"theme":file.to_string()});
        assert_eq!(
            accept(&mut app, "try_on_theme", trial)["wearing"],
            true,
            "{id}"
        );
        for token in ["Panel", "Record", "MiniKeyWhite", "BgSunken", "TextAxis"] {
            assert_eq!(theme::role(token), shade(&file, token), "{id} {token}");
        }
        assert_eq!(ctx.style().visuals.window_fill, shade(&file, "Panel"));
        assert_eq!(
            accept(&mut app, "revert_try_on", json!({})),
            json!({"worn":id})
        );
        assert_eq!(ctx.style().visuals.window_fill, before);
        let shown = read(
            &mut app,
            "preview_theme",
            json!({"theme":file.to_string(),"surfaces":["top-bar"]}),
        );
        assert_eq!(shown["rendered"], json!(["top-bar"]), "{id}");
    }
}

#[test]
fn desktop_theme_save_http_requires_grant_and_preserves_existing_file() {
    let fixture = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = start(&ctx, fixture.path(), "settings", ProjectDocument::new());
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let path = fixture.path().join("synthetic.json");
    let mut theme = theme::templates().studio.data().clone();
    theme["id"] = json!("synthetic");
    theme["name"] = json!("Synthetic saved theme");
    let args = json!({"theme":theme.to_string()});
    assert_disabled(&call(&mut app, &ctx, "save_theme", args.clone(), no_review));
    app.mcp.host.appearance.allow_save = true;
    let save = |app: &mut Desktop, args: Value, destination: Option<PathBuf>| {
        call(app, &ctx, "save_theme", args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                app.mcp.host.appearance.approve(
                    &ctx,
                    stamp,
                    &mut app.settings,
                    request,
                    |filename| {
                        assert_eq!(filename, "synthetic.json");
                        destination.clone()
                    },
                );
            }
        })
    };
    assert_declined(&save(&mut app, args.clone(), None));
    assert!(!path.exists());

    let saved = result(&save(&mut app, args.clone(), Some(path.clone())));
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["file"], "synthetic.json");
    assert!(!saved.to_string().contains(fixture.path().to_str().unwrap()));
    let original = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&original).unwrap(), theme);

    theme["name"] = json!("Replacement theme");
    let collision = result(&save(
        &mut app,
        json!({"theme":theme.to_string()}),
        Some(path.clone()),
    ));
    assert_eq!(collision["saved"], false);
    assert!(collision["file"].is_null());
    assert_eq!(fs::read(&path).unwrap(), original);
    let update = json!({"theme":theme.to_string(), "overwrite":true});
    let changed = result(&save(&mut app, update.clone(), None));
    assert_eq!(changed["saved"], true);
    let replaced = fs::read(&path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&replaced).unwrap(), theme);
    app.mcp.host.appearance.allow_save = false;
    assert_disabled(&call(
        &mut app,
        &ctx,
        "save_theme",
        update.clone(),
        no_review,
    ));
    app.mcp.host.appearance.allow_save = true;
    let refused = call(&mut app, &ctx, "save_theme", update, |app| {
        let _ = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
    });
    assert_eq!(result(&refused)["saved"], false);
    assert_eq!(fs::read(&path).unwrap(), replaced);
}

#[test]
fn f2220_mcp_reads_owner_shared_user_themes_without_exposing_file_metadata() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let directory = root.join("Themes");
    fs::create_dir(&directory).unwrap();
    let first = directory.join("01-private-file.json");
    let duplicate = directory.join("02-private-file.json");
    let write = |path: &Path, id, panel| {
        let mut data = theme::templates().studio.data().clone();
        data["id"] = json!(id);
        data["name"] = json!("Same Name");
        data["font"] = json!({"family":"Fixture Sans"});
        data["radius"]["scale"] = json!(1.5);
        data["colors"]["Panel"] = json!(panel);
        data["ownerMetadata"] = json!("/synthetic-private/local-file.json");
        fs::write(path, data.to_string()).unwrap();
    };
    write(&first, "owner-skin", "#172538");
    write(&duplicate, "owner-skin", "#314253");
    write(
        &directory.join("03-private-file.json"),
        "ndms-studio",
        "#334455",
    );
    write(
        &directory.join("04-private-file.json"),
        "same-name",
        "#223344",
    );
    fs::write(directory.join("05-private-file.json"), "{ invalid").unwrap();
    write(
        &directory.join("06-private-file.json"),
        "user:ndms-studio",
        "#FCFCFC",
    );

    let ctx = Context::default();
    let mut app = start(&ctx, &root, "settings", ProjectDocument::new());
    app.settings.current = serde_json::from_value(json!({"user_dark_theme":"owner-skin"})).unwrap();
    app.settings.apply_stored_appearance(&ctx);
    let read = |app: &mut Desktop, tool, args| call(app, &ctx, tool, args, no_review);
    let list = |app: &mut Desktop| read(app, "list_themes", json!({}));
    let get = |app: &mut Desktop, id, look| read(app, "get_theme", json!({"id":id,"look":look}));
    assert_disabled(&list(&mut app));
    assert_disabled(&get(&mut app, "owner-skin", "new"));

    app.mcp.host.appearance.share = true;
    let listing = result(&list(&mut app));
    assert_eq!(listing["worn"], "owner-skin");
    assert_eq!(listing["tryOn"], false);
    assert_eq!(listing["choice"]["single"], "owner-skin");
    let themes = listing["themes"].as_array().unwrap();
    let ids: Vec<_> = themes
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "studio-dark",
            "studio-light",
            "ember-graphite",
            "ember-paper",
            "user:ndms-studio",
            "owner-skin",
            "same-name"
        ]
    );
    assert_eq!(themes[0]["source"], "built-in");
    assert_eq!(themes[5]["source"], "user");
    assert_eq!(themes[5]["name"], themes[6]["name"]);
    assert_eq!(themes[5]["kind"], "dark");
    assert_eq!(themes[5]["fontFamily"], "Fixture Sans");
    assert_eq!(themes[5]["roundness"], 1.5);
    assert_eq!(
        listing["problems"],
        json!([
            {"reason":"Theme ID is already in use"},
            {"reason":"Theme file could not be read or validated"},
            {"reason":"Theme file could not be read or validated"},
        ])
    );
    assert!(!listing.to_string().contains("private-file"));

    let output = result(&get(&mut app, "owner-skin", "new"));
    assert_eq!(output, result(&get(&mut app, "owner-skin", "classic")));
    let theme: Value = serde_json::from_str(output.as_str().unwrap()).unwrap();
    assert_eq!(theme["id"], "owner-skin");
    assert_eq!(theme["colors"]["Panel"], "#172538");
    assert!(theme.get("ownerMetadata").is_none());
    assert!(!output.as_str().unwrap().contains("synthetic-private"));
    let stock = result(&get(&mut app, "ndms-studio", "new"));
    assert_eq!(stock, theme::templates().studio.document_text());
    let colliding = result(&get(&mut app, "user:ndms-studio", "new"));
    let colliding: Value = serde_json::from_str(colliding.as_str().unwrap()).unwrap();
    assert_eq!(colliding["id"], "ndms-studio");
    assert_eq!(colliding["colors"]["Panel"], "#334455");
    let fake_selector = get(&mut app, "user:owner-skin", "new");
    assert_eq!(fake_selector["result"]["isError"], true);
    app.settings.current =
        serde_json::from_value(json!({"user_dark_theme":"ndms-studio"})).unwrap();
    app.settings.apply_stored_appearance(&ctx);
    let legacy = result(&list(&mut app));
    assert_eq!(legacy["worn"], "user:ndms-studio");
    assert_eq!(legacy["choice"]["single"], "user:ndms-studio");
    app.settings.current = serde_json::from_value(json!({"user_dark_theme":"owner-skin"})).unwrap();
    app.settings.apply_stored_appearance(&ctx);
    let error = get(&mut app, "owner-skin", "unknown");
    assert_eq!(error["result"]["isError"], true, "{error}");

    let scripts = app
        .mcp
        .server
        .as_ref()
        .unwrap()
        .script_appearance_publication()
        .unwrap();
    let snapshot: ndms_mcp::ThemeReadSnapshot =
        serde_json::from_str(&scripts.snapshot().unwrap()).unwrap();
    assert_eq!(
        snapshot.query("list_themes", json!({})).unwrap()["themes"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert!(
        snapshot
            .query("get_theme", json!({"id":"owner-skin"}))
            .is_err()
    );

    fs::remove_file(first).unwrap();
    fs::remove_file(duplicate).unwrap();
    assert_eq!(result(&get(&mut app, "owner-skin", "new")), output);
    app.settings.apply_stored_appearance(&ctx);
    let listing = result(&list(&mut app));
    assert_eq!(listing["worn"], "studio-dark");
    assert_eq!(listing["choice"]["single"], "studio-dark");
    assert_eq!(
        get(&mut app, "owner-skin", "new")["result"]["isError"],
        true
    );

    app.mcp.host.appearance.share = false;
    assert_disabled(&list(&mut app));
    assert_disabled(&get(&mut app, "same-name", "new"));
    assert!(!scripts.is_current());
}

#[test]
fn f2220_mcp_reports_the_effective_preferences_theme_preview() {
    use egui::{RawInput, Rect, Vec2, accesskit};

    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let directory = root.join("Themes");
    fs::create_dir(&directory).unwrap();
    for (id, kind, panel) in [
        ("night-test", "dark", "#172538"),
        ("day-test", "light", "#E7EEF5"),
    ] {
        let mut data = theme::templates().studio.data().clone();
        data["id"] = json!(id);
        data["name"] = json!(id);
        data["kind"] = json!(kind);
        data["colors"]["Panel"] = json!(panel);
        fs::write(directory.join(format!("{id}.json")), data.to_string()).unwrap();
    }

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = start(&ctx, &root, "settings", ProjectDocument::new());
    app.settings.current = serde_json::from_value(json!({
        "user_dark_theme":"night-test",
        "user_light_theme":"day-test",
    }))
    .unwrap();
    app.settings.current.language = crate::settings::Language::English;
    app.settings.apply_stored_appearance(&ctx);
    app.mcp.host.appearance.share = true;

    let draw = |app: &mut Desktop, system, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1100., 900.),
                )),
                system_theme: Some(system),
                events,
                ..Default::default()
            },
            |ctx| {
                app.settings.sync_os_appearance(ctx);
                app.settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            },
        )
    };
    let click = |app: &mut Desktop, screen: &egui::FullOutput, label, system| {
        let (target, _) = screen
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("Missing {label}"));
        draw(
            app,
            system,
            vec![egui::Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target: *target,
                    data: None,
                },
            )],
        )
    };
    let check = |app: &mut Desktop, worn, single, follow| {
        let response = result(&call(app, &ctx, "list_themes", json!({}), no_review));
        assert_eq!(response["worn"], worn);
        assert_eq!(response["choice"]["single"], single);
        assert_eq!(response["choice"]["followSystem"], follow);
        assert_eq!(response["tryOn"], false);
    };

    use egui::Theme::{Dark, Light};
    check(&mut app, "night-test", "night-test", false);

    // The page keeps each choice as it is made (PreferencesWindow.cs:1008-1015).
    app.settings.open();
    let screen = draw(&mut app, Dark, vec![]);
    let screen = click(&mut app, &screen, "Light", Dark);
    check(&mut app, "day-test", "day-test", false);
    click(&mut app, &screen, "Cancel", Dark);
    check(&mut app, "day-test", "day-test", false);

    app.settings.open();
    let screen = draw(&mut app, Dark, vec![]);
    let screen = click(&mut app, &screen, "Dark", Dark);
    check(&mut app, "night-test", "night-test", false);
    click(&mut app, &screen, "Apply", Dark);
    check(&mut app, "night-test", "night-test", false);

    app.settings.open();
    let screen = draw(&mut app, Dark, vec![]);
    click(&mut app, &screen, "Follow system", Dark);
    check(&mut app, "night-test", "night-test", true);
    let screen = draw(&mut app, Light, vec![]);
    check(&mut app, "day-test", "night-test", true);
    click(&mut app, &screen, "Cancel", Light);
    check(&mut app, "day-test", "night-test", true);
}

#[test]
fn f2220_mcp_applies_only_approved_catalog_themes_in_single_mode() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let directory = root.join("Themes");
    fs::create_dir(&directory).unwrap();
    let light_path = directory.join("private-light-file.json");
    let write_light = |panel| {
        let mut data = theme::templates().studio.data().clone();
        data["id"] = json!("ndms-studio");
        data["name"] = json!("Day Fixture");
        data["kind"] = json!("light");
        data["colors"]["Panel"] = json!(panel);
        fs::write(&light_path, data.to_string()).unwrap();
    };
    write_light("#E7EEF5");
    let mut dark = theme::templates().studio.data().clone();
    dark["id"] = json!("night-fixture");
    dark["name"] = json!("Night Fixture");
    fs::write(directory.join("private-dark-file.json"), dark.to_string()).unwrap();

    let ctx = Context::default();
    let mut app = start(&ctx, &root, "settings", ProjectDocument::new());
    app.settings.apply_stored_appearance(&ctx);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let list = |app: &mut Desktop| result(&call(app, &ctx, "list_themes", json!({}), no_review));
    let approve_request = |app: &mut Desktop, request| {
        app.mcp
            .host
            .appearance
            .approve(&ctx, stamp, &mut app.settings, request, |_| {
                panic!("theme selection must stay inside the catalog")
            });
    };
    let approve_tool = |app: &mut Desktop, tool, args| {
        result(&call(app, &ctx, tool, args, |app| {
            if let Some(request) = app.mcp.host.appearance.pending.take() {
                approve_request(app, request);
            }
        }))
    };
    let apply = |app: &mut Desktop, id| approve_tool(app, "apply_theme", json!({"id":id}));
    let light = json!({"id":"user:ndms-studio"});
    app.mcp.host.appearance.allow_changes = true;
    let attempt = |app: &mut Desktop, args| call(app, &ctx, "apply_theme", args, no_review);
    assert_eq!(attempt(&mut app, light.clone())["result"]["isError"], true);
    app.mcp.host.appearance.share = true;
    let initial = list(&mut app);
    assert_eq!(initial["worn"], "studio-dark");
    assert_eq!(
        initial["themes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|theme| theme["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "studio-dark",
            "studio-light",
            "ember-graphite",
            "ember-paper",
            "user:ndms-studio",
            "night-fixture"
        ],
    );
    assert!(!initial.to_string().contains("private-light-file"));
    let file = result(&call(&mut app, &ctx, "get_theme", light.clone(), no_review));
    let file: Value = serde_json::from_str(file.as_str().unwrap()).unwrap();
    assert_eq!(file["colors"]["Panel"], "#E7EEF5");
    for unknown in [
        "missing-fixture",
        "../../private-light-file.json",
        "user:night-fixture",
    ] {
        let reply = attempt(&mut app, json!({"id":unknown}));
        assert_eq!(reply["result"]["isError"], true);
        assert!(!reply.to_string().contains(unknown));
    }

    let denied = call(&mut app, &ctx, "apply_theme", light.clone(), |app| {
        if let Some(request) = app.mcp.host.appearance.pending.take() {
            let stored = app.settings.mcp_user_theme_view().stored_light;
            assert_eq!(stored.as_deref(), Some("studio-light"));
            request.finish(Err(HostRequestError::Denied), stamp);
        }
    });
    assert_declined(&denied);
    assert_eq!(list(&mut app), initial);

    let stale = call(&mut app, &ctx, "apply_theme", light, |app| {
        if let Some(request) = app.mcp.host.appearance.pending.take() {
            write_light("#DDEEFF");
            app.settings.apply_stored_appearance(&ctx);
            app.sync_mcp_grants().unwrap();
            approve_request(app, request);
        }
    });
    assert_eq!(stale["result"]["isError"], true);
    assert_eq!(list(&mut app)["worn"], "studio-dark");

    let stock = ctx.style().visuals.window_fill;
    assert_eq!(apply(&mut app, "night-fixture")["worn"], "night-fixture");
    app.settings.current.appearance.color_mode = theme::ColorMode::System;
    app.settings.apply_stored_appearance(&ctx);
    assert_eq!(list(&mut app)["choice"]["followSystem"], true);
    assert_eq!(
        apply(&mut app, "user:ndms-studio")["worn"],
        "user:ndms-studio"
    );
    let selected = list(&mut app);
    assert_eq!(selected["worn"], "user:ndms-studio");
    assert_eq!(selected["tryOn"], false);
    assert_eq!(
        selected["choice"],
        json!({
            "followSystem":false,"single":"user:ndms-studio","dark":"night-fixture",
            "light":"user:ndms-studio","look":"new"
        })
    );
    assert_eq!(
        ctx.style().visuals.window_fill,
        egui::Color32::from_rgb(0xDD, 0xEE, 0xFF)
    );

    dark["id"] = json!("temporary-fixture");
    assert_eq!(
        approve_tool(&mut app, "try_on_theme", json!({"theme":dark.to_string()}))["wearing"],
        true
    );
    assert_eq!(list(&mut app)["worn"], "temporary-fixture");
    assert_eq!(
        approve_tool(&mut app, "revert_try_on", json!({})),
        json!({"worn":"user:ndms-studio"})
    );
    assert_eq!(list(&mut app), selected);
    assert_eq!(
        ctx.style().visuals.window_fill,
        egui::Color32::from_rgb(0xDD, 0xEE, 0xFF)
    );

    let stored = serde_json::to_string(&app.settings.current).unwrap();
    app.settings = Settings::with_state_root(Some(&root));
    app.settings.current = serde_json::from_str(&stored).unwrap();
    app.settings.apply_stored_appearance(&ctx);
    assert_eq!(list(&mut app), selected);
    assert_eq!(apply(&mut app, "ndms-studio")["worn"], "studio-dark");
    assert_eq!(list(&mut app)["choice"]["single"], "studio-dark");
    assert_eq!(ctx.style().visuals.window_fill, stock);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}
