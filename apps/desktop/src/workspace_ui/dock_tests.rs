// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::{Event, FullOutput, Modifiers, Pos2, RawInput, Vec2, accesskit, pos2, vec2};

use super::super::{Context, Desktop, Rect, Workspace, install_offscreen};
use super::{BrowserSide, DetailPlacement, PointerButton};
use crate::settings::{Language, Preferences};

const BROWSER: &str = "Reset browser width";
const MIXER: &str = "Reset mixer height";
const CLIP: &str = "Reset clip editor height";

struct Harness {
    app: Desktop,
    context: Context,
    size: Vec2,
    time: f64,
}

impl Harness {
    fn new(preferences: Preferences) -> Self {
        let context = Context::default();
        context.enable_accesskit();
        install_offscreen(&context, false);
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "tracks": [{"type": 1, "name": "Keys",
                    "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": []}]}]
            }))
            .unwrap();
        let mut workspace = Workspace::new(document, &context, false);
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(workspace);
        app.browser_visible = true;
        app.settings.current = preferences;
        app.settings.current.language = Language::English;
        Self {
            app,
            context,
            size: vec2(1440.0, 900.0),
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.05;
        self.context.run(
            RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, &mut Vec::new()),
        )
    }

    fn edge(&mut self, edge: &str) -> Rect {
        rect(&self.frame(Vec::new()), edge).unwrap_or_else(|| panic!("missing {edge}"))
    }

    fn drag(&mut self, edge: &str, delta: Vec2, inset: Vec2) {
        let start = self.edge(edge).center() + inset;
        self.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
        let end = start + delta;
        self.frame(vec![Event::PointerMoved(end)]);
        self.frame(vec![pointer(end, false)]);
    }

    fn activate(&mut self, label: &str) {
        let output = self.frame(Vec::new());
        let target = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.label().map(|name| name.trim_end_matches([' ', '⏵'])) == Some(label)
                    && node.bounds().is_some())
                .then_some(id)
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            },
        )]);
    }

    fn reset(&mut self, edge: &str, inset: Vec2) {
        self.time += 1.0;
        let point = self.edge(edge).center() + inset;
        self.frame(vec![Event::PointerMoved(point)]);
        for _ in 0..2 {
            self.frame(vec![pointer(point, true)]);
            self.frame(vec![pointer(point, false)]);
        }
    }
}

fn pointer(point: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: point,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn rect(output: &FullOutput, label: &str) -> Option<Rect> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let bounds = tree.nodes.iter().find_map(|(_, node)| {
        (node.label() == Some(label))
            .then(|| node.bounds())
            .flatten()
    })?;
    Some(Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    ))
}

#[derive(Default)]
struct Storage(BTreeMap<String, String>);

impl eframe::Storage for Storage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn f2011_dock_edges_drag_reset_and_restore_after_the_window_grows() {
    let mut view = Harness::new(Preferences::default());
    let default_browser = view.edge(BROWSER).center();
    let default_mixer = view.edge(MIXER).center();
    view.drag(BROWSER, vec2(140.0, 0.0), vec2(-1.0, 0.0));
    view.drag(MIXER, vec2(0.0, -160.0), vec2(0.0, 1.0));
    let browser = view.edge(BROWSER).center();
    let mixer = view.edge(MIXER).center();
    assert!(browser.x > default_browser.x + 130.0);
    assert!(mixer.y < default_mixer.y - 150.0);

    view.size.y = 1120.0;
    view.app.editor_visible = true;
    let default_clip = view.edge(CLIP).center();
    assert!(view.edge(MIXER).bottom() < default_clip.y);
    view.drag(CLIP, vec2(0.0, -160.0), vec2(0.0, 1.0));
    let clip = view.edge(CLIP).center();
    assert!(clip.y < default_clip.y - 150.0);

    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    reopened.size = vec2(940.0, 620.0);
    assert!(reopened.edge(BROWSER).center().x < browser.x);
    assert!(reopened.edge(CLIP).center().y > clip.y - 280.0);
    reopened.app.editor_visible = false;
    assert!(reopened.edge(MIXER).center().y > mixer.y - 280.0);
    reopened.size = vec2(1440.0, 900.0);
    assert_eq!(reopened.edge(BROWSER).center().x, browser.x);
    assert_eq!(reopened.edge(MIXER).center().y, mixer.y);
    reopened.size.y = 1120.0;
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(CLIP).center().y, clip.y);

    reopened.reset(CLIP, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(CLIP).center().y, default_clip.y);
    reopened.size.y = 900.0;
    reopened.app.editor_visible = false;
    reopened.reset(MIXER, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(MIXER).center().y, default_mixer.y);
    reopened.reset(BROWSER, vec2(-1.0, 0.0));
    assert_eq!(reopened.edge(BROWSER).center().x, default_browser.x);
}

