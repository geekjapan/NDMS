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
    rows_of_72(&mut ui);
    ui
}

/// The state under a name is drawn on rows taller than the default.
fn rows_of_72(ui: &mut Harness) {
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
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

fn header<'a>(frame: &'a FullOutput, name: &str) -> &'a egui::accesskit::Node {
    let divider = row(frame, "Arrangement header width").center().x;
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(name)
                && node
                    .bounds()
                    .is_some_and(|rect| rect.x1 < f64::from(divider))
        })
        .map(|(_, node)| node)
        .unwrap_or_else(|| panic!("missing header {name:?}"))
}

fn menu(ui: &mut Harness, track: &str) -> FullOutput {
    let frame = ui.frame(vec![]);
    let pos = bounds(header(&frame, track)).center();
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
fn f1933_live_freeze_headers_follow_both_members_through_menu_and_undo() {
    use egui::accesskit::Toggled;

    let mut ui = arrangement();
    let before = manifest(&ui).clone();
    let source = "First";
    let bounce = "First (frozen)";
    let initial = menu(&mut ui, source);
    assert_eq!(
        control(&initial, "Live freeze").1.toggled(),
        Some(Toggled::False)
    );
    choose(&mut ui, &initial, "Live freeze");
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    let frozen = manifest(&ui).clone();

    let check = |frame: &FullOutput, source_state: &str, bounce_state: &str| {
        for (name, state) in [(source, source_state), (bounce, bounce_state)] {
            let node = header(frame, name);
            assert_eq!(
                node.description(),
                Some(format!("Live freeze · {state}").as_str())
            );
        }
    };
    rows_of_72(&mut ui);
    let frame = ui.frame(vec![]);
    check(&frame, "Source asleep", "Bounce active");
    for (name, status) in [(source, "Source asleep"), (bounce, "Bounce active")] {
        assert!(
            paints_text(&frame, status, bounds(header(&frame, name))),
            "{name}"
        );
    }

    let grip = row(&frame, "Arrangement header width").center();
    // From the 252 it starts at (ArrangementView.Sizing.cs:41) down to the narrowest.
    let narrower = grip - vec2(108.0, 0.0);
    press(&mut ui, grip);
    ui.frame(vec![Event::PointerMoved(narrower)]);
    ui.frame(vec![pointer(narrower, false)]);

    let workspace = ui.app.workspace.as_mut().unwrap();
    let tracks = [
        workspace.session.track_id(0).unwrap(),
        workspace.session.track_id(1).unwrap(),
    ];
    assert!(workspace.arrangement.sizing.set_heights(&tracks, 30.0));
    let frame = ui.frame(vec![]);
    check(&frame, "Source asleep", "Bounce active");
    let source_row = bounds(header(&frame, source));
    let bounce_row = bounds(header(&frame, bounce));
    assert_eq!(source_row.height(), 30.0);
    assert!(source_row.width() <= 71.0);
    assert!(paints(&frame, |shape, clip| {
        matches!(shape, Shape::Rect(link)
            if (4.0..7.0).contains(&link.rect.width())
                && source_row.intersect(clip).contains_rect(link.rect))
    }));
    assert!(paints(&frame, |shape, clip| {
        matches!(shape, Shape::LineSegment { points: [start, end], .. }
            if start.x == end.x && (8.0..12.0).contains(&(end.y - start.y))
                && bounce_row.intersect(clip).contains(*start)
                && bounce_row.intersect(clip).contains(*end))
    }));

    let linked = menu(&mut ui, bounce);
    assert_eq!(
        control(&linked, "Live freeze").1.toggled(),
        Some(Toggled::True)
    );
    assert!(has_control(&linked, "Flatten"));
    choose(&mut ui, &linked, "Edit source");
    check(&ui.frame(vec![]), "Editing source", "Bounce on hold");
    let editing = manifest(&ui).clone();
    ready(&mut ui);
    let source_menu = menu(&mut ui, source);
    assert_eq!(
        control(&source_menu, "Live freeze").1.toggled(),
        Some(Toggled::True)
    );
    assert!(has_control(&source_menu, "Discard"));
    assert!(!has_control(&source_menu, "Edit source"));
    choose(&mut ui, &source_menu, "Done (re-freeze)");
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    check(&ui.frame(vec![]), "Source asleep", "Bounce active");

    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &editing);
    check(&ui.frame(vec![]), "Editing source", "Bounce on hold");
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &frozen);
    check(&ui.frame(vec![]), "Source asleep", "Bounce active");

    let linked = menu(&mut ui, bounce);
    choose(&mut ui, &linked, "Live freeze");
    let mut unfrozen = before;
    for key in ["armed", "mute", "solo"] {
        unfrozen["tracks"][0][key] = json!(false);
    }
    assert_eq!(manifest(&ui), &unfrozen);
    let frame = ui.frame(vec![]);
    assert_eq!(header(&frame, source).description(), None);
    assert!(!has_control(&frame, bounce));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    check(&ui.frame(vec![]), "Source asleep", "Bounce active");
    ui.app.settings.current.language = crate::settings::Language::Japanese;
    assert_eq!(
        header(&ui.frame(vec![]), bounce).description(),
        Some("ライブフリーズ · フリーズ音声が有効")
    );
}

