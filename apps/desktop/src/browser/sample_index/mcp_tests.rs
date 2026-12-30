// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    tests::{finish, write},
    *,
};
use crate::Desktop;
use egui::{
    Event, RawInput,
    accesskit::{Action, ActionRequest},
};
use serde_json::{Value, json};

fn start(ctx: &Context, root: &Path) -> Desktop {
    ctx.enable_accesskit();
    theme::install_offscreen(ctx, false);
    let state = root.join("state");
    let mut app = Desktop::empty(Some(&state), vec![]);
    app.browser.configure(Some(state));
    app.replace(ndms_project::ProjectDocument::new(), ctx);
    app.mcp.port = 0;
    app.mcp.toolsets = "library,instruments,session".into();
    app.start_mcp(ctx);
    assert!(app.mcp.error.is_none(), "{:?}", app.mcp.error);
    app
}

fn toggle(app: &mut Desktop, ctx: &Context, label: &str) {
    let mut frame = |events| {
        ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.analysis.mcp_sharing(
                        ui,
                        app.mcp.server.as_mut().unwrap(),
                        &mut app.browser,
                    );
                });
            },
        )
    };
    let target = frame(vec![])
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
        .unwrap_or_else(|| panic!("Missing {label}"));
    frame(vec![Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]);
}

fn call(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    crate::mcp_host::test_call(app, ctx, name, args, |_| {})
}

