// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::Key;

impl Harness {
    fn chord(&mut self, modifiers: Modifiers, key: Key) {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        self.frame_with_modifiers(vec![event(true), event(false)], modifiers);
    }

    fn drag_selection(&mut self, from: Pos2, to: Pos2, modifiers: Modifiers) {
        clip_press(self, from, modifiers);
        self.frame_with_modifiers(vec![Event::PointerMoved(to)], modifiers);
        self.frame_with_modifiers(vec![pointer(to, false)], modifiers);
    }

    fn selected_titles(&self) -> Vec<&str> {
        let w = self.workspace();
        w.arrangement
            .selected_scope(&w.session, &w.song)
            .iter()
            .map(|target| target.clip.title.as_str())
            .collect()
    }
}

#[test]
fn f0170_marquee_from_lane_or_below_and_select_all_do_not_edit_the_project() {
    let mut ui = Harness::new(48.);
    ui.screen.max.y = 1180.;
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Phrase").1);
    let b = bounds(control(&initial, "Alternate").1);
    let before = ui.workspace().session.stamp();
    ui.drag_selection(
        a.right_center() + vec2(48., 0.),
        a.center(),
        Modifiers::NONE,
    );
    assert_eq!(ui.selected_titles(), ["Phrase"]);
    ui.chord(Modifiers::COMMAND, Key::A);
    assert_eq!(ui.selected_titles(), ["Phrase", "Alternate"]);
    ui.drag_selection(
        b.right_center() + vec2(48., ROW),
        b.center(),
        Modifiers::NONE,
    );
    assert_eq!(ui.selected_titles(), ["Alternate"]);
    ui.drag_selection(
        b.right_center() + vec2(48., ROW),
        a.center(),
        Modifiers::NONE,
    );
    assert_eq!(ui.selected_titles(), ["Phrase", "Alternate"]);
    assert_eq!(ui.workspace().session.stamp(), before);
}

#[test]
fn f0170_shift_drag_over_clips_and_from_below_selects_time_on_the_grid() {
    for below in [false, true] {
        let mut ui = Harness::new(48.);
        ui.screen.max.y = 1180.;
        let initial = ui.frame(vec![]);
        let a = bounds(control(&initial, "Phrase").1);
        let b = bounds(control(&initial, "Alternate").1);
        let start = b.center() + vec2(49., if below { ROW } else { 0. });
        let end = a.center() - vec2(49., 0.);
        let before = ui.workspace().session.stamp();
        ui.drag_selection(start, end, Modifiers::SHIFT);
        assert_eq!(ui.workspace().session.stamp(), before);
        let range = ui
            .workspace()
            .arrangement
            .time_range
            .as_ref()
            .unwrap_or_else(|| panic!("below = {below}"));
        assert_eq!(range.beats, [2., 4.]);
        assert_eq!(range.rows, [0, 1, 2]);
        assert!(ui.selected_titles().is_empty());
    }
}
