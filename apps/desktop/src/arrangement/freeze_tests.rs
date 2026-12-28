// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use ndms_engine::freeze_blob::Frozen;

use super::*;

fn arrangement() -> Harness {
    let mut ui = project(json!([
        {"type":1,"name":"First", "instrument":{"kind":0}, "midiClips":[
            {"startBeat":1,"lengthBeats":2,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]}
        ]},
        {"type":1,"name":"Second", "instrument":{"kind":0}, "midiClips":[
            {"startBeat":2,"lengthBeats":4,"notes":[{"pitch":64,"start":0,"length":1,"velocity":0.8}]}
        ]},
        {"type":1,"name":"External", "instrument":{"kind":19}},
        {"type":3,"name":"Folder"},
        {"type":2,"name":"Room","returnIndex":0}
    ]));
    ready(&mut ui);
    ui
}

fn eventually(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(Instant::now() < deadline, "freeze test timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ready(ui: &mut Harness) {
    eventually(|| {
        let workspace = ui.app.workspace.as_mut().unwrap();
        if workspace.assets.poll() {
            workspace.refresh();
        }
        workspace.assets.validation.is_some()
    });
}

fn finish(ui: &mut Harness) {
    eventually(|| {
        ui.app.tick_freeze(&ui.ctx);
        ui.app.freeze.is_none()
    });
}

fn menu(ui: &mut Harness, track: &str) -> FullOutput {
    let frame = ui.frame(vec![]);
    let pos = title(row(&frame, track));
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    ui.frame(vec![])
}

fn choose(ui: &mut Harness, menu: &FullOutput, label: &str) {
    click(ui, bounds(control(menu, label).1).center(), Modifiers::NONE);
}

fn has_control(ui: &FullOutput, text: &str) -> bool {
    ui.platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(text))
}

#[test]
fn f0372_selected_headers_freeze_in_place_and_undo_as_one_edit() {
    let mut ui = arrangement();
    let initial = ui.frame(vec![]);
    let before = manifest(&ui).clone();
    let stamp = ui.workspace().session.stamp();
    click(&mut ui, title(row(&initial, "First")), Modifiers::NONE);
    click(&mut ui, title(row(&initial, "Folder")), Modifiers::SHIFT);
    let selection = menu(&mut ui, "Second");
    choose(&mut ui, &selection, "Freeze 2 tracks");

    assert!(ui.app.freeze.is_some());
    assert_eq!(manifest(&ui), &before);
    let progress = ui.frame(vec![]);
    assert!(has_control(&progress, "Cancel freeze"));
    finish(&mut ui);

    let current = ui.workspace().session.document();
    let mut expected = before.clone();
    for index in [0, 1] {
        let reference = current.manifest()["tracks"][index]["frozenState"]
            .as_str()
            .unwrap();
        let bytes = std::fs::read(current.resolve_bundle_file(reference).unwrap()).unwrap();
        let frozen = Frozen::decode(&bytes, 48_000.0).unwrap();
        assert_eq!(
            frozen.audio.frames.len(),
            240_000,
            "six beats plus a two-second tail"
        );
        assert!(
            frozen
                .audio
                .frames
                .iter()
                .any(|frame| frame[0].abs() > 1.0e-5)
        );
        expected["tracks"][index]["frozenState"] = json!(reference);
    }
    assert_eq!(current.manifest(), &expected);
    assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);

    let frozen = ui.frame(vec![]);
    for track in ["First", "Second"] {
        assert!(paints_text(&frozen, "Frozen", row(&frozen, track)));
    }
    let selection = menu(&mut ui, "Second");
    choose(&mut ui, &selection, "Unfreeze 2 tracks");
    assert_eq!(manifest(&ui), &before);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        manifest(&ui),
        &expected,
        "one undo restores both frozen buffers"
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        manifest(&ui),
        &before,
        "one undo reverses the entire freeze"
    );
}

