// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Pos2, Rect, accesskit, vec2};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

#[path = "category_tests.rs"]
mod category_tests;
#[path = "device_preview_tests.rs"]
mod device_preview_tests;
#[path = "factory_preset_tests.rs"]
mod factory_preset_tests;
#[path = "language_tests.rs"]
mod language_tests;
#[cfg(unix)]
#[path = "mosaic_pack_tests.rs"]
mod mosaic_pack_tests;
#[path = "row_tests.rs"]
mod row_tests;
#[cfg(target_os = "linux")]
#[path = "scan_history_tests.rs"]
mod scan_history_tests;

fn context() -> Context {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx
}

fn input(events: Vec<Event>, width: f32) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 650.0))),
        events,
        ..Default::default()
    }
}

fn control(
    output: &egui::FullOutput,
    label: &str,
    action: accesskit::Action,
) -> Option<accesskit::NodeId> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .and_then(|update| {
            update
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label) && node.supports_action(action))
        })
        .map(|(id, _)| *id)
}

fn click(output: &egui::FullOutput, label: &str) -> Event {
    let action = accesskit::Action::Click;
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        action,
        target: control(output, label, action)
            .unwrap_or_else(|| panic!("Missing control {label:?}")),
        data: None,
    })
}

fn text_position(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
    fn position(shape: &egui::Shape, label: &str, clip: Rect) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label && !text.galley.elided => {
                let center = text.visual_bounding_rect().center();
                clip.contains(center).then_some(center)
            }
            egui::Shape::Vec(group) => group.iter().find_map(|shape| position(shape, label, clip)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| position(&shape.shape, label, shape.clip_rect))
}

fn pointer(pos: Pos2, button: egui::PointerButton, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn desktop_draw(ctx: &Context, app: &mut Desktop, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(input(events, 1200.0), |ctx| {
        let mut actions = Vec::new();
        app.shortcuts(ctx, &mut actions);
        app.draw(ctx, &mut actions);
        for action in actions {
            app.dispatch(action, ctx);
        }
    })
}

#[test]
fn device_rail_inserts_in_order_without_replacing_existing_and_preserves_search() {
    let ctx = context();
    let mut source = ProjectSession::new(ProjectDocument::new());
    source
        .apply(
            source.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Instrument,
                    name: "Bass line".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Audio fill".into(),
                },
            ],
        )
        .unwrap();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    desktop.workspace = Some(Workspace::new(source.document().clone(), &ctx, false));
    let track = desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    desktop.dispatch(Action::SelectTrack(track), &ctx);
    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);
    let output = frame(Vec::new());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    let search = text_position(&output, "Search devices").unwrap();
    frame(pointer(search, egui::PointerButton::Primary, true));
    frame(pointer(search, egui::PointerButton::Primary, false));
    let output = frame(vec![Event::Text("Ｎｏｔａ aurora".into())]);
    assert!(text_position(&output, "7").is_some());
    assert!(text_position(&output, "1 built-in · 0 plug-ins").is_some());
    let aurora = text_position(&output, "Aurora").unwrap();
    for _ in 0..2 {
        frame(pointer(aurora, egui::PointerButton::Primary, true));
        frame(pointer(aurora, egui::PointerButton::Primary, false));
    }
    let output = frame(Vec::new());
    assert!(
        text_position(&output, "Select a track with an empty instrument slot.").is_some()
            || text_position(&output, "Aurora").is_some()
    );
    frame(vec![click(&output, "Audio Effects")]);
    let output = frame(Vec::new());
    let query = text_position(&output, "Ｎｏｔａ aurora").unwrap();
    frame(pointer(query, egui::PointerButton::Primary, true));
    frame(pointer(query, egui::PointerButton::Primary, false));
    let output = frame(vec![
        Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        },
        Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    frame(vec![click(&output, "Dynamics")]);
    let output = frame(Vec::new());
    let compressor = text_position(&output, "Compressor").unwrap();
    for _ in 0..2 {
        frame(pointer(compressor, egui::PointerButton::Primary, true));
        frame(pointer(compressor, egui::PointerButton::Primary, false));
    }
    let output = frame(Vec::new());
    let prism = text_position(&output, "Prism").unwrap();
    for _ in 0..2 {
        frame(pointer(prism, egui::PointerButton::Primary, true));
        frame(pointer(prism, egui::PointerButton::Primary, false));
    }
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    let arp = text_position(&output, "Arp").unwrap();
    for _ in 0..2 {
        frame(pointer(arp, egui::PointerButton::Primary, true));
        frame(pointer(arp, egui::PointerButton::Primary, false));
    }
    let output = frame(Vec::new());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    let query = text_position(&output, "Search devices").unwrap();
    assert!(!desktop.browser.files_have_focus(&ctx));

    let session = &desktop.workspace.as_ref().unwrap().session;
    let rows = &session.document().manifest()["tracks"];
    assert_eq!(rows[0]["name"], "Bass line");
    assert_eq!(
        rows[0]["instrument"]["kind"],
        ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.slug == "aurora")
            .unwrap()
            .kind
    );
    assert_eq!(rows[0]["midiEffects"][0]["kind"], 0);
    assert_eq!(rows[0]["devices"][0]["builtinKind"], 1);
    assert_eq!(rows[0]["devices"][1]["builtinKind"], 21);
    assert_eq!(rows[1]["devices"], json!([]));

    let stamp = session.stamp();
    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);
    frame(pointer(query, egui::PointerButton::Primary, true));
    frame(pointer(query, egui::PointerButton::Primary, false));
    let output = frame(vec![Event::Text("volt".into())]);
    let volt = text_position(&output, "Volt").unwrap();
    frame(pointer(volt, egui::PointerButton::Primary, true));
    frame(pointer(volt, egui::PointerButton::Primary, false));
    assert_eq!(desktop.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn instrument_rail_search_hides_legacy_devices_and_inserts_volt() {
    let ctx = context();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[
            {"type":1,"name":"Empty track","instrument":{"kind":-2}}
        ]}))
        .unwrap();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    desktop.workspace = Some(Workspace::new(document, &ctx, false));
    let track = desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    desktop.dispatch(Action::SelectTrack(track), &ctx);
    let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);

    let output = frame(Vec::new());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    let search = text_position(&output, "Search devices").unwrap();
    frame(pointer(search, egui::PointerButton::Primary, true));
    frame(pointer(search, egui::PointerButton::Primary, false));

    let select_all = Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers {
            command: true,
            ctrl: !cfg!(target_os = "macos"),
            mac_cmd: cfg!(target_os = "macos"),
            ..Default::default()
        },
    };
    let output = frame(vec![Event::Text("synth".into())]);
    assert!(text_position(&output, "synth").is_some());
    assert!(control(&output, "Synth", accesskit::Action::Click).is_none());
    assert!(text_position(&output, "Synth").is_none());

    let output = frame(vec![select_all.clone(), Event::Text("bass".into())]);
    assert!(text_position(&output, "bass").is_some());
    assert!(text_position(&output, "Bass").is_some());
    assert!(
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .all(|(_, node)| node.label() != Some("Collapse Bass presets"))
    );

    let output = frame(vec![select_all.clone(), Event::Text("volt".into())]);
    // Volt and its 11 presets, plus Volta beneath each of the two drum instruments.
    assert!(text_position(&output, "16").is_some());
    assert_eq!(
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("Volta")
                && node.supports_action(accesskit::Action::Click))
            .count(),
        2
    );
    // New Bass sounds use Volt. Keep the legacy kind for loading old projects.
    let output = frame(vec![select_all, Event::Text("bass volt".into())]);
    let volt = text_position(&output, "Volt").expect("Volt is a bass instrument");
    assert!(super::palette_builtins(DeviceKind::Instrument).all(|(kind, _, _, _)| kind != 7));
    for _ in 0..2 {
        frame(pointer(volt, egui::PointerButton::Primary, true));
        frame(pointer(volt, egui::PointerButton::Primary, false));
    }
    let session = &desktop.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp().revision, stamp.revision + 1);
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        6
    );
    desktop.dispatch(Action::Undo, &ctx);
    let instrument = |desktop: &Desktop| {
        desktop
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["instrument"]["kind"]
            .as_i64()
    };
    assert_eq!(instrument(&desktop), Some(-2));
    desktop.dispatch(Action::Redo, &ctx);
    assert_eq!(instrument(&desktop), Some(6));
}

