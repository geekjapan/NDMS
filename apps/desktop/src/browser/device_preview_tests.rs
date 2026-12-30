// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn key_click(ctx: &Context, desktop: &mut Desktop, label: &str) -> egui::FullOutput {
    let output = desktop_draw(ctx, desktop, vec![]);
    desktop_draw(ctx, desktop, vec![click(&output, label)])
}

fn search_devices(ctx: &Context, desktop: &mut Desktop, query: &str) -> egui::FullOutput {
    let output = desktop_draw(ctx, desktop, vec![]);
    let search = text_position(&output, "Search devices").unwrap();
    desktop_draw(
        ctx,
        desktop,
        pointer(search, egui::PointerButton::Primary, true),
    );
    desktop_draw(
        ctx,
        desktop,
        pointer(search, egui::PointerButton::Primary, false),
    );
    desktop_draw(ctx, desktop, vec![Event::Text(query.into())])
}

fn prepared_audio(ctx: &Context, desktop: &mut Desktop) -> Vec<[f32; 2]> {
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    let mut audio = None;
    let changed = desktop
        .browser
        .pump_with_audition(ctx, session, None, 0.0, |audition, _| {
            audition.wait_until_prepared();
            audio = audition.render_prepared()?;
            Ok(true)
        })
        .unwrap();
    assert!(!changed);
    assert!(
        audio.is_some(),
        "preview did not render (notice {:?})",
        desktop.browser.notice
    );
    let frames = audio.unwrap().frames;
    assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
    assert!(frames.iter().flatten().any(|sample| sample.abs() > 0.001));
    frames
}

#[test]
fn built_in_and_factory_play_buttons_preview_without_editing_and_can_be_stopped() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.show_inspector = false;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Song".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(session.stamp(), &[Command::SetVolume { track, value: 0.5 }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let manifest = session.document().manifest().clone();
    let track_selection = desktop.workspace.as_ref().unwrap().selected_track();
    assert_eq!(track_selection, None);
    desktop.playback.beat = 7.5;

    key_click(&ctx, &mut desktop, "Audio Effects");
    search_devices(&ctx, &mut desktop, "Master Tilt");

    key_click(&ctx, &mut desktop, "Preview EQ-8");
    let dry = prepared_audio(&ctx, &mut desktop);
    key_click(&ctx, &mut desktop, "Preview Master Tilt");
    let preset = prepared_audio(&ctx, &mut desktop);
    assert!(
        dry.iter()
            .zip(preset)
            .any(|(base, preset)| (base[0] - preset[0]).abs() > 0.001),
        "the factory row should render with its own filter settings"
    );

    let output = desktop_draw(&ctx, &mut desktop, vec![]);
    desktop_draw(
        &ctx,
        &mut desktop,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target: control(&output, "Stop preview", accesskit::Action::Focus).unwrap(),
            data: None,
        })],
    );
    assert!(crate::workspace_ui::project_control_focused(&ctx));
    let _ = ctx.run(
        input(
            vec![Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            1200.0,
        ),
        |ctx| {
            let mut actions = Vec::new();
            desktop.shortcuts(ctx, &mut actions);
            desktop.draw(ctx, &mut actions);
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, Action::PlayStop))
            );
        },
    );
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    assert!(
        !desktop
            .browser
            .pump_with_audition(&ctx, session, None, 0.0, |_, _| panic!(
                "stopped preview pumped"
            ))
            .unwrap()
    );
    let output = desktop_draw(&ctx, &mut desktop, vec![]);
    assert!(control(&output, "Stop preview", accesskit::Action::Click).is_none());

    key_click(&ctx, &mut desktop, "Preview EQ-8");
    key_click(&ctx, &mut desktop, "MIDI Effects");
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    assert!(
        !desktop
            .browser
            .pump_with_audition(&ctx, session, None, 0.0, |_, _| panic!(
                "inactive device tab pumped"
            ))
            .unwrap()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(*session.document().manifest(), manifest);
    assert!(session.can_undo() && session.can_redo());
    assert_eq!(
        desktop.workspace.as_ref().unwrap().selected_track(),
        track_selection
    );
    assert!(!desktop.playback.playing);
    assert_eq!(desktop.playback.beat, 7.5);
}

#[test]
fn browser_auditions_sampler_and_its_factory_patch_without_touching_history() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(session.stamp(), &[Command::SetVolume { track, value: 0.5 }])
        .unwrap();
    session.undo(session.stamp()).unwrap();
    let stamp = session.stamp();
    let manifest = session.document().manifest().clone();

    key_click(&ctx, &mut desktop, "Instruments");
    search_devices(&ctx, &mut desktop, "Octave Up");
    key_click(&ctx, &mut desktop, "Preview Sampler");
    let defaults = prepared_audio(&ctx, &mut desktop);
    key_click(&ctx, &mut desktop, "Preview Octave Up");
    let octave_up = prepared_audio(&ctx, &mut desktop);
    assert!(
        defaults
            .iter()
            .zip(octave_up)
            .any(|(original, shifted)| (original[0] - shifted[0]).abs() > 0.01)
    );

    let session = &desktop.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(session.can_undo() && session.can_redo());
}

#[test]
fn entering_a_modal_or_switching_projects_retires_pending_device_audio() {
    let ctx = context();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    key_click(&ctx, &mut desktop, "MIDI Effects");

    key_click(&ctx, &mut desktop, "Preview Arp");
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    desktop.browser.pump(&ctx, session, None, 0.0).unwrap();
    assert!(desktop.browser.audition.is_some());
    desktop.modal = Some(crate::Modal::Recovery);
    desktop.poll_panels(&ctx);
    desktop.modal = None;
    assert!(desktop.browser.audition.is_none());
    desktop.poll_panels(&ctx);
    assert!(desktop.browser.audition.is_none());

    key_click(&ctx, &mut desktop, "Preview Arp");
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    desktop.browser.pump(&ctx, session, None, 0.0).unwrap();
    assert!(desktop.browser.audition.is_some());
    // Replace the session without the normal Desktop reset to exercise the generation guard.
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    desktop.browser.pump(&ctx, session, None, 0.0).unwrap();
    assert!(desktop.browser.audition.is_none());

    key_click(&ctx, &mut desktop, "Preview Arp");
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    desktop.browser.pump(&ctx, session, None, 0.0).unwrap();
    assert!(desktop.browser.audition.is_none());
    assert!(!desktop.playback.playing);
}

