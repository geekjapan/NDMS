// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_plugins::{BinaryFormat, StagedBinary};
use std::{
    path::Path,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn wait_for_worker(ui: &mut Harness) {
    let playback = &mut ui.app.playback;
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    let tempo = session.playback_tempo().unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while !playback.hosted_graph_ready(session) {
        playback.tick(&ui.ctx, session, &tempo, 8., Default::default(), |_| {});
        assert!(playback.error.is_none(), "{:?}", playback.error);
        assert!(Instant::now() < deadline, "waiting for silent output");
        std::thread::sleep(Duration::from_millis(2));
    }
}

pub(in super::super) fn connect_silent_output(ui: &mut Harness) {
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app
        .playback
        .prepare_test_output(&ui.ctx, session, None)
        .unwrap();
    wait_for_worker(ui);
}

fn click(ui: &mut Harness, label: &str) {
    let at = rect(&ui.frame(vec![], Modifiers::NONE), label).center();
    ui.click(at, PointerButton::Primary);
}

#[test]
#[ignore = "requires the self-built VST3 instrument and sibling host"]
fn f0988_vst3_instrument_picker_saves_and_plays_the_selected_lane() {
    let path = std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&path))
        .unwrap()
        .approve();
    let plugin_id = PluginId::Vst3(*b"NDMSTESTNOTEV3T1");
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[{"name":"Keys", "type":1,"volume":1.0,"instrument":{"kind":-1,"pluginId":plugin_id},
            "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[{"pitch":60,"start":0,"length":4,"velocity":1.0}]}]}]
    })).unwrap();
    let mut ui = Harness::new(doc);
    let approve = |ui: &mut Harness| {
        let session = &ui.app.workspace.as_ref().unwrap().session;
        let track = session.track_id(0).unwrap();
        ui.app
            .playback
            .approve_hosted(
                session,
                crate::devices_editor::HostedApproval {
                    stamp: session.stamp(),
                    track,
                    device: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                    plugin_id,
                    binary: Some(binary.clone()),
                },
            )
            .unwrap();
    };
    approve(&mut ui);
    connect_silent_output(&mut ui);
    assert!(
        ui.app
            .playback
            .mcp_hosted_automation(ui.session())
            .is_empty()
    );
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    click(&mut ui, "Keys automation destination");
    let menu = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Instrument · NDMS VST3 Note",
    );
    ui.frame(vec![Event::PointerMoved(menu.center())], Modifiers::NONE);
    ui.frame(vec![], Modifiers::NONE);
    click(&mut ui, "Linear gain · 0");
    let canvas = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Keys automation · Linear gain",
    );
    let at = pos2(
        canvas.left() + 48.,
        canvas.center().y + (canvas.height() - 8.) * 0.25,
    );
    ui.double_click(at);
    let edited = ui.session().document().manifest().clone();
    let lane = &edited["tracks"][0]["automation"][0];
    assert_eq!(lane["deviceIndex"], -1);
    assert_eq!(lane["pluginParamId"], "0");
    assert_eq!(lane["points"][0]["value"], 0.25);
    let render = |ui: &Harness| {
        let session = ui.session();
        let plan = ui.app.playback.hosted_plan(session).unwrap();
        let mut renderer = plan
            .prepare_offline(session.document(), 48_000, &AtomicBool::new(false))
            .unwrap();
        let mut tap = [[0.; 2]; 256];
        renderer
            .process_track_tap(&mut [[0.; 2]; 256], 0, &mut tap)
            .unwrap();
        tap[192]
    };
    assert_eq!(render(&ui), [0.25; 2]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(render(&ui), [0.5; 2]);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &edited);
    assert_eq!(render(&ui), [0.25; 2]);
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("Keys.nota");
    ndms_storage::save_as(ui.session().document(), &saved).unwrap();
    let mut reopened = Harness::new(ProjectDocument::open(&saved).unwrap());
    assert!(
        !reopened
            .app
            .playback
            .hosted_plan(reopened.session())
            .unwrap()
            .is_active()
    );
    approve(&mut reopened);
    assert_eq!(render(&reopened), [0.25; 2]);
}
