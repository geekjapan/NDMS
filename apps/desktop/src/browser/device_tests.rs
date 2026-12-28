// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Event, Pos2, Rect, accesskit, vec2};
use ndms_plugins::{PluginDescriptor, PluginId};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

#[path = "device_preview_tests.rs"]
mod device_preview_tests;
#[path = "factory_preset_tests.rs"]
mod factory_preset_tests;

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
    frame(vec![click(&output, "Dynamics")]);
    let output = frame(Vec::new());
    let compressor = text_position(&output, "Compressor").unwrap();
    frame(pointer(compressor, egui::PointerButton::Primary, true));
    frame(pointer(compressor, egui::PointerButton::Primary, false));
    let output = frame(Vec::new());
    let prism = text_position(&output, "Prism").unwrap();
    frame(pointer(prism, egui::PointerButton::Primary, true));
    frame(pointer(prism, egui::PointerButton::Primary, false));
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    let arp = text_position(&output, "Arp").unwrap();
    frame(pointer(arp, egui::PointerButton::Primary, true));
    frame(pointer(arp, egui::PointerButton::Primary, false));
    let output = frame(Vec::new());
    frame(vec![click(&output, "Instruments")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, "7").is_some());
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
    let query = text_position(&output, "Ｎｏｔａ aurora").unwrap();
    frame(pointer(query, egui::PointerButton::Primary, true));
    frame(pointer(query, egui::PointerButton::Primary, false));
    let all = egui::Modifiers {
        command: true,
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        ..Default::default()
    };
    let output = frame(vec![
        Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: all,
        },
        Event::Text("volt".into()),
    ]);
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

    let output = frame(vec![select_all, Event::Text("volt".into())]);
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
    let volt = text_position(&output, "Volt").unwrap();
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
}

#[test]
fn instrument_double_click_creates_one_track_without_replacing_edited_instruments() {
    for (selected, second_click_alt, frame_alt, blocked, new_track) in [
        (Some(0), false, false, false, true),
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
                {"type":1,"name":"Empty","instrument":{"kind":-2}}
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
            (output, edits)
        };
        let (output, _) = draw(Vec::new());
        let aurora = text_position(&output, "Aurora").unwrap();
        let consort = text_position(&output, "Consort").unwrap();
        let mut click_row = |pos, released_with_alt| {
            assert!(
                draw(pointer(pos, egui::PointerButton::Primary, true))
                    .1
                    .is_empty()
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

        assert!(click_row(aurora, false).is_empty());
        assert!(click_row(consort, !second_click_alt).is_empty());
        let edits = click_row(consort, second_click_alt);
        assert!(click_row(consort, false).is_empty());
        if blocked {
            assert!(edits.is_empty());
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
            assert!(draw(vec![enter(true)]).1.is_empty());
            assert!(draw(vec![enter(false)]).1.is_empty());
            activations.push((draw(vec![click(&output, "Consort")]).1, false));
        }
        for (edits, new_track) in activations {
            assert_eq!(edits.len(), 1);
            session.apply_manual(session.stamp(), &edits).unwrap();
            let rows = session.document().manifest()["tracks"].as_array().unwrap();
            assert_eq!(rows[0], before["tracks"][0]);
            if new_track {
                assert_eq!(rows[1], before["tracks"][1]);
                assert_eq!(rows.len(), 3);
                assert_eq!(rows[2]["instrument"]["kind"], 15);
            } else {
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[1]["instrument"]["kind"], 15);
            }
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
        }
    }
}