#[test]
fn f1933_legacy_freeze_confirms_named_targets_and_rejects_stale_edits() {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("Legacy.nota");
    let sample = "samples/00000000000000000000000000000001.wav";
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    let wav = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, 0.125]; 480],
        }),
        2,
    )
    .unwrap();
    std::fs::copy(wav.path(), bundle.join(sample)).unwrap();
    let document = json!({
        "formatVersion": 39,
        "tracks": [
            {"type":0, "name":"Intro"},
            {"type":1, "name":"Lead", "mute":true, "instrument":{"kind":0}, "midiClips":[
                {"startBeat":0, "lengthBeats":1, "notes":[{"pitch":60,"start":0,"length":1}]}
            ]},
            {"type":0, "name":"Lead (frozen)", "audioClips":[
                {"sample":sample,"startBeat":0,"active":true,"lengthFrames":480}
            ]}
        ]
    });
    std::fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&document).unwrap(),
    )
    .unwrap();
    std::fs::write(
        bundle.join(ndms_project::FREEZE_LINKS_SIDECAR),
        br#"[{"Source":1,"Frozen":2,"Revision":7}]"#,
    )
    .unwrap();

    let mut ui = project(json!([]));
    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&bundle).unwrap(),
        &ui.ctx,
        false,
    ));
    ready(&mut ui);
    let original = manifest(&ui).clone();
    assert_eq!(
        original["tracks"][1][ndms_project::LEGACY_FREEZE_REVISION],
        7
    );
    let dialog = |ui: &mut Harness| {
        ui.frame(vec![]);
        ui.frame(vec![])
    };
    let labels = |frame: &FullOutput, expected: &[&str]| {
        let nodes = &frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        for label in expected {
            assert!(
                nodes.iter().any(|(_, node)| node.value() == Some(label)),
                "missing {label:?}"
            );
        }
    };
    let source = "Lead";
    let bounce = "Lead (frozen)";
    let pair = [
        "Source track · 2 · Lead",
        "Bounced track · 3 · Lead (frozen)",
    ];

    let unlink = menu(&mut ui, bounce);
    choose(&mut ui, &unlink, "Live freeze");
    let confirmation = dialog(&mut ui);
    labels(&confirmation, &pair);
    labels(
        &confirmation,
        &["Delete the bounced track and reactivate the source track."],
    );
    choose(&mut ui, &confirmation, "Cancel");
    assert!(ui.app.modal.is_none(), "cancel closes the confirmation");
    assert_eq!(manifest(&ui), &original);

    let unlink = menu(&mut ui, source);
    assert!(
        has_control(&unlink, "Live freeze"),
        "source menu after cancelling"
    );
    choose(&mut ui, &unlink, "Live freeze");
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Intro edited".into(),
            }],
        )
        .unwrap();
    ui.app.revision_changed(&ui.ctx);
    let changed = manifest(&ui).clone();
    let confirmation = dialog(&mut ui);
    labels(&confirmation, &pair);
    choose(&mut ui, &confirmation, "Delete bounced track");
    assert_eq!(manifest(&ui), &changed);
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "The project changed before the freeze edit."
    );

    let linked = menu(&mut ui, bounce);
    choose(&mut ui, &linked, "Edit source");
    ready(&mut ui);
    let editing = manifest(&ui).clone();
    for confirm in ["Cancel", "Replace bounced audio"] {
        let done = menu(&mut ui, source);
        choose(&mut ui, &done, "Done (re-freeze)");
        assert!(ui.app.freeze.is_none());
        let confirmation = dialog(&mut ui);
        labels(&confirmation, &pair);
        labels(
            &confirmation,
            &[
                "Replace all audio clips on the bounced track with a new render of the source track.",
            ],
        );
        choose(&mut ui, &confirmation, confirm);
        assert_eq!(manifest(&ui), &editing);
    }
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    let refrozen = manifest(&ui).clone();
    assert_ne!(refrozen["tracks"][2]["audioClips"][0]["sample"], sample);
    assert_eq!(
        refrozen["tracks"][1][ndms_project::LEGACY_FREEZE_REVISION],
        8
    );

    let linked = menu(&mut ui, bounce);
    choose(&mut ui, &linked, "Flatten");
    let confirmation = dialog(&mut ui);
    labels(&confirmation, &pair);
    labels(
        &confirmation,
        &["Delete the source track and keep the bounced audio."],
    );
    choose(&mut ui, &confirmation, "Confirm flatten");
    assert_eq!(manifest(&ui)["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(
        manifest(&ui)["tracks"][1]["audioClips"][0]["sample"],
        refrozen["tracks"][2]["audioClips"][0]["sample"]
    );
    assert!(manifest(&ui)["tracks"][1]["instrument"].is_null());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &refrozen);

    ui.screen = Rect::from_min_size(Pos2::ZERO, vec2(640.0, 600.0));
    ui.app.settings.current.language = crate::settings::Language::Japanese;
    let unlink = menu(&mut ui, bounce);
    choose(&mut ui, &unlink, "ライブフリーズ");
    let confirmation = dialog(&mut ui);
    labels(
        &confirmation,
        &[
            "フリーズ元トラック · 2 · Lead",
            "フリーズ音声トラック · 3 · Lead (frozen)",
        ],
    );
    choose(&mut ui, &confirmation, "フリーズ音声トラックを削除");
    let tracks = manifest(&ui)["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[1]["name"], source);
    assert!(!tracks[1]["instrument"].is_null());
    assert_ne!(tracks[1]["mute"], true);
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
    assert!(ui.app.notice.as_ref().unwrap().message.contains(
        "Approve active rack plug-ins and disable unsupported devices before rendering."
    ));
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

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[path = "rack_capture_tests.rs"]
mod rack_capture_tests;

#[path = "bounce_tests.rs"]
mod bounce_tests;
