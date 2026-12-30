// SPDX-License-Identifier: AGPL-3.0-only

use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

use eframe::egui::{
    Color32, Event, FullOutput, RawInput, Shape, ViewportId,
    accesskit::{Action, ActionRequest, Node, NodeId, Toggled},
};

use super::*;

fn widget(output: &FullOutput, label: &str, action: Action) -> Event {
    let (target, _) = node(output, label);
    Event::AccessKitActionRequest(ActionRequest {
        action,
        target,
        data: None,
    })
}

fn node<'a>(output: &'a FullOutput, label: &str) -> (NodeId, &'a Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| {
            (node.label().or(node.value()) == Some(label)).then_some((*id, node))
        })
        .unwrap_or_else(|| panic!("missing {label:?}"))
}

fn painted(output: &FullOutput, matches: impl Fn(&Shape) -> bool) -> bool {
    fn any(shape: &Shape, matches: &impl Fn(&Shape) -> bool) -> bool {
        matches(shape)
            || matches!(shape, Shape::Vec(shapes) if shapes.iter().any(|s| any(s, matches)))
    }
    output.shapes.iter().any(|s| any(&s.shape, &matches))
}

#[test]
fn f1898_piano_keys_device_cards_and_mixer_switch_with_the_palette_and_skin() {
    use ThemePreviewSurface::*;
    let ctx = Context::default();
    let mut app = sample_desktop(false, PianoRoll);
    let frame = |app: &mut Desktop, surface| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1120., 720.))),
                ..Default::default()
            },
            |ctx| draw(app, ctx, surface),
        )
    };
    let check = |app: &mut Desktop, data: &serde_json::Value| {
        let color = |role: &str| Color32::from_hex(data["colors"][role].as_str().unwrap()).unwrap();
        let roll = frame(app, PianoRoll);
        for key in ["KeyWhite", "KeyBlack"] {
            assert!(
                painted(&roll, |shape| matches!(shape, Shape::Rect(r)
                if r.rect.size() == vec2(43.,12.) && r.fill == color(key))),
                "{key} {}",
                data["name"]
            );
        }
        let device = frame(app, DeviceRack);
        assert!(
            painted(&device, |s| matches!(s, Shape::Rect(r)
            if r.fill == color("SurfaceCard") && r.rect.width() > 60.)),
            "device {}",
            data["name"]
        );
        let mixer = frame(app, Mixer);
        assert!(
            painted(&mixer, |s| matches!(s, Shape::Rect(r)
            if r.fill == color("Panel") && r.rect.height() > 50. && r.rect.width() < 220.)),
            "mixer {}",
            data["name"]
        );
    };
    for classic in [false, true] {
        app.settings.current.classic = classic;
        for palette in theme::Palette::LIGHT
            .into_iter()
            .chain(theme::Palette::DARK)
        {
            let appearance = &mut app.settings.current.appearance;
            if palette.is_light() {
                appearance.color_mode = theme::ColorMode::Light;
                appearance.light = palette;
            } else {
                appearance.color_mode = theme::ColorMode::Dark;
                appearance.dark = Some(palette);
            }
            app.settings.apply_stored_appearance(&ctx);
            check(&mut app, palette.data(classic));
        }
    }
    let mut data = theme::Palette::StudioLight.data(false).clone();
    data["id"] = json!("paint-fixture");
    for (role, color) in [
        ("KeyWhite", "#FFEEDD"),
        ("KeyBlack", "#C4C5C6"),
        ("SurfaceCard", "#FFF9FF"),
        ("Panel", "#F8EEFF"),
    ] {
        data["colors"][role] = json!(color);
    }
    let skin = ThemeDraft::parse(&data.to_string()).unwrap();
    let preview =
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::Classic, &skin, true).unwrap();
    check(&mut app, &data);
    drop(preview);
    check(&mut app, theme::Palette::EmberGraphite.data(true));
}

