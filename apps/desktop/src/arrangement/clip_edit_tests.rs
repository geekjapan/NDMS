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
        let mut after = self.manifest().clone();
        assert_ne!(&after, before);
        self.app.dispatch(Action::Undo, &self.ctx);
        assert_eq!(self.manifest(), before);
        self.app.dispatch(Action::Redo, &self.ctx);
        assert_eq!(self.manifest(), &after);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("arranged.nota");
        ndms_storage::save_as(self.workspace().session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        // Save As content-addresses the generated WAV. Verify the payload and
        // require every reference in both views to resolve to that same file.
        if after["tracks"][0]["audioClips"][0]["sample"] == "samples/input.wav" {
            let saved = &reopened.manifest()["tracks"][0]["audioClips"][0]["sample"];
            assert_eq!(
                std::fs::read(reopened.resolve_sample(saved.as_str().unwrap()).unwrap()).unwrap(),
                std::fs::read(
                    self.workspace()
                        .session
                        .document()
                        .resolve_sample("samples/input.wav")
                        .unwrap()
                )
                .unwrap()
            );
            for clip in after["tracks"][0]["audioClips"].as_array_mut().unwrap() {
                clip["sample"] = saved.clone();
            }
            if let Some(slots) = after["tracks"][0]
                .get_mut("sessionSlots")
                .and_then(Value::as_array_mut)
            {
                for slot in slots {
                    slot["audio"]["sample"] = saved.clone();
                }
            }
        }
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
fn f0170_each_shift_click_selects_the_rectangle_from_the_last_clicked_clip() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "midiClips":[{"startBeat":1,"lengthBeats":1,"name":"First"},
            {"startBeat":5,"lengthBeats":1,"name":"Second"}]},
        {"type":1, "midiClips":[{"startBeat":1,"lengthBeats":1,"name":"Below"},
            {"startBeat":8,"lengthBeats":1,"name":"Third"}]}
    ]));
    let initial = ui.frame(vec![]);
    let center = |name| bounds(control(&initial, name).1).center();
    let shift_click = |ui: &mut Harness, name| {
        let at = center(name);
        clip_press(ui, at, Modifiers::SHIFT);
        ui.frame_with_modifiers(vec![pointer(at, false)], Modifiers::SHIFT);
        let mut titles: Vec<_> = ui.selected_titles().iter().map(|t| t.to_string()).collect();
        titles.sort();
        titles
    };
    click_control(&mut ui, &initial, "First");
    assert_eq!(shift_click(&mut ui, "Second"), ["First", "Second"]);
    assert_eq!(shift_click(&mut ui, "Third"), ["Second", "Third"]);
    assert_eq!(
        shift_click(&mut ui, "First"),
        ["Below", "First", "Second", "Third"]
    );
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
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "Copied 3 clips to Session starting at scene 4."
    );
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

