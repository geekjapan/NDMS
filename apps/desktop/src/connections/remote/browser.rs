// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use ndms_session::DeviceKind;
use serde_json::json;

use super::{Access, Intent};
use crate::midi_monitor::{hardware_for_test, poll_hardware_for_test};

#[test]
#[ignore = "requires Node.js, Playwright and Chromium"]
fn remote_chromium_controls_the_desktop_and_follows_hardware() {
    let (mut app, ctx) = hardware_for_test(json!({
        "formatVersion":39,"sceneCount":2,
        "tracks":[
            {"type":0,"name":"Synthetic A"},
            {"type":2,"name":"Return"},
            {"type":0,"name":"Synthetic B","devices":[
                {"builtinKind":4},
                {"builtinKind":7,"params":[0.3,0.4,0,0,0,0.5,0.15,0.45,0]}
            ]}
        ]
    }));
    poll_hardware_for_test(&mut app, &ctx, &[[0x90, 24, 127]], false);
    let workspace = app.workspace.as_ref().unwrap();
    let session = &workspace.session;
    let before = session.document().manifest().clone();
    let a = session.track_id(0).unwrap();
    let b = session.track_id(2).unwrap();
    let filter = session.device_id(b, DeviceKind::Audio, 1).unwrap();
    assert_eq!(workspace.selected_track(), Some(a));
    app.remote.handle(Intent::StartLoopback(0)).unwrap();
    app.remote.handle(Intent::NewCode).unwrap();
    app.tick_remote(&ctx, false);
    let address = app.remote.hub.address().unwrap();
    assert!(address.ip().is_loopback());
    let code = app.remote.hub.active_pairing_code().unwrap();

    let mut node = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/connections/remote/browser.cjs"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = node.stdin.take().unwrap();
    let output = BufReader::new(node.stdout.take().unwrap());
    let (send, receive) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    writeln!(
        input,
        "{}",
        json!({"port":address.port(),"code":code.as_str(),"host":app.remote.hub.host_name()})
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut steps = Vec::new();
    let mut after = None;
    let mut pending = None;
    let status = loop {
        app.tick_remote(&ctx, false);
        if let Ok(step) = receive.try_recv() {
            let workspace = app.workspace.as_ref().unwrap();
            let session = &workspace.session;
            match step.as_str() {
                "grant" => {
                    let phone = app.remote.hub.active_clients().pop().unwrap();
                    assert_eq!(phone.device.access, Access::PlayNotes);
                    app.remote
                        .handle(Intent::Access(phone.device.id, Access::Control))
                        .unwrap();
                }
                "suspend" => {
                    pending = Some(app.recording.test_pending_slot(session.stamp(), a, 0));
                    app.tick_remote(&ctx, false);
                }
                "resume" => {
                    assert!(app.recording.capturing());
                    assert_eq!(workspace.selected_track(), Some(a));
                    assert_eq!(app.remote.hub.active_clients()[0].track, Some(a));
                    app.recording = Default::default();
                    drop(pending.take());
                    app.tick_remote(&ctx, false);
                }
                "edited" => {
                    assert_eq!(workspace.selected_track(), Some(b));
                    assert_eq!(app.device_editor.palette_anchor(session, b), Some(filter));
                    let manifest = session.document().manifest();
                    assert_eq!(manifest["tracks"][2]["devices"][1]["params"][6], 0.63);
                    assert_eq!(
                        manifest["tracks"][2]["devices"][0],
                        before["tracks"][2]["devices"][0]
                    );
                    after = Some(manifest.clone());
                }
                "redo" => {
                    assert_eq!(session.document().manifest(), &before);
                    assert!(!session.can_undo());
                    app.dispatch(crate::Action::Redo, &ctx);
                    assert_eq!(
                        app.workspace
                            .as_ref()
                            .unwrap()
                            .session
                            .document()
                            .manifest(),
                        after.as_ref().unwrap()
                    );
                }
                "hardware" => {
                    poll_hardware_for_test(
                        &mut app,
                        &ctx,
                        &[[0x90, 24, 0], [0x90, 24, 127]],
                        false,
                    );
                }
                _ => panic!("unexpected browser step"),
            }
            steps.push(step);
            writeln!(input, "ok").unwrap();
        }
        if let Some(status) = node.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > deadline {
            let _ = node.kill();
            let _ = node.wait();
            panic!("browser timed out after {steps:?}");
        }
        thread::sleep(Duration::from_millis(10));
    };
    reader.join().unwrap();
    app.remote.stop();
    assert!(status.success(), "browser failed after {steps:?}");
    assert_eq!(
        steps,
        ["grant", "suspend", "resume", "edited", "redo", "hardware"]
    );
    let workspace = app.workspace.as_ref().unwrap();
    assert_eq!(workspace.selected_track(), Some(a));
    assert_eq!(
        workspace.session.document().manifest(),
        after.as_ref().unwrap()
    );
}