#[test]
fn mcp_mixer_preview_fits_every_strip_and_label_and_wears_the_theme() {
    let templates = theme::templates();
    for (look, template) in [
        (AppearanceLook::New, &templates.studio),
        (AppearanceLook::Classic, &templates.classic),
    ] {
        let mut draft = template.data().clone();
        draft["id"] = json!("mixer-fixture");
        draft["colors"]["Panel"] = json!("#204060");
        draft["colors"]["TextPrimary"] = json!("#F0F8FF");
        let draft = ThemeDraft::parse(&draft.to_string()).unwrap();
        let surface = ThemePreviewSurface::Mixer;
        let ctx = Context::default();
        let image = render_surface(&ctx, surface, look, &draft, None, None, &|| false)
            .unwrap()
            .color_image();
        assert_eq!(image.size, [1200, 520]);

        ctx.enable_accesskit();
        let skin = theme::SkinPreview::apply(&ctx, look, &draft, true).unwrap();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1200., 520.));
        let mut app = sample_desktop(look == AppearanceLook::Classic, surface);
        let mut frame = || {
            ctx.run(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| draw(&mut app, ctx, surface),
            )
        };
        frame();
        let output = frame();
        drop(skin);

        let bounds = |label: &str| {
            let bounds = node(&output, label).1.bounds().unwrap();
            Rect::from_min_max(
                egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
            )
        };
        for track in ["Keys", "Drums", "Bass", "Room"] {
            for control in [
                format!("Mixer · {track}"),
                format!("Sends for {track}"),
                format!("{track} gain, linear multiplier value"),
                format!("Mute {track}"),
                format!("Solo {track}"),
            ] {
                assert!(screen.contains_rect(bounds(&control)), "{look:?} {control}");
            }
        }
        for control in ["Master gain", "Compact", "MIDI routes"] {
            assert!(screen.contains_rect(bounds(control)), "{look:?} {control}");
        }

        let mut labels = Vec::new();
        for shape in &output.shapes {
            if let Shape::Text(text) = &shape.shape
                && !text.galley.text().is_empty()
            {
                // A strip scrolls its own short device list.
                let scrolls = shape.clip_rect.height() < 100.;
                let visible = shape.clip_rect.intersect(screen).expand(1.);
                let mut rect = text.galley.rect.translate(text.pos.to_vec2());
                // In a wrapped row the galley starts at the row's left edge, not at its text.
                rect.min.x = text.visual_bounding_rect().min.x;
                let label = text.galley.text();
                assert!(
                    scrolls || visible.contains_rect(rect),
                    "{look:?} cut {label:?} {rect:?}"
                );
                assert!(!text.galley.elided, "{look:?} shortened {label:?}");
                if !scrolls {
                    for (other, taken) in &labels {
                        // Line spacing may touch. Letters may not.
                        let overlap = rect.intersect(*taken);
                        let line = rect.height().min(taken.height());
                        assert!(
                            overlap.width() <= 1. || overlap.height() < line * 0.3,
                            "{look:?} {label:?} covers {other:?} at {overlap:?}"
                        );
                    }
                }
                labels.push((label.to_owned(), rect));
            }
        }
        let label = |name: &str| {
            labels
                .iter()
                .find_map(|(label, rect)| (label == name).then_some(*rect))
                .unwrap_or_else(|| panic!("{look:?} missing {name:?}"))
        };
        for name in [
            "Keys",
            "Drums",
            "Bass",
            "Room",
            "Master",
            "Sends",
            "Pan · L / R",
        ] {
            assert!(label(name).width() > 10., "{look:?} {name}");
        }

        let pixels = |rect: Rect| {
            let image = &image;
            (rect.top() as usize..rect.bottom() as usize).flat_map(move |y| {
                (rect.left() as usize..rect.right() as usize)
                    .map(move |x| image.pixels[y * image.size[0] + x])
            })
        };
        let near = |a: Color32, b: Color32| {
            a.to_array()
                .into_iter()
                .zip(b.to_array())
                .all(|(a, b)| a.abs_diff(b) <= 24)
        };
        let panel = Color32::from_rgb(0x20, 0x40, 0x60);
        let ink = Color32::from_rgb(0xF0, 0xF8, 0xFF);
        for track in ["Drums", "Bass", "Room"] {
            let title = pixels(label(track)).collect::<Vec<_>>();
            assert!(title.contains(&panel), "{look:?} {track} strip");
            assert!(
                title.iter().any(|&pixel| near(pixel, ink)),
                "{look:?} {track} title"
            );
        }
    }
}

#[test]
fn settings_wears_new_and_classic_across_desktop_viewports_and_keeps_the_choice() {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    ctx.set_embed_viewports(false);
    let mut app = sample_desktop(false, ThemePreviewSurface::Overview);
    app.inspector = crate::Inspector::Devices;
    app.show_inspector = true;
    app.editor_visible = true;
    app.show_mixer = true;
    app.detached = true;
    let children = Rc::new(RefCell::new(BTreeMap::new()));
    let clip_click = Rc::new(RefCell::new(None));

    // Exercise the three detached viewport draw callbacks with synthetic input.
    Context::set_immediate_viewport_renderer({
        let children = Rc::downgrade(&children);
        let clip_click = Rc::downgrade(&clip_click);
        move |ctx, mut viewport| {
            let mut input = RawInput {
                viewport_id: viewport.ids.this,
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    viewport.builder.inner_size.unwrap(),
                )),
                ..Default::default()
            };
            input.viewports.entry(viewport.ids.this).or_default().parent =
                Some(viewport.ids.parent);
            let title = viewport.builder.title.unwrap();
            if title == "NDMS Clip Editor" {
                input
                    .events
                    .extend(clip_click.upgrade().unwrap().borrow_mut().take());
            }
            let output = ctx.run(input, |ctx| (viewport.viewport_ui_cb)(ctx));
            children
                .upgrade()
                .unwrap()
                .borrow_mut()
                .insert(title, output);
        }
    });
    let frame = |app: &mut Desktop, events| {
        children.borrow_mut().clear();
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.draw(ctx, &mut actions);
                assert!(actions.is_empty());
            },
        )
    };

    let docked = frame(&mut app, vec![]);
    frame(&mut app, vec![widget(&docked, "Float", Action::Click)]);
    frame(&mut app, vec![]);
    *clip_click.borrow_mut() = Some(widget(
        &children.borrow()["NDMS Clip Editor"],
        "Synth: Open this device in a separate window",
        Action::Click,
    ));
    frame(&mut app, vec![]);
    assert!(clip_click.borrow().is_none());
    frame(&mut app, vec![]);
    node(&children.borrow()["Synth · Keys"], "Dock device editor");
    app.settings.open();

    let expect_viewports = |root: &FullOutput, classic, settings_open| {
        let children = children.borrow();
        assert_eq!(children.len(), 3);
        let backdrop = Color32::from_rgb(0x1E, 0x1F, 0x22);
        let ink = Color32::from_rgb(0xE8, 0xE9, 0xEB);
        let panel = if classic {
            Color32::from_rgb(0x2B, 0x2D, 0x31)
        } else {
            Color32::from_rgb(0x26, 0x28, 0x2C)
        };
        assert_eq!(ctx.style().visuals.window_fill, panel);
        for (title, label, text_color) in [
            ("NDMS Clip Editor", "Dock clip editor", ink),
            (
                "Mixer · NDMS",
                "Dock mixer",
                Color32::from_rgb(0xC0, 0xC4, 0xC9),
            ),
            (
                "Synth · Keys",
                if settings_open {
                    "Finish the active operation to edit devices."
                } else {
                    "Dock device editor"
                },
                ink,
            ),
        ] {
            let output = &children[title];
            node(output, label);
            assert!(
                painted(
                    output,
                    |shape| matches!(shape, Shape::Rect(r) if r.fill == backdrop)
                ),
                "{title}"
            );
            assert!(
                painted(output, |shape| matches!(shape, Shape::Text(t)
                if t.galley.text() == label && t.override_text_color.unwrap_or_else(|| {
                    let color = t.galley.job.sections[0].format.color;
                    if color == Color32::PLACEHOLDER { t.fallback_color } else { color }
                }) == text_color)),
                "{title}"
            );
        }
        assert_eq!(
            root.viewport_output
                .keys()
                .filter(|id| **id != ViewportId::ROOT)
                .count(),
            3,
        );
    };

    frame(&mut app, vec![]);
    let current = frame(&mut app, vec![]);
    expect_viewports(&current, false, true);
    frame(&mut app, vec![widget(&current, "Classic", Action::Click)]);
    let classic = frame(&mut app, vec![]);
    assert!(app.settings.preview().classic);
    // Kept as it is made (PreferencesWindow.cs:1161-1170).
    assert!(app.settings.current.classic);
    expect_viewports(&classic, true, true);

    let focus = widget(&classic, "New", Action::Focus);
    let focused = frame(&mut app, vec![focus]);
    let (current_id, current) = node(&focused, "New");
    assert_eq!(current.toggled(), Some(Toggled::False));
    assert_eq!(node(&focused, "Classic").1.toggled(), Some(Toggled::True));
    assert_eq!(
        focused
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .focus,
        current_id,
    );
    let accent = Color32::from_rgb(0xFF, 0x9F, 0x1C);
    let selection = Color32::from_rgb(0x4D, 0x3F, 0x2E);
    let control_paint = |label, fill: Color32, stroke: Color32| {
        let (_, node) = node(&focused, label);
        let bounds = node.bounds().unwrap();
        let center = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        );
        assert!(
            painted(&focused, |shape| matches!(shape, Shape::Rect(r)
            if r.rect.contains(center) && r.fill == fill && r.stroke.color == stroke)),
            "{label}"
        );
    };
    control_paint("New", selection, accent);
    control_paint("Classic", selection, Color32::from_rgb(0x45, 0x48, 0x4E));

    frame(&mut app, vec![widget(&focused, "New", Action::Click)]);
    let current = frame(&mut app, vec![]);
    assert!(!app.settings.preview().classic);
    expect_viewports(&current, false, true);
    frame(&mut app, vec![widget(&current, "Classic", Action::Click)]);
    let classic = frame(&mut app, vec![]);
    frame(&mut app, vec![widget(&classic, "Cancel", Action::Click)]);
    let kept = frame(&mut app, vec![]);
    assert!(!app.settings.is_open());
    assert!(app.settings.preview().classic);
    assert_eq!(
        ctx.style().visuals.panel_fill,
        Color32::from_rgb(0x1E, 0x1F, 0x22)
    );
    expect_viewports(&kept, true, false);
}

