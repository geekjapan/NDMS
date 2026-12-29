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

impl Harness {
    fn with_tracks(tracks: Value) -> Self {
        let mut ui = Self::new(48.);
        let doc = ProjectDocument::new();
        let mut data = doc.manifest().clone();
        data["tracks"] = tracks;
        ui.app.replace(doc.with_manifest(data).unwrap(), &ui.ctx);
        ui.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .pixels_per_beat = 48.;
        ui
    }

    fn manifest(&self) -> &Value {
        self.workspace().session.document().manifest()
    }

    fn history_and_save(&mut self, before: &Value) {
        let after = self.manifest().clone();
        assert_ne!(&after, before);
        self.app.dispatch(Action::Undo, &self.ctx);
        assert_eq!(self.manifest(), before);
        self.app.dispatch(Action::Redo, &self.ctx);
        assert_eq!(self.manifest(), &after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arranged.nota");
        ndms_storage::save_as(self.workspace().session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    }
}

#[test]
fn f0170_shift_click_and_duplicate_keep_spacing_and_reselect_the_whole_copy() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "midiClips":[{"startBeat":1,"lengthBeats":1,"name":"First"}]},
        {"type":1, "midiClips":[{"startBeat":2,"lengthBeats":2,"name":"Middle"},
            {"startBeat":14,"lengthBeats":1,"name":"Outside"}]},
        {"type":1, "midiClips":[{"startBeat":5,"lengthBeats":1,"name":"Last"}]}
    ]));
    let first = ui.frame(vec![]);
    let end = bounds(control(&first, "Last").1).center();
    click_control(&mut ui, &first, "First");
    clip_press(&mut ui, end, Modifiers::SHIFT);
    ui.frame_with_modifiers(vec![pointer(end, false)], Modifiers::SHIFT);
    assert_eq!(ui.selected_titles().len(), 3);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::D);
    ui.frame(vec![]);
    let w = ui.workspace();
    let mut starts: Vec<_> = w
        .arrangement
        .selected_scope(&w.session, &w.song)
        .iter()
        .map(|t| t.clip.start)
        .collect();
    starts.sort_by(f64::total_cmp);
    assert_eq!(starts, [6., 7., 10.]);
    assert_eq!(ui.manifest()["tracks"][1]["midiClips"][1]["startBeat"], 14);
    ui.history_and_save(&before);
}

#[test]
fn f0170_nudges_use_a_grid_step_and_alt_moves_skip_incompatible_tracks() {
    let mut ui = Harness::new(48.);
    let initial = ui.frame(vec![]);
    click_control(&mut ui, &initial, "Phrase");
    ui.chord(Modifiers::ALT, Key::ArrowRight);
    assert_eq!(ui.authored_start(), 1.0625);
    ui.chord(Modifiers::NONE, Key::ArrowRight);
    assert_eq!(ui.authored_start(), 1.5625);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::ALT, Key::ArrowDown);
    assert!(ui.workspace().song.tracks[0].clips.is_empty());
    assert!(
        ui.workspace().song.tracks[2]
            .clips
            .iter()
            .any(|c| c.title == "Phrase" && c.start == 1.5625)
    );
    ui.history_and_save(&before);
}

fn linked() -> Harness {
    let mut ui = Harness::with_tracks(json!([
        {"type":3, "editLink":true},
        {"type":3, "groupId":0, "editLink":true},
        {"type":1, "groupId":1, "midiClips":[{"name":"Source","startBeat":1.,"lengthBeats":4.}]},
        {"type":1, "groupId":0, "midiClips":[{"name":"Matched","startBeat":1.,"lengthBeats":4.}]},
        {"type":1, "groupId":0, "midiClips":[{"name":"Crossing","startBeat":0.,"lengthBeats":6.}]},
        {"type":1, "midiClips":[{"name":"Outside","startBeat":0.,"lengthBeats":6.}]}
    ]));
    ui.screen.max.y = 1440.;
    ui
}