#[test]
fn frozen_factory_previews_play_without_editing_the_song_or_history() {
    for label in ["Stone Hold", "Tape Hold"] {
        let ctx = context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.show_inspector = false;
        desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.5 }])
            .unwrap();
        session.undo(session.stamp()).unwrap();
        let stamp = session.stamp();
        let manifest = session.document().manifest().clone();

        key_click(&ctx, &mut desktop, "Audio Effects");
        search_devices(&ctx, &mut desktop, label);
        key_click(&ctx, &mut desktop, &format!("Preview {label}"));
        prepared_audio(&ctx, &mut desktop);

        let session = &desktop.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
        assert!(session.can_undo() && session.can_redo());
    }
}

#[test]
fn hold_drone_factory_preview_plays_and_releases_within_the_existing_budget() {
    let ctx = context();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let session = &desktop.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let manifest = session.document().manifest().clone();

    key_click(&ctx, &mut desktop, "MIDI Effects");
    search_devices(&ctx, &mut desktop, "Hold Drone");
    key_click(&ctx, &mut desktop, "Preview Hold Drone");
    let pcm = prepared_audio(&ctx, &mut desktop);
    // Two bars and two seconds of tail (PresetAudition.cs 325, 351).
    assert_eq!(pcm.len(), 288_000);
    assert!(
        pcm[240_000..264_000]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 0.001)
    );
    assert_eq!(pcm.last(), Some(&[0.0; 2]));
    let session = &desktop.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo() && !session.can_redo());
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn device_preview_respects_a_silent_output_and_leaves_the_song_clock_stopped() {
    let ctx = context();
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let workspace = desktop.workspace.as_mut().unwrap();
    desktop
        .playback
        .prepare_test_output(&ctx, &workspace.session, None)
        .unwrap();
    for _ in 0..600 {
        if desktop.playback.studio_ready(&workspace.session) {
            break;
        }
        desktop.playback.wait_for_prepared_graph();
        desktop.playback.tick(
            &ctx,
            &mut workspace.session,
            &workspace.song.tempo,
            0.0,
            Default::default(),
            |launch| desktop.scripts.launched(&ctx, launch),
        );
        assert_eq!(desktop.playback.error, None);
    }
    assert!(
        desktop.playback.studio_ready(&workspace.session),
        "software-only output did not start"
    );
    assert!(!desktop.playback.browser_preview_output_available());
    desktop.playback.beat = 7.5;

    key_click(&ctx, &mut desktop, "MIDI Effects");
    key_click(&ctx, &mut desktop, "Preview Arp");
    desktop.poll_panels(&ctx);
    for _ in 0..8 {
        if let Some(audition) = &mut desktop.browser.audition {
            audition.wait_until_prepared();
        } else {
            break;
        }
        desktop.poll_panels(&ctx);
    }
    assert!(
        desktop.browser.audition.is_none(),
        "preview did not report silent output"
    );
    assert!(
        matches!(&desktop.browser.notice, Some(Err(error)) if error.contains("Connect an audio output"))
    );
    assert!(!desktop.playback.playing);
    assert_eq!(desktop.playback.beat, 7.5);
}

#[test]
fn browser_auditions_drum_rack_and_rhythm_kit_without_inserting_a_track() {
    let mut rendered = Vec::new();
    for device in ["Drum Rack", "Rhythm"] {
        let ctx = context();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
        key_click(&ctx, &mut desktop, "Instruments");
        key_click(&ctx, &mut desktop, &format!("Expand {device} presets"));
        key_click(&ctx, &mut desktop, &format!("Preview Kompakt · {device}"));
        let frames = prepared_audio(&ctx, &mut desktop);
        assert!(
            frames[48_000..]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        );
        let session = &desktop.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert!(session.track_id(0).is_none());
        assert!(!session.can_undo());
        rendered.push(frames);
    }
    assert!(
        rendered[0]
            .iter()
            .zip(&rendered[1])
            .any(|(rack, rhythm)| { (rack[0] - rhythm[0]).abs() > 0.005 })
    );
}