#[test]
fn f2112_right_browser_and_bottom_stack_preserve_working_edges() {
    let mut view = Harness::new(Preferences::default());
    view.app.editor_visible = true;
    assert_eq!(view.edge(CLIP).x_range(), 0.0..=view.size.x);
    view.app.settings.current.dock_placement.detail = DetailPlacement::Center;
    let center_clip = view.edge(CLIP);
    assert!(center_clip.left() > 250.0);
    assert_eq!(view.edge(MIXER).x_range(), center_clip.x_range());
    assert!(view.edge(BROWSER).bottom() > center_clip.top());
    let left_rail = rect(&view.frame(Vec::new()), "Track inspector").unwrap();
    assert!(left_rail.right() < 80.0);
    view.app.settings.current.dock_placement.browser = BrowserSide::Right;
    view.app.settings.current.dock_placement.detail = DetailPlacement::Bottom;

    let clip = view.edge(CLIP);
    let browser = view.edge(BROWSER);
    let mixer = view.edge(MIXER);
    assert_eq!(clip.left(), 0.0);
    assert_eq!(clip.right(), view.size.x);
    assert_eq!(mixer.x_range(), clip.x_range());
    assert!(browser.center().x > view.size.x - 300.0);
    let right_rail = rect(&view.frame(Vec::new()), "Track inspector").unwrap();
    assert!(right_rail.left() > view.size.x - 80.0);
    assert!(browser.bottom() <= mixer.center().y);
    assert!(mixer.bottom() < clip.top());
    view.drag(BROWSER, vec2(-85.0, 0.0), vec2(1.0, 0.0));
    assert!(view.edge(BROWSER).center().x < browser.center().x - 75.0);

    let frame = view.frame(Vec::new());
    let target = frame
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some(BROWSER))
        .unwrap()
        .0;
    view.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
    assert_eq!(view.edge(BROWSER).center().x, browser.center().x);
    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(BROWSER), browser);
    assert_eq!(reopened.edge(CLIP), clip);
    assert_eq!(reopened.edge(MIXER), mixer);
}

fn paints_tab_text(frame: &FullOutput, label: &str, bounds: Rect) -> bool {
    frame.shapes.iter().any(|shape| {
        matches!(&shape.shape, eframe::egui::Shape::Text(text)
            if text.galley.text() == label && bounds.contains(text.pos))
    })
}

#[test]
fn f1992_detail_tabs_switch_views_and_share_the_saved_editor_height() {
    let mut app = Harness::new(Preferences::default());
    app.size.y = 960.0;
    app.app.editor_visible = true;
    let clip = app.edge(CLIP);
    let frame = app.frame(Vec::new());
    let pattern_tab = rect(&frame, "Pattern").unwrap();
    assert!(pattern_tab.width() >= 32.0 && pattern_tab.height() >= 24.0);
    assert!(!paints_tab_text(&frame, "Pattern", pattern_tab));

    app.activate("Pattern");
    let pattern = app.edge(CLIP);
    assert_eq!(pattern.top() - clip.top(), 120.0);
    app.drag(CLIP, vec2(0.0, -72.0), vec2(0.0, 1.0));
    let dragged = app.edge(CLIP);
    assert!(dragged.top() < pattern.top() - 60.0);
    app.activate("Clip");
    assert_eq!(app.edge(CLIP), dragged);

    app.app.settings.open();
    app.activate("Text");
    app.activate("Apply");
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(
        &frame,
        "Pattern",
        rect(&frame, "Pattern").unwrap()
    ));

    let mut storage = Storage::default();
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    reopened.size = app.size;
    let frame = reopened.frame(Vec::new());
    assert!(paints_tab_text(
        &frame,
        "Pattern",
        rect(&frame, "Pattern").unwrap()
    ));
    assert_eq!(reopened.edge(CLIP), dragged);
    reopened.activate("Pattern");
    assert_eq!(reopened.edge(CLIP), dragged);
    reopened.reset(CLIP, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(CLIP), pattern);
    reopened.activate("Clip");
    assert_eq!(reopened.edge(CLIP), clip);
}