#[test]
fn built_in_appearance_paints_arrangement_and_keeps_or_reloads_preferences() {
    use eframe::egui::{TextStyle, Theme};

    use crate::settings::Preferences;

    #[derive(Default)]
    struct Storage(Option<String>);

    impl eframe::Storage for Storage {
        fn get_string(&self, _: &str) -> Option<String> {
            self.0.clone()
        }

        fn set_string(&mut self, _: &str, value: String) {
            self.0 = Some(value);
        }

        fn flush(&mut self) {}
    }

    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = sample_desktop(false, ThemePreviewSurface::Arrangement);
    let screen = Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 780.0)));
    let frame = |app: &mut Desktop, event: Option<Event>, os| {
        ctx.run(
            RawInput {
                screen_rect: screen,
                system_theme: Some(os),
                events: event.into_iter().collect(),
                ..Default::default()
            },
            |ctx| {
                app.settings.sync_os_appearance(ctx);
                draw(app, ctx, ThemePreviewSurface::Arrangement);
                app.settings_window(ctx, true, &mut Vec::new());
            },
        )
    };
    let pick = |app: &mut Desktop, output: &FullOutput, label, os| {
        frame(app, Some(widget(output, label, Action::Click)), os);
        frame(app, None, os)
    };
    let contains_fill = |frame: &FullOutput, fill| {
        painted(
            frame,
            |shape| matches!(shape, Shape::Rect(r) if r.fill == fill && r.rect.height() > 35. && r.rect.width() > 40.),
        )
    };
    let color = Color32::from_rgb;
    let ember_panel = color(0xEA, 0xE5, 0xD7);
    let ember_track = color(0x32, 0x81, 0x40);

    let initial = app.settings.current.clone();
    app.settings.open();
    let page = frame(&mut app, None, Theme::Light);
    let page = pick(&mut app, &page, "Ember Paper", Theme::Light);
    assert_eq!(ctx.style().visuals.window_fill, ember_panel);
    assert_eq!(ctx.theme(), Theme::Light);
    assert!(!contains_fill(&page, ember_track));

    let page = pick(&mut app, &page, "Solid", Theme::Light);
    assert!(contains_fill(&page, ember_track));
    let page = pick(&mut app, &page, "125%", Theme::Light);
    assert_eq!(ctx.zoom_factor(), 1.25);
    let page = pick(&mut app, &page, "Larger", Theme::Light);
    assert_eq!(ctx.style().text_styles[&TextStyle::Body].size, 14.0);
    // Each choice is kept as it is made (PreferencesWindow.cs:1008-1298).
    let page = pick(&mut app, &page, "Cancel", Theme::Light);
    assert_eq!(ctx.theme(), Theme::Light);
    assert_eq!(ctx.zoom_factor(), 1.25);
    assert_eq!(ctx.style().text_styles[&TextStyle::Body].size, 14.0);
    assert_eq!(ctx.style().visuals.window_fill, ember_panel);
    assert!(contains_fill(&page, ember_track));
    let mut storage = Storage::default();
    eframe::set_value(&mut storage, "preferences", &app.settings.current);
    let reloaded = Preferences::load(Some(&storage));
    assert_eq!(reloaded.appearance, app.settings.current.appearance);

    app.settings.current = initial;
    theme::apply_appearance(
        &ctx,
        app.settings.current.classic,
        app.settings.current.appearance,
    );
    app.settings.open();
    let page = frame(&mut app, None, Theme::Dark);
    let page = pick(&mut app, &page, "Follow system", Theme::Dark);
    let page = pick(&mut app, &page, "Ember Graphite", Theme::Dark);
    assert_eq!(ctx.style().visuals.window_fill, color(0x14, 0x13, 0x10));
    let page = pick(&mut app, &page, "Ember Paper", Theme::Dark);
    assert_eq!(ctx.theme(), Theme::Dark);
    let page = pick(&mut app, &page, "Violet", Theme::Dark);
    assert_eq!(ctx.style().visuals.window_fill, color(0x14, 0x13, 0x10));
    // Violet at this theme's lightness (Accent.cs:137).
    assert_eq!(theme::color(theme::AMBER), color(0xB2, 0x98, 0xFB));
    let page = pick(&mut app, &page, "Apply", Theme::Dark);
    assert!(!app.settings.is_open());
    assert!(!contains_fill(&page, ember_track));

    let mut storage = Storage::default();
    eframe::set_value(&mut storage, "preferences", &app.settings.current);
    app.settings.current = Preferences::load(Some(&storage));
    theme::apply_appearance(
        &ctx,
        app.settings.current.classic,
        app.settings.current.appearance,
    );
    frame(&mut app, None, Theme::Light);
    assert_eq!(ctx.style().visuals.window_fill, ember_panel);
    assert_eq!(ctx.theme(), Theme::Light);
    let light_violet = theme::color(theme::AMBER);
    assert_ne!(light_violet, color(0xAD, 0x77, 0x16));
    assert!(light_violet.b() > light_violet.r());
    frame(&mut app, None, Theme::Dark);
    assert_eq!(ctx.style().visuals.window_fill, color(0x14, 0x13, 0x10));
    assert_eq!(ctx.theme(), Theme::Dark);
}