#[test]
fn browser_preview_auto_off_keeps_a_focused_selection_silent_and_prefetches_one_row() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    let generation = desktop
        .workspace
        .as_ref()
        .unwrap()
        .session
        .stamp()
        .generation;
    key_click(&ctx, &mut desktop, "Instruments");
    let output = desktop_draw(&ctx, &mut desktop, vec![]);
    let target = control(&output, "Aurora", accesskit::Action::Focus).unwrap();
    desktop_draw(
        &ctx,
        &mut desktop,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target,
            data: None,
        })],
    );
    let browser = &mut desktop.browser;
    assert!(browser.audition.is_none());
    let next = browser
        .preset_preview
        .next
        .clone()
        .expect("next visible preview");
    // The worker renders the selected row and then its neighbor. The last pass keeps the neighbor.
    for _ in 0..3 {
        browser
            .preset_preview
            .warm(&ctx, browser.audition.as_ref(), generation);
        browser.preset_preview.wait_for_warm();
    }
    assert!(
        browser.preset_preview.cached(&next, generation).is_some(),
        "neighbor did not render"
    );
    assert!(browser.audition.is_none());
    let output = desktop_draw(&ctx, &mut desktop, vec![]);
    let auto = control(&output, "Auto preview", accesskit::Action::Click).unwrap();
    desktop_draw(
        &ctx,
        &mut desktop,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target: auto,
            data: None,
        })],
    );
    desktop_draw(
        &ctx,
        &mut desktop,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target,
            data: None,
        })],
    );
    desktop_draw(
        &ctx,
        &mut desktop,
        vec![Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let session = &mut desktop.workspace.as_mut().unwrap().session;
    let instant = desktop
        .browser
        .pump_with_audition(&ctx, session, None, 0.0, |audition, _| {
            assert!(
                audition.plan == next,
                "expected {}, heard {}",
                next.preview.name,
                audition.plan.preview.name
            );
            assert!(
                audition.render_prepared()?.is_some(),
                "the next row was already prepared"
            );
            Ok(true)
        })
        .unwrap();
    assert!(!instant);
    assert!(desktop.browser.audition.is_some());
    assert!(session.track_id(0).is_none());
}

// Mosaic synthesizes its multisample before the preview renders.

/// Finds the row and Play button called `name` in the list under `device`.
fn preset_under(
    output: &egui::FullOutput,
    device: &str,
    name: &str,
) -> (accesskit::NodeId, accesskit::NodeId) {
    let nodes = &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let top = |node: &accesskit::Node| node.bounds().map(|bounds| bounds.y0);
    let headers: Vec<_> = nodes
        .iter()
        .filter_map(|(_, node)| {
            let title = node.label()?.strip_prefix("Collapse ")?;
            Some((top(node)?, title.strip_suffix(" presets")?))
        })
        .collect();
    let find = |label: &str| {
        let found: Vec<_> = nodes
            .iter()
            .filter(|(_, node)| {
                node.label() == Some(label)
                    && node.supports_action(accesskit::Action::Click)
                    && top(node).is_some_and(|y| {
                        headers
                            .iter()
                            .filter(|(header, _)| *header < y)
                            .max_by(|a, b| a.0.total_cmp(&b.0))
                            .is_some_and(|(_, title)| *title == device)
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(found.len(), 1, "{label} under {device}");
        found[0]
    };
    (find(name), find(&format!("Preview {name}")))
}

/// Renders a catalog preset by ID without the browser's rows or preview cache.
fn catalog_audio(ctx: &Context, id: &str) -> Vec<[f32; 2]> {
    let preset = ndms_session::preset::browser_factory_catalog()
        .find(|preset| preset.id == id)
        .unwrap();
    let preview = audition::rows::Item::Factory(preset).preview(&[]).unwrap();
    let plan = audition::Plan::new(preview, audition::Demo::Auto, None);
    let worker = audition::Worker::new().unwrap();
    let mut task = Audition::prepare(&worker, ctx, plan, 0);
    task.wait_until_prepared();
    let audio = task.render_prepared().unwrap();
    audio
        .unwrap_or_else(|| panic!("{id} did not render"))
        .frames
}

#[test]
fn same_name_factory_rows_show_the_device_that_produced_the_preview() {
    let ctx = context();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut desktop = Desktop::empty(None, Vec::new());
    desktop.browser_visible = true;
    desktop.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
    key_click(&ctx, &mut desktop, "Instruments");
    search_devices(&ctx, &mut desktop, "Warm Pad");
    let list = desktop_draw(&ctx, &mut desktop, vec![]);
    let devices = ["Aurora", "Mosaic", "Pentad"];
    let expected = ["aurora", "mosaic", "pentad"]
        .map(|device| catalog_audio(&ctx, &format!("{device}/Warm Pad")));
    assert!(expected[0] != expected[1] && expected[1] != expected[2] && expected[0] != expected[2]);

    // Return to a row both while its preview is cached and after two others replaced it.
    for index in [0, 1, 0, 2, 1, 0] {
        let device = devices[index];
        let (row, play) = preset_under(&list, device, "Warm Pad");
        desktop_draw(
            &ctx,
            &mut desktop,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target: play,
                data: None,
            })],
        );
        let shown = |output: &egui::FullOutput| {
            let update = output.platform_output.accesskit_update.as_ref().unwrap();
            assert_eq!(update.focus, row, "{device} is not the selected row");
            devices.map(|name| text_position(output, &format!("{name} · Warm Pad")).is_some())
        };
        let only_this = devices.map(|name| name == device);
        desktop_draw(&ctx, &mut desktop, vec![]);
        let pending = desktop_draw(&ctx, &mut desktop, vec![]);
        assert_eq!(shown(&pending), only_this, "pending {device}");
        // The tail follows each sound, so the time comes from the rendered PCM.
        let hundredths = expected[index].len() / 480;
        assert!((400..=850).contains(&hundredths), "{device}: {hundredths}");
        let timed = format!("pad chord · {}.{:02} s", hundredths / 100, hundredths % 100);
        assert!(
            text_position(&pending, "pad chord").is_some()
                || text_position(&pending, &timed).is_some()
        );
        let pcm = prepared_audio(&ctx, &mut desktop);
        assert!(pcm == expected[index], "{device} played another sound");
        desktop_draw(&ctx, &mut desktop, vec![]);
        let ready = desktop_draw(&ctx, &mut desktop, vec![]);
        assert_eq!(shown(&ready), only_this, "ready {device}");
        assert!(text_position(&ready, &timed).is_some());
    }
    let session = &desktop.workspace.as_ref().unwrap().session;
    assert!(!session.can_undo() && session.track_id(0).is_none());
}

fn editable_target(ctx: &Context, tab: Tab) -> Desktop {
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.browser_visible = true;
    app.show_inspector = false;
    app.browser.tab = tab;
    app.workspace = Some(Workspace::new(ProjectDocument::new(), ctx, false));
    let session = &mut app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Target".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetVolume { track, value: 0.25 }],
        )
        .unwrap();
    session.undo(session.stamp()).unwrap();
    session.mark_saved();
    app.workspace.as_mut().unwrap().refresh();
    app.dispatch(Action::SelectTrack(track), ctx);
    app.playback.beat = 7.5;
    app
}

fn row_click(ctx: &Context, app: &mut Desktop, pos: Pos2, alt: bool) {
    desktop_draw(ctx, app, pointer(pos, egui::PointerButton::Primary, true));
    desktop_draw(
        ctx,
        app,
        vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers {
                alt,
                ..Default::default()
            },
        }],
    );
}

