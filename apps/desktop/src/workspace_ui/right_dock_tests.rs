// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId, Role};
use egui::{Event, Modifiers, MouseWheelUnit, PointerButton, RawInput, Vec2};

struct Offscreen {
    ctx: Context,
    app: Desktop,
    size: Vec2,
    time: f64,
}

impl Offscreen {
    fn new(size: Vec2) -> Self {
        let ctx = Context::default();
        install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(
            ndms_project::ProjectDocument::new(),
            &ctx,
            false,
        ));
        app.settings.current.language = Language::English;
        app.settings.current.show_menu_bar = true;
        Self {
            ctx,
            app,
            size,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> Vec<(NodeId, Node)> {
        self.frame_output(events)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    }

    fn frame_output(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.time += 0.05;
        let mut actions = Vec::new();
        let output = self.ctx.run(
            RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut actions),
        );
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
        output
    }

    fn activate(&mut self, label: &str) {
        self.activate_role(label, None);
    }

    fn activate_role(&mut self, label: &str, role: Option<Role>) {
        let id = self
            .frame(Vec::new())
            .into_iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label)
                    && node.bounds().is_some()
                    && role.is_none_or(|role| node.role() == role))
                .then_some(id)
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: id,
            data: None,
        })]);
    }
}

fn bounds(nodes: &[(NodeId, Node)], label: &str) -> Rect {
    let bounds = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.label() == Some(label))
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap_or_else(|| panic!("Missing {label}"));
    Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

const SPLIT: &str = "Reset Scripts and Assistant split";

#[test]
fn f2310_dock_split_drags_resets_and_closes_independently() {
    let mut view = Offscreen::new(vec2(1280.0, 940.0));
    view.activate("Scripts");
    view.app.dispatch(Action::OpenAssistant, &view.ctx);
    let nodes = view.frame(Vec::new());
    let default = bounds(&nodes, SPLIT);
    let scripts = bounds(&nodes, "Close Scripts");
    let assistant = bounds(&nodes, "Close Assistant");
    assert!(scripts.bottom() < default.top() && default.bottom() < assistant.top());
    assert!(default.left() > 850.0 && default.right() <= view.size.x);
    assert_eq!(scripts.right(), assistant.right());

    let start = default.center();
    let end = start - vec2(0.0, 75.0);
    view.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
    view.frame(vec![Event::PointerMoved(end)]);
    view.frame(vec![pointer(end, false)]);
    let moved = bounds(&view.frame(Vec::new()), SPLIT);
    assert!(moved.center().y < default.center().y - 70.0);

    view.time += 1.0;
    for _ in 0..2 {
        view.frame(vec![
            Event::PointerMoved(moved.center()),
            pointer(moved.center(), true),
        ]);
        view.frame(vec![pointer(moved.center(), false)]);
    }
    assert_eq!(bounds(&view.frame(Vec::new()), SPLIT), default);

    view.activate("Close Scripts");
    let nodes = view.frame(Vec::new());
    assert!(!view.app.scripts_visible && view.app.assistant_visible);
    assert!(!nodes.iter().any(|(_, node)| node.label() == Some(SPLIT)));
    assert!(bounds(&nodes, "Close Assistant").top() < default.top());

    view.activate("Scripts");
    view.activate("Close Assistant");
    let nodes = view.frame(Vec::new());
    assert!(view.app.scripts_visible && !view.app.assistant_visible);
    assert_eq!(bounds(&nodes, "Close Scripts"), scripts);

    view.activate("View");
    view.activate_role("Scripts", Some(Role::CheckBox));
    assert!(!view.app.scripts_visible);
    view.activate("View");
    view.activate_role("Scripts", Some(Role::CheckBox));
    assert!(view.app.scripts_visible);
}

