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
        if !edits.is_empty() {
            session.apply_manual(session.stamp(), &edits).unwrap();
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