#[test]
fn f1916_mcp_try_on_repaints_workspaces_and_restores_their_geometry() {
    use ThemePreviewSurface::*;
    use ndms_mcp::ThemeDraft;

    let layout = tempfile::tempdir().unwrap();
    std::fs::write(
        layout.path().join("track-view.json"),
        r#"{"automationShown":[]}"#,
    )
    .unwrap();
    let layout = layout.path().canonicalize().unwrap();
    for look in [AppearanceLook::New, AppearanceLook::Classic] {
        let classic = look == AppearanceLook::Classic;
        let ctx = Context::default();
        theme::install_offscreen(&ctx, classic);
        let mut app = sample_desktop(classic, Arrangement);
        let workspace = app.workspace.as_mut().unwrap();
        workspace.arrangement.set_automation_mode(true);
        workspace.arrangement.load_layout(&layout, &workspace.song);
        let mut meter = ndms_transport::MeterMarker::new(0, 4, 4);
        meter.grid_count = 8;
        meter.grid_accents = 1 << 3;
        workspace.song.meter = ndms_transport::MeterMap::new(&[meter]).unwrap();
        workspace.song.bars = workspace.song.meter.screen_bars();
        app.settings.current.arrangement_grid =
            serde_json::from_value(json!({"density": "Narrow"})).unwrap();
        let frame = |app: &mut Desktop, surface| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 720.))),
                    ..Default::default()
                },
                |ctx| draw(app, ctx, surface),
            )
        };
        let clip = |output: &FullOutput, corner| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Rect(r)
                    if r.corner_radius.nw == corner
                        && r.stroke.width == 1.5
                        && r.rect.width() > 40. =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
        };
        let lines = |output: &FullOutput, color, width| {
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::LineSegment { points, stroke }
                        if stroke.color == color
                            && stroke.width == width
                            && points[0].x == points[1].x =>
                    {
                        Some(*points)
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let panel = |output: &FullOutput, fill, corner| {
            painted(
                output,
                |shape| matches!(shape, Shape::Rect(r) if r.fill == fill && r.corner_radius.nw == corner),
            )
        };
        frame(&mut app, Arrangement);
        let stock_field = if classic { 3 } else { 4 };
        // Classic's own table has 3 for a group (Looks.cs 64).
        let group = if classic { 3 } else { 5 };
        let stock = frame(&mut app, Arrangement);
        let stock_clip = clip(&stock, stock_field).expect("selected Arrangement clip");
        let grid = Color32::from_rgb(0x3A, 0x3C, 0x41);
        let well = if classic {
            Color32::from_rgb(0x34, 0x36, 0x3b)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 14)
        };
        let stock_subbeats = lines(&stock, Color32::from_rgb(36, 37, 40), 1.0);
        let stock_beats = lines(&stock, Color32::from_rgb(42, 44, 48), 1.0);
        let stock_accents = lines(&stock, grid, 2.0);
        assert!(!stock_beats.is_empty());
        assert!(!stock_subbeats.is_empty());
        assert!(!stock_accents.is_empty());
        assert!(panel(&frame(&mut app, TopBar), well, group)); // NotaTheme.axaml:770

        let templates = theme::templates();
        let mut draft = if classic {
            &templates.classic
        } else {
            &templates.studio
        }
        .data()
        .clone();
        assert_eq!(draft["colors"]["MeterSafe"], "#87D5A6");
        assert_eq!(draft["colors"]["SurfaceCard"], "#1F2226");
        assert_eq!(draft["colors"]["GridBar"], "#2C3034");
        assert_eq!(draft["colors"]["GridBeat"], "#282B2F");
        assert_eq!(draft["colors"]["GridSubBeat"], "#232629");
        // Every colour of the file is worn (ThemeAccess.cs:165-171, NotaPalette.cs:351).
        let token = |file: &serde_json::Value, name: &str| {
            // A translucent colour is written with its alpha first.
            let hex = file["colors"][name].as_str().unwrap();
            let argb = u32::from_str_radix(&hex[1..], 16).unwrap();
            let [a, r, g, b] = argb.to_be_bytes();
            let a = if hex.len() == 7 { 255 } else { a };
            Color32::from_rgba_unmultiplied(r, g, b, a)
        };
        let [own_bar, own_beat, own_subbeat, own_well] =
            ["GridBar", "GridBeat", "GridSubBeat", "Well"].map(|name| token(&draft, name));
        let default = ThemeDraft::parse(&draft.to_string()).unwrap();
        assert!(app.settings.try_mcp_theme(&ctx, &default));
        let default_frame = frame(&mut app, Arrangement);
        assert_eq!(clip(&default_frame, stock_field), Some(stock_clip));
        assert_eq!(lines(&default_frame, own_bar, 2.0), stock_accents);
        assert_eq!(lines(&default_frame, own_beat, 1.0), stock_beats);
        assert_eq!(lines(&default_frame, own_subbeat, 1.0), stock_subbeats);
        assert!(panel(&frame(&mut app, TopBar), own_well, group));

        let bar = Color32::from_rgb(0xff, 0x33, 0x99);
        let mut single = draft.clone();
        single["id"] = json!("bar-only");
        single["colors"]["GridBar"] = json!("#FF3399");
        assert!(
            app.settings
                .try_mcp_theme(&ctx, &ThemeDraft::parse(&single.to_string()).unwrap())
        );
        let amended = frame(&mut app, Arrangement);
        assert_eq!(lines(&amended, bar, 2.0), stock_accents);
        assert!(!lines(&amended, bar, 1.0).is_empty());
        assert_eq!(lines(&amended, own_subbeat, 1.0), stock_subbeats);
        assert_eq!(clip(&amended, stock_field), Some(stock_clip));
        assert!(panel(&frame(&mut app, TopBar), own_well, group));

        let mut cross_look = if classic {
            templates.studio.data()
        } else {
            templates.classic.data()
        }
        .clone();
        cross_look["id"] = json!("bar-only-cross-look");
        cross_look["colors"]["GridBar"] = single["colors"]["GridBar"].clone();
        assert!(
            app.settings
                .try_mcp_theme(&ctx, &ThemeDraft::parse(&cross_look.to_string()).unwrap())
        );
        assert_eq!(ctx.style().visuals.window_fill, token(&cross_look, "Panel"));
        assert_eq!(lines(&frame(&mut app, Arrangement), bar, 2.), stock_accents);

        draft["id"] = json!("synthetic-theme");
        draft["kind"] = json!("light");
        draft["radius"] = json!({
            "scale": 1.5,
            "steps": {"card": 11, "group": 8, "cell": 12, "valueBar": 9, "switch": 6, "fine": 0}
        });
        draft["colors"]["Well"] = json!("#224466");
        draft["colors"]["SurfaceCard"] = json!("#223355");
        draft["colors"]["GridBar"] = json!("#FF3399");
        draft["colors"]["GridBeat"] = json!("#32B5B4");
        draft["colors"]["GridSubBeat"] = json!("#3355CC");
        draft["colors"]["TrackOff"] = json!("#3C4F66");
        draft["colors"]["SelHeaderBg"] = json!("#223326"); // ArrangementView.cs:2786
        let set = ThemeDraft::parse(&draft.to_string()).unwrap();
        assert!(app.settings.try_mcp_theme(&ctx, &set));
        assert_eq!(ctx.theme(), egui::Theme::Light);
        let visuals = &ctx.style().visuals;
        assert_eq!(visuals.window_corner_radius.nw, 11);
        assert_eq!(visuals.widgets.inactive.corner_radius.nw, 9); // SkinGeometry.cs:36,61
        let arrangement = frame(&mut app, Arrangement);
        let scaled_field = 9;
        assert_eq!(clip(&arrangement, scaled_field), Some(stock_clip));
        assert_eq!(clip(&arrangement, 12), None);
        assert!(panel(&arrangement, Color32::from_rgb(0x3c, 0x4f, 0x66), 6));
        assert!(panel(&arrangement, Color32::from_rgb(0x22, 0x33, 0x26), 0));
        assert_eq!(lines(&arrangement, bar, 2.0), stock_accents);
        let subbeat = Color32::from_rgb(0x33, 0x55, 0xcc);
        let beat = Color32::from_rgb(0x32, 0xb5, 0xb4);
        assert_eq!(lines(&arrangement, subbeat, 1.0), stock_subbeats);
        let beats = lines(&arrangement, beat, 1.0);
        assert_eq!(beats, stock_beats);
        assert!(beats.iter().all(|points| !stock_subbeats.contains(points)));
        assert!(lines(&arrangement, beat, 2.0).is_empty());
        let control = token(&draft, "SurfaceRaised");
        assert!(painted(&arrangement, |shape| {
            matches!(shape, Shape::Rect(r)
                if r.corner_radius.nw == 12 && r.fill == control && r.stroke.width == 1.)
        }));
        assert!(panel(
            &frame(&mut app, TopBar),
            Color32::from_rgb(0x22, 0x44, 0x66),
            8
        ));
        let mixer = frame(&mut app, Mixer);
        assert!(panel(&mixer, token(&draft, "Well"), 9));
        assert!(painted(&mixer, |shape| {
            matches!(shape, Shape::Rect(r) if r.rect.width() == 5. && r.rect.height() == 16. && r.corner_radius == egui::CornerRadius::ZERO)
        }));
        let rack = frame(&mut app, DeviceRack);
        assert!(panel(&rack, Color32::from_rgb(0x22, 0x33, 0x55), 11));

        draft["radius"]["steps"]["field"] = json!(7);
        let explicit = ThemeDraft::parse(&draft.to_string()).unwrap();
        assert!(app.settings.try_mcp_theme(&ctx, &explicit));
        assert_eq!(clip(&frame(&mut app, Arrangement), 7), Some(stock_clip));

        let mut unmapped = draft.clone();
        unmapped["id"] = json!("unmapped-token");
        unmapped["colors"]["SystemAccentLight1"] = json!("#123456");
        assert!(
            app.settings
                .try_mcp_theme(&ctx, &ThemeDraft::parse(&unmapped.to_string()).unwrap())
        );
        assert_eq!(app.settings.mcp_preview_id(), Some("unmapped-token"));
        draft["radius"]["steps"]["switch"] = json!(25);
        assert!(ThemeDraft::parse(&draft.to_string()).is_err());

        app.settings.revert_mcp_theme();
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(app.settings.mcp_preview_id(), None);
        let restored = frame(&mut app, Arrangement);
        assert_eq!(clip(&restored, stock_field), Some(stock_clip));
        assert_eq!(clip(&restored, 12), None);
        assert_eq!(lines(&restored, grid, 2.0), stock_accents);
        assert!(!panel(&restored, Color32::from_rgb(0x3c, 0x4f, 0x66), 6));
        assert!(panel(&frame(&mut app, Mixer), well, 2));
        assert!(panel(&frame(&mut app, TopBar), well, group));
        assert!(!panel(
            &frame(&mut app, DeviceRack),
            Color32::from_rgb(0x22, 0x33, 0x55),
            11
        ));

        app.settings.current.appearance.dark = Some(theme::Palette::EmberGraphite);
        app.settings.apply_stored_appearance(&ctx);
        let preset = ctx.style().visuals.clone();
        assert_eq!(preset.window_fill, Color32::from_rgb(0x14, 0x13, 0x10));
        assert!(
            app.settings
                .try_mcp_theme(&ctx, &ThemeDraft::parse(&single.to_string()).unwrap())
        );
        assert_eq!(ctx.style().visuals.window_fill, token(&single, "Panel"));
        assert_eq!(lines(&frame(&mut app, Arrangement), bar, 2.), stock_accents);
        app.settings.revert_mcp_theme();
        assert_eq!(ctx.style().visuals, preset);
    }
}