fn context_menu(ui: &mut Harness, point: Pos2) -> FullOutput {
    let button = |pressed| Event::PointerButton {
        pos: point,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    ui.frame(vec![Event::PointerMoved(point), button(true)]);
    ui.frame(vec![button(false)]);
    ui.frame(vec![])
}

#[test]
fn f0357_split_here_uses_the_grid_and_scope_of_the_clicked_clip() {
    let mut ui = linked();
    let before = ui.manifest().clone();
    let p = bounds(control(&ui.frame(vec![]), "Source").1).center() + vec2(4., 0.);
    let menu = context_menu(&mut ui, p);
    click_control(&mut ui, &menu, "Split here");
    for row in [2, 3] {
        assert_eq!(spans(&ui, row), [(1., 3.), (3., 5.)]);
    }
    assert_eq!(spans(&ui, 4), [(0., 3.), (3., 6.)]);
    assert_eq!(spans(&ui, 5), [(0., 6.)]);
    ui.history_and_save(&before);
}

#[test]
fn f0283_copy_to_scene_menu_targets_the_chosen_row_and_preserves_the_other_slots() {
    let mut ui = Harness::new(48.);
    let p = bounds(control(&ui.frame(vec![]), "Phrase").1).center();
    let before = ui.manifest().clone();
    let menu = context_menu(&mut ui, p);
    assert!(!control(&menu, "Copy to Session").1.is_disabled());
    let target = bounds(control(&menu, "Copy to scene").1).center();
    ui.frame(vec![Event::PointerMoved(target)]);
    let submenu = ui.frame(vec![]);
    click_control(&mut ui, &submenu, "Scene 3");
    assert_eq!(
        ui.app.notice.as_ref().unwrap().message,
        "Copied 1 clip to Session scene 3."
    );
    let slots = &ui.manifest()["tracks"][0]["sessionSlots"];
    assert_eq!(slots.as_array().unwrap().len(), 1);
    assert_eq!(slots[0]["scene"], 2);
    assert_eq!(
        slots[0]["notes"],
        before["tracks"][0]["midiClips"][0]["notes"]
    );
    ui.history_and_save(&before);
}

#[test]
fn f0170_range_context_opens_silence_without_selecting_the_clip_underneath() {
    let mut ui = Harness::new(48.);
    let p = bounds(control(&ui.frame(vec![]), "Phrase").1).center();
    let before = ui.manifest().clone();
    ui.drag_selection(p - vec2(48., 0.), p + vec2(48., 0.), Modifiers::SHIFT);
    let menu = context_menu(&mut ui, p);
    assert!(!control(&menu, "Duplicate time").1.is_disabled());
    click_control(&mut ui, &menu, "Insert silence");
    assert_eq!(spans(&ui, 0), [(1., 2.), (4., 7.)]);
    assert_eq!(spans(&ui, 2), [(1., 2.), (4., 7.)]);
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

fn audio_project(configure: impl FnOnce(&mut Value)) -> (tempfile::TempDir, Harness) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let project = clip_sample_tests::project_with(&ctx, |data| {
        data["tracks"][0]["audioClips"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        configure(data);
    });
    audio_harness(ctx, project)
}

fn audio_harness(
    ctx: Context,
    (dir, mut app): (tempfile::TempDir, Desktop),
) -> (tempfile::TempDir, Harness) {
    let workspace = app.workspace.as_mut().unwrap();
    clip_sample_tests::load_trim_waveform(workspace);
    workspace.arrangement.pixels_per_beat = 96.;
    (
        dir,
        Harness {
            app,
            ctx,
            screen: SCREEN,
        },
    )
}

/// Two seconds of audio at beat 0.25, on a tempo that rises in a curve from beat 1.
fn rising_project(clip: Value, lane: Option<Value>) -> (tempfile::TempDir, Harness) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let frames = (0..96_000).map(|frame| [(frame as f32 * 0.01).sin() * 0.25; 2]);
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: frames.collect(),
    };
    let project = clip_sample_tests::project_with_file(&ctx, &audio, |data| {
        let points = lane.unwrap_or_else(rising_lane);
        data["master"] = json!({"automation":[{"target":6,"points":points}]});
        let mut source = json!({"name":"Long","sample":"samples/input.wav","startBeat":0.25});
        let extra = clip.as_object().unwrap().clone();
        source.as_object_mut().unwrap().extend(extra);
        data["tracks"][0]["audioClips"] = json!([source]);
        data["tracks"][0]["groupId"] = json!(3);
        data["tracks"][1]["groupId"] = json!(3);
        data["tracks"][1]["midiClips"] =
            json!([{"name":"Partner","startBeat":0.,"lengthBeats":8.}]);
        data["tracks"][3] = json!({"type":3,"editLink":true,"name":"Linked"});
    });
    audio_harness(ctx, project)
}

/// Song beats on the drawn clip.
fn beat_on(ui: &Harness, drawn: Rect) -> impl Fn(f64) -> Pos2 + use<> {
    let clip = &ui.workspace().song.tracks[0].clips[0];
    let (start, scale) = (
        clip.start,
        f64::from(drawn.width()) / (clip.end - clip.start),
    );
    move |beat| {
        pos2(
            drawn.left() + ((beat - start) * scale) as f32,
            drawn.center().y,
        )
    }
}

fn rising_lane() -> Value {
    json!([{"beat":0.,"value":90.}, {"beat":1.,"value":90.,"curve":-0.4_f32},
        {"beat":5.,"value":163.}])
}

/// The rising clip after its tempo was mapped at beat 3 to 90 % of its time.
fn kept_after_mapping() -> (Value, Value) {
    let (first, second) = (111.425_796_508_789_06, 102.363_540_649_414_06);
    let lane = json!([{"beat":0.,"value":90.}, {"beat":1.,"value":90.},
        {"beat":1.,"value":first}, {"beat":3.,"value":first}, {"beat":3.,"value":second},
        {"beat":5.,"value":second}, {"beat":5.,"value":163.}]);
    let kept = json!({"retainedTiming":{"originalStartBeat":0.25, "flatBpm":120.,
        "startSeconds":1./6., "endSeconds":13./6., "tempoPoints":rising_lane()}});
    (kept, lane)
}

