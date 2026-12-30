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

        // The lanes of the turned grid are 73 high beside the mixer rows, after heads of 44, so the
        // empty space starts lower (SessionView.Axis.cs:58, 65-73, 81).
        let empty = match orientation {
            SessionGridOrientation::Down => Pos2::new(1060.0, 440.0),
            SessionGridOrientation::Across => Pos2::new(1060.0, 590.0),
        };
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

#[test]
fn f1760_mosaic_folder_search_applies_the_matching_program_in_one_edit() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    app.browser.tab = Tab::Instruments;
    let before = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let frame = |app: &mut Desktop, events| {
        let mut raw = input(events, 600.);
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(600., 6000.)));
        let session = &app.workspace.as_ref().unwrap().session;
        ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let edits = app.browser.show_with_target(
                    ui,
                    BrowserTarget {
                        session,
                        selected_track: None,
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    },
                    0.,
                );
                assert!(edits.is_empty());
            });
        })
    };
    let initial = frame(&mut app, vec![]);
    let expanded = frame(&mut app, vec![click(&initial, "Expand Mosaic presets")]);
    let position = |frame: &egui::FullOutput, name: &str| {
        let top = text_position(frame, "Mosaic").expect("Mosaic device row").y;
        if name == "Mosaic" {
            return top;
        }
        frame
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                egui::Shape::Text(text)
                    if text.galley.text() == name
                        && text.visual_bounding_rect().center().y > top =>
                {
                    Some(text.visual_bounding_rect().center().y)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {name} under Mosaic"))
    };
    let order = ["Init", "Keys", "Mallets & Plucks", "Pads"].map(|name| position(&expanded, name));
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    let field = text_position(&expanded, "Search devices").unwrap();
    frame(&mut app, pointer(field, egui::PointerButton::Primary, true));
    frame(
        &mut app,
        pointer(field, egui::PointerButton::Primary, false),
    );
    let search = |app: &mut Desktop, query: &str| {
        frame(
            app,
            vec![
                Event::Key {
                    key: egui::Key::A,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
                Event::Text(query.into()),
            ],
        )
    };
    for (folder, leaves) in [
        (
            "ＫＥＹＳ",
            &[
                "Felt Piano",
                "Felt Piano Soft",
                "Felt Piano Bright",
                "Music Box",
            ][..],
        ),
        (
            "Mallets & Plucks",
            &["Glass Mallets", "Nylon Guitar", "Brass Pluck", "Brass Lead"][..],
        ),
        ("Pads", &["Warm Pad", "Warm Pad Filtered"][..]),
    ] {
        let matches = search(&mut app, folder);
        let mut y = position(&matches, "Mosaic");
        for leaf in leaves {
            let next = position(&matches, leaf);
            assert!(next > y, "{folder} / {leaf}: {next} vs {y}");
            y = next;
        }
    }
    let found = search(&mut app, "Warm Pad Filtered");
    assert!(position(&found, "Mosaic") < position(&found, "Pads"));
    assert!(text_position(&found, "Warm Pad").is_none());
    frame(&mut app, vec![click(&found, "Warm Pad Filtered")]);
    let request = take_mosaic_request(&ctx);
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        &before
    );
    app.dispatch(Action::BrowserDeviceDrop(request, false), &ctx);
    let session = &mut app.workspace.as_mut().unwrap().session;
    let track = session.track_id(0).unwrap();
    let loaded = session.document().manifest().clone();
    assert_eq!(loaded["tracks"][0]["instrument"]["kind"], 17);
    let tag = ndms_session::preset::state(session, track, DeviceKind::Instrument, 0).sanitized();
    assert_eq!(tag.id, "mosaic/Warm Pad Filtered");
    assert!(!tag.modified);
    let summary = session.mosaic_layout(track).unwrap();
    assert_eq!(summary.zones.len(), 5);
    let samples = loaded["tracks"][0]["instrument"]["mosaicSamples"]
        .as_array()
        .unwrap();
    assert_eq!(samples.len(), 5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &loaded);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Pad.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    assert_eq!(reopened.mosaic_layout(track).unwrap(), summary);
    assert_eq!(
        ndms_session::preset::state(&reopened, track, DeviceKind::Instrument, 0)
            .sanitized()
            .id,
        tag.id
    );
    for asset in reopened.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"]
        .as_array()
        .unwrap()
    {
        let file = reopened
            .document()
            .resolve_sample(asset["sample"].as_str().unwrap())
            .unwrap();
        assert!(file.starts_with(&path) && file.is_file());
    }

    let first = &reopened.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"][0];
    let file = reopened
        .document()
        .resolve_sample(first["sample"].as_str().unwrap())
        .unwrap();
    let backup = temp.path().join("held.wav");
    std::fs::rename(&file, &backup).unwrap();
    let missing = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = missing.track_id(0).unwrap();
    assert_eq!(missing.mosaic_layout(track).unwrap(), summary);
    assert!(matches!(
        missing.command_snapshot().mosaic_zone_sample(track, 0),
        Err(ndms_session::SessionError::Instrument(
            ndms_instruments::InstrumentError::Asset(ndms_project::ProjectError::MissingSample(_))
        ))
    ));
    assert!(
        missing
            .command_snapshot()
            .mosaic_zone_sample(track, 1)
            .unwrap()
            .is_some()
    );
    std::fs::rename(backup, file).unwrap();
    let mut restored = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = restored.track_id(0).unwrap();
    assert!(
        restored
            .command_snapshot()
            .mosaic_zone_sample(track, 0)
            .unwrap()
            .is_some()
    );
    let init = ndms_session::preset::browser_factory_catalog()
        .find(|row| row.id == "mosaic/Init")
        .unwrap();
    device_drop::Source::Factory(init).queue(
        &ctx,
        restored.stamp(),
        device_drop::Target::track(track),
    );
    let request = take_mosaic_request(&ctx);
    let plan = request.plan(&restored).unwrap();
    assert!(plan.confirmation.is_some());
    let original = restored.document().manifest().clone();
    restored.apply_manual(plan.stamp, &plan.commands).unwrap();
    assert!(request.plan(&restored).is_err());
    assert_eq!(restored.mosaic_layout(track).unwrap(), summary);
    assert_eq!(
        ndms_session::preset::state(&restored, track, DeviceKind::Instrument, 0).id,
        "mosaic/Init"
    );
    restored.undo(restored.stamp()).unwrap();
    assert_eq!(restored.document().manifest(), &original);
}