#[test]
fn f0372_single_header_exposes_state_and_rejects_cancelled_or_stale_results() {
    let mut ui = arrangement();
    ui.app.settings.current.language = crate::settings::Language::Japanese;
    let selection = menu(&mut ui, "First");
    choose(&mut ui, &selection, "トラックをフリーズ");

    ui.frame(vec![]);
    let progress = ui.frame(vec![]);
    choose(&mut ui, &progress, "フリーズをキャンセル");
    finish(&mut ui);
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "フリーズをキャンセルしました"
    );
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_null());
    assert!(!ui.workspace().session.can_undo());

    let selection = menu(&mut ui, "First");
    choose(&mut ui, &selection, "トラックをフリーズ");
    assert!(ui.app.freeze.is_some());
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track: session.track_id(1).unwrap(),
                name: "Renamed during freeze".into(),
            }],
        )
        .unwrap();
    finish(&mut ui);
    assert_eq!(manifest(&ui)["tracks"][1]["name"], "Renamed during freeze");
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_null());
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "フリーズ中にプロジェクトが変更されました。"
    );

    let selection = menu(&mut ui, "First");
    choose(&mut ui, &selection, "トラックをフリーズ");
    finish(&mut ui);
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_string());
    assert!(manifest(&ui)["tracks"][1]["frozenState"].is_null());
    let output = ui.frame(vec![]);
    assert!(paints_text(&output, "フリーズ済み", row(&output, "First")));
    let selection = menu(&mut ui, "First");
    choose(&mut ui, &selection, "トラックのフリーズを解除");
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_null());
}

#[test]
fn f0372_freeze_ready_applicable_tracks_only_and_guard_unapproved_plugins() {
    let mut ui = arrangement();
    for name in ["External", "Folder", "Room"] {
        let selection = menu(&mut ui, name);
        assert!(
            has_control(&selection, "Delete tracks"),
            "missing {name} menu"
        );
        assert!(!has_control(&selection, "Freeze track"));
        // The full swatch grid can cover the next track header.
        ui.frame(vec![key(egui::Key::Escape, Modifiers::NONE, false)]);
        assert!(!has_control(&ui.frame(vec![]), "Delete tracks"));
    }

    ui.app.playback.playing = true;
    let selection = menu(&mut ui, "First");
    assert!(control(&selection, "Freeze track").1.is_disabled());
    choose(&mut ui, &selection, "Freeze track");
    assert!(ui.app.freeze.is_none());

    let mut ui = project(json!([
        {"type":1,"name":"Unapproved", "instrument":{
            "kind":-1, "pluginId":"vst3:00112233445566778899AABBCCDDEEFF"
        }, "midiClips":[{"startBeat":1,"lengthBeats":2,"notes":[]}]}
    ]));
    ready(&mut ui);
    let selection = menu(&mut ui, "Unapproved");
    choose(&mut ui, &selection, "Freeze track");
    finish(&mut ui);
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_null());
    assert!(!ui.workspace().session.can_undo());
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("Approve active hosted plug-ins")
    );
}

#[test]
fn f0372_unavailable_nested_device_blocks_the_whole_selected_batch() {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut ui = arrangement();
    let document = ui.workspace().session.document();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: -1,
            plugin_id: "vst3:00112233445566778899AABBCCDDEEFF".into(),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (document, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
    let mut model = document.manifest().clone();
    model["tracks"][1]["devices"] = json!([{"builtinKind":5,"state":reference}]);
    let document = document.with_manifest(model).unwrap();
    ui.app.workspace = Some(Workspace::new(document, &ui.ctx, false));
    ready(&mut ui);

    let initial = ui.frame(vec![]);
    click(&mut ui, title(row(&initial, "First")), Modifiers::NONE);
    click(&mut ui, title(row(&initial, "Second")), command());
    let selection = menu(&mut ui, "Second");
    choose(&mut ui, &selection, "Freeze 2 tracks");
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    assert!(manifest(&ui)["tracks"][0]["frozenState"].is_null());
    assert!(manifest(&ui)["tracks"][1]["frozenState"].is_null());
    assert!(!ui.workspace().session.can_undo());
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("A rack contains an active device unavailable for freeze.")
    );
}

#[test]
fn f0372_project_switch_waits_for_freeze_cancellation() {
    let mut ui = arrangement();
    let stamp = ui.workspace().session.stamp();
    let selection = menu(&mut ui, "First");
    choose(&mut ui, &selection, "Freeze track");
    ui.app
        .dispatch(Action::Transition(crate::Transition::New), &ui.ctx);
    assert!(ui.app.freeze.is_some());
    assert_eq!(ui.workspace().session.stamp(), stamp);
    finish(&mut ui);
    assert_ne!(ui.workspace().session.stamp().generation, stamp.generation);
    assert!(!ui.workspace().session.can_undo());
}