// Expected pieces come from nota_clips_split_range in Nota's engine at ea4778c2
// (ClipRangeOps.cpp:88-190) for the same clip, tempo and range.
#[test]
fn f0357_a_time_selection_cuts_audio_on_the_playing_tempo_with_the_split_fades() {
    let plain = [[0., 24_000.], [24_000., 31_428.], [55_428., 40_572.]];
    let reversed = [[72_000., 24_000.], [40_572., 31_428.], [0., 40_572.]];
    // Nota's middle piece is 37402 here: no piece plays source frame 65453.
    let held = [[0., 28_051.], [28_051., 37_403.], [65_454., 30_546.]];
    let mapped = [[0., 24_000.], [24_000., 25_846.], [49_846., 46_154.]];
    let (kept, remapped) = kept_after_mapping();
    for (extra, lane, manual, pieces, fade) in [
        (json!({}), None, None, plain, 0.008),
        (json!({"reversed":true}), None, None, reversed, 0.008),
        (json!({}), None, Some(77.), held, 0.004 * 77. / 60.),
        (kept, Some(remapped), None, mapped, 0.008),
    ] {
        for fades in [true, false] {
            let (_dir, mut ui) = rising_project(extra.clone(), lane.clone());
            ui.app.settings.current.fade_audio_on_split = fades;
            if let Some(bpm) = manual {
                let workspace = ui.app.workspace.as_mut().unwrap();
                let stamp = workspace.session.stamp();
                workspace
                    .session
                    .apply_with_manual_tempo(stamp, &[Command::SetTempo { bpm }])
                    .unwrap();
                workspace.refresh();
            }
            let clip = bounds(control(&ui.frame(vec![]), "Long").1);
            let x = beat_on(&ui, clip);
            let before = ui.manifest().clone();
            ui.drag_selection(x(2.01), x(0.99), Modifiers::SHIFT);
            let range = ui.workspace().arrangement.time_range.as_ref().unwrap();
            assert_eq!(range.beats, [1., 2.], "{clip:?}");
            ui.chord(Modifiers::COMMAND, Key::E);
            ui.frame(vec![]);
            let mut clips = crate::song::array(&ui.manifest()["tracks"][0]["audioClips"]).to_vec();
            clips.sort_by(|a, b| {
                a["startBeat"]
                    .as_f64()
                    .unwrap()
                    .total_cmp(&b["startBeat"].as_f64().unwrap())
            });
            assert_eq!(clips.len(), 3);
            for (index, (clip, [offset, length])) in clips.iter().zip(pieces).enumerate() {
                // Nota puts a piece at the range's beat and plays part of a frame there. This
                // one starts where its first whole frame does.
                let start = clip["startBeat"].as_f64().unwrap();
                assert!((start - [0.25, 1., 2.][index]).abs() < 4e-5, "{start}");
                assert_eq!(clip["sourceOffsetFrames"].as_f64().unwrap_or(0.), offset);
                assert_eq!(clip["lengthFrames"].as_f64().unwrap(), length);
                for (side, faded) in [("attack", index > 0), ("release", index < 2)] {
                    let want = if fades && faded { fade } else { 0. };
                    let got = clip["adsr"][side].as_f64().unwrap_or(0.);
                    assert!((got - want).abs() < 1e-9, "piece {index} {side}: {got}");
                }
            }
            assert_eq!(spans(&ui, 1), [(0., 1.), (1., 2.), (2., 8.)]);
            let shown = &ui.workspace().song.tracks[0].clips;
            assert!(shown.iter().all(|clip| clip.end <= 6.5));
            ui.history_and_save(&before);
        }
    }
}

#[test]
fn f0357_an_audio_editor_split_on_a_curved_tempo_cuts_its_partner_at_the_same_beat() {
    let (_dir, mut ui) = rising_project(json!({}), None);
    ui.app.editor_visible = true;
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
    ui.app.playback.beat = 2.3;
    let before = ui.manifest().clone();
    let tree = ui.frame(vec![]);
    click_control(&mut ui, &tree, "Split");
    let audio = &ui.manifest()["tracks"][0]["audioClips"];
    let beat = audio[1]["startBeat"].as_f64().unwrap();
    assert!((beat - 2.3).abs() < 1e-4, "{beat}");
    let partner = spans(&ui, 1);
    assert_eq!(partner.len(), 2);
    assert!(
        (partner[1].0 - beat).abs() < 1e-12,
        "{partner:?} is not cut at {beat}"
    );
    ui.history_and_save(&before);
}

