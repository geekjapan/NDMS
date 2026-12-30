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
        recent: Vec::new(),
        state_root: None,
        art: OnceCell::new(),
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

    send.send(Prepared::read(Vec::new(), None, None))
        .ok()
        .unwrap();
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
            recent: Vec::new(),
            state_root: None,
            art: OnceCell::new(),
        });

        let output = frame(&ctx, &mut app, RawInput::default());
        assert!(has_label(&output, expected));
        assert!(!has_label(&output, previous));
        assert_eq!(app.settings.current.language, saved);
    }
}

#[test]
fn f0109_interrupted_startup_keeps_the_saved_projects_and_lists_the_remaining_one() {
    let root = tempfile::tempdir().unwrap();
    let recent = ["Unplugged", "Current"].map(|name| root.path().join(format!("{name}.nota")));
    std::fs::create_dir(&recent[1]).unwrap();
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize_preferences(&ctx, None, Preferences::default(), None);
    app.startup = Some(Launch {
        prepared: mpsc::channel().1,
        recent: recent.to_vec(),
        state_root: None,
        art: OnceCell::new(),
    });

    let mut output = frame(&ctx, &mut app, RawInput::default());
    assert!(app.startup.is_none());
    assert!(app.notice.as_ref().unwrap().error);
    assert!(app.recent.paths().eq(&recent));
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !has_label(&output, "Current") {
        assert!(std::time::Instant::now() < limit, "missing Current");
        std::thread::sleep(std::time::Duration::from_millis(2));
        output = frame(&ctx, &mut app, RawInput::default());
    }
    assert!(!has_label(&output, "Unplugged"));
    assert!(app.recent.paths().eq(&recent));
}

#[test]
fn startup_accepts_the_quit_shortcut_before_the_workspace_is_ready() {
    let ctx = Context::default();
    let mut app = Desktop::initialize_preferences(&ctx, None, Preferences::default(), None);
    let (_send, prepared) = mpsc::channel();
    app.startup = Some(Launch {
        prepared,
        recent: Vec::new(),
        state_root: None,
        art: OnceCell::new(),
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
        recent: Vec::new(),
        state_root: None,
        art: OnceCell::new(),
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

    send.send(Prepared::read(Vec::new(), None, None))
        .ok()
        .unwrap();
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
                [
                    (std::ffi::OsStr::new("NDMS_SAFE_GRAPHICS"), None),
                    (std::ffi::OsStr::new("NOTA_SAFE_GRAPHICS"), None)
                ]
            );
        } else {
            assert_eq!(
                environment,
                [(std::ffi::OsStr::new("NOTA_UI_LANGUAGE"), None)]
            );
        }
    }
}

fn splash(version: &str, day: (u32, u32), light: bool, size: egui::Vec2, dpi: f32) -> FullOutput {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut appearance = crate::theme::Appearance::default();
    if light {
        appearance.color_mode = crate::theme::ColorMode::Light;
    }
    crate::theme::apply_appearance(&ctx, false, appearance);
    let art = art::Art::new(version, day);
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(dpi);
    ctx.run(input, |ctx| art::show(ctx, Language::English, &art))
}

