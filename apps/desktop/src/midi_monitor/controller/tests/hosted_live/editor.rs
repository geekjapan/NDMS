// SPDX-License-Identifier: AGPL-3.0-only

//! Knobs of a plug-in's own window and of its card, heard in the plug-in that plays. Nota has one
//! instance for both (PluginCard.cs 446-448, RecordingMidiFold.cpp 57-83 at ea4778c2).

use std::process::Command as Process;

use super::*;

const CHILD: &str = "NDMS editor fixture - Toggle gain";
/// The gain of a new fixture.
const FIRST: f32 = 0.5;

fn xdotool(arguments: &[&str]) -> Option<String> {
    let output = Process::new("xdotool").args(arguments).output().unwrap();
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
}

impl Rig {
    /// The plug-ins start at their own first values, without the macros of a rack.
    fn plain(format: BinaryFormat, place: Place) -> Self {
        Self::with_macros(format, place, None, false)
    }

    /// The level once the source sounds.
    #[track_caller]
    fn steady(&mut self) -> f32 {
        let deadline = Instant::now() + WAIT;
        loop {
            let level = self.level();
            if level > 0.0 {
                return level;
            }
            assert!(Instant::now() < deadline, "the source is silent");
        }
    }

    #[track_caller]
    fn open_editor(&mut self, index: usize, native: bool) {
        let plugin = self.binaries[index].0;
        self.app.device_editor.open_test_editor(plugin, native);
        self.until("the editor", |rig| {
            rig.app.device_editor.test_editor_ready(native)
        });
    }

    /// Hold the card's knob at a value, or let it go there.
    #[track_caller]
    fn card(&mut self, value: f32, released: bool) {
        self.app.device_editor.turn_test_card(value, released);
        self.frame();
    }

    /// Click the button of the fixture's window. It switches between 0.25 and 0.75.
    #[track_caller]
    fn click_window(&mut self) {
        assert!(self.app.device_editor.test_editor_ready(true));
        let search = ["search", "--onlyvisible", "--name", CHILD];
        self.until("the fixture's window", |_| xdotool(&search).is_some());
        let window = xdotool(&search).unwrap();
        xdotool(&["mousemove", "--window", &window, "70", "45", "click", "1"]).unwrap();
    }

    /// Work with the editor of this plug-in, as its card does.
    fn show(&mut self, index: usize) {
        let plugin = self.binaries[index].0;
        self.app.device_editor.show_test_editor(plugin);
    }

    fn editors(&self) -> usize {
        self.app.device_editor.test_editors()
    }

    #[track_caller]
    fn editor_shows(&mut self, value: f32) {
        self.until("the editor to follow", |rig| {
            rig.app.device_editor.test_editor_value() == Some(value)
        });
    }

    #[track_caller]
    fn unload(&mut self) {
        self.app.device_editor.unload_test_editor();
        self.until("the editor to unload", |rig| {
            !rig.app.device_editor.has_plugin_editor()
        });
    }

    #[track_caller]
    fn save_and_reopen(&mut self) {
        self.act(Action::Save);
        self.until("the project save", |rig| {
            rig.app.pending_project_save.is_none() && !rig.app.dirty()
        });
        let path = self.app.path().unwrap().to_owned();
        self.app
            .replace(ProjectDocument::open(&path).unwrap(), &self.ctx);
        self.frame();
        assert!(!self.app.device_editor.has_plugin_editor());
        self.play();
    }
}