// The clip keeps its own timing after a tempo mapping until an edge moves it
// (Track.h:142). The frames are Nota's for the same drag.
#[test]
fn an_edge_drag_trims_a_clip_that_a_tempo_mapping_kept() {
    let (kept, lane) = kept_after_mapping();
    for (left, target, start, offset, frames) in [
        (true, 1., 1., 24_000., 72_000),
        (false, 1.5, 0.25, 0., 36_923),
    ] {
        let (_dir, mut ui) = rising_project(kept.clone(), Some(lane.clone()));
        let clip = bounds(control(&ui.frame(vec![]), "Long").1);
        let x = beat_on(&ui, clip);
        let from = if left {
            clip.left_center() + vec2(2., 0.)
        } else {
            clip.right_center() - vec2(2., 0.)
        };
        let before = ui.manifest().clone();
        ui.drag_selection(from, x(target), Modifiers::NONE);
        ui.frame(vec![]);
        let clip = &ui.manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(clip["startBeat"], start);
        assert_eq!(clip["sourceOffsetFrames"].as_f64().unwrap_or(0.), offset);
        assert_eq!(clip["lengthFrames"], frames);
        assert!(clip["retainedTiming"].is_null());
        assert_eq!(spans(&ui, 1), [(0., 8.)]);
        ui.history_and_save(&before);
    }
}

// Nota plays this lane at 92.3 BPM with the playhead at beat 1.7, and measures the slot with
// that (EngineSessionSlots.cpp:384, TempoMap.h:195).
#[test]
fn f0283_a_clip_copied_to_session_lasts_as_long_as_it_plays_at_the_playhead() {
    let (_dir, mut ui) = rising_project(json!({}), None);
    ui.app.dispatch(Action::Seek(1.7), &ui.ctx);
    let p = bounds(control(&ui.frame(vec![]), "Long").1).center();
    let before = ui.manifest().clone();
    let menu = context_menu(&mut ui, p);
    click_control(&mut ui, &menu, "Copy to Session");
    let slot = &ui.manifest()["tracks"][0]["sessionSlots"][0];
    let length = slot["lengthBeats"].as_f64().unwrap();
    assert!((length - 3.077_508_912_651_1).abs() < 1e-9, "{length}");
    ui.history_and_save(&before);
}

// The paste fills the slot through the same slotFromAudioClip (EngineSessionScenes.cpp:145).
#[test]
fn f1933_a_clip_pasted_into_a_slot_lasts_as_long_as_it_plays_at_the_playhead() {
    let (_dir, mut ui) = rising_project(json!({}), None);
    let stamp = ui.workspace().session.stamp();
    for action in [
        Action::ClipEdit(stamp, crate::arrangement::ClipEdit::SelectAll),
        Action::ClipClipboard(crate::arrangement::ClipClipboardAction::Copy),
        Action::Seek(1.7),
    ] {
        ui.app.dispatch(action, &ui.ctx);
    }
    let before = ui.manifest().clone();
    ui.app.view = crate::View::Session;
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let at = crate::studio::SessionSelection::Slot { track, scene: 0 };
    ui.app.studio.set_session_selection(session, at);
    let paste = Action::SessionEdit(stamp, Shortcut::EditPaste);
    ui.app.dispatch(paste, &ui.ctx);
    let slot = &ui.manifest()["tracks"][0]["sessionSlots"][0];
    let length = slot["lengthBeats"].as_f64().unwrap();
    assert!((length - 3.077_508_912_651_1).abs() < 1e-9, "{length}");
    ui.history_and_save(&before);
}

#[test]
fn f0283_audio_menu_sends_gain_pitch_warp_and_envelope_in_one_saved_edit() {
    let (_dir, mut ui) = audio_project(|data| {
        clip_sample_tests::warp_arrangement_clip(data);
        let source = &mut data["tracks"][0]["audioClips"][0];
        source["pitchSemitones"] = json!(3.);
        source["volumeEnvelope"] = json!([{"beat":0.,"value":0.7},{"beat":0.5,"value":0.3}]);
    });
    let p = bounds(control(&ui.frame(vec![]), "Trimmed").1).center();
    let before = ui.manifest().clone();
    let menu = context_menu(&mut ui, p);
    click_control(&mut ui, &menu, "Copy to Session");
    let slot = &ui.manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["scene"], 0);
    assert_eq!(slot["name"], "Trimmed");
    let source = &before["tracks"][0]["audioClips"][0];
    for field in [
        "gain",
        "pitchSemitones",
        "volumeEnvelope",
        "warpEnabled",
        "warpMarkers",
        "warpPlayStart",
        "warpPlayEnd",
        "lengthFrames",
        "sourceOffsetFrames",
        "sample",
    ] {
        assert_eq!(slot["audio"][field], source[field], "{field}");
    }
    ui.history_and_save(&before);
}

