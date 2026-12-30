// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn run(app: &mut Desktop, ctx: &Context, query: &str) {
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(format!(">{query}"))]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1, "{query}");
    app.dispatch(actions.into_iter().next().unwrap(), ctx);
}

#[test]
fn f1880_search_executes_track_transport_and_session_edits_with_history() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let bpm = |app: &Desktop| app.workspace.as_ref().unwrap().song.base_bpm;
    let tracks = |app: &Desktop| app.workspace.as_ref().unwrap().song.tracks.len();
    let scenes =
        |app: &Desktop| crate::studio::scene_count(&app.workspace.as_ref().unwrap().session);
    let original = bpm(&app);
    run(&mut app, &ctx, "transport.tempoUp");
    assert_eq!(bpm(&app), original + 1.);
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(bpm(&app), original);
    run(&mut app, &ctx, "edit.redo");
    assert_eq!(bpm(&app), original + 1.);
    run(&mut app, &ctx, "track.newAudio");
    assert_eq!(tracks(&app), 2);
    run(&mut app, &ctx, "undo");
    assert_eq!(tracks(&app), 1);
    run(&mut app, &ctx, "view.session");
    let before = scenes(&app);
    run(&mut app, &ctx, "session.insertScene");
    assert_eq!(scenes(&app), before + 1);
    run(&mut app, &ctx, "undo");
    assert_eq!(scenes(&app), before);
    run(&mut app, &ctx, "redo");
    assert_eq!(scenes(&app), before + 1);
}

#[test]
fn f1880_tempo_steps_round_ties_to_even_and_clamp_to_20_through_999() {
    // Nota MainWindow.Commands.cs 137-138: Math.Clamp(Math.Round(Bpm) ± 1, 20m, 999m).
    for (initial, query, expected, edited) in [
        (120.5, "transport.tempoUp", 121.0, true),
        (120.5, "transport.tempoDown", 119.0, true),
        (121.5, "transport.tempoUp", 123.0, true),
        (121.5, "transport.tempoDown", 121.0, true),
        (300.0, "transport.tempoUp", 301.0, true),
        (999.0, "transport.tempoUp", 999.0, false),
        (999.0, "transport.tempoDown", 998.0, true),
        (20.0, "transport.tempoDown", 20.0, false),
        (20.0, "transport.tempoUp", 21.0, true),
    ] {
        let ctx = Context::default();
        let mut app = desktop(&ctx);
        let ws = app.workspace.as_mut().unwrap();
        let stamp = ws.session.stamp();
        ws.session
            .apply(stamp, &[ndms_session::Command::SetTempo { bpm: initial }])
            .unwrap();
        ws.refresh();
        let before = ws.session.stamp();

        run(&mut app, &ctx, query);
        let ws = app.workspace.as_ref().unwrap();
        assert_eq!(ws.song.base_bpm, expected, "{initial} {query}");
        assert_eq!(ws.session.stamp() != before, edited, "{initial} {query}");

        // Controller tempo steps follow the exact same rounding and clamping path.
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        {
            let mut app = desktop(&ctx);
            let ws = app.workspace.as_mut().unwrap();
            let stamp = ws.session.stamp();
            ws.session
                .apply(stamp, &[ndms_session::Command::SetTempo { bpm: initial }])
                .unwrap();
            ws.refresh();
            let before = ws.session.stamp();
            let dir = if query.ends_with("Up") { 1 } else { -1 };
            app.dispatch_profile_action(
                &ctx,
                crate::midi_monitor::profiles::ProfileAction::Tempo(dir),
                false,
            );
            let ws = app.workspace.as_ref().unwrap();
            assert_eq!(ws.song.base_bpm, expected, "controller {initial} {query}");
            assert_eq!(
                ws.session.stamp() != before,
                edited,
                "controller {initial} {query}"
            );
        }
    }

    // With a Tempo lane active (not recording), stepping takes over by hand from the lane's
    // playing BPM at the playhead (TransportViewModel.cs 95-110, 379-396).
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let ws = app.workspace.as_mut().unwrap();
    let points = vec![
        ndms_session::AutomationBreakpoint {
            beat: 0.0,
            value: 100.0,
            curve: 0.0,
        },
        ndms_session::AutomationBreakpoint {
            beat: 16.0,
            value: 140.0,
            curve: 0.0,
        },
    ];
    ws.session
        .apply_recorded_tempo(ws.session.stamp(), points)
        .unwrap();
    ws.refresh();
    // At beat 8.6, the linear ramp 100->140 is at 121.5 BPM (ties to even -> 122, +1 -> 123).
    app.playback.beat = 8.6;
    run(&mut app, &ctx, "transport.tempoUp");
    let ws = app.workspace.as_ref().unwrap();
    assert!(ws.session.tempo_overridden());
    assert_eq!(ws.song.base_bpm, 123.0);

    // A scene tempo applies only when no Tempo lane leads (TransportViewModel.cs 95-118).
    // When a flat song plays at a scene's tempo, transport.tempoUp steps from the scene's BPM.
    let mut app = desktop(&ctx);
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "transport": {"bpm": 120.0},
            "sceneCount": 1,
            "session": {"launchQuant": 0, "scenes": [{"index": 0, "tempo": 135.5}]},
            "tracks": [{"type": 1, "instrument": {"kind": 0}, "sessionSlots": [
                {"scene": 0, "lengthBeats": 4, "loop": true, "notes": [
                    {"pitch": 60, "start": 0, "length": 1, "velocity": 0.8}
                ]}
            ]}]
        }))
        .unwrap();
    app.replace(doc, &ctx);
    app.playback
        .connect_recording_test_clock(&app.workspace.as_ref().unwrap().session);
    app.playback.play_recording_test_clock();
    app.playback.launch_test_scene(0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let ws = app.workspace.as_mut().unwrap();
        app.playback.tick(
            &ctx,
            &mut ws.session,
            &ws.song.tempo,
            1_000.0,
            crate::playback::RecordingActivity {
                transport: false,
                strata: false,
            },
            |_| {},
        );
        if (crate::workspace_ui::transport_readouts::Clock::read(
            app.workspace.as_ref().unwrap(),
            &app.playback,
        )
        .bpm - 135.5)
            .abs()
            < 1e-6
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // 135.5 rounds to even (136) + 1 = 137.
    run(&mut app, &ctx, "transport.tempoUp");
    assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 137.0);
}

