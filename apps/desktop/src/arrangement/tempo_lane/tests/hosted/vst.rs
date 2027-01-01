// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_plugins::{BinaryFormat, StagedBinary};
use std::{
    path::Path,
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
    assert!(ui.app.playback.hosted_automation(ui.session()).is_empty());
    connect_silent_output(&mut ui);
    let session = ui.session();
    let track = session.track_id(0).unwrap();
    let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let candidates = ui.app.playback.hosted_automation(session);
    let [candidate @ crate::playback::HostedAutomation::Instrument { device, plugin, .. }] =
        candidates.as_slice()
    else {
        panic!(
            "expected exactly one instrument candidate, got {}",
            candidates.len()
        );
    };
    assert_eq!(*device, instrument);
    assert_eq!(*plugin, plugin_id);
    assert!(candidate.matches(session, Some(track), -1));
    assert_eq!(candidate.name(), "NDMS VST3 Note");
    assert_eq!(candidate.parameters(), [(0, "Linear gain".to_owned())]);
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
            .prepare_offline(session.document(), 48_000, &Default::default())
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
    assert_eq!(
        &reopened.session().document().manifest()["tracks"][0]["automation"][0],
        lane
    );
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

/// The window that the fixture's own editor put on this private display.
fn editor_button() -> Option<String> {
    let tree = std::process::Command::new("xwininfo")
        .args(["-root", "-tree"])
        .output()
        .unwrap();
    let lines = String::from_utf8_lossy(&tree.stdout).into_owned();
    let line = lines
        .lines()
        .find(|line| line.contains("NDMS editor fixture - Toggle gain"))?;
    line.split_whitespace().next().map(str::to_owned)
}

#[test]
#[ignore = "requires private Xvfb, xdotool, xwininfo, sibling workers and the self-built VST3 editor"]
fn learn_points_the_lane_at_the_control_touched_in_the_plug_ins_own_window() {
    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    let plugin_id = PluginId::Vst3(*b"NDMSTESTGAINV3T1");
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"name":"Channel", "type":0,
                "devices":[{"builtinKind":-1,"pluginId":plugin_id,"bypassed":false}]}]
        }))
        .unwrap();
    let mut ui = Harness::new(doc);
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let binary =
        ui.app
            .device_editor
            .scan_test_effect(session, BinaryFormat::Vst3, "NDMS_TEST_VST3_EDITOR");
    let track = session.track_id(0).unwrap();
    let approval = crate::devices_editor::HostedApproval {
        stamp: session.stamp(),
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        plugin_id,
        binary: Some(binary),
    };
    ui.app.playback.approve_hosted(session, approval).unwrap();
    ui.app
        .playback
        .prepare_test_output(&ui.ctx, session, None)
        .unwrap();
    wait_for_worker(&mut ui);
    let before = ui.session().document().manifest().clone();
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    let wait = |ui: &mut Harness, done: &dyn Fn(&FullOutput) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut actions = vec![];
            ui.app.poll_plugin_editor(&ui.ctx.clone(), &mut actions);
            assert!(actions.is_empty());
            let output = ui.frame(vec![], Modifiers::NONE);
            if done(&output) {
                return;
            }
            assert!(Instant::now() < deadline, "Learn did not get there");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(editor_button().is_none());
    click(&mut ui, "Channel automation destination");
    let menu = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Audio FX 1 · NDMS VST3 Gain",
    );
    ui.frame(vec![Event::PointerMoved(menu.center())], Modifiers::NONE);
    ui.frame(vec![], Modifiers::NONE);
    click(&mut ui, "Learn (touch a control in the plug-in)");
    wait(&mut ui, &|_| editor_button().is_some());
    // Give the worker time to start listening. A touch before that does not count.
    let settle = Instant::now() + Duration::from_millis(500);
    wait(&mut ui, &|output| {
        assert!(visible(output, "Channel automation · Volume"));
        Instant::now() > settle
    });
    let status = std::process::Command::new("xdotool")
        .args([
            "mousemove",
            "--window",
            &editor_button().unwrap(),
            "70",
            "45",
        ])
        .args(["click", "1"])
        .status();
    assert!(status.unwrap().success());
    wait(&mut ui, &|output| {
        visible(output, "Channel automation · Linear gain")
    });
    assert_eq!(ui.session().document().manifest(), &before);
    let canvas = rect(
        &ui.frame(vec![], Modifiers::NONE),
        "Channel automation · Linear gain",
    );
    ui.double_click(canvas.center());
    let lane = ui.session().document().manifest()["tracks"][0]["automation"][0].clone();
    assert_eq!(lane["deviceIndex"], 0);
    assert_eq!(lane["pluginParamId"], "0");
}