fn press_key(ctx: &Context, app: &mut Desktop, key: egui::Key) {
    for pressed in [true, false] {
        desktop_draw(
            ctx,
            app,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
}

fn assert_stopped(ctx: &Context, app: &mut Desktop) {
    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.selected_track();
    assert!(
        !app.browser
            .pump_with_audition(ctx, &mut workspace.session, track, 0.0, |_, _| {
                panic!("unexpected preview")
            })
            .unwrap()
    );
    assert!(!app.playback.playing);
    assert_eq!(app.playback.beat, 7.5);
}

#[test]
fn f1817_selecting_an_editable_row_keeps_the_song_clean_until_double_click() {
    for (tab, query, label, array, field, kind) in [
        (
            Tab::AudioEffects,
            "Master Til",
            "EQ-8",
            "devices",
            "builtinKind",
            0,
        ),
        (
            Tab::AudioEffects,
            "Master Til",
            "Master Tilt",
            "devices",
            "builtinKind",
            0,
        ),
        (Tab::MidiEffects, "Ar", "Arp", "midiEffects", "kind", 0),
    ] {
        let ctx = context();
        let mut app = editable_target(&ctx, tab);
        app.browser.preferences.preset_preview.auto = true;
        search_devices(&ctx, &mut app, query);
        let output = desktop_draw(&ctx, &mut app, vec![]);
        let pos = text_position(&output, label).unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        let track = session.track_id(0).unwrap();
        row_click(&ctx, &mut app, pos, false);
        assert_eq!(
            app.workspace.as_ref().unwrap().session.stamp(),
            stamp,
            "{label}"
        );
        prepared_audio(&ctx, &mut app);
        let workspace = app.workspace.as_ref().unwrap();
        let session = &workspace.session;
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(workspace.selected_track(), Some(track));
        assert!(!session.is_dirty() && session.can_undo() && session.can_redo());
        row_click(&ctx, &mut app, pos, false);
        assert_stopped(&ctx, &mut app);
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1, "{label}");
        let after = session.document().manifest().clone();
        let added = &after["tracks"][0][array];
        assert_eq!(added.as_array().unwrap().len(), 1);
        assert_eq!(added[0][field], kind);
        if label == "Master Tilt" {
            assert_eq!(
                ndms_session::preset::state(session, track, ndms_session::DeviceKind::Audio, 0).id,
                "eq/Master Tilt"
            );
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn f1817_space_after_pointer_selection_only_toggles_the_preview() {
    for (tab, query, label) in [
        (Tab::Instruments, "Auror", "Aurora"),
        (Tab::AudioEffects, "Master Til", "Master Tilt"),
        (Tab::MidiEffects, "Ar", "Arp"),
        (Tab::Instruments, "Kompak", "Kompakt"),
    ] {
        let ctx = context();
        let mut app = editable_target(&ctx, tab);
        let output = search_devices(&ctx, &mut app, query);
        let pos = text_position(&output, label).unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        row_click(&ctx, &mut app, pos, false);
        assert_stopped(&ctx, &mut app);
        assert_eq!(
            app.workspace.as_ref().unwrap().session.stamp(),
            stamp,
            "{label}"
        );
        press_key(&ctx, &mut app, egui::Key::Space);
        prepared_audio(&ctx, &mut app);
        press_key(&ctx, &mut app, egui::Key::Space);
        assert_stopped(&ctx, &mut app);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.is_dirty() && session.can_undo() && session.can_redo());
    }
}

#[test]
fn f1814_rhythm_activation_loads_the_preview_kit_in_one_undo_step() {
    let mut reference = ProjectSession::new(ProjectDocument::new());
    reference
        .prepare_factory_kit(
            reference.stamp(),
            ndms_session::FactoryKitDestination::NewRhythm,
        )
        .unwrap()
        .prepare("kompakt", || false)
        .unwrap()
        .commit(&mut reference)
        .unwrap();
    let expected = reference
        .rhythm_state(reference.track_id(0).unwrap())
        .unwrap();
    let voice_pcm = |doc: &ProjectDocument, index: usize, voice| {
        ndms_instruments::render_rhythm_voice(doc, &doc.manifest()["tracks"][index], voice, 0.8)
            .unwrap()
            .frames
    };
    for alt in [false, true] {
        let ctx = context();
        let mut app = editable_target(&ctx, Tab::Instruments);
        let session = &mut app.workspace.as_mut().unwrap().session;
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::ReplaceBuiltinInstrument { track, kind: 6 },
                    Command::CreateMidiClip {
                        track,
                        start_beat: 3.,
                        length_beats: 2.,
                    },
                    Command::InsertDevice {
                        track,
                        kind: ndms_session::DeviceKind::Audio,
                        builtin_kind: 1,
                        index: 0,
                    },
                ],
            )
            .unwrap();
        session.mark_saved();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        app.workspace.as_mut().unwrap().refresh();
        app.browser.preferences.preset_preview.auto = true;
        let output = search_devices(&ctx, &mut app, "Rhyth");
        let pos = text_position(&output, "Rhythm").unwrap();
        row_click(&ctx, &mut app, pos, false);
        let preview = prepared_audio(&ctx, &mut app);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        row_click(&ctx, &mut app, pos, alt);
        assert_stopped(&ctx, &mut app);
        device_drop::Request::wait_until_ready(&ctx);
        for _ in 0..4 {
            if app.workspace.as_ref().unwrap().session.stamp() != stamp {
                break;
            }
            let output = desktop_draw(&ctx, &mut app, vec![]);
            if control(&output, "Replace", accesskit::Action::Click).is_some() {
                assert!(!alt);
                assert_eq!(
                    app.workspace
                        .as_ref()
                        .unwrap()
                        .session
                        .document()
                        .manifest(),
                    &before
                );
                desktop_draw(&ctx, &mut app, vec![click(&output, "Replace")]);
            }
        }
        assert_ne!(
            app.workspace.as_ref().unwrap().session.stamp(),
            stamp,
            "Rhythm did not load: {:?}",
            app.notice.as_ref().map(|n| &n.message)
        );
        let workspace = app.workspace.as_mut().unwrap();
        let index = usize::from(alt);
        let selected = workspace.selected_track().unwrap();
        let session = &mut workspace.session;
        assert_eq!(session.track_id(index), Some(selected));
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = session.document().manifest().clone();
        let row = &after["tracks"][index];
        if alt {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert_eq!(row["midiClips"][0]["lengthBeats"], 4.);
        } else {
            assert!(session.track_id(1).is_none());
            assert_eq!(row["midiClips"], before["tracks"][0]["midiClips"]);
            assert_eq!(row["devices"], before["tracks"][0]["devices"]);
        }
        let state = session.rhythm_state(selected).unwrap();
        assert_eq!(state.factory_kit_id.as_deref(), Some("kompakt"));
        assert_eq!(state.sample_sources, [true; 8]);
        assert_eq!(state, expected);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.is_dirty());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let folder = tempfile::tempdir().unwrap();
        let saved = folder.path().join("Kit.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        for voice in 0..8 {
            let pcm = voice_pcm(reference.document(), 0, voice);
            assert!(pcm.iter().flatten().any(|sample| sample.abs() > 0.001));
            assert!(voice_pcm(&reopened, index, voice) == pcm, "voice {voice}");
        }
        key_click(&ctx, &mut app, "Preview Kompakt · Rhythm");
        assert!(prepared_audio(&ctx, &mut app) == preview);
    }
}