#[test]
fn f1880_search_by_japanese_and_id_changes_the_view_and_preserves_a_settings_draft() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let shown = app.show_mixer;
    run(&mut app, &ctx, "ミキサー");
    assert_eq!(app.show_mixer, !shown);
    run(&mut app, &ctx, "view.midiRoutes");
    assert!(app.show_mixer);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "MIDI routes");
    run(&mut app, &ctx, "prefs.language");
    assert!(app.settings.is_open());
    run(&mut app, &ctx, "prefs.shortcuts");
    assert!(app.settings.showing_shortcuts());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2043_view_without_default_binding_accepts_two_keys_and_keeps_text_and_ime_safe() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let modifiers = Modifiers::COMMAND | Modifiers::ALT;
    let chord = |letter| egui::KeyboardShortcut::new(modifiers, letter);
    app.settings.current = serde_json::from_value(json!({
        "shortcuts": {"view.session":chord(Key::Y)},
        "alternate_shortcuts": {"view.arrangement":chord(Key::T)}
    }))
    .unwrap();
    for (letter, expected) in [(Key::Y, View::Session), (Key::T, View::Arrangement)] {
        let (_, actions) = frame(&mut app, &ctx, vec![key(letter, modifiers)]);
        assert_eq!(actions.len(), 1);
        for action in actions {
            app.dispatch(action, &ctx);
        }
        assert_eq!(app.view, expected);
    }
    app.ime_active = true;
    assert!(
        frame(&mut app, &ctx, vec![key(Key::Y, modifiers)])
            .1
            .is_empty()
    );
    app.ime_active = false;
    open(&mut app, &ctx);
    assert!(
        frame(&mut app, &ctx, vec![key(Key::Y, modifiers)])
            .1
            .is_empty()
    );
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">view.session".into())],
    );
    node(
        &nodes,
        &format!(
            "Show Session   ·   View {}",
            ctx.format_shortcut(&chord(Key::Y))
        ),
    );
}