fn read(app: &mut Desktop, ctx: &Context, name: &str, args: Value) -> Value {
    let result = call(app, ctx, name, args);
    assert_eq!(result["result"]["isError"], false, "{result}");
    serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn f2267_folder_grant_exposes_only_selected_indexed_metadata_over_loopback() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Shared");
    let private = root.join("Private");
    let loops = pack.join("Downloaded/SoftPack");
    fs::create_dir_all(&loops).unwrap();
    fs::create_dir(&private).unwrap();
    let a = loops.join("Loop_120_Am.wav");
    let b = loops.join("Loop_120_C.wav");
    let bright = loops.join("Loop_124_G.wav");
    let hit = pack.join("Hit_F#.wav");
    let other = private.join("Private_Loop_120_Am.wav");
    for (path, phase) in [(&a, 0.08), (&b, 0.081), (&bright, 0.61), (&other, 0.08)] {
        write(path, 96_000, phase);
    }
    write(&hit, 4_800, 0.08);
    let mut app = start(&ctx, &root);
    let before = app.workspace.as_ref().unwrap().session.stamp();
    app.browser.approve_folder(&ctx, &private).unwrap();
    app.browser.approve_folder(&ctx, &pack).unwrap();
    finish(&mut app.browser, &ctx);
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    toggle(&mut app, &ctx, "Share folder · Shared");
    let all = read(&mut app, &ctx, "search_samples", json!({}));
    assert_eq!(all["stillAnalysing"], 0);
    assert_eq!(all["samples"].as_array().unwrap().len(), 4);
    let payload = all.to_string();
    for hidden in [
        "Private",
        "SoftPack",
        "Downloaded",
        root.to_str().unwrap(),
        "timbre",
    ] {
        assert!(!payload.contains(hidden), "{payload}");
    }
    let matches = read(
        &mut app,
        &ctx,
        "search_samples",
        json!({
            "text":"sOfTpack Loop WAV", "bpmMin":120,"bpmMax":120,"key":"A minor","kind":"loops"
        }),
    );
    let samples = matches["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 2);
    let id = samples[0]["path"].as_str().unwrap();
    assert!(id.starts_with("ndms-sample:"));
    assert_eq!(
        samples[0],
        json!({"name":"Loop_120_Am.wav","path":id,"kind":"loop","bpm":120.,"key":"Am","durationSec":2.,"bpmSource":"name"})
    );
    assert_eq!(samples[1]["name"], "Loop_120_C.wav");
    for path in [id, a.to_str().unwrap()] {
        assert_eq!(
            read(&mut app, &ctx, "get_sample_info", json!({"path":path})),
            samples[0]
        );
        let ranked = read(&mut app, &ctx, "find_similar_samples", json!({"path":path}));
        assert_eq!(ranked.as_array().unwrap().len(), 2);
        assert_eq!(ranked[0], samples[1]);
        assert_eq!(ranked[1]["name"], "Loop_124_G.wav");
    }
    let hits = read(
        &mut app,
        &ctx,
        "search_samples",
        json!({"kind":"hit","text":"Hit"}),
    );
    assert_eq!(hits["samples"][0]["name"], "Hit_F#.wav");
    assert_eq!(hits["samples"][0]["bpmSource"], "none");
    for tool in ["get_sample_info", "find_similar_samples"] {
        let denied = call(&mut app, &ctx, tool, json!({"path":other}));
        assert_eq!(denied["result"]["isError"], true);
        assert!(!denied.to_string().contains("Private"));
    }
    assert!(app.analysis.mcp_sample_candidate(id).is_none());
    assert!(app.analysis.mcp_audition_candidate(id).is_none());
    toggle(&mut app, &ctx, "Share folder · Shared");
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
}

#[test]
fn f2267_revoking_removing_and_restarting_never_reuses_a_grant() {
    use super::super::{Request, folders};
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut app = start(&ctx, &root);
    let a = root.join("First");
    let b = root.join("Second");
    for folder in [&a, &b] {
        fs::create_dir(folder).unwrap();
        write(&folder.join("Hit.wav"), 4_800, 0.03);
        app.browser.approve_folder(&ctx, folder).unwrap();
    }
    finish(&mut app.browser, &ctx);
    toggle(&mut app, &ctx, "Share folder · First");
    let search =
        |app: &mut Desktop| read(app, &ctx, "search_samples", json!({}))["samples"].clone();
    let first = search(&mut app)[0].clone();
    toggle(&mut app, &ctx, "Share folder · First");
    toggle(&mut app, &ctx, "Share folder · First");
    assert_ne!(search(&mut app)[0]["path"], first["path"]);
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "get_sample_info",
            json!({"path":first["path"]})
        )["result"]["isError"],
        true
    );
    toggle(&mut app, &ctx, "Share folder · Second");
    let both = search(&mut app);
    assert_eq!(both.as_array().unwrap().len(), 2);
    assert_eq!(both[0]["name"], both[1]["name"]);
    assert_ne!(both[0]["path"], both[1]["path"]);
    app.browser
        .requests
        .push(Request::Folder(folders::Action::RemoveDefault(a.clone())));
    app.browser
        .requests
        .push(Request::Folder(folders::Action::Add(vec![a.clone()])));
    finish(&mut app.browser, &ctx);
    assert_eq!(search(&mut app).as_array().unwrap().len(), 1);
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "get_sample_info",
            json!({"path":a.join("Hit.wav")})
        )["result"]["isError"],
        true
    );
    let second = search(&mut app)[0].clone();
    assert_eq!(
        read(
            &mut app,
            &ctx,
            "get_sample_info",
            json!({"path":b.join("Hit.wav")})
        ),
        second
    );
    app.stop_mcp();
    app.start_mcp(&ctx);
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    toggle(&mut app, &ctx, "Share folder · Second");
    assert_ne!(search(&mut app)[0]["path"], second["path"]);
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "find_similar_samples",
            json!({"path":second["path"]})
        )["result"]["isError"],
        true
    );
    app.stop_mcp();
    let mut app = start(&ctx, &root);
    finish(&mut app.browser, &ctx);
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    toggle(&mut app, &ctx, "Share folder · Second");
    assert_eq!(search(&mut app)[0]["name"], "Hit.wav");
}

#[test]
fn f2267_replaced_files_and_roots_are_invisible_even_before_refresh() {
    use super::super::Request;
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Samples");
    fs::create_dir(&pack).unwrap();
    let file = pack.join("Hit.wav");
    write(&file, 4_800, 0.07);
    write(&pack.join("Other.wav"), 4_800, 0.03);
    let mut app = start(&ctx, &root);
    app.browser.approve_folder(&ctx, &pack).unwrap();
    finish(&mut app.browser, &ctx);
    toggle(&mut app, &ctx, "Share folder · Samples");
    let search =
        |app: &mut Desktop| read(app, &ctx, "search_samples", json!({}))["samples"].clone();
    let old = search(&mut app);
    assert_eq!(old.as_array().unwrap().len(), 2);
    let replacement = root.join("new.wav");
    write(&replacement, 4_800, 0.2);
    File::options()
        .write(true)
        .open(&replacement)
        .unwrap()
        .set_modified(fs::metadata(&file).unwrap().modified().unwrap())
        .unwrap();
    fs::rename(replacement, &file).unwrap();
    assert_eq!(search(&mut app), json!([old[1]]));
    assert_eq!(
        read(
            &mut app,
            &ctx,
            "find_similar_samples",
            json!({"path":old[1]["path"]})
        ),
        json!([])
    );
    for path in [old[0]["path"].clone(), json!(file)] {
        assert_eq!(
            call(&mut app, &ctx, "get_sample_info", json!({"path":path}))["result"]["isError"],
            true
        );
    }
    app.browser.requests.push(Request::Refresh);
    finish(&mut app.browser, &ctx);
    let refreshed = search(&mut app);
    assert_eq!(refreshed.as_array().unwrap().len(), 2);
    assert_ne!(refreshed[0]["path"], old[0]["path"]);
    #[cfg(unix)]
    {
        fs::rename(&pack, root.join("old-pack")).unwrap();
        fs::create_dir(&pack).unwrap();
        write(&pack.join("NotApproved.wav"), 4_800, 0.08);
        let stale = call(&mut app, &ctx, "search_samples", json!({}));
        assert!(!stale.to_string().contains(".wav"));
        app.browser.requests.push(Request::Refresh);
        finish(&mut app.browser, &ctx);
        assert_eq!(
            call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
            -32602
        );
        toggle(&mut app, &ctx, "Share folder · Samples");
        assert_eq!(search(&mut app)[0]["name"], "NotApproved.wav");
    }
}