#[test]
fn f1916_mcp_try_on_paints_active_controls_and_accented_labels() {
    use eframe::egui::{Modifiers, PointerButton};
    use ndms_mcp::ThemeDraft;

    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let mut app = sample_desktop(false, ThemePreviewSurface::TopBar);
    let frame = |events| {
        let mut button = Rect::NOTHING;
        let output = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    button = ui.button("Hold").rect;
                    ui.add(theme::primary_button("Apply"));
                });
            },
        );
        (output, button)
    };
    let ink = |output: &FullOutput, color| {
        painted(output, |shape| {
            matches!(shape, Shape::Text(t)
                if t.galley.text() == "Apply"
                    && t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color) == color)
        })
    };
    let active = Color32::from_rgb(0x11, 0x43, 0x72);
    let accent_ink = Color32::from_rgb(0x2a, 0x01, 0x28);
    let stock = frame(vec![]).0;
    let studio_ink = Color32::from_rgb(0x17, 0x18, 0x1A);
    assert!(ink(&stock, studio_ink));

    let mut draft = theme::templates().studio.data().clone();
    draft["colors"]["SurfaceActive"] = json!("#114372");
    draft["colors"]["TextOnAccent"] = json!("#2A0128");
    let draft = ThemeDraft::parse(&draft.to_string()).unwrap();
    assert!(app.settings.try_mcp_theme(&ctx, &draft));

    let (trial, button) = frame(vec![]);
    let button_has_fill = |output: &FullOutput, fill| {
        painted(
            output,
            |shape| matches!(shape, Shape::Rect(r) if r.rect == button && r.fill == fill),
        )
    };
    assert!(ink(&trial, accent_ink));
    assert!(!button_has_fill(&trial, active));

    let press = |pressed| Event::PointerButton {
        pos: button.center(),
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let pressed = frame(vec![Event::PointerMoved(button.center()), press(true)]).0;
    assert!(button_has_fill(&pressed, active));
    frame(vec![press(false)]);

    app.settings.revert_mcp_theme();
    let restored = frame(vec![press(true)]).0;
    assert!(!button_has_fill(&restored, active));
    assert!(ink(&restored, studio_ink));

    {
        // A chosen accent brings its own ink (Accent.cs:164).
        let mut chosen = app.settings.current.appearance;
        chosen.accent = theme::Accent::Sky;
        theme::apply_appearance(&ctx, false, chosen);
        let preview = theme::SkinPreview::apply(&ctx, AppearanceLook::New, &draft, false).unwrap();
        assert!(ink(&frame(vec![press(false)]).0, studio_ink));
        drop(preview);
        theme::apply_appearance(&ctx, false, app.settings.current.appearance);
    }

    let mut paired = theme::templates().studio.data().clone();
    assert_eq!(paired["colors"]["TextOnAccent"], "#000000");
    assert_eq!(paired["colors"]["SurfaceActive"], "#473122");
    paired["colors"]["Accent"] = json!("#000038");
    paired["colors"]["AccentSoft"] = json!("#19364F");
    let paired = ThemeDraft::parse(&paired.to_string()).unwrap();
    assert!(app.settings.try_mcp_theme(&ctx, &paired));
    let paired_trial = frame(vec![press(true)]).0;
    assert_eq!(
        (
            ink(&paired_trial, Color32::BLACK),
            button_has_fill(&paired_trial, theme::AMBER_WELL),
        ),
        (true, true),
        "keep the supplied ink and pressed fill when their paired accents change"
    );
}