#[test]
fn f0357_audio_editor_split_cuts_a_midi_partner_at_the_same_beat_and_keeps_split_fades() {
    let (_dir, mut ui) = audio_project(|data| {
        data["tracks"][0]["groupId"] = json!(3);
        data["tracks"][1]["groupId"] = json!(3);
        data["tracks"][1]["midiClips"] =
            json!([{"name":"Crossing","startBeat":0.,"lengthBeats":3.}]);
        data["tracks"][3] = json!({"type":3,"editLink":true,"name":"Linked"});
    });
    ui.app.settings.current.classic = true;
    ui.app.settings.current.fade_audio_on_split = true;
    ui.app.editor_visible = true;
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .selection
        .as_mut()
        .unwrap()
        .clip = Some(0);
    ui.app.playback.beat = 1.5;
    let before = ui.manifest().clone();
    let tree = ui.frame(vec![]);
    let target = control(&tree, "Split").0;
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target,
            action: egui::accesskit::Action::Click,
            data: None,
        },
    )]);
    let audio = &ui.manifest()["tracks"][0]["audioClips"];
    assert_eq!(audio[0]["lengthFrames"], 6000);
    assert_eq!(audio[1]["lengthFrames"], 6000);
    assert_eq!(audio[0]["sourceOffsetFrames"], 12000.);
    assert!(audio[0]["adsr"]["release"].as_f64().unwrap() > 0.);
    assert_eq!(spans(&ui, 1), [(0., 1.5), (1.5, 3.)]);
    ui.history_and_save(&before);
}

#[test]
fn f0170_midi_trim_hides_notes_to_one_grid_step_and_stretch_scales_them_from_either_edge() {
    for (left, stretch, start, end) in [
        (false, false, 1., 1.5),
        (true, true, 3., 5.),
        (false, true, 1., 3.),
    ] {
        let mut ui = Harness::new(48.);
        let first = ui.frame(vec![]);
        let rect = bounds(control(&first, "Phrase").1);
        let before = ui.manifest().clone();
        let origin = if left {
            rect.left_center() + vec2(2., 0.)
        } else {
            rect.right_center() - vec2(2., 0.)
        };
        let delta = if left {
            99.
        } else if stretch {
            -98.
        } else {
            -198.
        };
        let modifiers = if stretch {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        ui.drag_selection(origin, origin + vec2(delta, 0.), modifiers);
        assert_eq!(spans(&ui, 0), [(start, end)]);
        let note = &ui.manifest()["tracks"][0]["midiClips"][0]["notes"][0];
        if stretch {
            assert_eq!(note["start"], 0.25);
            assert_eq!(note["length"], 0.5);
        } else {
            assert_eq!(note, &before["tracks"][0]["midiClips"][0]["notes"][0]);
        }
        ui.history_and_save(&before);
    }
}

#[test]
fn f0170_loop_corner_then_alt_slip_changes_only_the_phase() {
    let mut ui = Harness::new(48.);
    let rect = bounds(control(&ui.frame(vec![]), "Phrase").1);
    let corner = rect.right_bottom() - vec2(3., 3.);
    let before = ui.manifest().clone();
    ui.drag_selection(corner, corner + vec2(96., 0.), Modifiers::NONE);
    let looped = ui.manifest().clone();
    let source = &looped["tracks"][0]["midiClips"][0];
    assert_eq!(source["lengthBeats"], 6.);
    assert_eq!(source["loop"]["end"], 4.);
    assert_eq!(source["loop"]["duration"], 6.);
    assert_eq!(
        source["notes"],
        before["tracks"][0]["midiClips"][0]["notes"]
    );
    ui.drag_selection(rect.center(), rect.center() + vec2(72., 0.), Modifiers::ALT);
    let slipped = &ui.manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(slipped["loop"]["offset"], 2.5);
    assert_eq!(slipped["notes"], source["notes"]);
    assert_eq!(spans(&ui, 0), [(1., 7.)]);
    ui.history_and_save(&looped);
}

#[test]
fn f0170_audio_corner_repeats_the_source_and_slips_without_moving_or_trimming_it() {
    let (_dir, mut ui) = audio_project(|_| {});
    let rect = bounds(control(&ui.frame(vec![]), "Trimmed").1);
    let corner = rect.right_bottom() - vec2(3., 3.);
    let before = ui.manifest().clone();
    ui.drag_selection(corner, corner + vec2(96., 0.), Modifiers::NONE);
    let looped = ui.manifest().clone();
    let source = &looped["tracks"][0]["audioClips"][0];
    assert_eq!(source["loop"]["end"], 1.);
    assert_eq!(source["loop"]["duration"], 2.);
    assert_eq!(source["lengthFrames"], 12000);
    ui.history_and_save(&before);
    ui.frame(vec![]);
    ui.drag_selection(rect.center(), rect.center() + vec2(24., 0.), Modifiers::ALT);
    let slipped = &ui.manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(slipped["loop"]["offset"], 0.75);
    assert_eq!(slipped["sourceOffsetFrames"], 6000);
    assert_eq!(slipped["startBeat"], 1);
    ui.history_and_save(&looped);
}

#[test]
fn f0357_trim_moves_matching_edges_together_and_leaves_crossing_clips_intact() {
    let mut ui = linked();
    let rect = bounds(control(&ui.frame(vec![]), "Source").1);
    let edge = rect.right_center() - vec2(2., 0.);
    let before = ui.manifest().clone();
    ui.drag_selection(edge, edge - vec2(98., 0.), Modifiers::NONE);
    assert_eq!(spans(&ui, 2), [(1., 3.)]);
    assert_eq!(spans(&ui, 3), [(1., 3.)]);
    assert_eq!(spans(&ui, 4), [(0., 6.)]);
    ui.history_and_save(&before);
}

#[test]
fn f0170_stopped_click_seeks_on_grid_and_splits_without_opening_export() {
    let mut ui = Harness::new(48.);
    let first = ui.frame(vec![]);
    let rect = bounds(control(&first, "Phrase").1);
    let p = rect.right_center() + vec2(53., 0.);
    clip_press(&mut ui, p, Modifiers::NONE);
    ui.frame(vec![pointer(p, false)]);
    assert_eq!(ui.app.playback.beat, 6.);
    let p = rect.center() + vec2(8., 0.);
    clip_press(&mut ui, p, Modifiers::NONE);
    ui.frame(vec![pointer(p, false)]);
    assert_eq!(ui.app.playback.beat, 3.);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::E);
    assert_eq!(spans(&ui, 0), [(1., 3.), (3., 5.)]);
    ui.history_and_save(&before);
}

