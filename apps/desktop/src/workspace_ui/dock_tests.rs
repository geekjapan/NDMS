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

    view.app.editor_visible = true;
    let default_clip = view.edge(CLIP).center();
    assert!(rect(&view.frame(Vec::new()), MIXER).is_none());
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
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(CLIP).center().y, clip.y);

    reopened.reset(CLIP, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(CLIP).center().y, default_clip.y);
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
    let center_clip = view.edge(CLIP);
    assert!(center_clip.left() > 250.0);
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