#[test]
fn f1814_instrument_activation_respects_selection_modifiers_and_history() {
    for (selected, second_click_alt, frame_alt, blocked, new_track) in [
        (Some(0), false, false, false, false),
        (Some(2), false, false, false, true),
        (Some(3), false, false, false, true),
        (Some(4), false, false, false, false),
        (Some(1), true, false, false, true),
        (Some(1), false, true, false, false),
        (None, false, false, false, true),
        (None, true, false, true, false),
    ] {
        let ctx = context();
        let mut browser = BrowserState {
            tab: Tab::Instruments,
            ..Default::default()
        };
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":[
                {"type":1,"name":"Edited","instrument":{"kind":6,"params":[0.25]}},
                {"type":1,"name":"Empty","instrument":{"kind":-2}},
                {"type":0,"name":"Audio"},
                {"type":1,"name":"Rack","instrument":{"kind":3}},
                {"type":1,"name":"Hosted","instrument":{"kind":-1,"bypassed":true,
                    "pluginId":PluginId::Vst3([16; 16]).to_string()}}
            ]}))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let before = session.document().manifest().clone();
        let selected_track = selected.and_then(|index| session.track_id(index));
        let mut draw = |events| {
            let mut edits = Vec::new();
            let mut raw = input(events, 900.0);
            raw.modifiers.alt = frame_alt;
            let output = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    edits = browser.show_with_target(
                        ui,
                        BrowserTarget {
                            session: &session,
                            selected_track,
                            plugins: &[],
                            plugin_visibility: &Default::default(),
                            master_selected: false,
                            blocked,
                        },
                        0.0,
                    );
                });
            });
            assert!(edits.is_empty());
            (output, device_drop::Request::take(&ctx))
        };
        let (output, _) = draw(Vec::new());
        let aurora = text_position(&output, "Aurora").unwrap();
        let consort = text_position(&output, "Consort").unwrap();
        let mut click_row = |pos, released_with_alt| {
            assert!(
                draw(pointer(pos, egui::PointerButton::Primary, true))
                    .1
                    .is_none()
            );
            draw(vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers {
                    alt: released_with_alt,
                    ..Default::default()
                },
            }])
            .1
        };

        assert!(click_row(aurora, false).is_none());
        assert!(click_row(consort, !second_click_alt).is_none());
        let edits = click_row(consort, second_click_alt);
        assert!(click_row(consort, false).is_none());
        if blocked {
            assert!(edits.is_none());
            assert_eq!(session.document().manifest(), &before);
            continue;
        }

        let mut activations = vec![(edits, new_track)];
        if selected == Some(1) {
            draw(vec![Event::AccessKitActionRequest(
                accesskit::ActionRequest {
                    action: accesskit::Action::Focus,
                    target: control(&output, "Consort", accesskit::Action::Focus).unwrap(),
                    data: None,
                },
            )]);
            let enter = |pressed| Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers {
                    alt: second_click_alt,
                    ..Default::default()
                },
            };
            activations.push((draw(vec![enter(true)]).1, new_track));
            assert!(draw(vec![enter(true)]).1.is_none());
            assert!(draw(vec![enter(false)]).1.is_none());
            activations.push((draw(vec![click(&output, "Consort")]).1, false));
        }
        let plans: Vec<_> = activations
            .into_iter()
            .map(|(request, new_track)| (request.unwrap().plan(&session).unwrap(), new_track))
            .collect();
        for (plan, new_track) in &plans {
            assert_eq!(
                plan.confirmation.is_some(),
                !new_track && matches!(selected, Some(0 | 4))
            );
            let preview = session.preview(plan.stamp, &plan.commands).unwrap();
            let mut expected = before.clone();
            let after = preview.document().manifest();
            if *new_track {
                let created = &after["tracks"][5];
                assert_eq!(created["instrument"]["kind"], 15);
                assert_eq!(created["midiClips"][0]["startBeat"], 0.0);
                assert_eq!(created["midiClips"][0]["lengthBeats"], 4.0);
                expected["tracks"]
                    .as_array_mut()
                    .unwrap()
                    .push(created.clone());
            } else {
                let index = selected.unwrap();
                assert_eq!(after["tracks"][index]["instrument"]["kind"], 15);
                expected["tracks"][index]["instrument"] =
                    after["tracks"][index]["instrument"].clone();
            }
            assert_eq!(after, &expected);
        }
        let plan = &plans[0].0;
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn f1814_confirmed_double_click_preserves_tracks_effects_clips_and_routing() {
    let ctx = context();
    let mut app = Desktop::empty(None, Vec::new());
    app.browser_visible = true;
    app.browser.tab = Tab::Instruments;
    app.show_inspector = false;
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"name":"Edited","instrument":{"kind":6,"params":[0.25]},
                 "devices":[{"builtinKind":0}],"midiEffects":[{"kind":1}],
                 "midiClips":[{"startBeat":2.0,"lengthBeats":3.0,"name":"Keep","notes":[]}]},
                {"type":3,"name":"Bus"},
                {"type":1,"name":"MIDI Source"},
                {"type":2,"name":"Room","returnIndex":0}
            ]
        }))
        .unwrap();
    let mut workspace = Workspace::new(document, &ctx, false);
    let track = workspace.session.track_id(0).unwrap();
    let bus = workspace.session.track_id(1).unwrap();
    let source = workspace.session.track_id(2).unwrap();
    workspace
        .session
        .apply_manual(
            workspace.session.stamp(),
            &[
                Command::SetTrackGroup {
                    track,
                    group: Some(bus),
                },
                Command::SetTrackMidiSources {
                    track,
                    sources: vec![source],
                },
                Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.35,
                },
            ],
        )
        .unwrap();
    let edited_device = workspace
        .session
        .device_id(track, ndms_session::DeviceKind::Instrument, 0);
    let effect = workspace
        .session
        .device_id(track, ndms_session::DeviceKind::Audio, 0);
    let before = workspace.session.document().manifest().clone();
    let stamp = workspace.session.stamp();
    app.workspace = Some(workspace);
    app.dispatch(Action::SelectTrack(track), &ctx);

    let open_replace = |app: &mut Desktop| {
        let frame = desktop_draw(&ctx, app, Vec::new());
        let position = text_position(&frame, "Consort").unwrap();
        for _ in 0..2 {
            desktop_draw(
                &ctx,
                app,
                pointer(position, egui::PointerButton::Primary, true),
            );
            desktop_draw(
                &ctx,
                app,
                pointer(position, egui::PointerButton::Primary, false),
            );
        }
        desktop_draw(&ctx, app, Vec::new())
    };
    let frame = desktop_draw(&ctx, &mut app, Vec::new());
    let field = text_position(&frame, "Search devices").unwrap();
    desktop_draw(
        &ctx,
        &mut app,
        pointer(field, egui::PointerButton::Primary, true),
    );
    desktop_draw(
        &ctx,
        &mut app,
        pointer(field, egui::PointerButton::Primary, false),
    );
    desktop_draw(&ctx, &mut app, vec![Event::Text("Conso".into())]);
    let dialog = open_replace(&mut app);
    assert!(
        matches!(
            app.modal,
            Some(crate::Modal::BrowserDeviceDrop {
                question: "Replace the current instrument sound?",
                ..
            })
        ),
        "replacement dialog did not open: {:?}",
        app.notice.as_ref().map(|notice| &notice.message),
    );
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    desktop_draw(&ctx, &mut app, vec![click(&dialog, "Cancel")]);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );

    let dialog = open_replace(&mut app);
    desktop_draw(&ctx, &mut app, vec![click(&dialog, "Replace")]);
    let workspace = app.workspace.as_ref().unwrap();
    let after = workspace.session.document().manifest().clone();
    let mut expected = before.clone();
    assert_eq!(after["tracks"][0]["instrument"]["kind"], 15);
    expected["tracks"][0]["instrument"] = after["tracks"][0]["instrument"].clone();
    assert_eq!(after, expected);
    assert_eq!(workspace.session.stamp().revision, stamp.revision + 1);
    assert_eq!(workspace.selected_track(), Some(track));
    assert_eq!(
        workspace
            .session
            .device_id(track, ndms_session::DeviceKind::Audio, 0),
        effect
    );
    assert_ne!(
        workspace
            .session
            .device_id(track, ndms_session::DeviceKind::Instrument, 0),
        edited_device
    );

    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &after
    );
    app.dispatch(Action::Undo, &ctx);
    let dialog = open_replace(&mut app);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let changed = session
        .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 131.0 }])
        .unwrap();
    desktop_draw(&ctx, &mut app, vec![click(&dialog, "Replace")]);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), changed);
    assert_eq!(session.document().manifest()["tracks"], before["tracks"]);
}