#[test]
fn f2267_info_prioritizes_an_approved_pending_file_and_reuses_the_result() {
    use std::time::Instant;
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Pending");
    fs::create_dir(&pack).unwrap();
    for i in 0..300 {
        write(&pack.join(format!("Hit_{i:03}.wav")), 480, 0.08);
    }
    let target = pack.join("Z_Hit.wav");
    write(&target, 4_800, 0.21);
    let private = root.join("Private");
    fs::create_dir(&private).unwrap();
    write(&private.join("Secret.wav"), 4_800, 0.11);
    let mut app = start(&ctx, &root);
    app.browser.approve_folder(&ctx, &pack).unwrap();
    app.browser.approve_folder(&ctx, &private).unwrap();
    toggle(&mut app, &ctx, "Share folder · Pending");
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
    let start = Instant::now();
    while app.browser.index.worker.is_none() {
        app.browser
            .pump(&ctx, &mut app.workspace.as_mut().unwrap().session, None, 0.)
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    let search = read(&mut app, &ctx, "search_samples", json!({"limit":500}));
    assert!(search["stillAnalysing"].as_u64().unwrap() > 0);
    assert_eq!(
        search["samples"].as_array().unwrap().len() as u64
            + search["stillAnalysing"].as_u64().unwrap(),
        301
    );
    assert_eq!(
        call(
            &mut app,
            &ctx,
            "get_sample_info",
            json!({"path":private.join("Secret.wav")})
        )["result"]["isError"],
        true
    );
    let wait = Instant::now();
    let reply = crate::mcp_host::test_call(
        &mut app,
        &ctx,
        "get_sample_info",
        json!({"path":target}),
        |app| {
            if wait.elapsed() >= Duration::from_millis(100) {
                app.browser
                    .pump(&ctx, &mut app.workspace.as_mut().unwrap().session, None, 0.)
                    .unwrap();
            }
        },
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let info: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(info["name"], "Z_Hit.wav");
    finish(&mut app.browser, &ctx);
    let all = read(&mut app, &ctx, "search_samples", json!({"limit":500}));
    assert_eq!(all["samples"].as_array().unwrap().len(), 301);
    assert_eq!(all["stillAnalysing"], 0);
    assert_eq!(all["samples"][300], info);
}

#[test]
fn f2267_cached_then_requested_then_latest_pack_precede_normal_analysis() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let paths = [
        "A/Hi.wav",
        "Old/B.wav",
        "New/z.wav",
        "New/a.wav",
        "New/Z2.wav",
        "Z/Hit.wav",
        "Z/Keep.wav",
        "Private.wav",
    ]
    .map(|name| root.join(name));
    for path in &paths {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write(path, 480, 0.08);
    }
    let cache = root.join("cache.json");
    let (ask, requests) = mpsc::channel();
    let cancel = Cancellation::default();
    let mut record = Record::read(&paths[6], signature(&paths[6]).unwrap(), &cancel).unwrap();
    record.timbre = [0.625; 16];
    save(&cache, &BTreeMap::from([(paths[6].clone(), record)])).unwrap();
    for i in [7, 5, 5] {
        ask.send(paths[i].clone()).unwrap();
    }
    let (send, results) = mpsc::sync_channel(10);
    let plan = Plan {
        paths: paths[..7].to_vec(),
        priority: vec![root.join("New"), root.join("Old")],
        requests,
        readers: 1,
    };
    index(
        plan,
        std::slice::from_ref(&root),
        Some(&cache),
        &cancel,
        send,
    );
    let received = results
        .into_iter()
        .filter_map(|update| match update {
            Update::File(path, Some(_)) => Some(path),
            Update::Finished(true) => None,
            _ => panic!("unexpected analysis failure"),
        })
        .collect::<Vec<_>>();
    assert_eq!(received, [6, 5, 3, 2, 4, 1, 0].map(|i| paths[i].clone()));
    let records = load(&cache).unwrap();
    assert_eq!(records[&paths[6]].timbre, [0.625; 16]);
    assert!(!records.contains_key(&paths[7]));
}

#[test]
fn f2267_revoke_or_stop_while_loopback_is_waiting_for_a_file() {
    use ndms_mcp::SampleFolderIndex;
    use std::net::TcpStream;
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut app = start(&ctx, &root);
    for stop in [false, true] {
        let mut index = SampleFolderIndex::default();
        let (started, wait) = mpsc::channel();
        index.queue("Pending.wav", move || {
            started.send(()).unwrap();
        });
        let server = app.mcp.server.as_mut().unwrap();
        server.set_sample_catalog(Some(index.catalog())).unwrap();
        let address = server.local_addr();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"get_sample_info","arguments":{"path":"Pending.wav"}
        }})
        .to_string();
        write!(stream,"POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        if stop {
            app.stop_mcp();
        } else {
            drop(index);
            server.set_sample_catalog(None).unwrap();
        }
        let mut output = String::new();
        let read = stream.read_to_string(&mut output);
        if stop {
            assert!(output.is_empty(), "A stopped server returned metadata");
            if let Err(error) = read {
                assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
            }
        } else {
            read.unwrap();
            let body: Value =
                serde_json::from_str(output.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["result"]["isError"], true, "{body}");
            assert!(!output.contains("Pending.wav"));
        }
    }
}

