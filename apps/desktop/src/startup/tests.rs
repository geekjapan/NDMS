// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, settings::Preferences, workspace_ui::help::VERSION};
use eframe::egui::{self, FullOutput, RawInput, Rect, Shape, pos2, vec2};

fn frame(ctx: &Context, app: &mut Desktop, mut input: RawInput) -> FullOutput {
    input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(480.0, 360.0)));
    ctx.run(input, |ctx| {
        eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest());
    })
}

fn has_label(output: &FullOutput, name: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(name) || node.value() == Some(name))
}

#[test]
fn f1926_startup_paints_progress_only_while_preparation_is_pending() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize_preferences(&ctx, None, Preferences::default(), None);
    let (send, prepared) = mpsc::channel();
    app.startup = Some(Launch {
        prepared,
        state_root: None,
        art: art::Art::new(VERSION, Some((12, 28))),
    });

    let pending = frame(&ctx, &mut app, RawInput::default());
    assert!(has_label(&pending, "Preparing workspace…"));
    assert!(has_label(&pending, &format!("v{VERSION}")));
    assert!(
        pending
            .shapes
            .iter()
            .any(|shape| matches!(shape.shape, Shape::Path(_)))
    );
    assert!(!has_label(&pending, "Open a project"));
    assert!(app.workspace.is_none());

    send.send(Prepared::read(Vec::new(), None)).ok().unwrap();
    let ready = frame(&ctx, &mut app, RawInput::default());
    assert!(!has_label(&ready, "Preparing workspace…"));
    assert!(has_label(&ready, "Open a project"));
    assert!(app.workspace.is_some());
}

#[test]
fn f2138_startup_progress_uses_the_requested_builtin_language() {
    for (saved, requested, expected, previous) in [
        (
            Language::Japanese,
            "en",
            "Preparing workspace…",
            "作業画面を準備中…",
        ),
        (
            Language::English,
            "ja",
            "作業画面を準備中…",
            "Preparing workspace…",
        ),
    ] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut preferences = Preferences::default();
        preferences.language = saved;
        let mut app = Desktop::initialize_preferences(&ctx, None, preferences, None);
        app.settings
            .apply_startup_language_override(Some(std::ffi::OsStr::new(requested)));
        let (_send, prepared) = mpsc::channel();
        app.startup = Some(Launch {
            prepared,
            state_root: None,
            art: art::Art::new(VERSION, Some((12, 28))),
        });

        let output = frame(&ctx, &mut app, RawInput::default());
        assert!(has_label(&output, expected));
        assert!(!has_label(&output, previous));
        assert_eq!(app.settings.current.language, saved);
    }
}