#[test]
fn device_index_shows_only_eligible_plugin_formats_and_uses_bypassed_insert() {
    let count = if cfg!(target_os = "macos") { 3 } else { 2 };
    for index in 0..count {
        check_instrument_insert(index, count);
    }
}

fn check_instrument_insert(index: usize, count: usize) {
    let ctx = context();
    let mut browser = BrowserState::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Plug-in test".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let plugins = [
        PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst3([42; 16]),
            name: "Synth Fixture".into(),
            instrument: true,
            vendor: Some("A manufacturer name too wide for the compact browser".into()),
            category: None,
            version: 1,
        },
        PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst2(42),
            name: "VST2 Synth".into(),
            instrument: true,
            vendor: None,
            category: Some("Shell".into()),
            version: 1,
        },
        PluginDescriptor {
            sidechain: None,
            id: "au:aumu:NDN1:Ndms".parse().unwrap(),
            name: "AU Synth".into(),
            instrument: true,
            vendor: None,
            category: None,
            version: 1,
        },
        PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst3([43; 16]),
            name: "Effect Fixture".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        },
    ];
    let mut commands = Vec::new();
    let mut frame = |events| {
        ctx.run(input(events, 260.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let bounds = ui.available_rect_before_wrap();
                commands = browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &session,
                        selected_track: Some(track),
                        plugins: &plugins,
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(
                    bounds.expand(1.0).contains_rect(ui.min_rect()),
                    "Browser {:?} exceeds compact layout: {:?} / {bounds:?}",
                    browser.tab,
                    ui.min_rect()
                );
            });
        })
    };
    let output = frame(Vec::new());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    frame(vec![click(&output, "Other")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, &format!("0 built-in · {count} plug-ins")).is_some());
    assert_eq!(
        text_position(&output, "AU Synth").is_some(),
        cfg!(target_os = "macos")
    );
    assert!(text_position(&output, "Synth Fixture").is_some());
    assert!(text_position(&output, "VST2 Synth").is_some());
    assert!(text_position(&output, "Effect Fixture").is_none());
    // The vendor is what gets trimmed in a narrow panel (BrowserViewModel.cs:499-503).
    let vst3 = "VST3 · A manufacturer name too wide for the compact browser";
    assert_eq!(
        row_tests::shown(&output, vst3).0,
        row_tests::Shown::Shortened
    );
    assert!(text_position(&output, "VST2").is_some());
    frame(vec![click(&output, &plugins[index].name)]);
    assert!(commands.is_empty());
    let plan = device_drop::Request::take(&ctx)
        .unwrap()
        .plan(&session)
        .unwrap();
    assert!(plan.confirmation.is_none());
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument["pluginId"], plugins[index].id.to_string());
    assert_eq!(instrument["bypassed"], true);
}

#[test]
fn device_index_collapses_source_sections_and_filters_plugins() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut browser = BrowserState::default();
    let session = ProjectSession::new(ProjectDocument::new());
    let plugins = [
        PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst3([44; 16]),
            name: "VST3 Compressor".into(),
            instrument: false,
            vendor: Some("Fixture Audio".into()),
            category: None,
            version: 1,
        },
        PluginDescriptor {
            sidechain: None,
            id: PluginId::Vst2(45),
            name: "VST2 Compressor".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        },
        PluginDescriptor {
            sidechain: None,
            id: PluginId::AppleLowPass,
            name: "AU Compressor".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        },
    ];
    let mut frame = |events| {
        ctx.run(input(events, 360.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let commands = browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &session,
                        selected_track: None,
                        plugins: &plugins,
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(commands.is_empty());
            });
        })
    };
    let output = frame(Vec::new());
    frame(vec![click(&output, "Audio Effects")]);
    let output = frame(Vec::new());
    let search = text_position(&output, "Search devices").unwrap();
    frame(pointer(search, egui::PointerButton::Primary, true));
    frame(pointer(search, egui::PointerButton::Primary, false));
    frame(vec![Event::Text("Compress".into())]);
    let mut output = frame(Vec::new());
    assert!(text_position(&output, "VST3 · Fixture Audio").is_some());
    assert!(text_position(&output, "AU · Apple").is_some());
    for (heading, hidden, visible) in [
        ("Built-in (1)", "Compressor", "VST3 Compressor"),
        ("Plug-ins (3)", "VST3 Compressor", "Compressor"),
    ] {
        assert!(text_position(&output, hidden).is_some());
        let header = text_position(&output, heading).unwrap();
        frame(pointer(header, egui::PointerButton::Primary, true));
        frame(pointer(header, egui::PointerButton::Primary, false));
        output = frame(Vec::new());
        assert!(
            text_position(&output, hidden).is_none(),
            "{heading} stayed expanded"
        );
        assert!(text_position(&output, visible).is_some());
        let (total, status) = if heading == "Built-in (1)" {
            ("3", "0 built-in · 3 plug-ins")
        } else {
            ("7", "1 built-in · 0 plug-ins")
        };
        assert!(text_position(&output, total).is_some());
        assert!(text_position(&output, status).is_some());
        let header = text_position(&output, heading).unwrap();
        frame(pointer(header, egui::PointerButton::Primary, true));
        frame(pointer(header, egui::PointerButton::Primary, false));
        output = frame(Vec::new());
        assert!(
            text_position(&output, hidden).is_some(),
            "{heading} stayed collapsed"
        );
    }

    frame(vec![click(&output, "Browser view options")]);
    let output = frame(Vec::new());
    let group_by_source = text_position(&output, "Group by source").unwrap();
    frame(pointer(group_by_source, egui::PointerButton::Primary, true));
    frame(pointer(
        group_by_source,
        egui::PointerButton::Primary,
        false,
    ));
    let output = frame(Vec::new());
    assert!(text_position(&output, "1 built-in · 3 plug-ins").is_some());
    assert!(text_position(&output, "Built-in (1)").is_none());
    let outside = text_position(&output, "Search devices")
        .or_else(|| text_position(&output, "Compress"))
        .unwrap();
    frame(pointer(outside, egui::PointerButton::Primary, true));
    frame(pointer(outside, egui::PointerButton::Primary, false));

    let mut choose_option = |menu: &str, option: &str| {
        let mut output = frame(Vec::new());
        if control(&output, option, accesskit::Action::Click).is_none() {
            frame(vec![click(&output, menu)]);
            output = frame(Vec::new());
        }
        frame(vec![click(&output, option)]);
        frame(Vec::new())
    };
    let output = choose_option("Plug-in view", "Show alternate formats");
    assert!(text_position(&output, "VST3 Compressor").is_some());
    assert!(text_position(&output, "VST3 · Fixture Audio").is_some());
    let output = choose_option("Plug-in view", "Group plug-ins by vendor");
    assert!(text_position(&output, "Apple").is_some());
    assert!(text_position(&output, "Unknown vendor").is_some());
    assert!(text_position(&output, "Fixture Audio").is_some());
    let output = choose_option("Plug-in filters", "Fixture Audio");
    assert!(text_position(&output, "VST3 Compressor").is_some());
    assert!(text_position(&output, "VST2 Compressor").is_none());
    let output = choose_option("Plug-in filters (active)", "Apple");
    assert!(text_position(&output, "AU Compressor").is_some());
    assert!(text_position(&output, "VST2 Compressor").is_none());
    assert!(text_position(&output, "VST3 Compressor").is_none());
    assert!(text_position(&output, "Compressor").is_some());

    choose_option("Plug-in filters (active)", "All vendors");
    let output = choose_option("Plug-in filters", "VST3");
    assert!(text_position(&output, "AU Compressor").is_none());
    assert!(text_position(&output, "VST2 Compressor").is_none());
    assert!(text_position(&output, "VST3 Compressor").is_some());
}