#[test]
fn f0357_alt_after_select_all_narrows_to_one_clip_and_its_duplicate_stays_isolated() {
    let mut ui = linked();
    let first = ui.frame(vec![]);
    click_control(&mut ui, &first, "Outside");
    // The outer group gets slim when another track is selected (ArrangementView.cs:126).
    let p = bounds(control(&ui.frame(vec![]), "Source").1).center();
    ui.chord(Modifiers::COMMAND, Key::A);
    assert_eq!(ui.selected_titles().len(), 4);
    clip_press(&mut ui, p, Modifiers::ALT);
    ui.frame_with_modifiers(vec![pointer(p, false)], Modifiers::ALT);
    assert_eq!(ui.selected_titles(), ["Source"]);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::D);
    ui.frame(vec![]);
    assert_eq!(spans(&ui, 2), [(1., 5.), (5., 9.)]);
    assert_eq!(spans(&ui, 3), [(1., 5.)]);
    assert!(ui.workspace().arrangement.picked_alone);
    ui.history_and_save(&before);
}

#[test]
fn f0357_linked_track_marker_remains_visible_at_compact_height() {
    let mut ui = Harness::with_tracks(json!([
        {"type":3,"name":"Bus","editLink":true},
        {"type":1,"name":"Part","groupId":0},
        {"type":1,"name":"Double","groupId":0}
    ]));
    let w = ui.app.workspace.as_mut().unwrap();
    w.arrangement
        .sizing
        .set_heights(&[w.session.track_id(1).unwrap()], 42.);
    let frame = ui.frame(vec![]);
    let lane = bounds(control(&frame, "Part arrangement lane").1);
    // The mixer strip has the same mark, and the order of the nodes is not fixed.
    let marker = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| [node.value(), node.label()].contains(&Some("Linked track Part")))
        .map(|(_, node)| bounds(node))
        .find(|mark| lane.y_range().contains(mark.center().y))
        .unwrap();
    assert!(marker.is_positive());
    assert!(paints_text(&frame, "🔗", marker));
}