#[test]
fn startup_accepts_the_quit_shortcut_before_the_workspace_is_ready() {
    let ctx = Context::default();
    let mut app = Desktop::initialize_preferences(&ctx, None, Preferences::default(), None);
    let (_send, prepared) = mpsc::channel();
    app.startup = Some(Launch {
        prepared,
        state_root: None,
        art: art::Art::new(VERSION, Some((12, 28))),
    });
    let input = RawInput {
        modifiers: egui::Modifiers::COMMAND,
        events: vec![egui::Event::Key {
            key: egui::Key::Q,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
        ..Default::default()
    };
    frame(&ctx, &mut app, input);
    assert!(app.exit_approved);
    assert!(app.workspace.is_none());
}

#[test]
fn startup_keeps_window_controls_and_honors_quit_while_preparing() {
    use egui::{Event, Modifiers, PointerButton, ViewportCommand, ViewportEvent, ViewportId};

    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize_preferences(&ctx, None, Preferences::default(), None);
    let (send, prepared) = mpsc::channel();
    app.startup = Some(Launch {
        prepared,
        state_root: None,
        art: art::Art::new(VERSION, None),
    });
    let mut tick = |events| {
        frame(
            &ctx,
            &mut app,
            RawInput {
                events,
                ..Default::default()
            },
        )
    };
    tick(vec![]);
    let pending = tick(vec![]);
    if cfg!(windows) {
        assert!(has_label(&pending, "Minimize window"));
        assert!(has_label(&pending, "Close window"));
    }
    if cfg!(any(target_os = "macos", windows)) {
        let pos = pos2(120.0, 15.0);
        tick(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let dragged = tick(vec![Event::PointerMoved(pos + vec2(30.0, 0.0))]);
        assert_eq!(
            dragged.viewport_output[&ViewportId::ROOT].commands,
            [ViewportCommand::StartDrag],
        );
    }

    let close_input = || {
        let mut input = RawInput::default();
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .events
            .push(ViewportEvent::Close);
        input
    };
    let closing = frame(&ctx, &mut app, close_input());
    assert_eq!(
        closing.viewport_output[&ViewportId::ROOT].commands,
        [ViewportCommand::CancelClose, ViewportCommand::Close],
    );
    assert!(app.exit_approved);

    send.send(Prepared::read(Vec::new(), None)).ok().unwrap();
    let approved = frame(&ctx, &mut app, close_input());
    assert!(
        approved.viewport_output[&ViewportId::ROOT]
            .commands
            .is_empty()
    );
    assert!(app.workspace.is_none());
}

#[test]
fn settings_restart_only_reopens_named_projects_and_leaves_safe_mode_on_graphics_apply() {
    use crate::settings::Restart;

    for (settings, safe, project, expected) in [
        (Restart::Language, false, None, vec![]),
        (Restart::Language, true, None, vec!["--safe-graphics"]),
        (
            Restart::Language,
            false,
            Some("Session.nota"),
            vec!["--", "Session.nota"],
        ),
        (
            Restart::Language,
            true,
            Some("--Draft Session.nota"),
            vec!["--safe-graphics", "--", "--Draft Session.nota"],
        ),
        (Restart::Graphics, true, None, vec![]),
        (
            Restart::Graphics,
            true,
            Some("--Draft Session.nota"),
            vec!["--", "--Draft Session.nota"],
        ),
    ] {
        let command = restart_command(
            "ndms-desktop".into(),
            project.map(PathBuf::from),
            safe,
            settings,
        );
        assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
        let environment = command.get_envs().collect::<Vec<_>>();
        if settings == Restart::Graphics {
            assert_eq!(
                environment,
                [(std::ffi::OsStr::new("NDMS_SAFE_GRAPHICS"), None)]
            );
        } else {
            assert!(environment.is_empty());
        }
    }
}

fn painted_art(version: &str, day: (u8, u8), light: bool) -> Vec<Shape> {
    let ctx = Context::default();
    let mut appearance = crate::theme::Appearance::default();
    if light {
        appearance.color_mode = crate::theme::ColorMode::Light;
    }
    crate::theme::apply_appearance(&ctx, false, appearance);
    let art = art::Art::new(version, Some(day));
    ctx.run(RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| art.paint(ui, vec2(230.0, 150.0)));
    })
    .shapes
    .into_iter()
    .filter_map(|shape| {
        matches!(shape.shape, Shape::Mesh(_) | Shape::Path(_)).then_some(shape.shape)
    })
    .collect()
}

#[test]
fn f1926_art_varies_with_patch_palette_and_inclusive_holiday_dates() {
    let regular = painted_art("0.1.0", (7, 20), false);
    let only_paths = |shapes: Vec<Shape>| {
        shapes
            .into_iter()
            .filter_map(|shape| match shape {
                Shape::Path(path) => Some(path.points),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(regular.len(), 37);
    assert_eq!(regular, painted_art("0.1.0", (12, 14), false));
    assert_eq!(regular, painted_art("0.1.0", (1, 11), false));
    let winter = painted_art("0.1.0", (12, 15), false);
    assert_eq!(winter, painted_art("0.1.0", (1, 10), false));
    assert_ne!(only_paths(regular.clone()), only_paths(winter));
    assert_ne!(
        only_paths(regular.clone()),
        only_paths(painted_art("0.1.1", (7, 20), false))
    );
    let light = painted_art("0.1.0", (7, 20), true);
    assert_ne!(regular, light);
    assert_eq!(only_paths(regular), only_paths(light));
}