fn highlighted_detail(app: &mut Harness) -> Rect {
    let frame = app.frame(Vec::new());
    let preview = rect(&frame, "Layout preview").unwrap();
    let highlight = app.context.style().visuals.selection.stroke;
    frame
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            eframe::egui::Shape::Rect(tile)
                if preview.contains_rect(tile.rect) && tile.stroke == highlight =>
            {
                Some(tile.rect)
            }
            _ => None,
        })
        .expect("highlighted detail block in the layout schematic")
}

#[test]
fn f2112_settings_preview_and_apply_restore_an_explicit_legacy_center_layout() {
    let mut storage = Storage::default();
    eframe::Storage::set_string(
        &mut storage,
        "preferences",
        "(dock_placement:(browser:Right,clip_panel:Right,detail:Center))".into(),
    );
    let mut app = Harness::new(Preferences::load(Some(&storage)));
    app.app.editor_visible = true;
    let center = app.edge(CLIP);
    let right_browser = app.edge(BROWSER);
    assert!(center.right() < right_browser.right());
    app.app.settings.open();
    app.activate("Layout");
    let center_preview = highlighted_detail(&mut app);
    app.activate("Bottom");
    let bottom_preview = highlighted_detail(&mut app);
    assert!(bottom_preview.width() > center_preview.width());
    assert_eq!(bottom_preview.left(), center_preview.left());
    assert_eq!(app.edge(CLIP).right(), app.size.x);
    app.activate("Cancel");
    assert_eq!(app.edge(CLIP), center);

    app.app.settings.open();
    app.activate("Layout");
    app.activate("Bottom");
    app.activate("Apply");
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(CLIP).x_range(), 0.0..=app.size.x);
    assert_eq!(reopened.edge(BROWSER).center().x, right_browser.center().x);
    assert!(
        reopened.app.settings.current.dock_placement.clip_panel
            == crate::editor::ClipPanelSide::Right
    );
}

#[test]
fn f1992_show_devices_uses_the_bottom_dock_and_keeps_the_inspector_independent() {
    let mut app = Harness::new(Preferences::default());
    app.context
        .data_mut(|d| d.insert_temp(eframe::egui::Id::new("app-menu-test-platform"), true));
    app.activate("Menu");
    app.activate("View");
    app.activate("Show devices");
    let frame = app.frame(Vec::new());
    let mixer = rect(&frame, MIXER).unwrap();
    let close = rect(&frame, "Close dock").unwrap();
    let clip = rect(&frame, "Clip").unwrap();
    assert!(rect(&frame, "Inspector").is_some());
    assert!(mixer.bottom() < close.top());
    assert!(clip.left() < 200.0);
    assert!(rect(&frame, CLIP).is_none());
    app.activate("Clip");
    assert!(rect(&app.frame(Vec::new()), CLIP).is_some());

    app.size = vec2(650.0, 620.0);
    let frame = app.frame(Vec::new());
    let window = Rect::from_min_size(Pos2::ZERO, app.size);
    for control in ["Clip", "Pattern", "Close dock"] {
        assert!(
            window.contains_rect(rect(&frame, control).unwrap()),
            "{control}"
        );
    }
    assert!(rect(&frame, MIXER).is_none());
    app.size = vec2(1440.0, 900.0);
    assert!(rect(&app.frame(Vec::new()), MIXER).is_some());

    app.size = vec2(940.0, 620.0);
    assert!(rect(&app.frame(Vec::new()), MIXER).is_none());
    app.activate("Mixer");
    let frame = app.frame(Vec::new());
    assert!(rect(&frame, MIXER).is_some());
    assert!(rect(&frame, "Pop out").is_some());
    assert!(rect(&frame, CLIP).is_none());
}