#[test]
fn f2267_pack_grants_stay_visible_when_their_parent_is_added_to_files() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let parent = root.join("Parent");
    let pack = parent.join("Pack");
    fs::create_dir_all(&pack).unwrap();
    write(&pack.join("Hit.wav"), 480, 0.08);
    write(&parent.join("Private.wav"), 480, 0.21);
    let mut app = start(&ctx, &root);
    app.browser.set_pack_roots(&ctx, vec![pack]);
    finish(&mut app.browser, &ctx);
    toggle(&mut app, &ctx, "Share folder · Pack");
    let search =
        |app: &mut Desktop| read(app, &ctx, "search_samples", json!({}))["samples"].clone();
    assert_eq!(search(&mut app)[0]["name"], "Hit.wav");
    app.browser.approve_folder(&ctx, &parent).unwrap();
    finish(&mut app.browser, &ctx);
    let grant = search(&mut app);
    assert_eq!(grant.as_array().unwrap().len(), 1);
    assert_eq!(grant[0]["name"], "Hit.wav");
    toggle(&mut app, &ctx, "Share folder · Parent");
    assert_eq!(search(&mut app).as_array().unwrap().len(), 2);
    toggle(&mut app, &ctx, "Share folder · Parent");
    toggle(&mut app, &ctx, "Share folder · Pack");
    assert_eq!(
        call(&mut app, &ctx, "search_samples", json!({}))["error"]["code"],
        -32602
    );
}

const METADATA: &str =
    "Share metadata for approved instrument samples, including detected root notes";
const REQUESTS: &str = "Review approved sample loading requests";

/// Call a tool whose request the owner answers with `button`, and count the reviews.
fn review(
    app: &mut Desktop,
    ctx: &Context,
    name: &str,
    args: Value,
    button: &str,
) -> (Value, usize) {
    use crate::mcp_host::{test_call, test_click_review};
    let mut reviews = 0;
    let reply = test_call(app, ctx, name, args, |app| {
        let asked = {
            let output = ctx.run(RawInput::default(), |ctx| app.mcp_reviews(ctx));
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            nodes.iter().any(|(_, node)| node.label() == Some(button))
        };
        if asked {
            reviews += 1;
            test_click_review(app, ctx, button);
        }
    });
    (reply, reviews)
}

fn refused(reply: &Value) -> bool {
    reply["error"].is_object() || reply["result"]["isError"] == true
}