#[test]
fn f1916_offscreen_preview_rasterizes_both_font_roles_and_scaled_and_explicit_radii() {
    let mut draft = theme::templates().studio.data().clone();
    draft["id"] = json!("synthetic-offscreen-skin");
    draft["formatVersion"] = json!(3);
    let render = |draft: &serde_json::Value| {
        let ctx = Context::default();
        theme::mock_fonts(&ctx);
        let file = ThemeDraft::parse(&draft.to_string()).unwrap();
        let image = render_surface(
            &ctx,
            ThemePreviewSurface::TopBar,
            AppearanceLook::New,
            &file,
            None,
            None,
            &|| false,
        )
        .and_then(Canvas::png)
        .unwrap();
        assert!(image.starts_with(b"\x89PNG\r\n\x1a\n"));
        image
    };
    let stock = render(&draft);
    draft["font"] = json!({"family":"Example Words", "values":"Example Values"});
    let words = render(&draft);
    assert!(
        stock != words,
        "body font changes the PNG while readouts retain Geist"
    );

    draft["font"] = json!({"values":"Example Words"});
    let values = render(&draft);
    assert!(
        stock != values,
        "readout font changes the PNG while the body retains Geist"
    );
    assert!(
        words != values,
        "body and readout roles paint different text"
    );

    draft.as_object_mut().unwrap().remove("font");
    draft["radius"] = json!({"scale":0});
    let squared = render(&draft);
    assert!(squared != stock, "scale zero squares the Top Bar controls");

    draft["radius"]["steps"] = json!({"group":5});
    let explicit = render(&draft);
    assert!(
        explicit != squared,
        "the Group override rounds the Top Bar well"
    );
    assert!(explicit != stock, "controls outside Group remain square");

    draft["radius"] = theme::templates().studio.data()["radius"].clone();
    assert!(
        render(&draft) == stock,
        "clearing the changes restores the preview"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires system DejaVu Serif and DejaVu Sans Mono"]
fn f1916_installed_fonts_change_the_offscreen_png_independently() {
    let render = |font| {
        let mut draft = theme::templates().studio.data().clone();
        draft["id"] = json!("installed-fonts");
        draft["formatVersion"] = json!(3);
        draft["font"] = font;
        let file = ThemeDraft::parse(&draft.to_string()).unwrap();
        let ctx = Context::default();
        theme::use_installed_fonts(&ctx);
        render_surface(
            &ctx,
            ThemePreviewSurface::TopBar,
            AppearanceLook::New,
            &file,
            None,
            None,
            &|| false,
        )
        .and_then(Canvas::png)
        .unwrap()
    };
    let both = render(json!({"family":"DejaVu Serif", "values":"DejaVu Sans Mono"}));
    let body = render(json!({"family":"DejaVu Serif"}));
    let values = render(json!({"values":"DejaVu Sans Mono"}));
    assert!(both != body, "numeric readouts kept the default face");
    assert!(both != values, "body labels kept the default face");
}

#[test]
fn f1984_settings_switch_uses_the_skin_for_both_positions() {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let mut draft = theme::templates().studio.data().clone();
    draft["id"] = json!("switch-preview");
    draft["formatVersion"] = json!(3);
    draft["colors"]["TextSecondary"] = json!("#BADACE");
    draft["colors"]["SurfaceDeep"] = json!("#123456");
    draft["colors"]["WellTrack"] = json!("#252627");
    draft["colors"]["TextTertiary"] = json!("#D0D1D2");
    draft["radius"]["steps"]["switch"] = json!(6);
    draft["radius"]["steps"]["fine"] = json!(4);
    let draft = ndms_mcp::theme_template(draft).unwrap();
    let _skin = theme::SkinPreview::apply(&ctx, AppearanceLook::New, &draft, true).unwrap();
    for (mut on, track, knob) in [
        (false, [0x25, 0x26, 0x27], [0xd0, 0xd1, 0xd2]),
        (true, [0xba, 0xda, 0xce], [0x12, 0x34, 0x56]),
    ] {
        let output = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::settings::settings_switch(ui, &mut on, "Edited only");
            });
        });
        for (size, [r, g, b], radius) in [(vec2(28., 16.), track, 6), (vec2(12., 12.), knob, 4)] {
            assert!(painted(&output, |s| matches!(s, Shape::Rect(rect)
                if rect.rect.size() == size && rect.fill == Color32::from_rgb(r,g,b)
                && rect.corner_radius == egui::CornerRadius::same(radius))));
        }
    }
}