#[test]
fn track_inspector_keeps_manual_mute_when_undoing_a_track_rename() {
    let ctx = context();
    let mut source = ProjectSession::new(ProjectDocument::new());
    source
        .apply(
            source.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Audio fixture".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Return,
                    name: "Return fixture".into(),
                },
            ],
        )
        .unwrap();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    desktop.workspace = Some(Workspace::new(source.document().clone(), &ctx, false));
    let track = desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(0)
        .unwrap();
    let return_track = desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .track_id(1)
        .unwrap();
    desktop.dispatch(Action::SelectTrack(track), &ctx);
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    desktop_draw(&ctx, &mut desktop, vec![click(&output, "Track inspector")]);
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    assert!(text_position(&output, "Audio fixture").is_some());
    assert!(text_position(&output, "Record input").is_some());
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed fixture".into(),
            }],
        )
        .unwrap();
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    assert!(text_position(&output, "Renamed fixture").is_some());
    let mute = text_position(&output, "Mute").unwrap();
    desktop_draw(
        &ctx,
        &mut desktop,
        pointer(mute, egui::PointerButton::Primary, true),
    );
    desktop_draw(
        &ctx,
        &mut desktop,
        pointer(mute, egui::PointerButton::Primary, false),
    );
    let muted = &desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["mute"];
    assert_eq!(*muted, true);
    desktop.dispatch(Action::Undo, &ctx);
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    assert!(text_position(&output, "Audio fixture").is_some());
    let muted = &desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["mute"];
    assert_eq!(*muted, true);
    let session = &desktop.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo());
    assert!(session.can_redo());
    desktop.dispatch(Action::SelectTrack(return_track), &ctx);
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    assert!(text_position(&output, "Return fixture").is_some());
    assert!(text_position(&output, "Mute").is_some());
    assert!(text_position(&output, "Solo").is_none());
    assert!(text_position(&output, "Arm").is_none());
}

#[test]
fn f1755_builtin_type_tags_are_searchable_and_yield_to_short_names() {
    for (tab, query, name, detail) in [
        (Tab::Instruments, "Nota Aurora", "Aurora", "Wavetable synth"),
        (
            Tab::Instruments,
            "paraphonic",
            "Consort",
            "Paraphonic synth",
        ),
        (
            Tab::AudioEffects,
            "multiband dynamics",
            "Prism",
            "Multiband dynamics",
        ),
        (
            Tab::MidiEffects,
            "stacked intervals",
            "Chord",
            "Stacked intervals",
        ),
    ] {
        let ctx = context();
        let session = ProjectSession::new(ProjectDocument::new());
        let mut browser = BrowserState {
            tab,
            ..Default::default()
        };
        let mut draw = |events, width| {
            ctx.run(input(events, width), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| browser.show(ui, &session, None, 0.0));
            })
        };
        let search = text_position(&draw(vec![], 460.), "Search devices").unwrap();
        for pressed in [true, false] {
            draw(pointer(search, egui::PointerButton::Primary, pressed), 460.);
        }
        let output = draw(vec![Event::Text(query.into())], 460.);
        let short = text_position(&output, name).unwrap_or_else(|| panic!("Missing {name}"));
        let tag = text_position(&output, detail).unwrap_or_else(|| panic!("Missing {detail}"));
        assert!(tag.x > short.x && (tag.y - short.y).abs() < 3.);
        let narrow = draw(vec![], 252.);
        assert!(text_position(&narrow, name).is_some(), "{name}");
        assert!(text_position(&narrow, detail).is_none(), "{detail}");
    }
}

#[test]
fn device_favorites_and_view_options_survive_browser_restart() {
    let ctx = context();
    let settings = tempfile::tempdir().unwrap();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.settings.current.dock_sizes = serde_json::from_value(json!({"browser":420.})).unwrap();
    desktop.browser.configure(Some(settings.path().to_owned()));
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, "Stacked intervals").is_some());
    let chord = text_position(&output, "Chord").unwrap();
    frame(pointer(chord, egui::PointerButton::Secondary, true));
    frame(pointer(chord, egui::PointerButton::Secondary, false));
    let output = frame(Vec::new());
    let kind = text_position(&output, "MIDI effect").expect("the header names the kind");
    assert!(kind.y < text_position(&output, "Add to Favorites").unwrap().y);
    frame(vec![click(&output, "Add to Favorites")]);
    let output = frame(Vec::new());
    assert!(
        text_position(&output, "★ Chord").unwrap().y < text_position(&output, "Arp").unwrap().y
    );
    frame(vec![click(&output, "Shape")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, "Arp").is_none());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    frame(vec![click(&output, "Keys & physical")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, "Volt").is_none());

    let options = [
        "Show categories",
        "Show type tags",
        "Group by source",
        "Favorites first",
    ];
    for label in options {
        let mut output = frame(Vec::new());
        if text_position(&output, label).is_none() {
            frame(vec![click(&output, "Browser view options")]);
            output = frame(Vec::new());
        }
        let option = text_position(&output, label).unwrap();
        frame(pointer(option, egui::PointerButton::Primary, true));
        frame(pointer(option, egui::PointerButton::Primary, false));
    }
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    assert!(
        text_position(&output, "Arp").is_some(),
        "hidden categories must not keep filtering"
    );

    let mut session = ProjectSession::new(ProjectDocument::new());
    desktop
        .browser
        .pump_with_audition(&ctx, &mut session, None, 0.0, |_, _| {
            panic!("Browser view options must not start audition");
        })
        .unwrap();
    drop(desktop);
    let ctx = context();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.settings.current.dock_sizes = serde_json::from_value(json!({"browser":420.})).unwrap();
    desktop.browser.configure(Some(settings.path().to_owned()));
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    desktop.browser_visible = true;
    desktop.show_inspector = false;

    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    assert!(!tree.nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.starts_with("Built-in ("))
    }));
    assert!(text_position(&output, "Generate").is_none());
    assert!(text_position(&output, "Stacked intervals").is_none());
    assert!(
        text_position(&output, "Arp").unwrap().y < text_position(&output, "★ Chord").unwrap().y
    );
    frame(vec![click(&output, "Browser view options")]);
    let output = frame(Vec::new());
    let menu = output.platform_output.accesskit_update.as_ref().unwrap();
    for label in options {
        assert!(
            menu.nodes.iter().any(|(_, node)| {
                node.label() == Some(label) && node.toggled() == Some(accesskit::Toggled::False)
            }),
            "Missing unchecked {label}"
        );
    }
    let favorites = text_position(&output, "Favorites").unwrap();
    frame(pointer(favorites, egui::PointerButton::Primary, true));
    frame(pointer(favorites, egui::PointerButton::Primary, false));
    let output = frame(Vec::new());
    assert!(text_position(&output, "1 built-in · 0 plug-ins").is_some());
    assert!(text_position(&output, "★ Chord").is_some());
    assert!(text_position(&output, "Arp").is_none());
}