#[test]
fn f1946_overview_and_clip_names_cycle_and_survive_reopening() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let overview = |app: &mut Desktop| {
        frame(app, &ctx, vec![])
            .0
            .iter()
            .any(|(_, node)| node.label() == Some("Scroll arrangement overview"))
    };
    assert!(overview(&mut app));
    run(&mut app, &ctx, "view.toggleOverview");
    assert!(!overview(&mut app));
    run(&mut app, &ctx, "view.clipNames");
    let json = serde_json::to_value(&app.settings.current).unwrap();
    app.settings.current = serde_json::from_value(json).unwrap();
    assert!(!overview(&mut app));
    use crate::arrangement::ClipNames;
    assert_eq!(
        app.settings.current.arrangement_clip_names,
        ClipNames::Named
    );
    for expected in [ClipNames::Every, ClipNames::RunStart] {
        run(&mut app, &ctx, "view.clipNames");
        assert_eq!(app.settings.current.arrangement_clip_names, expected);
    }
    run(&mut app, &ctx, "view.toggleOverview");
    assert!(overview(&mut app));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1880_grid_keys_and_palette_use_the_same_setting_and_remapped_keys_replace_defaults() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let modifiers = Modifiers::COMMAND | Modifiers::ALT;
    let chord = egui::KeyboardShortcut::new(modifiers, Key::K);
    app.settings.current =
        serde_json::from_value(json!({"shortcuts": {"grid.snap":chord}})).unwrap();
    let snap = |app: &Desktop| app.settings.current.arrangement_grid.snap;
    assert!(snap(&app));
    run(&mut app, &ctx, "grid.snap");
    assert!(!snap(&app));
    let press = |app: &mut Desktop, event| {
        let (_, actions) = frame(app, &ctx, vec![event]);
        for action in actions {
            app.dispatch(action, &ctx);
        }
    };
    press(&mut app, key(Key::Num4, Modifiers::COMMAND));
    assert!(!snap(&app));
    press(&mut app, key(Key::K, modifiers));
    assert!(snap(&app));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1880_section_commands_recheck_the_project_before_changing_automation_lock() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let locked = |app: &Desktop| app.workspace.as_ref().unwrap().session.automation_locked();
    let initial = locked(&app);
    open(&mut app, &ctx);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">edit.lockEnvelopes".into())],
    );
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    app.dispatch(Action::ToggleMetronome, &ctx);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(locked(&app), initial);
    run(&mut app, &ctx, "edit.lockEnvelopes");
    assert_ne!(locked(&app), initial);
    run(&mut app, &ctx, "undo");
    assert_eq!(locked(&app), initial);
    run(&mut app, &ctx, "redo");
    assert_ne!(locked(&app), initial);
}

