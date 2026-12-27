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
fn settings_previews_current_and_classic_across_desktop_viewports_then_cancels() {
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

    // Exercise the three detached viewport draw callbacks with synthetic input.
    Context::set_immediate_viewport_renderer({
        let children = Rc::downgrade(&children);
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
            let output = ctx.run(input, |ctx| (viewport.viewport_ui_cb)(ctx));
            children
                .upgrade()
                .unwrap()
                .borrow_mut()
                .insert(viewport.builder.title.unwrap(), output);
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
    let floated = frame(&mut app, vec![widget(&docked, "Float", Action::Click)]);
    frame(
        &mut app,
        vec![widget(
            &floated,
            "Synth: Open this device in a separate window",
            Action::Click,
        )],
    );
    app.settings.open();

    let expect_viewports = |root: &FullOutput, classic, settings_open| {
        let children = children.borrow();
        assert_eq!(children.len(), 3);
        let backdrop = theme::surface(theme::BASE, classic);
        let ink = theme::surface(theme::INK, classic);
        for (title, label, text_color) in [
            ("NDMS Clip Editor", "Dock clip editor", ink),
            ("Mixer · NDMS", "Dock mixer", theme::MUTED),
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
    assert!(!app.settings.current.classic);
    expect_viewports(&classic, true, true);

    let focus = widget(&classic, "Current", Action::Focus);
    let focused = frame(&mut app, vec![focus]);
    let (current_id, current) = node(&focused, "Current");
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
    let accent = theme::surface(theme::AMBER, true);
    let selection = theme::surface(theme::AMBER_WELL, true);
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
    control_paint("Current", selection, accent);
    control_paint("Classic", selection, theme::surface(theme::LINE, true));

    frame(&mut app, vec![widget(&focused, "Current", Action::Click)]);
    let current = frame(&mut app, vec![]);
    assert!(!app.settings.preview().classic);
    expect_viewports(&current, false, true);
    frame(&mut app, vec![widget(&current, "Classic", Action::Click)]);
    let classic = frame(&mut app, vec![]);
    frame(&mut app, vec![widget(&classic, "Cancel", Action::Click)]);
    let restored = frame(&mut app, vec![]);
    assert!(!app.settings.is_open());
    assert!(!app.settings.preview().classic);
    assert_eq!(ctx.style().visuals.panel_fill, theme::BASE);
    expect_viewports(&restored, false, false);
}