#[test]
fn f0170_piano_roll_consumes_note_selection_and_duplicate_without_copying_placements() {
    let mut ui = Harness::new(48.);
    ui.app.settings.current.classic = true;
    ui.screen.max.y = 1280.;
    let first = ui.frame(vec![]);
    click_control(&mut ui, &first, "Phrase");
    ui.app.editor_visible = true;
    let frame = ui.frame(vec![]);
    let piano = frame
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Piano roll"))
        })
        .unwrap()
        .0;
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target: piano,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    assert!(!ui.workspace().arrangement.clip_edit_focused(&ui.ctx));
    ui.chord(Modifiers::COMMAND, Key::A);
    assert_eq!(ui.selected_titles(), ["Phrase"]);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::D);
    assert_eq!(spans(&ui, 0), [(1., 5.)]);
    assert_eq!(
        ui.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    ui.history_and_save(&before);
}

#[test]
fn f0170_text_selection_and_editing_leave_the_arrangement_untouched() {
    let mut ui = Harness::new(48.);
    let first = ui.frame(vec![]);
    click_control(&mut ui, &first, "Phrase");
    let before = ui.workspace().session.stamp();
    let mut text = String::from("Initial");
    let mut frame = |events: Vec<Event>| {
        let _ = ui.ctx.run(
            RawInput {
                events,
                screen_rect: Some(ui.screen),
                ..Default::default()
            },
            |ctx| {
                let mut actions = vec![];
                ui.app.shortcuts(ctx, &mut actions);
                ui.app.draw(ctx, &mut actions);
                egui::Window::new("Text").show(ctx, |ui| {
                    let response = ui.text_edit_singleline(&mut text);
                    response.request_focus();
                });
                for action in actions {
                    ui.app.dispatch(action, ctx);
                }
            },
        );
    };
    let chord = |key| Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    };
    frame(vec![]);
    frame(vec![chord(Key::A)]);
    frame(vec![Event::Text("Edited".into())]);
    frame(vec![chord(Key::D)]);
    assert_eq!(text, "Edited");
    assert_eq!(ui.selected_titles(), ["Phrase"]);
    assert_eq!(ui.workspace().session.stamp(), before);
}

#[test]
fn f0170_duplicate_range_repeats_in_place_without_rippling_other_tracks() {
    let mut ui = Harness::new(48.);
    let rect = bounds(control(&ui.frame(vec![]), "Phrase").1);
    ui.drag_selection(
        rect.center() - vec2(72., 0.),
        rect.center() + vec2(24., 0.),
        Modifiers::SHIFT,
    );
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::D);
    ui.frame(vec![]);
    assert_eq!(spans(&ui, 0), [(1., 3.5), (3.5, 5.5)]);
    assert_eq!(spans(&ui, 2), [(1., 5.)]);
    assert_eq!(
        ui.workspace()
            .arrangement
            .time_range
            .as_ref()
            .unwrap()
            .beats,
        [3.5, 5.5]
    );
    ui.history_and_save(&before);
}

#[test]
fn f0357_alt_range_cut_then_paste_on_another_track_uses_the_clicked_cursor() {
    let mut ui = linked();
    let first = ui.frame(vec![]);
    let p = bounds(control(&first, "Source").1).center();
    ui.drag_selection(
        p - vec2(48., 0.),
        p + vec2(48., 0.),
        Modifiers::SHIFT | Modifiers::ALT,
    );
    let before = ui.manifest().clone();
    ui.chord(Modifiers::COMMAND, Key::X);
    let frame = ui.frame(vec![]);
    assert_eq!(spans(&ui, 2), [(1., 2.), (4., 5.)]);
    assert_eq!(spans(&ui, 3), [(1., 5.)]);
    assert_eq!(spans(&ui, 4), [(0., 6.)]);
    let cut = ui.manifest().clone();
    let p = bounds(control(&frame, "Outside").1).right_center() + vec2(52., 0.);
    clip_press(&mut ui, p, Modifiers::NONE);
    ui.frame(vec![pointer(p, false)]);
    ui.chord(Modifiers::COMMAND, Key::V);
    assert_eq!(spans(&ui, 5), [(0., 6.), (7., 9.)]);
    ui.history_and_save(&cut);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &before);
}

#[test]
fn f0170_during_playback_clip_and_lane_clicks_select_without_seeking() {
    let mut ui = Harness::new(48.);
    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.25;
    let initial = ui.frame(vec![]);
    let empty = bounds(control(&initial, "Phrase").1).right_center() + vec2(55., 0.);
    click_control(&mut ui, &initial, "Phrase");
    assert_eq!(ui.selected_titles(), ["Phrase"]);
    assert_eq!(ui.app.playback.beat, 2.25);
    clip_press(&mut ui, empty, Modifiers::NONE);
    ui.frame(vec![pointer(empty, false)]);
    assert!(ui.selected_titles().is_empty());
    assert_eq!(ui.app.playback.beat, 2.25);
    assert!(ui.app.playback.playing);
}