/// `LibraryRows.cs` 41-71 at ea4778c2: a filter opens the folders that lead to a match.
#[test]
fn f1791_a_sample_filter_keeps_the_folders_of_its_matches() {
    let ctx = context();
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let files = ["Kits/Deep/X_loop_120_C.wav", "Hits/A_hit.wav", "B_hit.wav"];
    for (file, len) in files.iter().zip([96_000, 1_000, 1_000]) {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.05; 2]; len],
        }
        .write_wav(&path)
        .unwrap();
    }
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.browser_visible = true;
    app.show_inspector = false;
    app.browser.set_pack_roots(&ctx, vec![root.clone()]);
    let limit = std::time::Instant::now() + Duration::from_secs(15);
    while files
        .iter()
        .any(|name| app.browser.index.facts(&root.join(name)).is_none())
    {
        assert!(std::time::Instant::now() < limit, "index did not complete");
        app.browser
            .pump(&ctx, &mut app.workspace.as_mut().unwrap().session, None, 0.)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut frame = |events| desktop_draw(&ctx, &mut app, events);
    let rows = |output: &egui::FullOutput| {
        let names = [
            "Kits",
            "Deep",
            "X_loop_120_C.wav",
            "Hits",
            "A_hit.wav",
            "B_hit.wav",
        ];
        names.map(|name| control(output, name, accesskit::Action::Click).is_some())
    };
    let closed = [true, false, false, true, false, true];
    frame(vec![]);
    let output = frame(vec![]);
    assert_eq!(rows(&output), closed);
    frame(vec![click(&output, "Loops")]);
    frame(vec![]);
    let output = frame(vec![]);
    assert_eq!(rows(&output), [true, true, true, false, false, false]);
    assert!(text_position(&output, "1 sample").is_some());
    let place = |name| text_position(&output, name).unwrap();
    assert!(place("Kits").x < place("Deep").x && place("Deep").y > place("Kits").y);
    // The folders are as they were once the filter is off.
    frame(vec![click(&output, "Loops")]);
    frame(vec![]);
    assert_eq!(rows(&frame(vec![])), closed);
}

#[test]
fn files_chips_and_similar_menu_filter_live_analysed_rows_without_audition() {
    let ctx = context();
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120.);
    manifest["transport"]["key"] = json!("C");
    app.workspace = Some(Workspace::new(
        ProjectDocument::new().with_manifest(manifest).unwrap(),
        &ctx,
        false,
    ));
    app.browser_visible = true;
    app.show_inspector = false;
    let files = [
        ("L_loop_120_Am.wav", 96_000),
        ("X_loop_120_C.wav", 96_000),
        ("A_hit.wav", 1_000),
        ("B_loop_80_C.wav", 144_000),
    ];
    for (file, len) in files {
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.05; 2]; len],
        }
        .write_wav(&root.join(file))
        .unwrap();
    }
    app.browser.set_pack_roots(&ctx, vec![root.clone()]);
    let limit = std::time::Instant::now() + Duration::from_secs(15);
    while files
        .iter()
        .any(|(name, _)| app.browser.index.facts(&root.join(name)).is_none())
    {
        assert!(std::time::Instant::now() < limit, "index did not complete");
        app.browser
            .pump(&ctx, &mut app.workspace.as_mut().unwrap().session, None, 0.)
            .unwrap();
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut frame = |events| desktop_draw(&ctx, &mut app, events);
    let shown = |out: &egui::FullOutput, i: usize| {
        control(out, files[i].0, accesskit::Action::Click).is_some()
    };
    let output = frame(vec![]);
    frame(vec![click(&output, "Loops")]);
    let output = frame(vec![]);
    assert!(shown(&output, 0) && shown(&output, 1) && !shown(&output, 2) && shown(&output, 3));
    frame(vec![click(&output, "BPM")]);
    let output = frame(vec![]);
    frame(vec![click(&output, "Project tempo ±5%")]);
    let output = frame(vec![]);
    assert!(shown(&output, 0) && shown(&output, 1) && !shown(&output, 3));
    frame(vec![click(&output, "Key")]);
    let output = frame(vec![]);
    // The transport shares this accessible name, but only the menu paints it.
    let key = text_position(&output, "Project key · C").expect("project key filter");
    frame(pointer(key, egui::PointerButton::Primary, true));
    frame(pointer(key, egui::PointerButton::Primary, false));
    let output = frame(vec![]);
    assert!(control(&output, "C", accesskit::Action::Click).is_some());
    assert!(shown(&output, 0) && shown(&output, 1));
    let id = control(&output, files[0].0, accesskit::Action::Click).unwrap();
    let pos = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(key, _)| *key == id)
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let pos = egui::pos2(
        (pos.x0 + pos.x1) as f32 * 0.5,
        (pos.y0 + pos.y1) as f32 * 0.5,
    );
    frame(pointer(pos, egui::PointerButton::Secondary, true));
    frame(pointer(pos, egui::PointerButton::Secondary, false));
    let output = frame(vec![]);
    frame(vec![click(&output, "Show similar sounds")]);
    let output = frame(vec![]);
    assert!(!shown(&output, 0) && shown(&output, 1) && !shown(&output, 2) && !shown(&output, 3));
    assert!(app.browser.audition.is_none());
    assert!(app.browser.pending.is_none());
    assert!(!app.dirty());
}

#[test]
fn f1748_category_chips_combine_with_search_favorites_and_tags_per_tab() {
    let ctx = context();
    let mut browser = BrowserState::default();
    let session = ProjectSession::new(ProjectDocument::new());
    let descriptors = [
        (
            PluginId::Vst3([1; 16]),
            "Soft Piano",
            true,
            "Instrument|Piano|Synth",
        ),
        (
            PluginId::Vst3([2; 16]),
            "Soft Reverb",
            false,
            "Fx / Reverb | EQ",
        ),
        (PluginId::Vst2(3), "Soft Echo", false, "RoomFx"),
        (PluginId::Vst3([4; 16]), "Soft Mystery", false, "Fx|Unknown"),
        (PluginId::AppleLowPass, "Soft Lowpass", false, "Effect"),
        (PluginId::Vst2(6), "Soft Meter", false, "Analysis"),
        (PluginId::Vst2(7), "Soft Surround", false, "SurroundFx"),
        (PluginId::Vst2(8), "Soft Spatializer", false, "Spacializer"),
    ];
    let plugins = descriptors.map(|(id, name, instrument, category)| PluginDescriptor {
        sidechain: None,
        id,
        name: name.into(),
        instrument,
        vendor: None,
        category: Some(category.into()),
        version: 1,
    });
    browser.preferences.devices = serde_json::from_value(json!({
        "favorites": [
            format!("plugin:{}", plugins[1].id),
            format!("plugin:{}", plugins[3].id)
        ],
        "tags": {
            (format!("plugin:{}", plugins[1].id)): ["space"],
            (format!("plugin:{}", plugins[2].id)): ["space"]
        },
    }))
    .unwrap();
    let mut frame = |events| {
        ctx.run(input(events, 430.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(
                    browser
                        .show_with_target(
                            ui,
                            BrowserTarget {
                                session: &session,
                                selected_track: None,
                                plugins: &plugins,
                                plugin_visibility: &Default::default(),
                                master_selected: false,
                                blocked: false,
                            },
                            0.0,
                        )
                        .is_empty()
                );
            });
        })
    };
    let mut press = |label: &str| {
        let output = frame(Vec::new());
        frame(vec![click(&output, label)]);
        frame(Vec::new())
    };
    press("Instruments");
    let output = press("External");
    assert!(text_position(&output, "External MIDI").is_some());
    assert!(text_position(&output, "Soft Piano").is_none());
    let output = press("Keys & physical");
    assert!(text_position(&output, "Soft Piano").is_some());
    assert!(text_position(&output, "Volt").is_none());
    assert!(text_position(&output, "Other").is_none());
    let output = press("Keys & physical");
    assert!(text_position(&output, "Aurora").is_some());
    press("Keys & physical");

    press("MIDI Effects");
    let output = press("Generate");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());

    press("Audio Effects");
    let output = press("Other");
    assert!(text_position(&output, "★ Soft Mystery").is_some());
    for label in [
        "Soft Echo",
        "Soft Lowpass",
        "Soft Meter",
        "Soft Surround",
        "Soft Spatializer",
    ] {
        assert!(text_position(&output, label).is_some(), "{label}");
    }
    assert!(text_position(&output, "★ Soft Reverb").is_none());
    let output = press("Reverb & delay");
    assert!(text_position(&output, "Soft Echo").is_none());
    assert!(text_position(&output, "★ Soft Reverb").is_some());
    assert!(text_position(&output, "★ Soft Mystery").is_none());
    let output = press("space");
    assert!(text_position(&output, "0 built-in · 1 plug-in").is_some());
    let output = press("Favorites");
    assert!(text_position(&output, "0 built-in · 1 plug-in").is_some());
    assert!(text_position(&output, "Soft Echo").is_none());

    let output = press("Instruments");
    assert!(text_position(&output, "No matches").is_some());
    let output = press("Favorites");
    assert!(text_position(&output, "Soft Piano").is_some());
    assert!(text_position(&output, "Volt").is_none());
    let output = press("MIDI Effects");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());
    press("Favorites");
    let output = press("Audio Effects");
    assert!(text_position(&output, "★ Soft Reverb").is_some());
    let placeholder = text_position(&output, "Search devices").unwrap();
    let count = text_position(&output, "1").unwrap();
    assert!(count.x > placeholder.x && (count.y - placeholder.y).abs() < 2.0);
    frame(pointer(placeholder, egui::PointerButton::Primary, true));
    frame(pointer(placeholder, egui::PointerButton::Primary, false));
    let output = frame(vec![Event::Text("Mystery".into())]);
    assert!(text_position(&output, "0 built-in · 0 plug-ins").is_some());
    assert!(text_position(&output, "0").is_some());
    let message = text_position(&output, "No matches").unwrap();
    assert!(message.y > placeholder.y + 200.0);
    assert!(message.x > placeholder.x + 50.0);
    let hint = "Try a different search or clear the filters.";
    assert!(text_position(&output, hint).is_none());
    assert!(output.platform_output.accesskit_update.as_ref().unwrap().nodes.iter().any(
        |(_, node)| node.value() == Some("No matches") && node.description() == Some(hint)
    ));
    frame(vec![Event::PointerMoved(message)]);
    frame(Vec::new());
    let output = frame(Vec::new());
    assert!(text_position(&output, hint).is_some());
}

