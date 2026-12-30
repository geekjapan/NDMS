// SPDX-License-Identifier: AGPL-3.0-only
// Expected values follow OverviewControl in Nota ArrangementView.Overview.cs 107-117, 180-282 at ea4778c2.

use super::*;

const STRIP: &str = "Scroll arrangement overview";

struct Strip {
    ui: Harness,
    rect: Rect,
    lanes: f32,
}

impl Strip {
    fn new(first: f64) -> Self {
        let mut ui = Harness::new(48.0);
        ui.app.workspace.as_mut().unwrap().arrangement.first_beat = first;
        ui.frame(vec![]);
        let output = ui.frame(vec![]);
        let rect = bounds(control(&output, STRIP).1);
        let lanes = bounds(control(&output, "Seek using time ruler").1).width();
        Self { ui, rect, lanes }
    }

    /// First beat, last beat and pixels per beat of the visible part.
    fn view(&self) -> [f64; 3] {
        let view = &self.ui.workspace().arrangement;
        let zoom = view.pixels_per_beat;
        [
            view.first_beat,
            view.first_beat + f64::from(self.lanes) / zoom,
            zoom,
        ]
    }

    fn at(&self, beat: f64) -> Pos2 {
        let workspace = self.ui.workspace();
        let span = workspace
            .arrangement
            .content_end(&workspace.song)
            .max(self.view()[1]);
        let x = self.rect.left() + (beat / span * f64::from(self.rect.width())) as f32;
        pos2(x, self.rect.center().y)
    }

    fn press(&mut self, at: Pos2) {
        self.ui
            .frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    }

    fn drag(&mut self, from: Pos2, path: &[Pos2]) {
        self.press(from);
        for &to in path {
            self.ui.frame(vec![Event::PointerMoved(to)]);
        }
        let end = *path.last().unwrap();
        self.ui.frame(vec![pointer(end, false)]);
    }
}

#[track_caller]
fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 0.12, "{actual} != {expected}");
}

#[test]
fn overview_edges_zoom_and_keep_the_opposite_edge() {
    let mut strip = Strip::new(8.0);
    let [start, end, _] = strip.view();
    let to = end + 8.0;
    strip.drag(strip.at(end), &[strip.at(end + 3.0), strip.at(to)]);
    let [after, right, _] = strip.view();
    near(after, start);
    near(right, to);

    let [start, end, _] = strip.view();
    strip.drag(strip.at(start), &[strip.at(start - 2.0), strip.at(2.0)]);
    let [left, right, _] = strip.view();
    near(left, 2.0);
    near(right, end);
    assert!(!strip.ui.workspace().session.can_undo());
}

#[test]
fn overview_drag_scrolls_at_one_zoom_or_zooms_vertically() {
    let mut strip = Strip::new(8.0);
    let [start, end, zoom] = strip.view();
    let grab = strip.at((start + end) * 0.5);
    // The vertical wobble of a sideways drag changes no zoom.
    let to = strip.at((start + end) * 0.5 + 6.0) + vec2(0.0, 3.0);
    strip.drag(grab, &[grab + vec2(6.0, 1.0), to]);
    let [after, _, same] = strip.view();
    near(after, start + 6.0);
    assert_eq!(same, zoom);

    let [start, end, zoom] = strip.view();
    let grab = strip.at((start + end) * 0.5);
    strip.drag(grab, &[grab + vec2(0.0, 6.0), grab + vec2(0.0, 40.0)]);
    let [_, _, closer] = strip.view();
    assert!((closer / zoom - 1.012_f64.powi(40)).abs() < 1e-3);
}

#[test]
fn overview_click_jumps_outside_the_window_and_double_click_fits_the_project() {
    let mut strip = Strip::new(8.0);
    let before = strip.view();
    let inside = strip.at(before[0] + 3.0);
    strip.drag(inside, &[inside]);
    assert_eq!(strip.view(), before);

    let far = before[1] + 10.0;
    let outside = strip.at(far);
    strip.press(outside);
    let [start, end, zoom] = strip.view();
    near((start + end) * 0.5, far);
    assert_eq!(zoom, before[2]);
    strip.ui.frame(vec![pointer(outside, false)]);

    strip.drag(outside, &[outside]);
    let workspace = strip.ui.workspace();
    let span = workspace.arrangement.content_end(&workspace.song);
    let [start, end, _] = strip.view();
    assert_eq!(start, 0.0);
    near(end, span);
}