fn take_mosaic_request(ctx: &egui::Context) -> device_drop::Request {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Some(request) = device_drop::Request::take(ctx) {
            break request;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "factory preset never became ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn f1760_mosaic_drop_adds_a_playable_rack_chain_and_keeps_the_rack() {
    let ctx = context();
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply_manual(
            session.stamp(),
            &[Command::CreateInstrumentTrack { kind: 3 }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let before = session.rack_state(rack).unwrap();
    let preset = ndms_session::preset::browser_factory_catalog()
        .find(|row| row.id == "mosaic/Music Box")
        .unwrap();
    device_drop::Source::Factory(preset).queue(
        &ctx,
        session.stamp(),
        device_drop::Target::track(track),
    );
    let plan = take_mosaic_request(&ctx).plan(&session).unwrap();
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    let chain = before.chains.len();
    assert_eq!(
        session.rack_state(rack).unwrap().chains[chain]
            .instrument
            .kind,
        17
    );
    let layout = session.rack_mosaic_layout_at(rack, None, chain).unwrap();
    assert!(!layout.zones.is_empty());
    assert!(
        session
            .command_snapshot()
            .rack_mosaic_zone_sample(rack, chain, 0)
            .unwrap()
            .is_some()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.rack_mosaic_layout_at(rack, None, chain).unwrap(),
        layout
    );
}

#[test]
#[ignore = "synthesizes and reopens the samples of all ten Mosaic browser programs"]
fn f1760_all_mosaic_browser_programs_keep_parameters_and_samples_on_disk() {
    let ctx = context();
    let mut checked = 0;
    for row in ndms_session::preset::browser_factory_catalog().filter(|row| {
        row.kind == DeviceKind::Instrument && row.builtin_kind == 17 && row.name() != "Init"
    }) {
        let expected = ndms_session::factory_mosaic_presets()
            .iter()
            .find(|program| program.name == row.name())
            .unwrap();
        let zones = expected.program().unwrap().samples.len();
        assert_eq!(row.category, expected.folder);
        let mut session = ProjectSession::new(ProjectDocument::new());
        let before = session.document().manifest().clone();
        device_drop::Source::Factory(row).queue(
            &ctx,
            session.stamp(),
            device_drop::Target::NewTrack {
                beat: 0.,
                after: None,
            },
        );
        let plan = take_mosaic_request(&ctx).plan(&session).unwrap();
        session.apply_manual(plan.stamp, &plan.commands).unwrap();
        let applied = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &applied);
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Synthetic.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let loaded = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = loaded.track_id(0).unwrap();
        let state = ndms_session::preset::state(&loaded, track, row.kind, 0).sanitized();
        assert_eq!(state.id, row.id);
        assert!(!state.modified);
        let document = loaded.document();
        let device = &document.manifest()["tracks"][0]["instrument"];
        let program = saved_mosaic_program(document);
        let name = program
            .lines()
            .find_map(|line| line.strip_prefix("name "))
            .unwrap();
        assert_eq!(name.replace("%20", " "), row.name());
        let actual = ndms_instruments::read_parameter_values(document, device).unwrap();
        assert_eq!(actual.len(), 34);
        for ((id, value), saved) in expected.parameters().into_iter().zip(actual) {
            assert!(
                (value - saved).abs() < 1e-6,
                "{} / {id}: {value} vs {saved}",
                row.name()
            );
        }
        assert_eq!(loaded.mosaic_layout(track).unwrap().zones.len(), zones);
        let snapshot = loaded.command_snapshot();
        for zone in 0..zones {
            assert!(
                snapshot.mosaic_zone_sample(track, zone).unwrap().is_some(),
                "{} / {zone}",
                row.name()
            );
        }
        eprintln!("{} - {zones} zones", row.name());
        checked += 1;
    }
    assert_eq!(checked, 10);
}

fn saved_mosaic_program(document: &ProjectDocument) -> String {
    let reference = document.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    let bytes = std::fs::read(document.resolve_bundle_file(reference).unwrap()).unwrap();
    ndms_instruments::mosaic_program_text(Some(&bytes))
        .unwrap()
        .to_owned()
}

#[test]
fn f1760_existing_user_program_name_survives_init_undo_redo_and_save() {
    let ctx = context();
    let original = "mosaic 1\nname My%20Custom%20Piano\nsource factory felt-piano\nfile bundleSample:0\ngroup\nzone f=0 root=60\n";
    let state = ndms_instruments::with_mosaic_program(None, original).unwrap();
    let (doc, state) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let audio = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.01, -0.01]; 128],
        }),
        2,
    )
    .unwrap();
    let manifest = json!({"formatVersion":39, "tracks":[{
        "type":1, "name":"My track", "instrument":{
            "kind":17,"state":state,"mosaicSamples":[{"sample":audio.path()}]
        }
    }]});
    let doc = doc
        .with_prepared_audio_asset(audio)
        .unwrap()
        .with_manifest(manifest)
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("Prior.nota");
    ndms_storage::save_as(&doc, &old).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&old).unwrap());
    assert_eq!(saved_mosaic_program(session.document()), original);
    let track = session.track_id(0).unwrap();
    let init = ndms_session::preset::browser_factory_catalog()
        .find(|row| row.id == "mosaic/Init")
        .unwrap();
    device_drop::Source::Factory(init).queue(
        &ctx,
        session.stamp(),
        device_drop::Target::track(track),
    );
    let plan = take_mosaic_request(&ctx).plan(&session).unwrap();
    session.apply_manual(plan.stamp, &plan.commands).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(saved_mosaic_program(session.document()), original);
    session.redo(session.stamp()).unwrap();
    let new = temp.path().join("Saved.nota");
    ndms_storage::save_as(session.document(), &new).unwrap();
    let reopened = ProjectDocument::open(&new).unwrap();
    assert_eq!(saved_mosaic_program(&reopened), original);
    assert_eq!(reopened.manifest()["tracks"][0]["name"], "My track");
    assert_eq!(
        saved_mosaic_program(&ProjectDocument::open(&old).unwrap()),
        original
    );
}