#[test]
fn f1880_recent_commands_restore_after_restart_and_browser_items_only_affect_ranking() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    run(&mut app, &ctx, "metronme");
    let mut storage = Storage::default();
    let browser = UsageKey::Builtin(DeviceKind::Instrument, 6);
    app.palette_usage.record(browser.clone(), false);
    app.palette_usage.record(UsageKey::Track(1, None), true);
    eframe::App::save(&mut app, &mut storage);
    let new_ctx = Context::default();
    let mut loaded = desktop(&new_ctx);
    loaded.palette_usage = Usage::load(Some(&storage));
    assert_eq!(loaded.palette_usage.recent.len(), 1);
    assert!(loaded.palette_usage.score(Some(&browser)) > 0.);
    assert_eq!(
        loaded.palette_usage.score(Some(&UsageKey::Track(1, None))),
        0.
    );
    open(&mut loaded, &new_ctx);
    let (nodes, _) = frame(&mut loaded, &new_ctx, vec![]);
    node(&nodes, "Recent");
    let (_, actions) = frame(
        &mut loaded,
        &new_ctx,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(matches!(
        actions.as_slice(),
        [Action::RunPaletteCommand(Shortcut::Metronome, ..)]
    ));
    let click = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["metronomeOn"]
            == true
    };
    let before = click(&loaded);
    for action in actions {
        loaded.dispatch(action, &new_ctx);
    }
    // The click changes without a step to undo (EngineTransport.cpp:203-208).
    assert_ne!(click(&loaded), before);
    assert!(!loaded.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1880_recent_migrates_legacy_presets_and_forgets_the_stalest_quarter() {
    let mut storage = Storage::default();
    let preset = UserPresetId::new(DeviceKind::Audio, 4, "Synthetic preset");
    eframe::set_value(
        &mut storage,
        "palette_user_preset_usage",
        &StoredUsage {
            recent: vec![preset.clone(), preset.clone()],
            counts: vec![(preset.clone(), 4, usage_time())],
        },
    );
    let mut usage = Usage::load(Some(&storage));
    assert!(usage.recent == vec![UsageKey::User(preset.clone())]);
    let factory = UsageKey::Factory(Cow::Borrowed(
        &ndms_session::preset::factory_catalog()[0].id,
    ));
    for key in [
        factory,
        UsageKey::Plugin(ndms_plugins::PluginId::AppleLowPass),
        UsageKey::Modular(1),
        UsageKey::Command(PaletteCommand::Envelope(EnvelopeCommand::Reset)),
    ] {
        usage.record(key, true);
    }
    usage.save(&mut storage);
    let mut loaded = Usage::load(Some(&storage));
    assert!(usage.recent == loaded.recent);
    assert!(usage.counts == loaded.counts);
    for i in 0..(Usage::MAX_COUNTS - usage.counts.len() + 1) {
        loaded.record(
            UsageKey::User(UserPresetId::new(
                DeviceKind::Audio,
                4,
                &format!("Synthetic {i}"),
            )),
            false,
        );
    }
    assert_eq!(loaded.counts.len(), 301);
    assert!(loaded.score(Some(&UsageKey::User(preset))) > 0.);
}

#[test]
fn f1880_empty_session_palette_suggests_launch_before_global_actions() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    app.view = View::Session;
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio
        .select_slot_for_test(session.stamp(), session.track_id(0).unwrap(), 0);
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let top = |caption: &str| {
        nodes
            .iter()
            .find(|(_, node)| node.label().is_some_and(|label| label.starts_with(caption)))
            .unwrap()
            .1
            .bounds()
            .unwrap()
            .y0
    };
    assert!(top("Launch scene   ·") < top("Stop all clips   ·"));
    assert!(top("Stop all clips   ·") < top("Insert scene   ·"));
}

