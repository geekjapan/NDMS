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
    frame(&mut app, &ctx, vec![key(Key::Num4, Modifiers::COMMAND)]);
    assert!(!snap(&app));
    frame(&mut app, &ctx, vec![key(Key::K, modifiers)]);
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