#[cfg(target_os = "linux")]
#[path = "tests/preview_monitor.rs"]
mod preview_monitor;

#[test]
fn f1817_confirming_a_factory_or_saved_patch_adds_a_sound_without_erasing_the_current_one() {
    use ndms_session::{DeviceKind, preset};
    for (tab, label, stage, kind, enter) in [
        (
            Tab::Instruments,
            "Shimmer Arp",
            DeviceKind::Instrument,
            5,
            false,
        ),
        (Tab::Presets, "User sound", DeviceKind::Instrument, 6, true),
        (Tab::Presets, "User effect", DeviceKind::Audio, 0, false),
    ] {
        let ctx = context();
        let mut app = editable_target(&ctx, tab);
        let session = &mut app.workspace.as_mut().unwrap().session;
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[
                    Command::ReplaceBuiltinInstrument { track, kind: 6 },
                    Command::InsertDevice {
                        track,
                        kind: DeviceKind::Audio,
                        builtin_kind: 0,
                        index: 0,
                    },
                ],
            )
            .unwrap();
        session.mark_saved();
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        if tab == Tab::Presets {
            let (_, mut params) = preset::capture(session, track, stage, 0).unwrap();
            params[0] = 0.25;
            app.browser.preferences.presets.push(
                serde_json::from_value(json!({
                    "name":label, "family":format!("{stage:?}"), "kind":kind, "params":params
                }))
                .unwrap(),
            );
        }
        app.workspace.as_mut().unwrap().refresh();
        app.browser.preferences.preset_preview.auto = true;
        if tab == Tab::Instruments {
            search_devices(&ctx, &mut app, "Shimmer Ar");
        }
        let frame = desktop_draw(&ctx, &mut app, vec![]);
        let pos = text_position(&frame, label).unwrap();
        row_click(&ctx, &mut app, pos, false);
        prepared_audio(&ctx, &mut app);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert!(!session.is_dirty());
        assert_eq!(session.document().manifest(), &before);
        if enter {
            press_key(&ctx, &mut app, egui::Key::Enter);
        } else {
            row_click(&ctx, &mut app, pos, false);
        }
        assert_stopped(&ctx, &mut app);
        let workspace = app.workspace.as_mut().unwrap();
        let session = &workspace.session;
        assert_eq!(session.stamp().revision, stamp.revision + 1, "{label}");
        let after = session.document().manifest().clone();
        let (destination, index) = if stage == DeviceKind::Instrument {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert_eq!(after["tracks"][1]["instrument"]["kind"], kind);
            let new_track = session.track_id(1).unwrap();
            assert_eq!(workspace.selected_track(), Some(new_track));
            (new_track, 0)
        } else {
            assert_eq!(
                after["tracks"][0]["devices"][0],
                before["tracks"][0]["devices"][0]
            );
            (track, 1)
        };
        assert_eq!(
            preset::state(session, destination, stage, index).name,
            label
        );
        let session = &mut workspace.session;
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn f1817_dragging_a_preset_stops_its_preview_before_the_drop() {
    let ctx = context();
    let mut app = editable_target(&ctx, Tab::AudioEffects);
    app.browser.preferences.preset_preview.auto = true;
    let output = search_devices(&ctx, &mut app, "Master Til");
    let pos = text_position(&output, "Master Tilt").unwrap();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    row_click(&ctx, &mut app, pos, false);
    prepared_audio(&ctx, &mut app);
    desktop_draw(
        &ctx,
        &mut app,
        pointer(pos, egui::PointerButton::Primary, true),
    );
    desktop_draw(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(pos + egui::vec2(30., 0.))],
    );
    assert!(egui::DragAndDrop::has_any_payload(&ctx));
    assert_stopped(&ctx, &mut app);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f1817_holding_space_does_not_retrigger_or_stop_the_preview() {
    let ctx = context();
    let mut app = editable_target(&ctx, Tab::AudioEffects);
    let output = search_devices(&ctx, &mut app, "Master Til");
    let pos = text_position(&output, "Master Tilt").unwrap();
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    row_click(&ctx, &mut app, pos, false);
    let space = |pressed, repeat| Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed,
        repeat,
        modifiers: egui::Modifiers::NONE,
    };
    desktop_draw(&ctx, &mut app, vec![space(true, false)]);
    prepared_audio(&ctx, &mut app);
    desktop_draw(&ctx, &mut app, vec![space(true, true)]);
    assert!(
        !app.browser
            .requests
            .iter()
            .any(|request| matches!(request, Request::DeviceAudition(..) | Request::StopAudition))
    );
    desktop_draw(&ctx, &mut app, vec![space(false, false)]);
    press_key(&ctx, &mut app, egui::Key::Space);
    assert_stopped(&ctx, &mut app);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

fn activate_device(ctx: &Context, app: &mut Desktop, tab: Tab, label: &str) {
    app.browser.tab = tab;
    // Keep the query distinct from the result label when locating the button.
    let query = match label {
        "EQ-8" => "Master Til",
        "Aurora" => "Auror",
        "Arp" => "Ar",
        "Fixture" => "Fixt",
        _ => unreachable!(),
    };
    // The box keeps its text between device tabs.
    app.browser.devices.query.clear();
    search_devices(ctx, app, query);
    let frame = desktop_draw(ctx, app, vec![]);
    let pos = text_position(&frame, label).unwrap_or_else(|| panic!("missing {label}"));
    row_click(ctx, app, pos, false);
    row_click(ctx, app, pos, false);
}

#[test]
fn fx_without_selection_creates_only_an_audio_track_in_one_edit() {
    let ctx = context();
    let mut app = editable_target(&ctx, Tab::MidiEffects);
    let ws = app.workspace.as_mut().unwrap();
    ws.arrangement.selection = None;
    let before = ws.session.document().manifest().clone();
    let stamp = ws.session.stamp();
    activate_device(&ctx, &mut app, Tab::MidiEffects, "Arp");
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    activate_device(&ctx, &mut app, Tab::AudioEffects, "EQ-8");
    let ws = app.workspace.as_mut().unwrap();
    assert_eq!(ws.session.stamp().revision, stamp.revision + 1);
    let after = ws.session.document().manifest().clone();
    let audio = &after["tracks"][1];
    assert_eq!(ws.selected_track(), Some(ws.session.track_id(1).unwrap()));
    assert_eq!(audio["type"], 0);
    assert_eq!(audio["devices"][0]["builtinKind"], 0);
    assert!(crate::song::array(&audio["midiClips"]).is_empty());
    assert!(crate::song::array(&audio["audioClips"]).is_empty());
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    ws.session.undo(ws.session.stamp()).unwrap();
    assert_eq!(*ws.session.document().manifest(), before);
    ws.session.redo(ws.session.stamp()).unwrap();
    assert_eq!(*ws.session.document().manifest(), after);
}

#[test]
fn fx_without_selection_uses_the_last_successful_instrument_until_undone() {
    for (tab, label, chain) in [
        (Tab::AudioEffects, "EQ-8", "devices"),
        (Tab::MidiEffects, "Arp", "midiEffects"),
    ] {
        for create in [false, true] {
            let ctx = context();
            let mut app = editable_target(&ctx, Tab::Instruments);
            if create {
                app.workspace.as_mut().unwrap().arrangement.selection = None;
            }
            activate_device(&ctx, &mut app, Tab::Instruments, "Aurora");
            let ws = app.workspace.as_mut().unwrap();
            let index = usize::from(create);
            assert_eq!(
                ws.selected_track(),
                Some(ws.session.track_id(index).unwrap())
            );
            assert_eq!(
                ws.session.document().manifest()["tracks"][index]["instrument"]["kind"],
                5
            );
            ws.arrangement.selection = None;
            let before = ws.session.document().manifest().clone();
            activate_device(&ctx, &mut app, tab, label);
            let ws = app.workspace.as_mut().unwrap();
            let after = ws.session.document().manifest().clone();
            assert_eq!(
                crate::song::array(&after["tracks"][index][chain]).len(),
                1,
                "{label}"
            );
            assert_eq!(after["tracks"].as_array().unwrap().len(), index + 1);
            ws.session.undo(ws.session.stamp()).unwrap();
            assert_eq!(*ws.session.document().manifest(), before);
            ws.session.redo(ws.session.stamp()).unwrap();
            assert_eq!(*ws.session.document().manifest(), after);
            if create && tab == Tab::MidiEffects {
                app.dispatch(Action::Undo, &ctx);
                app.dispatch(Action::Undo, &ctx);
                app.workspace.as_mut().unwrap().arrangement.selection = None;
                activate_device(&ctx, &mut app, Tab::AudioEffects, "EQ-8");
                let ws = app.workspace.as_ref().unwrap();
                assert_eq!(ws.session.document().manifest()["tracks"][1]["type"], 0);
            }
        }
    }
}

fn hosted_descriptor(instrument: bool) -> PluginDescriptor {
    PluginDescriptor {
        sidechain: None,
        id: if instrument {
            PluginId::Vst3(*b"NDMSTESTNOTEV3T1")
        } else {
            PluginId::Vst2(0x4e444732)
        },
        name: "Fixture".into(),
        vendor: Some("Synthetic".into()),
        version: 1,
        category: None,
        instrument,
    }
}

#[test]
fn f1706_browser_restores_a_bypassed_plugin_and_state_without_audition_or_approval() {
    use ndms_session::{DeviceKind, read_hosted_plugin_state};
    for instrument in [false, true] {
        let ctx = context();
        let mut app = editable_target(&ctx, Tab::Presets);
        app.browser.preferences.preset_preview.auto = true;
        let descriptor = hosted_descriptor(instrument);
        let plugin = descriptor.id;
        let stage = if instrument {
            DeviceKind::Instrument
        } else {
            DeviceKind::Audio
        };
        app.device_editor.palette_catalog_fixture = vec![descriptor];
        app.browser.preferences.presets = serde_json::from_value(json!([{
            "name":"Saved fixture", "family":format!("{stage:?}"), "kind":-1, "params":[],
            "plugin":{"id":plugin, "name":"Fixture", "stateBase64":"AID+"}
        }]))
        .unwrap();
        assert!(app.browser.mcp_user_presets().is_empty());
        let session = &app.workspace.as_ref().unwrap().session;
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        let frame = desktop_draw(&ctx, &mut app, vec![]);
        let row = text_position(&frame, "Saved fixture").unwrap();
        row_click(&ctx, &mut app, row, false);
        assert_stopped(&ctx, &mut app);
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
        if instrument {
            key_click(&ctx, &mut app, "Apply preset");
        } else {
            row_click(&ctx, &mut app, row, false);
        }
        let ws = app.workspace.as_mut().unwrap();
        assert_eq!(ws.session.stamp().revision, stamp.revision + 1);
        let track = ws.session.track_id(usize::from(instrument)).unwrap();
        assert_eq!(ws.selected_track(), Some(track));
        let session = &mut ws.session;
        let device = session.device_id(track, stage, 0).unwrap();
        let (_, node) = session.hosted_device(track, device, plugin).unwrap();
        assert_eq!(node["bypassed"], true);
        assert_eq!(node["preset"]["name"], "Saved fixture");
        let reference = node["state"].as_str().unwrap().to_owned();
        assert_eq!(
            read_hosted_plugin_state(session.document(), plugin, &reference)
                .unwrap()
                .as_bytes(),
            [0, 128, 254]
        );
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        let after = session.document().manifest().clone();
        if instrument {
            assert_eq!(after["tracks"][0], before["tracks"][0]);
            assert!(crate::song::array(&after["tracks"][1]["midiClips"]).is_empty());
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Saved.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let copy = ProjectDocument::open(&path).unwrap();
        assert_eq!(
            read_hosted_plugin_state(&copy, plugin, &reference)
                .unwrap()
                .as_bytes(),
            [0, 128, 254]
        );
    }
}

#[test]
fn fx_without_selection_skips_rack_chain_edits_and_inserts_plugins_dormant() {
    use ndms_session::DeviceKind;
    for instrument in [false, true] {
        let ctx = context();
        let mut app = editable_target(&ctx, Tab::Instruments);
        let descriptor = hosted_descriptor(false);
        let id = descriptor.id;
        app.device_editor.palette_catalog_fixture = vec![descriptor];
        if instrument {
            activate_device(&ctx, &mut app, Tab::Instruments, "Aurora");
        }
        let session = &mut app.workspace.as_mut().unwrap().session;
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 3 }],
            )
            .unwrap();
        let rack = session.track_id(1).unwrap();
        device_drop::Source::Builtin(DeviceKind::Instrument, 6).queue(
            &ctx,
            session.stamp(),
            device_drop::Target::track(rack),
        );
        let drop = device_drop::Request::take(&ctx).unwrap();
        app.browser_device_drop(&ctx, drop, true);
        let ws = app.workspace.as_mut().unwrap();
        assert_eq!(ws.selected_track(), Some(rack));
        ws.arrangement.selection = None;
        let before = ws.session.document().manifest().clone();
        let stamp = ws.session.stamp();
        activate_device(&ctx, &mut app, Tab::AudioEffects, "Fixture");
        let session = &mut app.workspace.as_mut().unwrap().session;
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        let after = session.document().manifest().clone();
        assert_eq!(before["tracks"][1], after["tracks"][1]);
        let destination = if instrument { 0 } else { 2 };
        let track = session.track_id(destination).unwrap();
        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let (_, node) = session.hosted_device(track, device, id).unwrap();
        assert_eq!(node["bypassed"], true);
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(!app.device_editor.has_plugin_editor());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
    }
}