fn painted_art(version: &str, day: (u32, u32), light: bool) -> Vec<Shape> {
    splash(version, day, light, vec2(420.0, 300.0), 1.0)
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
    assert_eq!(only_paths(regular.clone()).len(), 24);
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

#[test]
fn f1926_release_and_holiday_strokes_match_the_reference_cards() {
    // First curve, one third along its samples, from SplashArtComposer at ea4778c2.
    for (version, winter, count, point) in [
        ("0.1.0", false, 24, pos2(188.2012, 257.0642)),
        ("0.1.1", false, 30, pos2(252.054, 212.2096)),
        ("0.1.2", false, 24, pos2(214.9267, 92.5752)),
        ("0.1.3", false, 31, pos2(128.3476, 155.7749)),
        ("0.1.4", false, 32, pos2(175.1263, 206.3343)),
        ("0.1.5", false, 32, pos2(148.62, 142.91)),
        ("0.1.6", false, 40, pos2(174.0429, 210.9422)),
        ("0.1.7", false, 36, pos2(244.6615, 186.7495)),
        ("dev🚀", false, 24, pos2(348.3495, 39.8479)),
        ("0.64.1", true, 58, pos2(198.5631, 247.1359)),
        ("0.1.1", true, 51, pos2(292.04, 52.1424)),
        ("0.1.2", true, 114, pos2(52.5892, 27.6533)),
        ("0.1.3", true, 276, pos2(206.1895, 102.2)),
    ] {
        let day = if winter { (1, 1) } else { (4, 30) };
        let shapes = painted_art(version, day, false);
        let paths: Vec<_> = shapes
            .iter()
            .filter_map(|shape| match shape {
                Shape::Path(path) => Some(&path.points),
                _ => None,
            })
            .collect();
        assert_eq!(paths.len(), count, "{version} {day:?}");
        let curve = paths.iter().find(|p| p.len() > 2).unwrap();
        assert!(
            curve[curve.len() / 3].distance(point) < 0.001,
            "{version} {day:?}"
        );
    }
}

#[test]
fn f1926_centered_card_keeps_the_heading_and_progress_clear_of_the_art() {
    use egui::accesskit::Role;
    for (version, x, y, width) in [
        ("0.1.0", 292.0, 150.0, 106.0),
        ("0.1.1", 22.0, 150.0, 106.0),
        ("0.1.2", 80.0, 252.0, 160.0),
    ] {
        for (size, dpi) in [(vec2(480.0, 360.0), 1.0), (vec2(940.0, 620.0), 2.0)] {
            let output = splash(version, (12, 24), false, size, dpi);
            let origin = (size - vec2(420.0, 300.0)) / 2.0;
            let nodes = &output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes;
            let bounds = |role, label| {
                let node = nodes
                    .iter()
                    .map(|(_, n)| n)
                    .find(|n| n.role() == role && n.label().or(n.value()) == Some(label))
                    .unwrap_or_else(|| panic!("missing {label}"));
                let r = node.bounds().unwrap();
                Rect::from_min_max(
                    pos2(r.x0 as f32, r.y0 as f32),
                    pos2(r.x1 as f32, r.y1 as f32),
                )
            };
            let heading = bounds(Role::Heading, "NDMS");
            let bar = bounds(Role::ProgressIndicator, "Preparing workspace…");
            assert!(has_label(&output, &format!("v{version}")));
            assert!((heading.left() - origin.x - x).abs() < 1.0);
            assert!((bar.left() - heading.left()).abs() < 1.0);
            assert!(heading.top() < origin.y + y && bar.top() > origin.y + y);
            assert_eq!(bar.size(), vec2(width, 3.0));
            for shape in output.shapes {
                if let Shape::Path(path) = shape.shape {
                    assert!(
                        path.points
                            .iter()
                            .all(|p| !heading.contains(*p) && !bar.contains(*p))
                    );
                }
            }
        }
    }
}

#[test]
fn f1926_slope_halo_horizon_and_corner_fades_reach_the_panel_behind_the_text() {
    // SplashGround + SplashFade.FallOff at ea4778c2, composited on the Studio Dark panel.
    for (version, day, samples) in [
        (
            "0.1.0",
            (6, 1),
            [(40, 20, [67, 62, 75]), (30, 280, [69, 57, 66])],
        ),
        (
            "0.1.0",
            (1, 1),
            [(180, 110, [75, 59, 67]), (80, 160, [67, 63, 77])],
        ),
        (
            "0.1.1",
            (6, 1),
            [(410, 220, [70, 84, 70]), (150, 150, [38, 40, 44])],
        ),
        (
            "0.1.2",
            (1, 1),
            [(210, 10, [68, 75, 95]), (210, 240, [38, 40, 44])],
        ),
        (
            "0.1.3",
            (1, 1),
            [(10, 10, [51, 62, 76]), (410, 120, [61, 60, 74])],
        ),
    ] {
        let shapes = painted_art(version, day, false);
        let mesh = shapes
            .iter()
            .find_map(|shape| match shape {
                Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            })
            .unwrap();
        assert!(mesh.is_valid());
        for (x, y, rgb) in samples {
            let pos = pos2(x as f32, y as f32);
            let nearest = mesh
                .vertices
                .iter()
                .min_by(|a, b| a.pos.distance_sq(pos).total_cmp(&b.pos.distance_sq(pos)))
                .unwrap();
            assert!(nearest.pos.distance(pos) < 1.0, "{version} {day:?} {pos:?}");
            assert_eq!(
                nearest.color.to_array()[..3],
                rgb,
                "{version} {day:?} {pos:?}"
            );
        }
    }
}

#[test]
fn f1926_resize_and_retheme_while_loading_keeps_progress_visible() {
    use crate::theme::{Appearance, ColorMode, apply_appearance};
    use egui::accesskit::Role;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let art = art::Art::new("0.1.2", (12, 31));
    let mut meshes = Vec::new();
    for (size, color_mode) in [
        (vec2(940.0, 620.0), ColorMode::Dark),
        (vec2(310.0, 190.0), ColorMode::Light),
        (vec2(350.0, 255.0), ColorMode::Light),
        (vec2(940.0, 620.0), ColorMode::Light),
    ] {
        apply_appearance(
            &ctx,
            false,
            Appearance {
                color_mode,
                text_step: 2,
                ..Appearance::default()
            },
        );
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
        let output = ctx.run(
            RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| art::show(ctx, Language::Japanese, &art),
        );
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let bar = nodes
            .iter()
            .map(|(_, n)| n)
            .find(|n| n.role() == Role::ProgressIndicator && n.label() == Some("作業画面を準備中…"))
            .unwrap();
        assert!(bar.numeric_value().is_none());
        let bounds = bar.bounds().unwrap();
        assert!(
            bounds.y1 <= f64::from(size.y) && bounds.x1 <= f64::from(size.x),
            "{size:?} {bounds:?}"
        );
        assert!(has_label(&output, "v0.1.2"));
        assert!(has_label(&output, "NDMS"));
        let mesh = output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) => Some(mesh),
            _ => None,
        });
        if size.x < 320.0 {
            assert!(mesh.is_none());
        } else {
            let mesh = mesh.unwrap();
            assert!(mesh.vertices.iter().all(|v| screen.contains(v.pos)));
            assert!(mesh.calc_bounds().center().distance(screen.center()) < 0.01);
            if size.x == 940.0 {
                meshes.push(mesh.clone());
            }
        }
    }
    assert_ne!(meshes[0], meshes[1]);
}