fn knobs_play_and_stay(format: BinaryFormat, place: Place) {
    let mut rig = Rig::plain(format, place);
    let first = rig.steady() / FIRST;
    let start = rig.session().stamp();
    rig.open_editor(1, true);
    assert_eq!(
        rig.session().stamp(),
        start,
        "opening an editor adds no edit"
    );

    // The held knob plays at once and is no edit yet.
    let held = Instant::now();
    for value in [0.6, 0.7, 0.8] {
        rig.card(value, false);
    }
    rig.settle(first * 0.8);
    if held.elapsed() < Duration::from_secs(4) {
        assert_eq!(rig.session().stamp(), start);
    }
    assert!(rig.app.dirty());
    rig.card(0.8, true);
    rig.commit();
    let turned = rig.session().stamp();
    assert_eq!(turned.revision, start.revision + 1);
    rig.settle(first * 0.8);

    // The plug-in's own button does the same.
    rig.click_window();
    rig.settle(first * 0.25);
    rig.commit();
    assert_eq!(rig.session().stamp().revision, turned.revision + 1);
    rig.settle(first * 0.25);

    // One movement is one undo step, and the open window follows.
    for (action, value) in [
        (Action::Undo, 0.8),
        (Action::Undo, FIRST),
        (Action::Redo, 0.8),
        (Action::Redo, 0.25),
    ] {
        rig.act(action);
        rig.settle(first * value);
        rig.editor_shows(value);
        assert!(rig.app.device_editor.test_editor_ready(true));
    }

    // Undo before the pause takes back the movement that still plays.
    let stamp = rig.session().stamp();
    rig.card(1.0, true);
    rig.act(Action::Undo);
    rig.until("the undone move", |rig| {
        !rig.app.device_editor.has_live_moves() && rig.session().stamp() != stamp
    });
    rig.settle(first * 0.25);
    rig.editor_shows(0.25);
    assert!(rig.session().can_redo());

    // Saving takes the last movement and leaves the window open.
    rig.click_window();
    rig.settle(first * 0.75);
    rig.act(Action::Save);
    rig.until("the project save", |rig| {
        rig.app.pending_project_save.is_none() && !rig.app.dirty()
    });
    assert!(rig.app.device_editor.test_editor_ready(true));
    rig.settle(first * 0.75);

    // A closed window keeps the sound, and an unchanged editor adds no edit.
    rig.card(0.4, true);
    rig.app.device_editor.close_test_window();
    rig.until("the closed window", |rig| {
        rig.app.device_editor.test_editor_ready(false)
    });
    rig.commit();
    rig.settle(first * 0.4);
    let stamp = rig.session().stamp();
    rig.unload();
    assert_eq!(rig.session().stamp(), stamp);
    rig.settle(first * 0.4);
    rig.save_and_reopen();
    rig.settle(first * 0.4);
    rig.open_editor(1, false);
    rig.editor_shows(0.4);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1706_vst2_knobs_of_an_open_editor_play_and_stay() {
    knobs_play_and_stay(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1706_vst3_knobs_of_an_open_editor_play_and_stay() {
    knobs_play_and_stay(BinaryFormat::Vst3, Place::Track);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst2_knobs_of_an_open_editor_play_on_master() {
    knobs_play_and_stay(BinaryFormat::Vst2, Place::Master);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst3_knobs_of_an_open_editor_play_in_a_rack() {
    knobs_play_and_stay(BinaryFormat::Vst3, Place::Rack);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst2_knobs_of_an_open_editor_play_in_a_master_rack() {
    knobs_play_and_stay(BinaryFormat::Vst2, Place::MasterRack);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1706_card_knobs_of_an_instrument_play_and_stay() {
    for (format, place) in [
        (BinaryFormat::Vst2, Place::Track),
        (BinaryFormat::Vst3, Place::Rack),
    ] {
        let mut rig = Rig::plain(format, place);
        let first = rig.steady();
        rig.open_editor(0, false);
        rig.until("the knob's value", |rig| {
            rig.app.device_editor.test_editor_value().is_some()
        });
        let value = rig.app.device_editor.test_editor_value().unwrap();
        rig.card(value * 0.5, true);
        rig.settle(first * 0.5);
        rig.commit();
        rig.settle(first * 0.5);
        rig.act(Action::Undo);
        rig.settle(first);
        rig.editor_shows(value);
        rig.act(Action::Redo);
        rig.settle(first * 0.5);
        rig.save_and_reopen();
        rig.settle(first * 0.5);
    }
}

/// Nota has one window for each plug-in (PluginEditorWindow.axaml.cs), so each editor stays.
fn two_editors_play_and_stay(format: BinaryFormat, place: Place) {
    let mut rig = Rig::plain(format, place);
    let first = rig.steady() / FIRST;
    rig.open_editor(0, false);
    rig.show(0);
    rig.until("the instrument's knob", |rig| {
        rig.app.device_editor.test_editor_value().is_some()
    });
    let level = rig.app.device_editor.test_editor_value().unwrap();
    let start = rig.session().stamp().revision;
    rig.open_editor(1, true);
    assert_eq!(rig.editors(), 2);

    // Both follow the hand, whichever was opened last.
    rig.click_window();
    rig.settle(first * 0.25);
    rig.show(0);
    rig.card(level * 0.5, true);
    rig.settle(first * 0.25 * 0.5);
    rig.commit();
    rig.settle(first * 0.25 * 0.5);
    assert_eq!(rig.session().stamp().revision, start + 2);
    rig.act(Action::Undo);
    rig.settle(first * 0.25);
    rig.editor_shows(level);
    rig.act(Action::Redo);
    rig.settle(first * 0.25 * 0.5);

    // One save takes the last movement of each, and no window closes.
    rig.card(level * 0.25, true);
    rig.show(1);
    rig.click_window();
    rig.settle(first * 0.75 * 0.25);
    rig.act(Action::Save);
    rig.until("the project save", |rig| {
        rig.app.pending_project_save.is_none() && !rig.app.dirty()
    });
    assert_eq!(rig.editors(), 2);

    // Closing one leaves the other.
    rig.show(0);
    rig.app.device_editor.unload_test_editor();
    rig.until("one editor", |rig| rig.editors() == 1);
    rig.show(1);
    assert!(rig.app.device_editor.test_editor_ready(true));
    rig.card(0.5, true);
    rig.settle(first * 0.5 * 0.25);
    rig.commit();
    rig.save_and_reopen();
    rig.settle(first * 0.5 * 0.25);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst2_two_editors_stay_open_together() {
    two_editors_play_and_stay(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst3_two_editors_of_one_rack_stay_open_together() {
    two_editors_play_and_stay(BinaryFormat::Vst3, Place::Rack);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst3_editors_of_a_track_and_master_stay_open_together() {
    two_editors_play_and_stay(BinaryFormat::Vst3, Place::Master);
}

fn knobs_take_over_and_write_a_lane(format: BinaryFormat, place: Place) {
    let mut rig = Rig::build(format, place, Some(0.25));
    let automated = rig.steady();
    let track = Some(rig.track(1)).filter(|track| *track != TrackId::MASTER);
    let overridden = |rig: &Rig| (rig.session().overridden_automation(track)).collect::<Vec<_>>();

    // A hand takes the lane over until automation is enabled again.
    rig.open_editor(1, true);
    rig.card(0.75, true);
    rig.settle(automated * 3.0);
    rig.commit();
    rig.settle(automated * 3.0);
    assert_eq!(overridden(&rig), [0]);
    rig.act(Action::ReenableAutomation);
    rig.settle(automated);
    // The button of the window switches the editor's 0.75 to 0.25, and back.
    rig.click_window();
    rig.until("the override", |rig| overridden(rig) == [0]);
    rig.act(Action::ReenableAutomation);
    rig.settle(automated);

    // While automation records, the knob writes the lane until the hand lets go.
    let state = rig.state(1).map(str::to_owned);
    rig.act(Action::ToggleTempoRecording);
    rig.card(0.5, false);
    rig.settle(automated * 2.0);
    rig.card(1.0, false);
    rig.settle(automated * 4.0);
    assert!(rig.app.parameter_recording_pending());
    rig.card(1.0, true);
    rig.until("the released knob", |rig| {
        !rig.app.parameter_recording_pending()
    });
    let written = rig.lane(1);
    assert!(
        written.contains(&0.5) && written.contains(&1.0),
        "{written:?}"
    );
    assert_eq!(rig.state(1).map(str::to_owned), state);
    rig.act(Action::ToggleTempoRecording);
    rig.act(Action::Undo);
    rig.settle(automated);
    assert_eq!(rig.lane(1), [0.25]);
    assert!(rig.app.device_editor.test_editor_ready(true));

    // One click of the window is one step in the lane.
    rig.act(Action::ToggleTempoRecording);
    rig.click_window();
    rig.until("the clicked step", |rig| rig.lane(1).len() > 1);
    assert_eq!(rig.state(1).map(str::to_owned), state);
    rig.act(Action::ToggleTempoRecording);
    rig.act(Action::Undo);
    rig.settle(automated);
    assert_eq!(rig.lane(1), [0.25]);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1706_vst2_knobs_of_an_open_editor_take_over_and_write_a_lane() {
    knobs_take_over_and_write_a_lane(BinaryFormat::Vst2, Place::Track);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1706_vst3_knobs_of_an_open_editor_take_over_and_write_a_lane() {
    knobs_take_over_and_write_a_lane(BinaryFormat::Vst3, Place::Track);
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1715_vst3_knobs_of_an_open_editor_take_over_and_write_a_master_lane() {
    knobs_take_over_and_write_a_lane(BinaryFormat::Vst3, Place::Master);
}

#[test]
#[ignore = "requires self-built VST2 and VST3 fixtures and sibling workers"]
fn f1706_card_knobs_record_into_a_take() {
    use crate::record::RecordingAction;

    let mut rig = Rig::new(BinaryFormat::Vst3);
    let journals = tempfile::tempdir().unwrap();
    rig.app.recording = crate::record::RecordingState::with_test_gamepad(journals.path());
    let first = rig.steady() / FIRST;
    rig.open_editor(1, false);
    let state = rig.state(1).map(str::to_owned);
    let stamp = rig.session().stamp();
    rig.act(Action::Recording(RecordingAction::Start));
    rig.until("the take", |rig| {
        rig.app.recording.arrangement_parameter_position().is_some()
    });
    rig.card(0.75, false);
    rig.settle(first * 0.75);
    rig.card(0.25, false);
    rig.settle(first * 0.25);
    rig.card(0.25, true);
    rig.act(Action::Recording(RecordingAction::Stop));
    assert_eq!(rig.session().stamp(), stamp);
    rig.until("the finished take", |rig| !rig.app.recording.busy());
    // The clock of this take only moves with a gamepad, so it keeps the last value.
    let written = rig.lane(1);
    assert_eq!(written.first(), Some(&f64::from(FIRST)));
    assert_eq!(written.last(), Some(&0.25));
    assert_eq!(rig.state(1).map(str::to_owned), state);
    rig.act(Action::Undo);
    rig.settle(first * FIRST);
    assert!(rig.lane(1).is_empty());
}

#[test]
#[ignore = "requires private Xvfb, xdotool, self-built VST2 and VST3 editors and sibling workers"]
fn f1706_knobs_of_a_frozen_plugin_are_heard_after_unfreezing() {
    use crate::freeze::Edit;

    let mut rig = Rig::new(BinaryFormat::Vst3);
    // The render has to end, so the note of the rig becomes shorter.
    let mut manifest = rig.session().document().manifest().clone();
    let clip = &mut manifest["tracks"][0]["midiClips"][0];
    clip["lengthBeats"] = json!(40);
    clip["notes"][0]["length"] = json!(40);
    let document = rig.session().document().with_manifest(manifest).unwrap();
    rig.app.replace(document, &rig.ctx);
    rig.play();
    let first = rig.steady() / FIRST;
    rig.open_editor(1, true);
    let track = rig.track(1);
    let freeze = |rig: &mut Rig, edit| {
        rig.act(Action::PlayPause);
        rig.until("the stopped transport", |rig| !rig.app.playback.playing);
        let stamp = rig.session().stamp();
        rig.act(Action::TrackFreeze(stamp, edit, vec![track]));
        // The render waits for the plug-ins, so a busy machine needs longer.
        for _ in 0..6 {
            let started = Instant::now();
            while rig.app.freeze.is_some() && started.elapsed() < WAIT {
                rig.frame();
                std::thread::sleep(Duration::from_millis(4));
            }
        }
        rig.until("the freeze edit", |rig| {
            rig.session().stamp() != stamp && rig.app.freeze.is_none()
        });
        rig.until("the new graph", |rig| {
            rig.app.playback.studio_ready(rig.session())
        });
        rig.act(Action::PlayPause);
        rig.until("the transport", |rig| {
            rig.app.playback.playing && rig.app.playback.studio_ready(rig.session())
        });
    };
    let hears = |rig: &mut Rig, value: f32| {
        let deadline = Instant::now() + WAIT;
        while (rig.level() - first * value).abs() > 1.0e-4 {
            assert!(Instant::now() < deadline, "expected {value}");
        }
    };
    freeze(&mut rig, Edit::Freeze);
    hears(&mut rig, FIRST);
    // The frozen sound stays. The knob still belongs to the project.
    rig.card(0.8, true);
    rig.commit();
    rig.editor_shows(0.8);
    hears(&mut rig, FIRST);
    freeze(&mut rig, Edit::Unfreeze);
    hears(&mut rig, 0.8);
    rig.click_window();
    hears(&mut rig, 0.25);
}