fn clip_project(ctx: &Context) -> Desktop {
    let mut app = desktop(ctx);
    let ws = app.workspace.as_mut().unwrap();
    ws.arrangement.selection = Some(crate::arrangement::Selection {
        track: ws.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    app
}

fn project(app: &Desktop) -> &Value {
    app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
}

fn clip_count(app: &Desktop) -> usize {
    app.workspace.as_ref().unwrap().song.tracks[0].clips.len()
}

#[test]
fn f1880_clip_actions_use_selection_and_playhead_and_round_trip_full_history() {
    for (id, after) in [
        ("edit.duplicate", 2),
        ("edit.split", 2),
        ("edit.cut", 0),
        ("edit.delete", 0),
        ("edit.toggleClipActive", 1),
    ] {
        let ctx = Context::default();
        let mut app = clip_project(&ctx);
        app.playback.beat = 2.;
        let before = project(&app).clone();
        run(&mut app, &ctx, id);
        assert_eq!(clip_count(&app), after, "{id}");
        let changed = project(&app).clone();
        assert_ne!(changed, before, "{id}");
        if id == "edit.split" {
            assert_eq!(
                app.workspace.as_ref().unwrap().song.tracks[0].clips[0].end,
                2.
            );
        }
        if id == "edit.toggleClipActive" {
            assert!(!app.workspace.as_ref().unwrap().song.tracks[0].clips[0].active);
        }
        run(&mut app, &ctx, "edit.undo");
        assert_eq!(project(&app), &before);
        run(&mut app, &ctx, "edit.redo");
        assert_eq!(project(&app), &changed);
    }
}

#[test]
fn f1880_palette_copy_paste_and_session_transfer_preserve_the_original() {
    let ctx = Context::default();
    let mut app = clip_project(&ctx);
    let before = project(&app).clone();
    run(&mut app, &ctx, "edit.copy");
    assert_eq!(project(&app), &before);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    app.playback.beat = 6.;
    run(&mut app, &ctx, "edit.paste");
    assert_eq!(clip_count(&app), 2);
    assert_eq!(
        app.workspace.as_ref().unwrap().song.tracks[0].clips[1].start,
        6.
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);

    let mut app = clip_project(&ctx);
    run(&mut app, &ctx, "edit.copyToOtherView");
    let ws = app.workspace.as_ref().unwrap();
    let track = ws.session.track_id(0).unwrap();
    let scene = (0..crate::studio::scene_count(&ws.session))
        .find(|&scene| ws.session.session_clip_id(track, scene).is_some())
        .unwrap();
    let session_version = project(&app).clone();
    app.view = View::Session;
    app.studio
        .select_slot_for_test(ws.session.stamp(), track, scene);
    app.playback.beat = 8.;
    run(&mut app, &ctx, "edit.copyToOtherView");
    assert_eq!(clip_count(&app), 2);
    assert_eq!(
        app.workspace.as_ref().unwrap().song.tracks[0].clips[1].start,
        8.
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &session_version);
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);
}

#[test]
fn f1880_palette_split_rejects_an_outdated_document_and_silence_requires_a_range() {
    let ctx = Context::default();
    let mut app = clip_project(&ctx);
    app.playback.beat = 2.;
    open(&mut app, &ctx);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">edit.split".into())],
    );
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    app.dispatch(Action::ToggleMetronome, &ctx);
    let expected = project(&app).clone();
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(project(&app), &expected);
    assert_eq!(clip_count(&app), 1);
    assert!(
        app.command_action(Shortcut::EditInsertSilence, &ctx, egui::ViewportId::ROOT)
            .is_err()
    );
}

#[test]
fn f1880_octave_fold_fit_and_midi_learn_reach_the_selected_clip_and_dock() {
    let ctx = Context::default();
    let mut app = clip_project(&ctx);
    let before = project(&app).clone();
    run(&mut app, &ctx, "roll.octaveUp");
    let pitch =
        |app: &Desktop| project(app)["tracks"][0]["midiClips"][0]["notes"][0]["pitch"].as_i64();
    assert_eq!(pitch(&app), Some(76));
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);
    run(&mut app, &ctx, "edit.redo");
    assert_eq!(pitch(&app), Some(76));
    run(&mut app, &ctx, "roll.octaveDown");
    assert_eq!(pitch(&app), Some(64));
    run(&mut app, &ctx, "roll.fold");
    assert_eq!(project(&app)["tracks"][0]["pianoFold"], true);
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app)["tracks"][0]["pianoFold"], true);
    assert_eq!(pitch(&app), Some(76));
    run(&mut app, &ctx, "roll.fold");
    assert_ne!(project(&app)["tracks"][0]["pianoFold"], true);
    run(&mut app, &ctx, "roll.fitNotes");
    assert!(app.editor_visible);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Piano roll");
    app.browser_visible = false;
    run(&mut app, &ctx, "view.midiLearn");
    assert!(app.browser_visible);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    assert_eq!(
        node(&nodes, "Map").toggled(),
        Some(egui::accesskit::Toggled::True)
    );
}