#[test]
fn f2310_palette_reopens_narrow_dock_and_preserves_unsaved_text() {
    let mut view = Offscreen::new(vec2(700.0, 740.0));
    view.activate("Scripts");
    view.activate("New script or tool");
    let nodes = view.frame(Vec::new());
    let header = bounds(&nodes, "Close Scripts");
    assert!(header.right() <= view.size.x && header.left() > 620.0);
    let name = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::TextInput && node.bounds().is_some()).then_some(node)
        })
        .expect("Script name input");
    let current_name = name.value().unwrap_or_default().to_owned();
    let box_rect = name.bounds().unwrap();
    let point = pos2(
        (box_rect.x0 as f32 + 10.0).min(header.left()),
        box_rect.y0 as f32 + 8.0,
    );
    view.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
    view.frame(vec![pointer(point, false)]);
    view.frame(vec![key(Key::End), Event::Text(" Dock draft".into())]);
    let nodes = view.frame(Vec::new());
    let edited = nodes
        .iter()
        .find_map(|(_, node)| node.value().filter(|value| value.contains(" Dock draft")))
        .expect("name changed")
        .to_owned();
    assert_ne!(edited, current_name);
    let focus = crate::focused_text(&view.ctx).expect("Draft input keeps keyboard focus");

    view.activate("Close Scripts");
    assert!(!view.app.scripts_visible);
    assert_ne!(crate::focused_text(&view.ctx), Some(focus));
    view.app.toggle_palette(&view.ctx);
    view.frame(Vec::new());
    view.frame(vec![Event::Text("show scripts".into())]);
    view.frame(vec![key(Key::Enter)]);
    let nodes = view.frame(Vec::new());
    assert!(view.app.scripts_visible && view.app.palette.is_none());
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some(edited.as_str()))
    );

    view.activate("Cancel");
    view.size.x = 490.0;
    let wrapped = view.frame(Vec::new());
    let import = bounds(&wrapped, "Import .notatool…");
    assert!(
        import.right() <= view.size.x
            && import.top() >= bounds(&wrapped, "New script or tool").bottom()
    );

    let close = bounds(&wrapped, "Close Scripts");
    assert!(close.right() <= view.size.x && close.left() > import.right());
}

#[test]
fn f2310_wide_controls_scroll_under_a_fixed_dock_header() {
    let view = Offscreen::new(vec2(490.0, 740.0));
    let mut time = 0.0;
    let mut frame = |events| {
        time += 0.05;
        view.ctx
            .run(
                RawInput {
                    events,
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, view.size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let mut area = ui.max_rect();
                        area.min.x = area.right() - 232.0;
                        pane(ui, area, SCRIPTS, "Scripts", "Close Scripts", |ui| {
                            ui.horizontal(|ui| {
                                let _ = ui.button("New script or tool");
                                let _ = ui.button("Import .notatool…");
                            });
                        });
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    };
    let nodes = frame(Vec::new());
    let close = bounds(&nodes, "Close Scripts");
    let before = bounds(&nodes, "Import .notatool…");
    let point = pos2(close.left() - 5.0, before.center().y);
    for _ in 0..4 {
        frame(vec![
            Event::PointerMoved(point),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(-100.0, 0.0),
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    let nodes = frame(Vec::new());
    let after = bounds(&nodes, "Import .notatool…");
    assert!(
        before.right() > view.size.x && after.right() <= view.size.x,
        "Import control should scroll fully into the visible dock: {before:?} → {after:?}",
    );
    assert_eq!(bounds(&nodes, "Close Scripts"), close);
}

#[test]
fn f2024_manual_search_walkthrough_reveals_view_without_an_edit() {
    let mut view = Offscreen::new(vec2(1280.0, 900.0));
    view.app.view = crate::View::Session;
    view.app.dispatch(Action::OpenAssistant, &view.ctx);
    let before = view.app.workspace.as_ref().unwrap().session.stamp();
    let playhead = view.app.playback.beat;
    let nodes = view.frame(vec![]);
    let search = nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::TextInput && node.placeholder() == Some("Search manual"))
                .then(|| node.bounds())
                .flatten()
        })
        .expect("manual search field");
    let at = pos2(
        ((search.x0 + search.x1) * 0.5) as f32,
        ((search.y0 + search.y1) * 0.5) as f32,
    );
    view.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    view.frame(vec![pointer(at, false)]);
    view.frame(vec![Event::Text("write a few notes".into())]);
    view.frame(vec![key(Key::Enter)]);

    let nodes = view.frame(vec![]);
    assert!(nodes.iter().any(|(_, node)| {
        node.value()
            .is_some_and(|label| label.contains("Write a few notes"))
    }));
    view.activate("Show me");
    assert_eq!(view.app.view, crate::View::Arrangement);
    let frame = view.frame_output(vec![]);
    let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );
    let arrangement = bounds(&nodes, "Arrangement");
    assert!(frame.shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Rect(rect) if rect.stroke.color == crate::theme::AMBER
            && rect.stroke.width == 2.0 && rect.rect.contains(arrangement.center())
    )));
    view.activate("Next");
    let nodes = view.frame(vec![]);
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.value() == Some("Step 2 of 3"))
    );
    assert!(nodes.iter().any(|(_, node)| node.value()
        == Some("First, select a MIDI clip and open it in the Clip editor.")));
    view.activate("Back");
    assert!(
        view.frame(vec![])
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );
    view.frame(vec![key(Key::Escape)]);
    assert!(
        !view
            .frame(vec![])
            .iter()
            .any(|(_, node)| node.value() == Some("Step 1 of 3"))
    );

    let session = &view.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), before);
    assert!(!session.can_undo());
    assert_eq!(view.app.playback.beat, playhead);
}
