// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

#[test]
fn factory_preset_folders_follow_the_device_and_reveal_search_hits() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Factory browser".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let mut browser = BrowserState::default();
    let mut frame = |events| {
        let mut raw = input(events, 520.0);
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(520.0, 1850.0)));
        let mut edits = Vec::new();
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                edits = browser.show_with_target(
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
        assert!(edits.is_empty());
        if let Some(request) = device_drop::Request::take(&ctx) {
            let plan = request.plan(&session).unwrap();
            assert!(plan.confirmation.is_none());
            session.apply_manual(plan.stamp, &plan.commands).unwrap();
        }
        output
    };

    let mut output = frame(Vec::new());
    output = frame(vec![click(&output, "Audio Effects")]);
    assert!(text_position(&output, "Tone Shaping").is_none());
    output = frame(vec![click(&output, "Expand EQ-8 presets")]);
    let init = text_position(&output, "Init").unwrap();
    let first = text_position(&output, "Tone Shaping").unwrap();
    let second = text_position(&output, "Mix & Bus").unwrap();
    assert!(init.y < first.y && first.y < second.y);
    output = frame(Vec::new());
    output = frame(vec![click(&output, "Collapse EQ-8 presets")]);
    assert!(text_position(&output, "Tone Shaping").is_none());

    let field = text_position(&output, "Search devices").unwrap();
    frame(pointer(field, egui::PointerButton::Primary, true));
    frame(pointer(field, egui::PointerButton::Primary, false));
    output = frame(vec![Event::Text("ＭＡＳＴＥＲＩＮＧ".into())]);
    let compressor = text_position(&output, "Compressor").unwrap();
    let compression = text_position(&output, "Master Leveler").unwrap();
    let eq = text_position(&output, "EQ-8").unwrap();
    let tilt = text_position(&output, "Master Tilt").unwrap();
    assert!(compressor.y < compression.y && compression.y < eq.y && eq.y < tilt.y);
    assert!(text_position(&output, "Tone Shaping").is_none());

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
    let narrowed = || Event::Text("Master Tilt".into());
    output = frame(vec![select_all.clone(), narrowed()]);
    assert!(text_position(&output, "3").is_some());
    assert!(text_position(&output, "1 built-in · 0 plug-ins").is_some());
    assert!(text_position(&output, "Mastering").is_some());
    assert!(text_position(&output, "Mono Low End").is_none());
    output = frame(vec![click(&output, "Master Tilt")]);

    let field = text_position(&output, "Master Tilt").unwrap();
    frame(pointer(field, egui::PointerButton::Primary, true));
    frame(pointer(field, egui::PointerButton::Primary, false));
    let output = frame(vec![
        select_all,
        Event::Key {
            key: egui::Key::Backspace,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    assert!(text_position(&output, "Search devices").is_some());
    assert!(text_position(&output, "Tone Shaping").is_none());

    assert_eq!(session.stamp().revision, stamp.revision + 1);
    let state = ndms_session::preset::state(&session, track, DeviceKind::Audio, 0);
    assert_eq!(state.id, "eq/Master Tilt");
    assert_eq!(state.name, "Master Tilt");
    assert!(!state.modified);
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before);
}

#[test]
fn factory_kits_in_browser_create_the_listed_instrument_and_replace_an_existing_kit() {
    use ndms_instruments::factory_kits::factory_kits;

    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut browser = BrowserState {
        tab: Tab::Instruments,
        ..Default::default()
    };
    let frame = |browser: &mut BrowserState, session: &ProjectSession, selected_track, events| {
        let mut raw = input(events, 520.0);
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(520.0, 1850.0)));
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let edits = browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session,
                        selected_track,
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
    let mut selected = None;
    for (device, kit) in [("Rhythm", "Kompakt"), ("Drum Rack", "Volta")] {
        let initial = frame(&mut browser, &session, selected, vec![]);
        let label = format!("Expand {device} presets");
        let expanded = frame(
            &mut browser,
            &session,
            selected,
            vec![click(&initial, &label)],
        );
        assert_eq!(factory_kits().len(), 25);
        for kit in factory_kits() {
            assert!(
                text_position(&expanded, &kit.name).is_some(),
                "missing {} under {device}",
                kit.name
            );
        }
        let stamp = session.stamp();
        let target = expanded
            .platform_output
            .accesskit_update
            .as_ref()
            .and_then(|update| {
                update.nodes.iter().find(|(_, node)| {
                    node.label() == Some(kit) && node.description() == Some(device)
                })
            })
            .map(|(id, _)| *id)
            .expect("kit under the requested instrument");
        frame(
            &mut browser,
            &session,
            selected,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            })],
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !browser.pump(&ctx, &mut session, selected, 0.0).unwrap() {
            assert!(
                std::time::Instant::now() < deadline,
                "factory kit did not commit"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let track = browser.take_factory_kit_track().unwrap();
        assert_eq!(session.track_id(0), Some(track));
        assert!(session.track_id(1).is_none());
        let row = &session.document().manifest()["tracks"][0];
        assert_eq!(row["midiClips"].as_array().unwrap().len(), 1);
        assert_eq!(row["midiClips"][0]["lengthBeats"], 4.0);
        assert_eq!(row["instrument"]["kind"], 12);
        assert_eq!(
            session
                .rhythm_state(track)
                .unwrap()
                .factory_kit_id
                .as_deref(),
            Some(kit.to_lowercase().as_str())
        );
        let open = frame(&mut browser, &session, Some(track), vec![]);
        let label = format!("Collapse {device} presets");
        frame(
            &mut browser,
            &session,
            Some(track),
            vec![click(&open, &label)],
        );
        selected = Some(track);
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session
            .rhythm_state(selected.unwrap())
            .unwrap()
            .factory_kit_id
            .as_deref(),
        Some("kompakt")
    );
    session.undo(session.stamp()).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn factory_kits_drag_from_browser_to_existing_and_new_tracks() {
    use crate::{View, settings::SessionGridOrientation};

    let center = |output: &egui::FullOutput, name: &str, description: Option<&str>, max_x: f64| {
        let bounds = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.label() == Some(name)
                    && description.is_none_or(|description| node.description() == Some(description))
                    && node.supports_action(egui::accesskit::Action::Click)
            })
            .filter_map(|(_, node)| node.bounds())
            .find(|bounds| bounds.x1 <= max_x)
            .unwrap_or_else(|| panic!("missing drag control {name:?}"));
        Pos2::new(
            (bounds.x0 + bounds.x1) as f32 * 0.5,
            (bounds.y0 + bounds.y1) as f32 * 0.5,
        )
    };

    for (view, orientation) in [
        (View::Arrangement, SessionGridOrientation::Down),
        (View::Session, SessionGridOrientation::Down),
        (View::Session, SessionGridOrientation::Across),
    ] {
        let ctx = context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.show_inspector = false;
        desktop.show_mixer = false;
        desktop.view = view;
        desktop.settings.current.session_grid = orientation;
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type":1,"name":"Kit target","instrument":{"kind":12}}]
            }))
            .unwrap();
        desktop.workspace = Some(Workspace::new(doc, &ctx, false));
        desktop.browser.tab = Tab::Instruments;

        let output = desktop_draw(&ctx, &mut desktop, Vec::new());
        let search = text_position(&output, "Search devices").unwrap();
        let primary = egui::PointerButton::Primary;
        desktop_draw(&ctx, &mut desktop, pointer(search, primary, true));
        desktop_draw(&ctx, &mut desktop, pointer(search, primary, false));
        let output = desktop_draw(&ctx, &mut desktop, vec![Event::Text("Kompakt".into())]);
        let target = center(
            &output,
            if view == View::Arrangement {
                "Kit target arrangement lane"
            } else {
                "Edit slot on Kit target in scene 1"
            },
            None,
            f64::INFINITY,
        );
        let start_drag = |app: &mut Desktop, to: Pos2| {
            app.devices_detail_visible = false;
            let output = desktop_draw(&ctx, app, Vec::new());
            let source = center(&output, "Kompakt", Some("Drum Rack"), 300.0);
            desktop_draw(&ctx, app, pointer(source, primary, true));
            desktop_draw(&ctx, app, vec![Event::PointerMoved(to)]);
            assert!(
                egui::DragAndDrop::has_payload_of_type::<
                    crate::devices_editor::factory_kits::BrowserKit,
                >(&ctx),
                "missing drag payload for {view:?} from {source:?} to {to:?}"
            );
        };
        let finish = |app: &mut Desktop, to, expected| {
            desktop_draw(&ctx, app, pointer(to, primary, false));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while app.workspace.as_ref().unwrap().session.stamp().revision < expected {
                app.poll_panels(&ctx);
                assert!(
                    std::time::Instant::now() < deadline,
                    "kit drop did not commit for {view:?} at {to:?}"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let track = desktop
            .workspace
            .as_ref()
            .unwrap()
            .session
            .track_id(0)
            .unwrap();
        let original = desktop.workspace.as_ref().unwrap().session.stamp().revision;

        start_drag(&mut desktop, target);
        finish(&mut desktop, target, original + 1);
        let session = &desktop.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, original + 1);
        assert_eq!(
            session
                .rhythm_state(track)
                .unwrap()
                .factory_kit_id
                .as_deref(),
            Some("kompakt")
        );
        assert!(session.track_id(1).is_none());

        let empty = Pos2::new(1060.0, 440.0);
        start_drag(&mut desktop, empty);
        finish(&mut desktop, empty, original + 2);
        let session = &desktop.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp().revision, original + 2);
        assert_eq!(
            session.document().manifest()["tracks"][1]["instrument"]["kind"],
            4
        );

        start_drag(&mut desktop, empty);
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        session
            .apply_manual(session.stamp(), &[Command::SetTempo { bpm: 131.0 }])
            .unwrap();
        let changed = session.stamp();
        desktop_draw(&ctx, &mut desktop, pointer(empty, primary, false));
        desktop.poll_panels(&ctx);
        let workspace = desktop.workspace.as_mut().unwrap();
        let session = &mut workspace.session;
        assert_eq!(session.stamp(), changed);
        assert!(session.track_id(2).is_none());
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert!(session.track_id(1).is_none());
        session.undo(session.stamp()).unwrap();
        assert!(
            session
                .rhythm_state(track)
                .unwrap()
                .factory_kit_id
                .is_none()
        );
    }
}