#[test]
fn f0170_all_across_linked_lanes_reports_each_member_once_and_moves_as_one_edit() {
    let mut ui = linked();
    let first = ui.frame(vec![]);
    click_control(&mut ui, &first, "Source");
    ui.chord(Modifiers::COMMAND, Key::A);
    let before = ui.manifest().clone();
    let display = ui.frame(vec![]);
    for title in ["Source", "Matched", "Crossing", "Outside"] {
        assert_eq!(
            control(&display, title).1.toggled(),
            Some(egui::accesskit::Toggled::True),
            "{title}"
        );
    }
    assert_eq!(
        ui.selected_titles(),
        ["Source", "Matched", "Crossing", "Outside"]
    );
    ui.chord(Modifiers::NONE, Key::ArrowRight);
    assert_eq!(spans(&ui, 2), [(1.5, 5.5)]);
    assert_eq!(spans(&ui, 3), [(1.5, 5.5)]);
    assert_eq!(spans(&ui, 4), [(0.5, 6.5)]);
    assert_eq!(spans(&ui, 5), [(0.5, 6.5)]);
    ui.history_and_save(&before);
}

#[test]
fn f0170_cancelled_shift_band_leaves_no_editable_range() {
    let mut ui = Harness::new(48.);
    let p = bounds(control(&ui.frame(vec![]), "Phrase").1).center();
    let end = p + vec2(60., 0.);
    let before = ui.workspace().session.stamp();
    clip_press(&mut ui, p, Modifiers::SHIFT);
    ui.frame_with_modifiers(vec![Event::PointerMoved(end)], Modifiers::SHIFT);
    assert!(ui.workspace().arrangement.has_time_selection());
    ui.frame(vec![Event::WindowFocused(false)]);
    ui.frame(vec![pointer(end, false)]);
    assert!(!ui.workspace().arrangement.has_time_selection());
    ui.chord(Modifiers::COMMAND | Modifiers::SHIFT, Key::I);
    assert_eq!(ui.workspace().session.stamp(), before);
}

#[test]
fn f0283_unavailable_source_cancels_the_entire_session_transfer_and_reports_failure() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1,"midiClips":[{"startBeat":1.,"lengthBeats":1.,"name":"First"}]},
        {"type":0,"audioClips":[{"startBeat":1.,"lengthFrames":24000,"sourceSampleRate":24000,
            "sample":"samples/unavailable.wav","name":"Missing"}]}
    ]));
    let initial = ui.frame(vec![]);
    click_control(&mut ui, &initial, "First");
    ui.chord(Modifiers::COMMAND, Key::A);
    assert_eq!(ui.selected_titles().len(), 2);
    let before = ui.manifest().clone();
    let stamp = ui.workspace().session.stamp();
    ui.chord(Modifiers::COMMAND | Modifiers::SHIFT, Key::C);
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert_eq!(ui.manifest(), &before);
    assert!(ui.app.notice.as_ref().unwrap().error);
    assert!(!ui.workspace().session.can_undo());
}

#[test]
fn f0170_shift_after_select_all_limits_edits_to_the_new_rectangle() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1,"midiClips":[{"name":"One","startBeat":1.,"lengthBeats":1.}]},
        {"type":1,"midiClips":[{"name":"Two","startBeat":3.,"lengthBeats":1.}]},
        {"type":1,"midiClips":[{"name":"Outside","startBeat":1.,"lengthBeats":5.}]}
    ]));
    let first = ui.frame(vec![]);
    click_control(&mut ui, &first, "One");
    ui.chord(Modifiers::COMMAND, Key::A);
    assert_eq!(ui.selected_titles().len(), 3);
    let p = bounds(control(&first, "Two").1).center();
    clip_press(&mut ui, p, Modifiers::SHIFT);
    ui.frame_with_modifiers(vec![pointer(p, false)], Modifiers::SHIFT);
    assert_eq!(ui.selected_titles(), ["Two", "One"]);
    let before = ui.manifest().clone();
    ui.chord(Modifiers::NONE, Key::Delete);
    assert!(spans(&ui, 0).is_empty() && spans(&ui, 1).is_empty());
    assert_eq!(spans(&ui, 2), [(1., 6.)]);
    ui.history_and_save(&before);
}

#[path = "clip_loop_tests.rs"]
mod clip_loop_tests;

#[path = "header_levels_tests.rs"]
mod header_levels_tests;

#[path = "footer_tests.rs"]
mod footer_tests;

#[path = "drag_scroll_tests.rs"]
mod drag_scroll_tests;
