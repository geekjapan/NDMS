// SPDX-License-Identifier: AGPL-3.0-only
// Expected behaviour: Nota ArrangementView.LaneControl.cs:1130-1356 at the pinned release.

use super::*;

impl Harness {
    fn click_menu(&mut self, clip: &str, at: f32, label: &str) {
        let shown = self.frame(vec![]);
        let drawn = bounds(control(&shown, clip).1);
        let point = pos2(drawn.left() + at * 48., drawn.center().y);
        let menu = context_menu(self, point);
        click_control(self, &menu, label);
    }

    fn has_menu_item(&mut self, clip: &str, label: &str) -> bool {
        let shown = self.frame(vec![]);
        let drawn = bounds(control(&shown, clip).1);
        let menu = context_menu(self, drawn.center());
        let found = shows(&menu, label);
        self.frame_with_modifiers(vec![key(Key::Escape)], Modifiers::NONE);
        self.frame(vec![]);
        found
    }

    fn fill(&mut self, label: &str, text: &str) {
        let shown = self.frame(vec![]);
        let point = bounds(control(&shown, label).1).center();
        self.frame(vec![Event::PointerMoved(point), pointer(point, true)]);
        self.frame(vec![pointer(point, false)]);
        self.chord(Modifiers::COMMAND, Key::A);
        self.frame(vec![Event::Text(text.into())]);
    }

    fn enter(&mut self) {
        self.frame(vec![key(Key::Enter)]);
        self.frame(vec![]);
    }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn shows(output: &FullOutput, label: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
}

fn midi(name: &str, start: f64, length: f64) -> Value {
    json!({"name":name, "startBeat":start, "lengthBeats":length, "notes":[]})
}

#[test]
fn f0170_clip_menu_renames_with_enter_and_leaves_the_name_on_escape() {
    let mut ui =
        Harness::with_tracks(json!([{"type":1,"name":"Keys","midiClips":[midi("Take", 1., 4.)]}]));
    let before = ui.manifest().clone();
    ui.click_menu("Take", 2., "Rename");
    ui.frame(vec![]);
    // The popup opens with the whole name selected, so typing replaces it.
    ui.frame(vec![Event::Text("Verse".into())]);
    ui.frame(vec![key(Key::Escape)]);
    ui.frame(vec![]);
    assert_eq!(ui.manifest(), &before);

    ui.click_menu("Take", 2., "Rename");
    ui.frame(vec![]);
    ui.frame(vec![Event::Text("Verse".into())]);
    ui.enter();
    assert_eq!(ui.manifest()["tracks"][0]["midiClips"][0]["name"], "Verse");
    ui.history_and_save(&before);
}

#[test]
fn f0170_loop_settings_take_a_range_an_offset_and_a_number_of_repeats() {
    let mut ui = Harness::with_tracks(json!([{"type":1,"name":"Keys","midiClips":[
        midi("Take", 1., 4.), midi("Next", 12., 2.)]}]));
    let before = ui.manifest().clone();
    ui.click_menu("Take", 2., "Loop settings…");
    ui.fill("Source start (beats)", "1");
    ui.fill("Source end (beats)", "3");
    ui.fill("Offset (beats)", "-0.5");
    // Seven repeats of two beats would run over the clip at beat 12.
    ui.fill("Repeat count", "7");
    ui.enter();
    assert!(shows(
        &ui.frame(vec![]),
        "The loop does not fit before the next clip."
    ));
    assert_eq!(ui.manifest(), &before);
    ui.fill("Repeat count", "1.5");
    ui.enter();
    assert!(shows(
        &ui.frame(vec![]),
        "Enter a start before the end and a whole number of repeats."
    ));
    assert_eq!(ui.manifest(), &before);
    ui.fill("Repeat count", "5");
    ui.enter();
    let clip = &ui.manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 10.);
    assert_eq!(clip["loop"]["begin"], 1.);
    assert_eq!(clip["loop"]["end"], 3.);
    assert_eq!(clip["loop"]["offset"], -0.5);
    ui.history_and_save(&before);