#[test]
fn device_index_shows_only_eligible_plugin_formats_and_uses_bypassed_insert() {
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
            id: PluginId::Vst3([42; 16]),
            name: "Synth Fixture".into(),
            instrument: true,
            vendor: Some("A manufacturer name too wide for the compact browser".into()),
            category: None,
            version: 1,
        },
        PluginDescriptor {
            id: PluginId::Vst2(42),
            name: "Unsupported Synth".into(),
            instrument: true,
            vendor: None,
            category: None,
            version: 1,
        },
        PluginDescriptor {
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
    assert!(text_position(&output, "0 built-in · 1 plug-in").is_some());
    assert!(text_position(&output, "Synth Fixture").is_some());
    assert!(text_position(&output, "Unsupported Synth").is_none());
    assert!(text_position(&output, "Effect Fixture").is_none());
    assert!(text_position(&output, "VST3").is_some());
    frame(vec![click(&output, "Synth Fixture")]);
    assert_eq!(commands.len(), 1);
    session.apply_manual(session.stamp(), &commands).unwrap();
    let instrument = &session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument["pluginId"], plugins[0].id.to_string());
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
            id: PluginId::Vst3([44; 16]),
            name: "VST3 Compressor".into(),
            instrument: false,
            vendor: Some("Fixture Audio".into()),
            category: None,
            version: 1,
        },
        PluginDescriptor {
            id: PluginId::Vst2(45),
            name: "VST2 Compressor".into(),
            instrument: false,
            vendor: None,
            category: None,
            version: 1,
        },
        PluginDescriptor {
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

    frame(vec![click(&output, "Device view options")]);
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
fn track_inspector_edits_the_devices_target_and_reads_back_undo() {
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
    assert_eq!(*muted, false);
    desktop.dispatch(Action::SelectTrack(return_track), &ctx);
    let output = desktop_draw(&ctx, &mut desktop, Vec::new());
    assert!(text_position(&output, "Return fixture").is_some());
    assert!(text_position(&output, "Mute").is_some());
    assert!(text_position(&output, "Solo").is_none());
    assert!(text_position(&output, "Arm").is_none());
}

#[test]
fn device_favorites_and_view_options_survive_browser_restart() {
    let ctx = context();
    let settings = tempfile::tempdir().unwrap();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser.configure(Some(settings.path().to_owned()));
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    let mut frame = |events| desktop_draw(&ctx, &mut desktop, events);
    let output = frame(Vec::new());
    frame(vec![click(&output, "MIDI Effects")]);
    let output = frame(Vec::new());
    assert!(text_position(&output, "MIDI effect").is_some());
    let chord = text_position(&output, "Chord").unwrap();
    frame(pointer(chord, egui::PointerButton::Secondary, true));
    frame(pointer(chord, egui::PointerButton::Secondary, false));
    let output = frame(Vec::new());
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
            frame(vec![click(&output, "Device view options")]);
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
    assert!(text_position(&output, "MIDI effect").is_none());
    assert!(
        text_position(&output, "Arp").unwrap().y < text_position(&output, "★ Chord").unwrap().y
    );
    frame(vec![click(&output, "Device view options")]);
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
    frame(vec![click(&output, "Project key · C")]);
    let output = frame(vec![]);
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
fn device_category_chips_combine_with_search_favorites_and_tags_per_tab() {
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
    ];
    let plugins = descriptors.map(|(id, name, instrument, category)| PluginDescriptor {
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
    assert!(text_position(&output, "Soft Echo").is_none());
    let output = press("Reverb & delay");
    assert!(text_position(&output, "Soft Echo").is_some());
    assert!(text_position(&output, "★ Soft Reverb").is_some());
    assert!(text_position(&output, "★ Soft Mystery").is_none());
    let output = press("space");
    assert!(text_position(&output, "0 built-in · 2 plug-ins").is_some());
    let output = press("Favorites");
    assert!(text_position(&output, "0 built-in · 1 plug-in").is_some());
    assert!(text_position(&output, "Soft Echo").is_none());

    let output = press("Instruments");
    assert!(text_position(&output, "Soft Piano").is_some());
    assert!(text_position(&output, "Volt").is_none());
    let output = press("MIDI Effects");
    assert!(text_position(&output, "Arp").is_some());
    assert!(text_position(&output, "Scale").is_none());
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
        (output, edits)
    };
    let (output, _) = draw(vec![]);
    let search = text_position(&output, "Search devices").unwrap();
    draw(pointer(search, egui::PointerButton::Primary, true));
    draw(pointer(search, egui::PointerButton::Primary, false));
    let (mut output, _) = draw(vec![Event::Text("Saved".into())]);
    assert!(text_position(&output, "Patch (1)").is_some());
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
}

#[path = "device_drop_tests.rs"]
mod device_drop_tests;