#[test]
fn f1684_browser_filters_hidden_plugins_and_ignores_a_stale_insertion() {
    let ctx = context();
    let mut browser = BrowserState {
        tab: Tab::AudioEffects,
        ..Default::default()
    };
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic track".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let hidden = PluginId::Vst3([150; 16]);
    let shown = PluginId::Vst2(150);
    let catalog =
        [(hidden, "Hidden fixture"), (shown, "Shown fixture")].map(|(id, name)| PluginDescriptor {
            sidechain: None,
            id,
            instrument: false,
            name: name.into(),
            vendor: Some("Studio Fixture".into()),
            category: None,
            version: 1,
        });
    session
        .apply_manual(
            session.stamp(),
            &[Command::InsertNamedHostedPlugin {
                track,
                index: Some(0),
                plugin_id: hidden,
                name: "Existing fixture".into(),
            }],
        )
        .unwrap();

    let profile: crate::settings::Preferences = serde_json::from_value(json!({
        "plugin_visibility": { "disabled": [hidden.to_string()] }
    }))
    .unwrap();
    let mut frame = |visibility, events| {
        let mut commands = Vec::new();
        let output = ctx.run(input(events, 400.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                commands = browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &session,
                        selected_track: Some(track),
                        plugins: &catalog,
                        plugin_visibility: visibility,
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
            });
        });
        (output, commands)
    };
    let all_visible = Default::default();
    let (output, _) = frame(&all_visible, vec![]);
    let search = text_position(&output, "Search devices").unwrap();
    frame(
        &all_visible,
        pointer(search, egui::PointerButton::Primary, true),
    );
    frame(
        &all_visible,
        pointer(search, egui::PointerButton::Primary, false),
    );
    let (output, _) = frame(&all_visible, vec![Event::Text("fixture".into())]);
    assert!(text_position(&output, "Hidden fixture").is_some());
    let stale_click = click(&output, "Hidden fixture VST3 · Studio Fixture");
    let (output, commands) = frame(&profile.plugin_visibility, vec![stale_click]);
    assert!(commands.is_empty());
    assert!(text_position(&output, "Hidden fixture").is_none());
    assert!(text_position(&output, "Shown fixture").is_some());
    let (_, commands) = frame(
        &profile.plugin_visibility,
        vec![click(&output, "Shown fixture VST2 · Studio Fixture")],
    );
    assert_eq!(commands.len(), 1);

    session.apply_manual(session.stamp(), &commands).unwrap();
    let devices = &session.document().manifest()["tracks"][0]["devices"];
    assert_eq!(devices[0]["pluginId"], hidden.to_string());
    assert_eq!(devices[1]["pluginId"], shown.to_string());
    assert_eq!(devices[1]["bypassed"], true);
}