#[test]
fn f1880_detach_and_dock_commands_keep_the_original_selection_without_an_edit() {
    let ctx = Context::default();
    let mut app = clip_project(&ctx);
    let before = project(&app).clone();
    run(&mut app, &ctx, "view.popOutDetail");
    assert!(app.workspace.as_ref().unwrap().editor.is_floating());
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Dock clip editor");
    run(&mut app, &ctx, "view.popOutDetail");
    assert!(!app.workspace.as_ref().unwrap().editor.is_floating());
    assert_eq!(project(&app), &before);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1880_track_freeze_checks_readiness_renders_and_restores_the_selected_track() {
    use std::time::{Duration, Instant};
    let ctx = Context::default();
    let mut app = clip_project(&ctx);
    let available = |app: &Desktop| {
        app.command_action(Shortcut::FreezeTrack, &ctx, egui::ViewportId::ROOT)
            .is_ok()
    };
    app.playback.preparing = true;
    assert!(!available(&app));
    app.playback.preparing = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !available(&app) {
        let workspace = app.workspace.as_mut().unwrap();
        if workspace.assets.poll() {
            workspace.refresh();
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let before = project(&app).clone();
    run(&mut app, &ctx, "track.freeze");
    assert!(app.freeze.is_some());
    while app.freeze.is_some() {
        app.tick_freeze(&ctx);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    let frozen = project(&app).clone();
    assert!(frozen["tracks"][0]["frozenState"].is_string());
    run(&mut app, &ctx, "track.freeze");
    assert!(project(&app)["tracks"][0]["frozenState"].is_null());
    assert_eq!(
        project(&app)["tracks"][0]["midiClips"],
        before["tracks"][0]["midiClips"]
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &frozen);
    run(&mut app, &ctx, "edit.redo");
    assert_eq!(
        project(&app)["tracks"][0]["midiClips"],
        before["tracks"][0]["midiClips"]
    );
}

#[test]
fn f1880_output_command_routes_to_the_existing_audio_device_window() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">prefs.outputs".into())],
    );
    assert!(
        !node(
            &nodes,
            "Settings: Audio output and MIDI ports   ·   Settings"
        )
        .is_disabled()
    );
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    let [Action::RunPaletteCommand(id, stamp, host)] = actions.as_slice() else {
        panic!("expected the output command")
    };
    assert_eq!(*stamp, app.workspace.as_ref().unwrap().session.stamp());
    assert!(matches!(
        app.command_action(*id, &ctx, *host),
        Ok(Action::DeviceWindow)
    ));
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2154_connections_opens_the_local_account_status_without_a_network_client() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    run(&mut app, &ctx, "prefs.connections");
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "GitHub");
    assert!(node(&nodes, "Connect to GitHub").is_disabled());
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2154_edit_script_reveals_the_focused_custom_audio_draft_without_an_edit() {
    use ndms_session::{Command, DeviceKind};
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(
            (0..2)
                .map(|index| Command::InsertDevice {
                    track,
                    kind: DeviceKind::Audio,
                    builtin_kind: 28,
                    index,
                })
                .collect(),
        ),
        &ctx,
    );
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.stamp();
    let second = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    app.device_editor
        .select_palette_device(before, track, second);
    run(&mut app, &ctx, "device.editScript");
    frame(&mut app, &ctx, vec![]);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Validate draft");
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert_eq!(
        app.device_editor.palette_anchor(session, track),
        Some(second)
    );
}

#[test]
fn f2154_script_key_guard_rechecks_selection_before_opening_a_window() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let modifiers = Modifiers::COMMAND | Modifiers::ALT;
    app.settings.current = serde_json::from_value(json!({"alternate_shortcuts":{
        "device.editScript":egui::KeyboardShortcut::new(modifiers,Key::J)
    }}))
    .unwrap();
    assert!(
        frame(&mut app, &ctx, vec![key(Key::J, modifiers)])
            .1
            .is_empty()
    );
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![ndms_session::Command::InsertDevice {
            track,
            kind: ndms_session::DeviceKind::Audio,
            builtin_kind: 28,
            index: 0,
        }]),
        &ctx,
    );
    let (_, mut actions) = frame(&mut app, &ctx, vec![key(Key::J, modifiers)]);
    assert_eq!(actions.len(), 1);
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(actions.pop().unwrap(), &ctx);
    frame(&mut app, &ctx, vec![]);
    assert!(app.device_editor.detached_target().is_none());
    app.dispatch(Action::Redo, &ctx);
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::J, modifiers)]);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    frame(&mut app, &ctx, vec![]);
    assert_eq!(
        app.device_editor.detached_target().map(|(_, t)| t),
        Some(track)
    );
}

