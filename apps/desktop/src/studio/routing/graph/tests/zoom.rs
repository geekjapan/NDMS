// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, MouseWheelUnit, Pos2, Rect, pos2, vec2};

use super::{ProjectSession, Surface, egui, json, project};
use crate::studio::StudioState;

const POINT: Pos2 = pos2(700.0, 480.0);

fn song() -> ProjectSession {
    ProjectSession::new(project(json!([
        {"type":0, "name":"Bass", "devices":[{"name":"Bass Gain", "builtinKind":4}]},
        {"type":0, "name":"Pad", "devices":[{"name":"Pad Gain", "builtinKind":4}]}
    ])))
}

impl Surface {
    fn wheel(&mut self, session: &ProjectSession, up: bool, modifiers: Modifiers) {
        self.frame(session, vec![Event::PointerMoved(POINT)]);
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, if up { 1.0 } else { -1.0 }),
            modifiers,
        };
        self.frame(session, vec![wheel]);
        self.frame(session, vec![]);
    }

    fn scale(&self) -> f32 {
        self.studio.routing.canvas_transform.scaling
    }

    /// The world point under a position of the window.
    fn world(&self, session: &ProjectSession, at: Pos2) -> Pos2 {
        self.studio
            .routing
            .palette_position(Some(at), session.stamp(), self.selected)
            .unwrap()
    }

    fn screen(&self, name: &str) -> Rect {
        self.studio.routing.canvas_transform * self.bounds(name)
    }
}

// The scroll area puts the canvas on whole points.
fn near(a: Pos2, b: Pos2) -> bool {
    (a - b).abs().max_elem() <= 0.51
}

// ModularView.cs:2101-2136: 1.1 per notch, 25 % (3 % in the overview) to 250 %, and the point
// under the pointer stays where it is.
#[test]
fn f0317_the_wheel_zooms_around_the_pointer() {
    let session = song();
    for (view, minimum) in [("Routing graph", 0.03), ("Track diagram", 0.25)] {
        let mut canvas = Surface::new(&session);
        if view == "Track diagram" {
            canvas.click(&session, view);
            canvas.frame(&session, vec![]);
        }
        assert_eq!(canvas.scale(), 1.0);
        canvas.wheel(&session, true, Modifiers::NONE);
        assert_eq!(canvas.scale(), 1.0, "a plain wheel does not zoom");
        let before = canvas.world(&session, POINT);
        for (up, modifiers, scale) in [
            (true, Modifiers::CTRL, 1.1),
            (true, Modifiers::COMMAND, 1.21),
            (false, Modifiers::CTRL, 1.1),
            (false, Modifiers::CTRL, 1.0),
            (false, Modifiers::CTRL, 1.0 / 1.1),
        ] {
            canvas.wheel(&session, up, modifiers);
            assert!((canvas.scale() - scale).abs() < 1e-3, "{view} {scale}");
            let after = canvas.world(&session, POINT);
            assert!(near(before, after), "{view} {scale}: {before} {after}");
        }
        for (up, limit) in [(true, 2.5), (false, minimum)] {
            for _ in 0..60 {
                canvas.wheel(&session, up, Modifiers::CTRL);
            }
            assert!((canvas.scale() - limit).abs() < 1e-4, "{view} {limit}");
            let after = canvas.world(&session, POINT);
            assert!(near(before, after), "{view} {limit}: {before} {after}");
        }
    }
}

// ModularView.cs:2235-2236 and 2143: 1.15 around the middle, with the scale in per cent.
#[test]
fn f0317_the_buttons_zoom_around_the_middle_and_leave_fit() {
    let session = song();
    let mut canvas = Surface::new(&session);
    assert!(canvas.shows("100 %"));
    canvas.click(&session, "Zoom in");
    canvas.frame(&session, vec![]);
    canvas.frame(&session, vec![]);
    assert!(canvas.shows("115 %"));
    canvas.click(&session, "Zoom out");
    canvas.frame(&session, vec![]);
    canvas.frame(&session, vec![]);
    assert!(canvas.shows("100 %"));

    canvas.click(&session, "Fit");
    canvas.frame(&session, vec![]);
    let fitted = canvas.scale();
    canvas.click(&session, "Zoom in");
    canvas.frame(&session, vec![]);
    assert!(!canvas.studio.routing.fit);
    assert!((canvas.scale() - fitted * 1.15).abs() < 1e-3);
}

#[test]
fn f0317_a_node_follows_the_pointer_at_every_scale() {
    let session = song();
    let mut canvas = Surface::new(&session);
    for _ in 0..6 {
        canvas.click(&session, "Zoom out");
        canvas.frame(&session, vec![]);
    }
    canvas.frame(&session, vec![]);
    let before = canvas.screen("Pad Gain");
    let grip = before.left_center() + vec2(6.0, 0.0);
    let target = grip + vec2(60.0, 40.0);
    let commands = canvas.drag(&session, grip, target);
    assert!(commands.is_empty());
    canvas.frame(&session, vec![]);
    let after = canvas.screen("Pad Gain");
    let moved = after.min - before.min;
    assert!((moved - vec2(60.0, 40.0)).length() < 0.5, "{moved}");
}

// ModularView.cs:2609-2664 draws a map of 160 by 100 points, 14 points from the corner.
#[test]
fn f0317_the_map_shows_the_nodes_and_the_visible_part() {
    let session = song();
    let mut canvas = Surface::new(&session);
    let rects = |canvas: &Surface| {
        let transform = canvas.studio.routing.canvas_transform;
        canvas
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => Some(rect.rect),
                _ => None,
            })
            .flat_map(|rect| [rect, transform * rect])
            .collect::<Vec<_>>()
    };
    let map = |canvas: &Surface| {
        rects(canvas)
            .into_iter()
            .find(|rect| (rect.size() - vec2(160.0, 100.0)).length() < 0.1)
            .expect("map")
    };
    let first = map(&canvas);
    let inside = |canvas: &Surface| {
        rects(canvas)
            .into_iter()
            .filter(|rect| first.expand(0.1).contains_rect(*rect))
            .collect::<Vec<_>>()
    };
    let nodes = session.document().manifest()["tracks"]
        .as_array()
        .unwrap()
        .len()
        * 3
        + 2;
    assert!(inside(&canvas).len() >= nodes, "{}", inside(&canvas).len());
    for _ in 0..4 {
        canvas.wheel(&session, false, Modifiers::CTRL);
    }
    assert!((map(&canvas).min - first.min).length() < 0.5);
}

#[test]
fn f0317_the_scale_of_the_overview_is_saved_with_the_song() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().canonicalize().unwrap().join("Song.nota");
    let saved = ndms_storage::save_as(song().document(), &root).unwrap();
    let session = ProjectSession::new(saved);
    let mut canvas = Surface::new(&session);
    canvas.click(&session, "Zoom out");
    canvas.frame(&session, vec![]);
    canvas.frame(&session, vec![]);
    let scale = canvas.scale();
    assert!(scale < 1.0);
    canvas.studio.save_routing_layout(&session).unwrap();

    let canvas = Surface::with_studio(&session, StudioState::default());
    assert!((canvas.scale() - scale).abs() < 1e-6);
}
