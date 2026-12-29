// SPDX-License-Identifier: AGPL-3.0-only

use super::appearance::http_tests::{call, result, start};
use crate::record::tempo_follow_tests::{assert_slot_follows, play_slot, slot_project};
use eframe::egui::Context;
use serde_json::json;

#[test]
fn mcp_tempo_edits_and_their_undo_keep_the_beat_and_the_playing_session_slot() {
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