fn spans(ui: &Harness, track: usize) -> Vec<(f64, f64)> {
    let mut spans = ui.workspace().song.tracks[track]
        .clips
        .iter()
        .map(|clip| (clip.start, clip.end))
        .collect::<Vec<_>>();
    spans.sort_by(|l, r| l.0.total_cmp(&r.0));
    spans
}

#[test]
fn f0357_split_key_cuts_matching_and_crossing_partners_once_and_alt_bypasses_them() {
    for alone in [false, true] {
        let mut ui = linked();
        let p = bounds(control(&ui.frame(vec![]), "Source").1).center();
        let modifiers = if alone {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        clip_press(&mut ui, p, modifiers);
        ui.frame_with_modifiers(vec![pointer(p, false)], modifiers);
        let before = ui.manifest().clone();
        ui.app.playback.beat = 2.75;
        ui.chord(Modifiers::COMMAND, Key::E);
        ui.frame(vec![]);
        assert_eq!(spans(&ui, 2), [(1., 2.75), (2.75, 5.)]);
        if alone {
            assert_eq!(spans(&ui, 3), [(1., 5.)]);
            assert_eq!(spans(&ui, 4), [(0., 6.)]);
        } else {
            assert_eq!(spans(&ui, 3), [(1., 2.75), (2.75, 5.)]);
            assert_eq!(spans(&ui, 4), [(0., 2.75), (2.75, 6.)]);
        }
        assert_eq!(spans(&ui, 5), [(0., 6.)]);
        assert!(ui.selected_titles().is_empty());
        ui.history_and_save(&before);
    }
}

#[test]
fn f0357_time_selection_splits_at_both_edges_across_the_outer_group() {
    let mut ui = linked();
    let source = bounds(control(&ui.frame(vec![]), "Source").1);
    let before = ui.manifest().clone();
    ui.drag_selection(
        source.center() + vec2(48., 0.),
        source.center() - vec2(48., 0.),
        Modifiers::SHIFT,
    );
    ui.chord(Modifiers::COMMAND, Key::E);
    ui.frame(vec![]);
    for row in [2, 3] {
        assert_eq!(spans(&ui, row), [(1., 2.), (2., 4.), (4., 5.)]);
    }
    assert_eq!(spans(&ui, 4), [(0., 2.), (2., 4.), (4., 6.)]);
    assert_eq!(spans(&ui, 5), [(0., 6.)]);
    assert_eq!(
        ui.workspace()
            .arrangement
            .time_range
            .as_ref()
            .unwrap()
            .beats,
        [2., 4.]
    );
    ui.history_and_save(&before);
}

#[test]
fn f0170_ripple_moves_crossing_clips_and_automation_on_unselected_tracks() {
    for (key, selected) in [(Key::I, [2., 4.]), (Key::D, [4., 6.])] {
        let mut ui = Harness::with_tracks(json!([
            {"type":1,"midiClips":[{"startBeat":1.,"lengthBeats":4.,"name":"Source"}]},
            {"type":1,"midiClips":[{"startBeat":0.,"lengthBeats":6.,"name":"Crossing"},
                {"startBeat":7.,"lengthBeats":1.,"name":"After"}],
             "automation":[{"target":0,"points":[{"beat":1.,"value":0.25},{"beat":7.,"value":0.75}]}]}
        ]));
        let before = ui.manifest().clone();
        let p = bounds(control(&ui.frame(vec![]), "Source").1).center();
        ui.drag_selection(p - vec2(48., 0.), p + vec2(48., 0.), Modifiers::SHIFT);
        ui.chord(Modifiers::COMMAND | Modifiers::SHIFT, key);
        ui.frame(vec![]);
        let row = spans(&ui, 1);
        if key == Key::I {
            assert_eq!(row, [(0., 2.), (4., 8.), (9., 10.)]);
        } else {
            assert_eq!(row, [(0., 4.), (4., 6.), (6., 8.), (9., 10.)]);
        }
        let points = ui.manifest()["tracks"][1]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(points.last().unwrap()["beat"], 9.);
        assert_eq!(
            ui.workspace()
                .arrangement
                .time_range
                .as_ref()
                .unwrap()
                .beats,
            selected
        );
        ui.history_and_save(&before);
    }
}

#[test]
fn f0283_copy_to_session_finds_common_free_run_sorts_each_track_and_appends_scenes() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "midiClips":[
            {"startBeat":5.,"lengthBeats":2.,"name":"Later"},
            {"startBeat":1.,"lengthBeats":1.,"name":"First",
             "notes":[{"pitch":60,"start":0.1,"length":0.5}],
             "volumeEnvelope":[{"beat":0.,"value":0.3}]}],
            "sessionSlots":[{"scene":1,"lengthBeats":1.,"name":"Keep"}]},
        {"type":1,"midiClips":[{"startBeat":1.,"lengthBeats":4.,"name":"Other"}],
            "sessionSlots":[{"scene":2,"lengthBeats":1.,"name":"Used"}]}
    ]));
    let mut data = ui.manifest().clone();
    data["sceneCount"] = json!(3);
    ui.app
        .replace(ProjectDocument::new().with_manifest(data).unwrap(), &ui.ctx);
    let initial = ui.frame(vec![]);
    click_control(&mut ui, &initial, "First");
    ui.chord(Modifiers::COMMAND, Key::A);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    assert_eq!(ui.manifest()["sceneCount"], 5);
    let tracks = &ui.manifest()["tracks"];
    for row in [0, 1] {
        assert_eq!(tracks[row]["midiClips"], before["tracks"][row]["midiClips"]);
        assert_eq!(
            tracks[row]["sessionSlots"][0],
            before["tracks"][row]["sessionSlots"][0]
        );
        assert_eq!(tracks[row]["sessionSlots"][1]["scene"], 3);
    }
    let first = &tracks[0]["sessionSlots"][1];
    assert_eq!(first["name"], "First");
    for field in ["notes", "volumeEnvelope"] {
        assert_eq!(first[field], tracks[0]["midiClips"][1][field]);
    }
    assert_eq!(tracks[0]["sessionSlots"][2]["name"], "Later");
    assert_eq!(tracks[0]["sessionSlots"][2]["scene"], 4);
    ui.history_and_save(&before);
}