    // Clearing the offset keeps the length (loop_reset_offset).
    let before = ui.manifest().clone();
    ui.click_menu("Take", 2., "Reset loop offset");
    let clip = &ui.manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["loop"]["offset"].as_f64().unwrap_or(0.), 0.);
    assert_eq!(clip["lengthBeats"], 10.);
    assert!(!ui.has_menu_item("Take", "Reset loop offset"));
    ui.history_and_save(&before);
}

#[test]
fn f0170_a_time_range_inside_a_plain_clip_becomes_its_loop() {
    let mut ui =
        Harness::with_tracks(json!([{"type":1,"name":"Keys","midiClips":[midi("Take", 1., 8.)]}]));
    assert!(!ui.has_menu_item("Take", "Loop from time range"));
    let shown = ui.frame(vec![]);
    let drawn = bounds(control(&shown, "Take").1);
    let at = |beat: f32| pos2(drawn.left() + (beat - 1.) * 48., drawn.center().y);
    ui.drag_selection(at(3.1), at(5.1), Modifiers::SHIFT);
    let range = ui
        .workspace()
        .arrangement
        .time_range
        .as_ref()
        .unwrap()
        .beats;
    let before = ui.manifest().clone();
    ui.click_menu("Take", 3., "Loop from time range");
    let clip = &ui.manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["loop"]["begin"], range[0] - 1.);
    assert_eq!(clip["loop"]["end"], range[1] - 1.);
    assert_eq!(clip["lengthBeats"], 8.);
    assert_eq!(clip["startBeat"], 1.);
    ui.history_and_save(&before);
}

#[test]
fn f0170_linked_sources_are_selected_and_made_unique_together() {
    let linked = |name, start| {
        let mut clip = midi(name, start, 2.);
        clip["clipSourceId"] = json!(5);
        clip
    };
    let mut ui = Harness::with_tracks(json!([
        {"type":1,"name":"Keys","midiClips":[linked("A", 0.), midi("Alone", 4., 2.)]},
        {"type":1,"name":"Pad","midiClips":[linked("B", 3.), linked("C", 8.)]}
    ]));
    for label in [
        "Select linked clips",
        "Make linked clips unique",
        "Make unique",
    ] {
        assert!(ui.has_menu_item("A", label), "{label}");
        assert!(!ui.has_menu_item("Alone", label), "{label}");
    }
    let before = ui.manifest().clone();
    let revision = ui.workspace().session.stamp();
    ui.click_menu("A", 1., "Select linked clips");
    assert_eq!(ui.selected_titles(), ["A", "B", "C"]);
    assert_eq!(ui.workspace().session.stamp(), revision);

    ui.click_menu("B", 1., "Make linked clips unique");
    for (track, clip) in [(0, 0), (1, 0), (1, 1)] {
        let clip = &ui.manifest()["tracks"][track]["midiClips"][clip];
        assert!(clip["clipSourceId"].is_null(), "{clip}");
    }
    ui.history_and_save(&before);
}

#[test]
fn f0170_audio_menu_loops_the_source_and_makes_one_repeat_unique() {
    let (_dir, mut ui) = audio_project(|data| {
        data["tracks"][0]["audioClips"][0]["loop"] =
            json!({"begin":0., "end":0.5, "offset":0., "duration":2.});
        data["tracks"][0]["audioClips"][0]["startBeat"] = json!(1.);
    });
    let name = ui.workspace().song.tracks[0].clips[0].title.clone();
    let before = ui.manifest().clone();
    let shown = ui.frame(vec![]);
    let drawn = bounds(control(&shown, &name).1);
    let point = pos2(drawn.left() + drawn.width() * 0.4, drawn.center().y);
    let menu = context_menu(&mut ui, point);
    click_control(&mut ui, &menu, "Make this repeat unique");
    ui.frame(vec![]);
    let clips = ui.manifest()["tracks"][0]["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 3);
    assert_eq!(clips[1]["startBeat"], 1.5);
    assert_eq!(clips[1]["loop"]["duration"], 0.5);
    assert!(clips[1]["clipSourceId"].is_null());
    // Nota then selects the repeat that became its own clip.
    let selection = ui.workspace().arrangement.selection.unwrap();
    assert_eq!(selection.clip, Some(1));
    ui.history_and_save(&before);
}