#[test]
fn f2154_palette_bounce_uses_the_selected_audio_destination_and_undo_redo() {
    use std::time::{Duration, Instant};
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let project=ndms_project::ProjectDocument::new().with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"Source","instrument":{"kind":0},"midiClips":[
            {"startBeat":1,"lengthBeats":4,"notes":[{"pitch":60,"start":0.5,"length":2,"velocity":1.0}]}]},
        {"type":0,"name":"Print"}
    ]})).unwrap();
    app.workspace = Some(Workspace::new(project, &ctx, false));
    let ws = app.workspace.as_mut().unwrap();
    let start = Instant::now();
    while ws.assets.validation.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        if ws.assets.poll() {
            ws.refresh();
        }
        std::thread::yield_now();
    }
    let source = ws.session.track_id(0).unwrap();
    let dest = ws.session.track_id(1).unwrap();
    ws.arrangement.bounce_source = Some(crate::freeze::BounceSource {
        tracks: vec![source],
        beats: [2., 3.],
    });
    ws.arrangement.select(source);
    let manifest = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone()
    };
    let before = manifest(&app);
    open(&mut app, &ctx);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">edit.pasteBounced".into())],
    );
    assert!(
        frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)])
            .1
            .is_empty()
    );
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    app.workspace.as_mut().unwrap().arrangement.select(dest);
    app.playback.beat = 5.;
    run(&mut app, &ctx, "edit.pasteBounced");
    let start = Instant::now();
    while app.freeze.is_some() {
        assert!(start.elapsed() < Duration::from_secs(10));
        app.tick_freeze(&ctx);
        std::thread::yield_now();
    }
    let after = manifest(&app);
    assert_eq!(after["tracks"][1]["audioClips"][0]["startBeat"], 5.);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(manifest(&app), before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(manifest(&app), after);
}

fn slot_project(ctx: &Context) -> Desktop {
    let mut app = desktop(ctx);
    let notes = json!([
        {"pitch": 61, "start": 0.2, "length": 1, "velocity": 0.8},
        {"pitch": 64, "start": 2.3, "length": 0.5, "velocity": 0.6}
    ]);
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 3,
            "tracks": [{
                "type": 1,
                "name": "Synthetic keys",
                "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": notes}],
                "sessionSlots": [
                    {"scene": 0, "name": "First", "lengthBeats": 4, "notes": notes},
                    {"scene": 1, "name": "Second", "lengthBeats": 4, "notes": notes}
                ]
            }]
        }))
        .unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.view = View::Session;
    app
}

fn open_slot(app: &mut Desktop, ctx: &Context, scene: usize) {
    let session = &app.workspace.as_ref().unwrap().session;
    let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
    app.studio.select_slot_for_test(stamp, track, scene);
    app.editor_visible = true;
    app.devices_detail_visible = false;
    frame(app, ctx, vec![]);
}

const ROLL_COMMANDS: [&str; 5] = [
    "roll.octaveUp",
    "roll.octaveDown",
    "roll.fold",
    "roll.fitNotes",
    "roll.randomize",
];

/// Whether Enter runs `query` from the list.
fn offered(app: &mut Desktop, ctx: &Context, query: &str) -> bool {
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(format!(">{query}"))]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    if actions.is_empty() {
        frame(app, ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    }
    !actions.is_empty()
}