#[test]
fn f1916_text_size_changes_editors_but_keeps_device_card_text_fixed() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = sample_desktop(false, ThemePreviewSurface::DeviceRack);
    let mut frame = |events| {
        ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850., 1400.))),
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::bottom("outside").show(ctx, |ui| {
                    ui.text_edit_singleline(&mut "Input".to_owned());
                    ui.label(theme::digits("Readout", 12.));
                });
                draw(&mut app, ctx, ThemePreviewSurface::DeviceRack);
            },
        )
    };
    theme::install_offscreen(&ctx, false);
    let closed = frame(vec![]);
    frame(vec![widget(&closed, "Synth", Action::Click)]);
    for (step, _) in theme::TEXT_STEPS {
        theme::apply_appearance(
            &ctx,
            false,
            theme::Appearance {
                text_step: step,
                ..Default::default()
            },
        );
        let output = frame(vec![]);
        assert_eq!(theme::numeric(12.).size, 12. + f32::from(step));
        for (label, size) in [
            ("Synth", 13.),
            // The key at the end of the header (DeviceChainView.Shell.cs:271).
            ("×", 13.),
            ("Input", 13. + f32::from(step)),
            ("Readout", 12. + f32::from(step)),
        ] {
            assert!(
                painted(&output, |s| matches!(s, Shape::Text(text)
                if text.galley.text() == label && text.galley.job.sections[0].format.font_id.size == size)),
                "{label} should have size {size} at step {step}"
            );
        }
    }
}

fn capture_theme(app: &Desktop, ctx: &Context, surfaces: &[&str]) -> Vec<Vec<u8>> {
    use ndms_mcp::{HostAction, ThemeAction, parse_script_theme_action};
    let args = json!({
        "theme": theme::templates().studio.data().to_string(),
        "surfaces": surfaces,
    });
    let HostAction::Theme(ThemeAction::Render(preview)) =
        parse_script_theme_action("preview_theme", &args, None).unwrap()
    else {
        unreachable!()
    };
    let scene = app.theme_preview_scene(ctx, &preview);
    std::thread::scope(|scope| {
        scope
            .spawn(|| render_theme(&preview, scene, || false))
            .join()
            .unwrap()
            .unwrap()
    })
}

#[test]
fn live_theme_preview_respects_window_size_and_the_browser_filter() {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let mut app = sample_desktop(false, ThemePreviewSurface::Overview);
    let frame = |app: &mut Desktop, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.))),
                events,
                ..Default::default()
            },
            |ctx| app.draw(ctx, &mut Vec::new()),
        )
    };
    frame(&mut app, vec![]);
    let output = frame(&mut app, vec![]);
    let images = capture_theme(&app, &ctx, &["overview", "top-bar", "browser"]);
    let dimensions = |png: &[u8]| {
        let reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let info = reader.info();
        (info.width, info.height)
    };
    assert_eq!(dimensions(&images[0]), (1920, 1080));
    for (id, image) in ["transport", "sample-browser"]
        .into_iter()
        .zip(&images[1..])
    {
        let rect = egui::panel::PanelState::load(&ctx, id.into()).unwrap().rect;
        assert_eq!(
            dimensions(image),
            (rect.width().round() as u32, rect.height().round() as u32)
        );
    }
    frame(&mut app, vec![widget(&output, "Loops", Action::Click)]);
    let filtered = capture_theme(&app, &ctx, &["browser"]);
    assert!(
        images[2] != filtered[0],
        "the sample filter must affect the browser preview"
    );
}