#[test]
fn f2267_search_results_load_only_after_the_owner_reviews_each_one() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Pack");
    let private = root.join("Private");
    fs::create_dir(&pack).unwrap();
    fs::create_dir(&private).unwrap();
    let (hit, other) = (pack.join("Hit_F#3.wav"), pack.join("Other.wav"));
    write(&hit, 4_800, 0.08);
    write(&other, 2_400, 0.03);
    write(&private.join("Secret.wav"), 4_800, 0.05);
    let mut app = start(&ctx, &root);
    app.browser.approve_folder(&ctx, &private).unwrap();
    app.browser.approve_folder(&ctx, &pack).unwrap();
    finish(&mut app.browser, &ctx);
    toggle(&mut app, &ctx, "Share folder · Pack");
    let load = |app: &mut Desktop, path: &Value, button| {
        let args = json!({"path":path,"detectRoot":true});
        review(app, &ctx, "add_sampler_track", args, button)
    };
    let found = read(&mut app, &ctx, "search_samples", json!({}))["samples"].clone();
    // Sharing the metadata of a folder gives no access to its audio.
    let (reply, reviews) = load(&mut app, &found[0]["path"], "Load sample");
    assert_eq!(
        (reply["error"]["code"].as_i64(), reviews),
        (Some(-32602), 0)
    );

    toggle(&mut app, &ctx, REQUESTS);
    let before = app.workspace.as_ref().unwrap().session.stamp();
    let (reply, reviews) = load(&mut app, &found[0]["path"], "Decline");
    assert!(refused(&reply) && reviews == 1);
    for unknown in [json!(private.join("Secret.wav")), json!("ndms-sample:0")] {
        let (reply, reviews) = load(&mut app, &unknown, "Load sample");
        assert!(refused(&reply) && reviews == 0, "{reply}");
    }
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);

    // A search result and the path of the same shared file name the same sample.
    for path in [found[0]["path"].clone(), json!(hit)] {
        let (reply, reviews) = load(&mut app, &path, "Load sample");
        assert!(!refused(&reply) && reviews == 1, "{reply}");
        assert!(!reply.to_string().contains(root.to_str().unwrap()));
    }
    let session = &app.workspace.as_ref().unwrap().session;
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 2);
    for track in tracks {
        assert_eq!(track["instrument"]["sampler"]["rootNote"], 54, "{track}");
        assert!(!track.to_string().contains(root.to_str().unwrap()));
        assert!(!track.to_string().contains("Hit_F"));
    }
    let track = session.track_id(0).unwrap();
    // The name and the root need the owner's separate permission for sample metadata.
    let device = json!({"device":{"track":track,"chain":"instrument","index":0}});
    let state = read(&mut app, &ctx, "get_device_state", device.clone());
    assert_eq!(state["readouts"]["sampleName"], "");
    toggle(&mut app, &ctx, METADATA);
    let info = read(&mut app, &ctx, "get_sampler_info", json!({"trackId":track}));
    assert_eq!(info["name"], "Hit_F#3");
    let state = read(&mut app, &ctx, "get_device_state", device);
    assert_eq!(state["readouts"]["sampleName"], "Hit_F#3");
    assert_eq!(state["readouts"]["detectedRoot"], "F#3");

    // The same grant fills an audio slot of the Session view.
    let workspace = app.workspace.as_mut().unwrap();
    let stamp = workspace.session.stamp();
    let add = ndms_session::Command::CreateTrack {
        kind: ndms_session::TrackKind::Audio,
        name: "Audio".into(),
    };
    workspace.session.apply(stamp, &[add]).unwrap();
    let audio = workspace.session.track_id(2).unwrap();
    let args = json!({"trackId":audio,"scene":0,"path":found[0]["path"]});
    let (reply, reviews) = review(
        &mut app,
        &ctx,
        "add_session_audio_file",
        args,
        "Load sample",
    );
    assert!(!refused(&reply) && reviews == 1, "{reply}");
    let session = &app.workspace.as_ref().unwrap().session;
    let slots = session.document().manifest()["tracks"][2]["sessionSlots"].to_string();
    assert!(slots.contains("sample"), "{slots}");
    assert!(!slots.contains("Hit_F") && !slots.contains(root.to_str().unwrap()));

    // A changed file is refused even though the index still lists it.
    let replacement = root.join("new.wav");
    write(&replacement, 2_400, 0.2);
    fs::rename(replacement, &other).unwrap();
    let (reply, reviews) = load(&mut app, &found[1]["path"], "Load sample");
    assert!(refused(&reply) && reviews == 0, "{reply}");

    // The permission ends with the last shared folder, and sharing it again does not renew it.
    toggle(&mut app, &ctx, "Share folder · Pack");
    assert!(refused(&load(&mut app, &found[0]["path"], "Load sample").0));
    toggle(&mut app, &ctx, "Share folder · Pack");
    let again = read(&mut app, &ctx, "search_samples", json!({}))["samples"].clone();
    let (reply, reviews) = load(&mut app, &again[0]["path"], "Load sample");
    assert_eq!(
        (reply["error"]["code"].as_i64(), reviews),
        (Some(-32602), 0)
    );
}