// MainWindow.Commands.cs 172-181 and MainWindow.Palette.cs 190: the roll commands
// follow the MIDI clip that the editor shows, whichever view it was opened from.
#[test]
fn f1880_roll_commands_change_only_the_session_clip_that_is_open() {
    let ctx = Context::default();
    let mut app = slot_project(&ctx);
    open_slot(&mut app, &ctx, 1);
    let before = project(&app).clone();
    let pitches = |app: &Desktop, scene: usize| {
        project(app)["tracks"][0]["sessionSlots"][scene]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| note["pitch"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };

    run(&mut app, &ctx, "roll.octaveUp");
    assert_eq!(pitches(&app, 1), [73, 76]);
    assert_eq!(pitches(&app, 0), [61, 64]);
    assert_eq!(
        project(&app)["tracks"][0]["midiClips"],
        before["tracks"][0]["midiClips"]
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    run(&mut app, &ctx, "roll.octaveDown");
    assert_eq!(pitches(&app, 1), [49, 52]);
    run(&mut app, &ctx, "edit.undo");

    run(&mut app, &ctx, "roll.fold");
    assert_eq!(project(&app)["tracks"][0]["pianoFold"], true);
    run(&mut app, &ctx, "roll.fold");
    assert_ne!(project(&app)["tracks"][0]["pianoFold"], true);
    assert_eq!(pitches(&app, 1), [61, 64]);

    app.devices_detail_visible = true;
    run(&mut app, &ctx, "roll.fitNotes");
    assert!(app.editor_visible && !app.devices_detail_visible);
    assert!(app.view == View::Session);

    let settled = project(&app).clone();
    run(&mut app, &ctx, "roll.randomize");
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Randomize");
    node(&nodes, "Apply");
    assert_eq!(project(&app), &settled);
}

#[test]
fn f1880_quantize_and_scale_cleanup_reach_the_notes_of_a_session_clip() {
    use ndms_session::Command;
    let ctx = Context::default();
    let mut app = slot_project(&ctx);
    open_slot(&mut app, &ctx, 1);
    let before = project(&app).clone();
    let id = |app: &Desktop, note: usize| {
        let session = &app.workspace.as_ref().unwrap().session;
        let clip = session
            .session_clip_id(session.track_id(0).unwrap(), 1)
            .unwrap();
        session.note_ids(clip).unwrap()[note]
    };

    assert!(!offered(&mut app, &ctx, "roll.quantize"));
    let first = id(&app, 0);
    let ws = app.workspace.as_mut().unwrap();
    ws.editor.select_note_for_test(first);
    run(&mut app, &ctx, "roll.quantize");
    let notes = &project(&app)["tracks"][0]["sessionSlots"][1]["notes"];
    assert_eq!(notes[0]["start"], 0.25);
    assert_eq!(notes[1], before["tracks"][0]["sessionSlots"][1]["notes"][1]);
    assert_eq!(
        project(&app)["tracks"][0]["sessionSlots"][0],
        before["tracks"][0]["sessionSlots"][0]
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);

    assert!(!offered(&mut app, &ctx, "roll.removeOutOfScale"));
    app.workspace.as_mut().unwrap().editor.use_scale_for_test();
    run(&mut app, &ctx, "roll.removeOutOfScale");
    let rows = &project(&app)["tracks"][0]["sessionSlots"];
    assert_eq!(rows[1]["notes"].as_array().unwrap().len(), 1);
    assert_eq!(rows[1]["notes"][0]["pitch"], 64);
    assert_eq!(rows[0]["notes"].as_array().unwrap().len(), 2);
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);

    // A command that was offered before an edit does nothing after it.
    let ws = app.workspace.as_ref().unwrap();
    let stamp = ws.session.stamp();
    let clip = ws
        .session
        .session_clip_id(ws.session.track_id(0).unwrap(), 1)
        .unwrap();
    app.dispatch(Action::Commands(vec![Command::SetTempo { bpm: 98. }]), &ctx);
    let now = project(&app).clone();
    app.dispatch(
        Action::RollCommand(stamp, clip, Shortcut::RollOctaveUp),
        &ctx,
    );
    assert_eq!(project(&app), &now);
}

#[test]
fn f1880_roll_commands_need_a_midi_clip_and_stay_with_it_in_modular() {
    let ctx = Context::default();
    let mut app = slot_project(&ctx);
    // An empty slot, then no slot at all.
    open_slot(&mut app, &ctx, 2);
    for query in ROLL_COMMANDS {
        assert!(!offered(&mut app, &ctx, query), "{query}");
    }
    app.studio = Default::default();
    let ws = app.workspace.as_mut().unwrap();
    ws.arrangement.selection = Some(crate::arrangement::Selection {
        track: ws.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    for query in ROLL_COMMANDS {
        assert!(!offered(&mut app, &ctx, query), "{query}");
    }

    app.view = View::Modular;
    app.editor_visible = true;
    let before = project(&app).clone();
    run(&mut app, &ctx, "roll.octaveUp");
    let after = project(&app);
    assert_eq!(after["tracks"][0]["midiClips"][0]["notes"][0]["pitch"], 73);
    assert_eq!(
        after["tracks"][0]["sessionSlots"],
        before["tracks"][0]["sessionSlots"]
    );
    run(&mut app, &ctx, "edit.undo");
    assert_eq!(project(&app), &before);
}