#[test]
fn theme_preview_reflects_the_open_workspace_without_editing_it_or_its_audio() {
    use ndms_session::Command;
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "name":"Visible project track","type":1,"instrument":{"kind":0},
        "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.7}]}]
    }]);
    app.workspace = Some(Workspace::new(
        document.with_manifest(manifest).unwrap(),
        &ctx,
        false,
    ));
    app.browser_visible = true;
    let audio = |app: &Desktop| {
        ndms_engine::Renderer::prepare(app.workspace.as_ref().unwrap().session.document(), 48000)
            .unwrap()
            .render(1024, 128)
            .unwrap()
            .frames
    };
    let capture = |app: &Desktop| {
        capture_theme(
            app,
            &ctx,
            &["overview", "top-bar", "arrangement", "browser"],
        )
    };
    let original = audio(&app);
    assert!(original.iter().flatten().any(|s| *s != 0.));
    let before = capture(&app);
    let workspace = app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    workspace
        .session
        .apply(
            workspace.session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed project track".into(),
            }],
        )
        .unwrap();
    workspace.refresh();
    let renamed = capture(&app);
    assert!(
        before[0] != renamed[0],
        "overview must show the renamed track"
    );
    assert!(
        before[2] == renamed[2],
        "the arrangement sample stays deterministic"
    );

    app.playback.beat = 1.25;
    app.browser.reveal_manual_tab("ui:browser.tab.instruments");
    let session = &app.workspace.as_ref().unwrap().session;
    let stamp = session.stamp();
    let edited = session.document().manifest().clone();
    let changed = capture(&app);
    assert!(renamed[1] != changed[1], "transport position is visible");
    assert!(renamed[3] != changed[3], "active browser tab is visible");
    assert!(renamed[2] == changed[2]);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &edited);
    assert_eq!(audio(&app), original);
    assert_eq!(app.playback.beat, 1.25);

    let workspace = app.workspace.as_mut().unwrap();
    let undone = workspace.session.undo(stamp).unwrap();
    assert_eq!(
        workspace.session.document().manifest()["tracks"][0]["name"],
        "Visible project track"
    );
    let _ = capture(&app);
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.redo(undone).unwrap();
    assert_eq!(session.document().manifest(), &edited);
    assert_eq!(audio(&app), original);
}

/// Looks.cs 61-80: Classic brings its own corners unless the theme file has some.
#[test]
fn f1908_classic_corners_come_from_its_table_until_a_theme_brings_its_own() {
    use theme::RadiusStep::*;
    let ctx = Context::default();
    let steps = [Card, Group, Field, Cell, ValueBar, Switch, Fine];
    let corners = || steps.map(|step| theme::radius(step, 6));
    let classic = [3, 3, 3, 2, 2, 2, 2];
    theme::install_offscreen(&ctx, false);
    assert_eq!(corners(), [6; 7]);
    theme::install_offscreen(&ctx, true);
    assert_eq!(corners(), classic);

    let mut data = theme::Palette::StudioLight.data(true).clone();
    data["id"] = json!("corner-fixture");
    data["formatVersion"] = json!(2);
    data.as_object_mut().unwrap().remove("radius");
    let wear = |data: &serde_json::Value| {
        let skin = ThemeDraft::parse(&data.to_string()).unwrap();
        theme::SkinPreview::wear_user(&ctx, AppearanceLook::Classic, &skin, true).unwrap()
    };
    let skin = wear(&data);
    assert_eq!(corners(), classic);
    drop(skin);
    data["radius"] = json!({"scale": 2.0, "steps": {"card": 9}});
    let skin = wear(&data);
    assert_eq!(corners(), [9, 14, 12, 10, 8, 6, 4]);
    drop(skin);
    assert_eq!(corners(), classic);

    // A device card and a settings switch follow the table.
    let mut app = sample_desktop(true, ThemePreviewSurface::DeviceRack);
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1120., 720.))),
            ..Default::default()
        },
        |ctx| draw(&mut app, ctx, ThemePreviewSurface::DeviceRack),
    );
    let card = theme::role_color("SurfaceCard", theme::color(theme::PANEL));
    assert!(
        painted(&output, |shape| matches!(shape, Shape::Rect(r)
            if r.fill == card && r.rect.width() > 60. && r.rect.height() > 60.
                && r.corner_radius == egui::CornerRadius::same(3))),
        "the device card has no corner of 3"
    );
    theme::install_offscreen(&ctx, false);
    assert_eq!(corners(), [6; 7]);
}

/// DragNumber.cs 42 and 51, NotaThemeService.cs 87-93.
#[test]
fn f1908_numbers_that_can_be_typed_wear_the_face_of_the_readouts() {
    let ctx = Context::default();
    for classic in [false, true] {
        theme::install_offscreen(&ctx, classic);
        // The first frame loads the fonts.
        let _ = ctx.run(RawInput::default(), |_| {});
        let mut style = (*ctx.style()).clone();
        for size in [None, Some(11.0), Some(9.0)] {
            if let Some(size) = size {
                theme::number_fields(&mut style, size);
            }
            let font = style.drag_value_text_style.resolve(&style);
            assert_eq!(font.family, egui::FontFamily::Monospace);
            let widths =
                ctx.fonts_mut(|fonts| ['1', '8'].map(|digit| fonts.glyph_width(&font, digit)));
            assert_eq!(widths[0] == widths[1], classic, "{classic} {widths:?}");
        }
    }
}