#[test]
fn f2402_patch_rows_add_with_double_click_and_drop_on_matching_chain() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let path = root.join("Fixture.notadevice");
    let source = "export default device({name:'Saved Fixture',process(l,r){return [l,r];}});";
    std::fs::write(
        &path,
        json!({
            "format":"nota.device", "formatVersion":1, "id":"cb188481-6179-457a-a53b-cd1c824961c0",
            "kind":"audioEffect", "name":"Saved Fixture", "source":source,
        })
        .to_string(),
    )
    .unwrap();
    let mut browser = BrowserState {
        tab: Tab::AudioEffects,
        ..BrowserState::default()
    };
    browser.saved_devices.configure(Some(&root)).unwrap();
    browser.saved_devices.import(&path).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Receiver".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let mut editor = crate::devices_editor::DeviceEditor::default();
    let stage = DeviceKind::Audio;
    let mut draw = |events| {
        let mut edits = Vec::new();
        let output = ctx.run(input(events, 900.0), |ctx| {
            egui::SidePanel::left("f2402 saved browser")
                .exact_width(270.0)
                .show(ctx, |ui| {
                    edits.extend(browser.show_with_target(
                        ui,
                        BrowserTarget {
                            session: &session,
                            selected_track: Some(track),
                            plugins: &[],
                            plugin_visibility: &Default::default(),
                            master_selected: false,
                            blocked: false,
                        },
                        0.0,
                    ));
                });
            egui::CentralPanel::default().show(ctx, |ui| {
                editor.show(ui, &session, Some(track), &mut edits);
            });
        });
        if let Some(request) = device_drop::Request::take(&ctx) {
            edits.extend(request.plan(&session).unwrap().commands);
        }
        (output, edits)
    };
    let (output, _) = draw(vec![]);
    let search = text_position(&output, "Search devices").unwrap();
    draw(pointer(search, egui::PointerButton::Primary, true));
    draw(pointer(search, egui::PointerButton::Primary, false));
    let (mut output, _) = draw(vec![Event::Text("Saved".into())]);
    for expected in ["0", "1"] {
        let header = text_position(&output, "Patch (1)").unwrap();
        for pressed in [true, false] {
            (output, _) = draw(pointer(header, egui::PointerButton::Primary, pressed));
        }
        assert!(
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.value() == Some(expected)
                        && node.description() == Some("Matching devices and presets")
                }),
            "Expected {expected} visible patches"
        );
    }
    let row = text_position(&output, "Saved Fixture").unwrap();
    output
        .shapes
        .retain(|shape| shape.clip_rect.left() >= 270.0);
    let destination = text_position(&output, "Audio Effects").unwrap();
    let primary = egui::PointerButton::Primary;
    assert!(draw(pointer(row, primary, true)).1.is_empty());
    assert!(draw(pointer(row, primary, false)).1.is_empty());
    assert!(draw(pointer(row, primary, true)).1.is_empty());
    let (_, double_clicked) = draw(pointer(row, primary, false));
    assert!(
        matches!(&double_clicked[..], [Command::InsertCustomDevice { source: actual, .. }] if actual == source)
    );
    assert!(draw(pointer(row, primary, true)).1.is_empty());
    assert!(draw(vec![Event::PointerMoved(destination)]).1.is_empty());
    let (_, dropped) = draw(pointer(destination, primary, false));
    assert!(
        matches!(&dropped[..], [Command::InsertCustomDevice { track: Some(target), kind, source: actual, .. }]
        if *target == track && *kind == stage && actual == source)
    );
    session.apply_manual(session.stamp(), &dropped).unwrap();
    let inserted = crate::custom_devices::Device {
        track,
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
    };
    assert_eq!(
        crate::custom_devices::Review::read(&session, inserted)
            .unwrap()
            .source,
        source
    );

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        browser.saved_devices.mock_system_trash = Some(|command| {
            let source = std::path::Path::new(command.get_args().last().unwrap());
            assert_eq!(source.parent().unwrap().file_name().unwrap(), ".trash");
            assert!(source.is_absolute());
            #[cfg(target_os = "linux")]
            {
                assert_eq!(command.get_program(), "/usr/bin/gio");
                assert_eq!(
                    command.get_args().take(2).collect::<Vec<_>>(),
                    ["trash", "--"]
                );
            }
            std::fs::rename(source, source.with_extension("mock-trash")).is_ok()
        });
    }
    let stamp = session.stamp();
    let filename = "cb188481-6179-457a-a53b-cd1c824961c0.notadevice";
    let live = root.join("scripting/devices/library").join(filename);
    let trashed = root.join("scripting/devices/library/.trash").join(filename);
    let bytes = std::fs::read(&live).unwrap();
    let mut frame = |events| {
        let output = ctx.run(input(events, 900.0), |ctx| {
            egui::SidePanel::left("f2402 saved browser")
                .exact_width(270.0)
                .show(ctx, |ui| {
                    assert!(
                        browser
                            .show_with_target(
                                ui,
                                BrowserTarget {
                                    session: &session,
                                    selected_track: Some(track),
                                    plugins: &[],
                                    plugin_visibility: &Default::default(),
                                    master_selected: false,
                                    blocked: false,
                                },
                                0.0,
                            )
                            .is_empty()
                    );
                });
        });
        assert!(!browser.pump(&ctx, &mut session, Some(track), 0.0).unwrap());
        output
    };
    let open_confirmation = |frame: &mut dyn FnMut(Vec<Event>) -> egui::FullOutput, label: &str| {
        let output = frame(vec![]);
        let row = text_position(&output, "Saved Fixture").unwrap();
        let secondary = egui::PointerButton::Secondary;
        frame(pointer(row, secondary, true));
        frame(pointer(row, secondary, false));
        let menu = frame(vec![]);
        frame(vec![click(&menu, label)]);
        frame(vec![])
    };

    let output = root.join("Saved patch.notadevice");
    std::fs::write(&output, "before").unwrap();
    for action in ["Cancel export", "Replace"] {
        crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(output.clone()));
        let modal = open_confirmation(&mut frame, "Export…");
        assert_eq!(std::fs::read(&output).unwrap(), b"before");
        frame(vec![click(&modal, action)]);
        assert_eq!(std::fs::read(&live).unwrap(), bytes);
    }
    let package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(package["source"], source);
    assert_eq!(package["id"], "cb188481-6179-457a-a53b-cd1c824961c0");

    let modal = open_confirmation(&mut frame, "Move to Trash…");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(control(&modal, "Move to System Trash", accesskit::Action::Click).is_some());
    assert_eq!(std::fs::read(&live).unwrap(), bytes);
    assert!(!trashed.exists());
    frame(vec![click(&modal, "Cancel")]);
    assert_eq!(std::fs::read(&live).unwrap(), bytes);
    assert!(!trashed.exists());

    let modal = open_confirmation(&mut frame, "Move to Trash…");
    frame(vec![click(&modal, "Move to Library Trash")]);
    assert!(!live.exists());
    assert_eq!(std::fs::read(&trashed).unwrap(), bytes);
    let output = frame(vec![]);
    assert!(text_position(&output, "Saved Fixture").is_none());

    for index in 0..512 {
        let name = format!("ab188481-6179-457a-a53b-{index:012x}.notadevice");
        std::fs::write(trashed.parent().unwrap().join(name), "invalid package").unwrap();
    }
    frame(vec![click(&output, "Browser view options")]);
    let menu = frame(vec![]);
    frame(vec![click(&menu, "Open Library Trash…")]);
    frame(vec![]);
    let trash = frame(vec![]);
    assert!(
        text_position(&trash, "No restorable devices on this page.").is_some()
            || trash
                .platform_output
                .accesskit_update
                .as_ref()
                .is_some_and(|update| {
                    update.nodes.iter().any(|(_, node)| {
                        node.value() == Some("No restorable devices on this page.")
                            || node.label() == Some("No restorable devices on this page.")
                    })
                })
    );
    frame(vec![click(&trash, "Next page")]);
    let next = frame(vec![]);
    assert!(control(&next, "First page", accesskit::Action::Click).is_some());
    frame(vec![click(&next, "Restore Saved Fixture")]);
    let output = frame(vec![]);
    assert!(text_position(&output, "Saved Fixture").is_some());
    assert_eq!(std::fs::read(&live).unwrap(), bytes);
    assert!(!trashed.exists());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mock = trashed.with_extension("mock-trash");
        let modal = open_confirmation(&mut frame, "Move to Trash…");
        assert!(!mock.exists());
        frame(vec![click(&modal, "Move to System Trash")]);
        assert!(!live.exists());
        assert!(!trashed.exists());
        assert_eq!(std::fs::read(&mock).unwrap(), bytes);
        std::fs::rename(&mock, &trashed).unwrap();
        let mut reopened = crate::custom_devices::library::Library::default();
        reopened.configure(Some(&root)).unwrap();
        let moved = reopened.trash_page(None).unwrap().next.unwrap();
        let restored = reopened
            .trash_page(Some(&moved))
            .unwrap()
            .entries
            .pop()
            .unwrap();
        reopened.restore_from_trash(&restored).unwrap();
        assert_eq!(std::fs::read(&live).unwrap(), bytes);
    }
    assert_eq!(session.stamp(), stamp);

    let live_dir = live.parent().unwrap();
    for index in 0..513 {
        let name = format!("ab188481-6179-457a-a53b-{index:012x}.notadevice");
        std::fs::write(live_dir.join(name), "invalid package").unwrap();
    }
    let verify_copy = |output: egui::FullOutput| {
        assert!(matches!(
            output.platform_output.commands.as_slice(),
            [egui::OutputCommand::CopyText(path)] if path == live_dir.to_str().unwrap()
        ));
    };
    let ctx = context();
    let mut cold = BrowserState {
        tab: Tab::AudioEffects,
        ..BrowserState::default()
    };
    cold.configure(Some(root.clone()));
    let mut draw = |browser: &mut BrowserState, events| {
        let output = ctx.run(input(events, 900.0), |ctx| {
            egui::SidePanel::left("f2402 cold saved browser")
                .exact_width(270.0)
                .show(ctx, |ui| {
                    browser.show_with_target(
                        ui,
                        BrowserTarget {
                            session: &session,
                            selected_track: Some(track),
                            plugins: &[],
                            plugin_visibility: &Default::default(),
                            master_selected: false,
                            blocked: false,
                        },
                        0.0,
                    );
                });
        });
        assert!(!browser.pump(&ctx, &mut session, Some(track), 0.0).unwrap());
        output
    };
    let mut frame = |events| draw(&mut cold, events);
    let output = frame(vec![]);
    assert!(output.platform_output.commands.is_empty());
    verify_copy(frame(vec![click(&output, "Copy library folder path")]));
    let output = frame(vec![]);
    let search = text_position(&output, "Search devices").unwrap();
    frame(pointer(search, egui::PointerButton::Primary, true));
    frame(pointer(search, egui::PointerButton::Primary, false));
    let output = frame(vec![Event::Text("Saved".into())]);
    assert!(text_position(&output, "Saved Fixture").is_none());
    frame(vec![click(&output, "Next library page")]);
    let output = frame(vec![]);
    assert!(control(&output, "First library page", accesskit::Action::Click).is_some());
    assert!(text_position(&output, "Saved Fixture").is_some());
    let modal = open_confirmation(&mut frame, "Move to Trash…");
    frame(vec![click(&modal, "Move to Library Trash")]);
    assert!(!live.exists());
    assert_eq!(std::fs::read(&trashed).unwrap(), bytes);
    let output = frame(vec![]);
    assert!(text_position(&output, "Saved Fixture").is_none());
    verify_copy(frame(vec![click(&output, "Copy library folder path")]));

    let mut malformed_only = BrowserState {
        tab: Tab::AudioEffects,
        ..BrowserState::default()
    };
    malformed_only.configure(Some(root));
    let first = draw(&mut malformed_only, vec![]);
    assert!(first.platform_output.commands.is_empty());
    verify_copy(draw(
        &mut malformed_only,
        vec![click(&first, "Copy library folder path")],
    ));
    assert!(malformed_only.saved_devices.entries().is_empty());
    let trash = malformed_only.saved_devices.trash_page(None).unwrap();
    let entry = malformed_only
        .saved_devices
        .trash_page(Some(trash.next.as_deref().unwrap()))
        .unwrap()
        .entries
        .pop()
        .unwrap();
    assert!(
        malformed_only
            .saved_devices
            .restore_from_trash(&entry)
            .unwrap_err()
            .contains("512")
    );
    assert_eq!(std::fs::read(&trashed).unwrap(), bytes);
    assert_eq!(
        std::fs::read_dir(live_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .path()
                .extension()
                .is_some_and(|ext| ext == "notadevice"))
            .count(),
        513
    );
    assert_eq!(session.stamp(), stamp);
}