#[test]
fn f2265_a_shared_folder_becomes_a_mosaic_instrument() {
    let ctx = Context::default();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let pack = root.join("Pack");
    let keys = pack.join("Keys");
    fs::create_dir_all(keys.join("Releases")).unwrap();
    for (name, note) in [
        ("keys_c4_p.wav", 60),
        ("keys_c4_f.wav", 60),
        ("keys_g4_p.wav", 67),
        ("Releases/keys_c4_rel.wav", 60),
        // Without a note in its name, the pitch detector reads the file.
        ("reed.wav", 69),
    ] {
        let hz = 440. * 2f32.powf((note - 69) as f32 / 12.);
        write(
            &keys.join(name),
            24_000,
            std::f32::consts::TAU * hz / 48_000.,
        );
    }
    write(&pack.join("Kick.wav"), 2_400, 0.01);
    let mut app = start(&ctx, &root);
    app.browser.approve_folder(&ctx, &pack).unwrap();
    finish(&mut app.browser, &ctx);
    toggle(&mut app, &ctx, "Share folder · Pack");
    toggle(&mut app, &ctx, REQUESTS);
    let found = read(
        &mut app,
        &ctx,
        "search_samples",
        json!({"text":"keys_c4_p"}),
    );
    let sample = found["samples"][0]["path"].clone();
    let map = |app: &mut Desktop, args| {
        let (reply, reviews) = review(app, &ctx, "create_multisample", args, "Approve mapping");
        assert!(!reply.to_string().contains(root.to_str().unwrap()));
        (reply, reviews)
    };
    for folder in [json!(root), json!("published-samples"), json!("")] {
        let (reply, reviews) = map(&mut app, json!({"folder":folder}));
        assert!(refused(&reply) && reviews == 0, "{reply}");
    }
    let before = app.workspace.as_ref().unwrap().session.stamp();
    // The folder is named by one of its samples or by its path, and includes its subfolders.
    for folder in [sample.clone(), json!(keys)] {
        let (reply, reviews) = map(&mut app, json!({"folder":folder}));
        assert_eq!((refused(&reply), reviews), (false, 1), "{reply}");
        let report = &reply["result"]["structuredContent"];
        let report: Value = if report.is_null() {
            serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        } else {
            report.clone()
        };
        let instruments = report["instruments"].as_array().unwrap();
        assert_eq!(instruments.len(), 2, "{report}");
        assert_eq!(instruments[0]["name"], "keys");
        assert_eq!(instruments[0]["layers"], json!(["p", "f"]));
        assert_eq!(instruments[0]["releaseSamples"], 1);
        assert_eq!(instruments[1]["rows"][0]["note"], "A4");
        assert_eq!(instruments[1]["rows"][0]["from"], "analysis");
        assert_eq!(report["trackId"], -1);
    }
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
    let (reply, _) = map(&mut app, json!({"folder":sample,"dryRun":false}));
    assert!(!refused(&reply), "{reply}");
    let session = &app.workspace.as_ref().unwrap().session;
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument["mosaicSamples"].as_array().unwrap().len(), 4);
    assert!(!instrument.to_string().contains(root.to_str().unwrap()));
    // The song holds its own copies.
    let copy = root.join("Song.nota");
    ndms_storage::save_as(session.document(), &copy).unwrap();
    fs::remove_dir_all(&pack).unwrap();
    let reopened = ndms_project::ProjectDocument::open(&copy).unwrap();
    let saved = &reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"];
    let saved = saved.as_array().unwrap();
    assert_eq!(saved.len(), 4);
    for row in saved {
        let sample = reopened.resolve_sample(row["sample"].as_str().unwrap());
        assert!(sample.unwrap().starts_with(&copy));
    }
}