fn choose_track_header_side(app: &mut Harness, side: &str) -> Rect {
    let frame = app.frame(Vec::new());
    let tree = frame.platform_output.accesskit_update.unwrap();
    let group = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == accesskit::Role::Label && node.value() == Some("Track headers")
        })
        .expect("Track headers row in Layout")
        .0;
    let bounds = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(side) && node.labelled_by().contains(&group))
        .and_then(|(_, node)| node.bounds())
        .expect("side choice labelled by the Track headers row");
    let pointer_at = pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    app.frame(vec![
        Event::PointerMoved(pointer_at),
        pointer(pointer_at, true),
    ]);
    app.frame(vec![pointer(pointer_at, false)]);
    highlighted_detail(app)
}

#[test]
fn f2112_track_header_draft_moves_both_views_and_only_apply_persists() {
    let mut storage = Storage::default();
    eframe::Storage::set_string(
        &mut storage,
        "preferences",
        "(dock_placement:(browser:Right,clip_panel:Right,detail:Center))".into(),
    );
    let mut app = Harness::new(Preferences::load(Some(&storage)));
    app.app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    let lane = "Keys arrangement lane";
    let slot = "Edit slot on Keys in scene 1";
    assert!(app.edge("Keys").right() <= app.edge(lane).left());
    app.app.view = crate::View::Session;
    assert!(app.edge("Keys").right() <= app.edge(slot).left());
    app.app.view = crate::View::Arrangement;

    app.app.settings.open();
    app.activate("Layout");
    let left_preview = choose_track_header_side(&mut app, "Left");
    let right_preview = choose_track_header_side(&mut app, "Right");
    assert!((left_preview.size() - right_preview.size()).length() < 0.01);
    assert_eq!(left_preview.top(), right_preview.top());
    assert!(left_preview.right() < right_preview.left());
    assert!(app.edge(lane).right() <= app.edge("Keys").left());
    app.app.view = crate::View::Session;
    assert!(app.edge(slot).right() <= app.edge("Keys").left());
    app.activate("Cancel");
    assert!(app.edge("Keys").right() <= app.edge(slot).left());

    app.app.settings.open();
    app.activate("Layout");
    choose_track_header_side(&mut app, "Right");
    eframe::App::save(&mut app.app, &mut storage);
    let mut saved_during_draft = Harness::new(Preferences::load(Some(&storage)));
    assert!(saved_during_draft.edge("Keys").right() <= saved_during_draft.edge(lane).left());

    app.activate("Apply");
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    assert!(reopened.edge(lane).right() <= reopened.edge("Keys").left());
    reopened.app.view = crate::View::Session;
    assert!(reopened.edge(slot).right() <= reopened.edge("Keys").left());
}

#[test]
fn f0170_view_menu_changes_the_same_preference_as_layout_settings() {
    let mut app = Harness::new(Preferences::default());
    app.app.settings.current.show_menu_bar = true;
    app.app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    app.size = vec2(940.0, 620.0);
    let lane = "Keys arrangement lane";
    let toggle = "Track headers on the right";
    assert!(app.edge("Keys").right() <= app.edge(lane).left());

    app.activate("View");
    app.activate(toggle);
    assert!(app.edge(lane).right() <= app.edge("Keys").left());

    let mut storage = Storage::default();
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.view = crate::View::Session;
    let slot = "Edit slot on Keys in scene 1";
    assert!(reopened.edge(slot).right() <= reopened.edge("Keys").left());

    reopened.app.settings.open();
    reopened.activate("Layout");
    let tree = reopened
        .frame(Vec::new())
        .platform_output
        .accesskit_update
        .unwrap();
    let (label, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.value() == Some("Track headers"))
        .unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some("Right")
            && node.labelled_by().contains(label)
            && node.toggled() == Some(accesskit::Toggled::True)
    }));

    choose_track_header_side(&mut reopened, "Left");
    reopened.activate("Apply");
    assert!(reopened.edge("Keys").right() <= reopened.edge(slot).left());
    reopened.activate("View");
    let tree = reopened
        .frame(Vec::new())
        .platform_output
        .accesskit_update
        .unwrap();
    let (_, checkbox) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(toggle))
        .unwrap();
    assert_eq!(checkbox.toggled(), Some(accesskit::Toggled::False));
}