#[test]
fn f1814_double_click_adds_a_plugin_effect_to_the_selected_master() {
    // MainWindow.Browser.cs 44 and 78 use the selected track, which can be Master.
    let ctx = context();
    let mut app = editable_target(&ctx, Tab::AudioEffects);
    let descriptor = hosted_descriptor(false);
    let id = descriptor.id;
    app.device_editor.palette_catalog_fixture = vec![descriptor];
    let generation = app.workspace.as_ref().unwrap().session.stamp().generation;
    app.dispatch(Action::SelectMixerMaster(generation), &ctx);
    let ws = app.workspace.as_ref().unwrap();
    let before = ws.session.document().manifest().clone();
    let stamp = ws.session.stamp();
    activate_device(&ctx, &mut app, Tab::AudioEffects, "Fixture");
    let session = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(session.stamp().revision, stamp.revision + 1);
    let after = session.document().manifest().clone();
    assert_eq!(after["tracks"], before["tracks"]);
    let device = session
        .device_id(TrackId::MASTER, DeviceKind::Audio, 0)
        .unwrap();
    let (_, node) = session.hosted_device(TrackId::MASTER, device, id).unwrap();
    assert_eq!(node["bypassed"], true);
    assert!(!app.playback.hosted_plan(session).unwrap().is_active());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f1706_browser_requires_a_visible_approved_plugin_with_the_saved_role_at_commit() {
    use ndms_session::DeviceKind;
    for reason in ["unavailable", "wrong role", "hidden"] {
        let ctx = context();
        let mut app = editable_target(&ctx, Tab::Presets);
        let descriptor = hosted_descriptor(false);
        let id = descriptor.id;
        app.device_editor.palette_catalog_fixture = vec![descriptor];
        let library = tempfile::tempdir().unwrap();
        app.browser.configure(Some(library.path().into()));
        app.browser.tab = Tab::Presets;
        let state = ndms_plugins::PluginState::from_bytes(id, vec![0, 1, 2]).unwrap();
        app.browser
            .save_plugin_preset(
                "Saved fixture",
                DeviceKind::Audio,
                "Fixture".into(),
                state.clone(),
            )
            .unwrap();
        let ws = app.workspace.as_ref().unwrap();
        let before = ws.session.stamp();
        let track = ws.selected_track().unwrap();
        device_drop::Source::PluginPreset {
            stage: DeviceKind::Audio,
            plugin_name: "Fixture".into(),
            preset_name: "Saved fixture".into(),
            state: std::sync::Arc::new(state),
        }
        .queue(&ctx, before, device_drop::Target::track(track));
        let drop = device_drop::Request::take(&ctx).unwrap();
        match reason {
            "unavailable" => app.device_editor.palette_catalog_fixture.clear(),
            "wrong role" => app.device_editor.palette_catalog_fixture[0].instrument = true,
            "hidden" => {
                app.settings.current = serde_json::from_value(json!({
                    "plugin_visibility":{"disabled":[id.to_string()]}
                }))
                .unwrap()
            }
            _ => unreachable!(),
        }
        app.browser_device_drop(&ctx, drop, true);
        let frame = desktop_draw(&ctx, &mut app, vec![]);
        let row = text_position(&frame, "Saved fixture").unwrap();
        row_click(&ctx, &mut app, row, false);
        row_click(&ctx, &mut app, row, false);
        assert_eq!(
            app.workspace.as_ref().unwrap().session.stamp(),
            before,
            "{reason}"
        );
        assert_stopped(&ctx, &mut app);
        assert!(!app.device_editor.has_plugin_editor());
    }
}

#[test]
fn f1659_a_saved_plugin_preset_lands_last_on_master_and_waits_for_approval() {
    use ndms_session::{DeviceKind, TrackId};
    for drag in [true, false] {
        let ctx = context();
        let mut app = editable_target(&ctx, Tab::Presets);
        let descriptor = hosted_descriptor(false);
        let id = descriptor.id;
        app.device_editor.palette_catalog_fixture = vec![descriptor];
        let library = tempfile::tempdir().unwrap();
        app.browser.configure(Some(library.path().into()));
        app.browser.tab = Tab::Presets;
        let state = ndms_plugins::PluginState::from_bytes(id, vec![0, 1, 2]).unwrap();
        app.browser
            .save_plugin_preset(
                "Saved fixture",
                DeviceKind::Audio,
                "Fixture".into(),
                state.clone(),
            )
            .unwrap();
        let ws = app.workspace.as_mut().unwrap();
        ws.arrangement.select_master();
        let first = Command::AppendMasterBuiltinEffect {
            kind: 4,
            preset: None,
        };
        ws.session.apply(ws.session.stamp(), &[first]).unwrap();
        let before = ws.session.document().manifest().clone();
        if drag {
            device_drop::Source::PluginPreset {
                stage: DeviceKind::Audio,
                plugin_name: "Fixture".into(),
                preset_name: "Saved fixture".into(),
                state: std::sync::Arc::new(state),
            }
            .queue(&ctx, ws.session.stamp(), device_drop::Target::Master);
            let drop = device_drop::Request::take(&ctx).unwrap();
            app.browser_device_drop(&ctx, drop, true);
        } else {
            let frame = desktop_draw(&ctx, &mut app, vec![]);
            let row = text_position(&frame, "Saved fixture").unwrap();
            row_click(&ctx, &mut app, row, false);
            row_click(&ctx, &mut app, row, false);
        }
        let session = &app.workspace.as_ref().unwrap().session;
        let device = session.master_audio_device_id(1).unwrap();
        let (slot, node) = session.hosted_device(TrackId::MASTER, device, id).unwrap();
        assert_eq!(slot, Some(1));
        assert_eq!(node["bypassed"], true);
        assert_eq!(node["preset"]["name"], "Saved fixture");
        let reference = node["state"].as_str().unwrap();
        let landed = ndms_session::read_hosted_plugin_state(session.document(), id, reference);
        assert_eq!(landed.unwrap().as_bytes(), [0, 1, 2]);
        assert!(!app.playback.hosted_plan(session).unwrap().is_active());
        assert!(!app.device_editor.has_plugin_editor());
        assert!(app.workspace.as_ref().unwrap().arrangement.master_selected);
        app.dispatch(crate::Action::Undo, &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn fx_without_selection_follows_the_track_created_by_a_browser_kit() {
    use crate::devices_editor::factory_kits::BrowserKit;
    let ctx = context();
    let mut app = editable_target(&ctx, Tab::Instruments);
    let ws = app.workspace.as_mut().unwrap();
    let session = &mut ws.session;
    let kit = ndms_instruments::factory_kits::factory_kits()
        .first()
        .unwrap();
    BrowserKit::new(session.stamp(), kit, true).enqueue(&ctx, session, None);
    assert!(!app.browser.pump(&ctx, session, None, 0.0).unwrap());
    app.browser.wait_for_kit();
    assert!(app.browser.pump(&ctx, session, None, 0.0).unwrap());
    let added = app.browser.take_factory_kit_track().unwrap();
    assert_eq!(session.track_id(1), Some(added));
    ws.arrangement.selection = None;
    let before = session.document().manifest().clone();
    activate_device(&ctx, &mut app, Tab::MidiEffects, "Arp");
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    assert_eq!(
        crate::song::array(&after["tracks"][1]["midiEffects"]).len(),
        1
    );
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