/// MainWindow.Browser.cs:43-79 and DeviceInsertService.cs:437-478: a saved effect goes where
/// a built-in one goes, also with no track selected.
#[test]
fn f2402_a_double_clicked_patch_effect_goes_to_the_master_or_finds_a_track() {
    const AUDIO: &str = "export default device({name:'Saved',process(l,r){return [l,r];}});";
    const MIDI: &str = "export default device({name:'Saved',kind:'midi',onNote(n){send(n);}});";
    let primary = egui::PointerButton::Primary;
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    for (index, (kind, source)) in [("audioEffect", AUDIO), ("midiEffect", MIDI)]
        .into_iter()
        .enumerate()
    {
        let audio = index == 0;
        let root = root.join(kind);
        let path = root.join("Fixture.notadevice");
        std::fs::create_dir(&root).unwrap();
        let package = json!({
            "format":"nota.device", "formatVersion":1, "id":"cb188481-6179-457a-a53b-cd1c824961c0",
            "kind":kind, "name":"Saved Fixture", "source":source,
        });
        std::fs::write(&path, package.to_string()).unwrap();
        // The Master, the instrument track that was added last, and an empty project.
        for case in 0..3 {
            let ctx = context();
            ctx.style_mut(|style| style.animation_time = 0.0);
            let mut browser = BrowserState {
                tab: if audio {
                    Tab::AudioEffects
                } else {
                    Tab::MidiEffects
                },
                ..BrowserState::default()
            };
            browser.saved_devices.configure(Some(&root)).unwrap();
            if browser.saved_devices.entries().is_empty() {
                browser.saved_devices.import(&path).unwrap();
            }
            let tracks = if case == 1 {
                json!([{"type":1,"instrument":{"kind":0}}])
            } else {
                json!([])
            };
            let document = ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
                .unwrap();
            let mut session = ProjectSession::new(document);
            if let Some(track) = session.track_id(0) {
                browser.remember_instrument_track(session.stamp(), track);
            }
            let mut draw = |events| {
                ctx.run(input(events, 450.0), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let target = BrowserTarget {
                            session: &session,
                            selected_track: None,
                            plugins: &[],
                            plugin_visibility: &Default::default(),
                            master_selected: case == 0,
                            blocked: false,
                        };
                        assert!(browser.show_with_target(ui, target, 0.0).is_empty());
                    });
                })
            };
            let output = draw(Vec::new());
            let search = text_position(&output, "Search devices").unwrap();
            draw(pointer(search, primary, true));
            draw(pointer(search, primary, false));
            let output = draw(vec![Event::Text("Saved Fix".into())]);
            let row = text_position(&output, "Saved Fixture").unwrap();
            for _ in 0..2 {
                draw(pointer(row, primary, true));
                draw(pointer(row, primary, false));
            }
            let request = device_drop::Request::take(&ctx);
            if !audio && case != 1 {
                // MIDI effects need an instrument track.
                assert!(request.is_none());
                continue;
            }
            let plan = request.unwrap().plan(&session).unwrap();
            assert!(plan.confirmation.is_none() && plan.added.is_none());
            session.apply_manual(plan.stamp, &plan.commands).unwrap();
            let after = session.document().manifest();
            let (devices, field, custom) = match (case, audio) {
                (0, _) => (&after["master"]["devices"], "builtinKind", 28),
                (_, true) => (&after["tracks"][0]["devices"], "builtinKind", 28),
                (_, false) => (&after["tracks"][0]["midiEffects"], "kind", 7),
            };
            assert_eq!(devices.as_array().unwrap().len(), 1);
            assert_eq!(devices[0][field], custom);
            assert!(devices[0]["state"].is_string());
            assert_eq!(plan.created_track.is_some(), case == 2);
            if case == 2 {
                assert_eq!(after["tracks"][0]["type"], 0);
            }
            session.undo(session.stamp()).unwrap();
            assert!(!session.can_undo());
        }
    }
}

#[test]
fn f1814_saved_patch_replacement_rechecks_package_and_is_undoable() {
    let ctx = context();
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path().canonicalize().unwrap();
    let path = root.join("Fixture.notadevice");
    let id = "cb188481-6179-457a-a53b-cd1c824961c0";
    let source = "export default device({kind:'instrument', voice:{process(){return [0,0];}}});";
    std::fs::write(
        &path,
        json!({
            "format":"nota.device", "formatVersion":1, "id":id,
            "kind":"instrument", "name":"Saved Fixture", "source":source,
        })
        .to_string(),
    )
    .unwrap();
    let mut browser = BrowserState {
        tab: Tab::Instruments,
        ..Default::default()
    };
    browser.saved_devices.configure(Some(&root)).unwrap();
    browser.saved_devices.import(&path).unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[
            {"type":1,"name":"Edited","instrument":{"kind":6,"params":[0.25]},
             "devices":[{"builtinKind":0}],
             "automation":[{"target":3,"deviceIndex":-1,"paramIndex":0,
                 "points":[{"beat":2,"value":0.5}]}],
             "midiClips":[{"startBeat":2.0,"lengthBeats":3.0,"notes":[]}]}
        ]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let mut draw = |events| {
        ctx.run(input(events, 450.0), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let edits = browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session: &session,
                        selected_track: Some(track),
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.0,
                );
                assert!(edits.is_empty());
            });
        })
    };
    let output = draw(Vec::new());
    let search = text_position(&output, "Search devices").unwrap();
    draw(pointer(search, egui::PointerButton::Primary, true));
    draw(pointer(search, egui::PointerButton::Primary, false));
    let output = draw(vec![Event::Text("Saved Fix".into())]);
    let row = text_position(&output, "Saved Fixture").unwrap();
    for _ in 0..2 {
        draw(pointer(row, egui::PointerButton::Primary, true));
        draw(pointer(row, egui::PointerButton::Primary, false));
    }
    let request = device_drop::Request::take(&ctx).unwrap();
    let plan = request.plan(&session).unwrap();
    assert_eq!(
        plan.confirmation,
        Some("Replace the current instrument and clear its incompatible routing or automation?")
    );
    assert_eq!(session.document().manifest(), &before);

    let installed = root
        .join("scripting/devices/library")
        .join(format!("{id}.notadevice"));
    let original = std::fs::read(&installed).unwrap();
    std::fs::write(&installed, b"{}").unwrap();
    assert!(request.plan(&session).is_err());
    assert_eq!(session.document().manifest(), &before);
    std::fs::write(installed, original).unwrap();

    let plan = request.plan(&session).unwrap();
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    let after = session.document().manifest();
    let mut expected_track = before["tracks"][0].clone();
    expected_track["instrument"] = after["tracks"][0]["instrument"].clone();
    expected_track["automation"] = json!([]);
    assert_eq!(after["tracks"], json!([expected_track]));
    assert_eq!(after["tracks"][0]["instrument"]["kind"], 20);
    let stage = DeviceKind::Instrument;
    let device = crate::custom_devices::Device {
        track,
        id: session.device_id(track, stage, 0).unwrap(),
        stage,
    };
    assert_eq!(
        crate::custom_devices::Review::read(&session, device)
            .unwrap()
            .source,
        source
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[path = "device_drop_tests.rs"]
mod device_drop_tests;
