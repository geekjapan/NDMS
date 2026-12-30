// SPDX-License-Identifier: AGPL-3.0-only

use super::appearance::http_tests::{call, request, result, start};
use crate::record::tempo_follow_tests::{
    assert_slot_follows, assert_stopped, play_slot, slot_project,
};
use eframe::egui::Context;
use serde_json::json;
use std::time::Duration;

#[test]
fn mcp_tempo_edits_and_their_undo_keep_the_playhead_and_the_playing_session_slot() {
    let ctx = Context::default();
    let state = tempfile::tempdir().unwrap();
    let document = slot_project(json!({"bpm":120}), json!({}));
    let mut app = start(&ctx, state.path(), "core", document);
    play_slot(&mut app, &ctx);
    for (tool, arguments, bpm) in [
        ("set_tempo", json!({"bpm":150}), 150.0),
        ("undo", json!({}), 120.0),
        ("redo", json!({}), 150.0),
    ] {
        assert_slot_follows(&mut app, &ctx, bpm, |app| {
            result(&call(app, &ctx, tool, arguments, |_| {}));
        });
    }
}

#[test]
fn an_mcp_seek_beside_a_tempo_edit_lands_on_the_beat_it_names() {
    let ctx = Context::default();
    let state = tempfile::tempdir().unwrap();
    let document = slot_project(json!({"bpm":120}), json!({}));
    let mut app = start(&ctx, state.path(), "core", document);
    let session = &app.workspace.as_ref().unwrap().session;
    app.playback.connect_recording_test_clock(session);
    app.playback.seek(4.0);
    app.stop_mcp();
    app.mcp.allow_transport = true;
    app.start_mcp(&ctx);
    app.sync_mcp_grants().unwrap();
    let address = app.mcp.server.as_ref().unwrap().local_addr();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    std::thread::scope(|scope| {
        let mut replies = Vec::new();
        for (edits, name, arguments) in [
            (0, "set_tempo", json!({"bpm":150})),
            (1, "seek", json!({"beat":10})),
        ] {
            let expected = json!({"generation":stamp.generation,"revision":stamp.revision + edits});
            let params = json!({"name":name,"arguments":arguments,
                "_meta":{"ndms.dev/expectedStamp":expected}});
            replies.push(scope.spawn(move || request(address, "tools/call", params)));
            // Both requests wait in this order for one poll.
            std::thread::sleep(Duration::from_millis(300));
        }
        while !replies.iter().all(|reply| reply.is_finished()) {
            app.tick_mcp(&ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        for reply in replies {
            result(&reply.join().unwrap());
        }
    });
    // A seek after setBpm reads the new tempo: reference RenderBlockLoop.cpp 396-407.
    assert_stopped(&mut app, &ctx, 150.0, 10.0);
}