#[test]
fn f0357_linked_toggle_and_delete_share_one_history_step_each() {
    let mut ui = linked();
    let initial = ui.frame(vec![]);
    click_control(&mut ui, &initial, "Source");
    let before = ui.manifest().clone();
    ui.chord(Modifiers::NONE, Key::Num0);
    for row in [2, 3] {
        assert_eq!(
            ui.manifest()["tracks"][row]["midiClips"][0]["active"],
            false
        );
    }
    assert_eq!(ui.manifest()["tracks"][4], before["tracks"][4]);
    ui.history_and_save(&before);
    let disabled = ui.manifest().clone();
    ui.chord(Modifiers::NONE, Key::Delete);
    for row in [2, 3] {
        assert!(spans(&ui, row).is_empty());
    }
    assert_eq!(ui.manifest()["tracks"][4], before["tracks"][4]);
    ui.history_and_save(&disabled);
}

#[test]
fn f0170_delete_a_time_range_through_two_clips_preserves_their_outside_material() {
    let mut ui = Harness::new(48.);
    ui.screen.max.y = 1180.;
    let initial = ui.frame(vec![]);
    let a = bounds(control(&initial, "Phrase").1).center();
    let b = bounds(control(&initial, "Alternate").1).center();
    let before = ui.manifest().clone();
    ui.drag_selection(b + vec2(48., ROW), a - vec2(48., 0.), Modifiers::SHIFT);
    ui.chord(Modifiers::NONE, Key::Backspace);
    assert_eq!(spans(&ui, 0), [(1., 2.), (4., 5.)]);
    assert_eq!(spans(&ui, 2), [(1., 2.), (4., 5.)]);
    ui.history_and_save(&before);
}
