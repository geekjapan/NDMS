// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::midi_drop::{BrowserMidi, MidiDrop};
use crate::settings::{Preferences, SessionGridOrientation::*};

use super::*;

struct SessionView {
    context: egui::Context,
    studio: StudioState,
    session: ProjectSession,
    preferences: Preferences,
    runtime: StudioRuntime,
    width: f32,
    cue_output: crate::mixer::CueOutput,
}

impl SessionView {
    fn new(width: f32, session: ProjectSession) -> Self {
        Self {
            context: edit_context(),
            studio: StudioState::default(),
            session,
            preferences: Preferences::default(),
            runtime: StudioRuntime {
                launch: Ok(StudioLaunch {
                    slots: Some(StudioSlots::default()),
                    audio_slots: true,
                    playing: true,
                    ..Default::default()
                }),
                session_recording: false,
                connectable: false,
            },
            width,
            cue_output: crate::mixer::CueOutput::Disabled,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> (StudioInput, accesskit::TreeUpdate) {
        let mut result = StudioInput::default();
        let output = self.context.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(self.width, 520.0),
                )),
                events,
                ..Default::default()
            },
            |context| {
                egui::CentralPanel::default().show(context, |ui| {
                    result = self.studio.show_session_with_layout(
                        ui,
                        &self.session,
                        &self.runtime,
                        TRACK_MENU,
                        SessionLayout {
                            orientation: self.preferences.session_grid,
                            inspector: self.preferences.session_inspector,
                            track_headers: self.preferences.dock_placement.track_headers,
                        },
                        &self.cue_output,
                    );
                });
            },
        );
        if let Some(grid) = result.session_grid {
            self.preferences.session_grid = grid;
        }
        if let Some(inspector) = result.session_inspector {
            self.preferences.session_inspector = inspector;
        }
        (result, output.platform_output.accesskit_update.unwrap())
    }

    fn click(&mut self, label: &str) -> StudioInput {
        let (_, tree) = self.frame(vec![]);
        self.frame(activate(control(&tree, label).0)).0
    }

    fn key(&mut self, key: egui::Key) -> StudioInput {
        self.frame(keyboard(key, egui::Modifiers::NONE)).0
    }

    fn focus(&mut self, label: &str) {
        let (_, tree) = self.frame(vec![]);
        self.frame(vec![egui::Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                action: accesskit::Action::Focus,
                target: control(&tree, label).0,
                data: None,
            },
        )]);
        self.frame(vec![]);
    }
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
fn turning_keeps_selection_and_places_tracks_and_scenes_on_the_new_axes() {
    let mut view = SessionView::new(940.0, session());
    let track = view.session.track_id(0).unwrap();
    let selected = Some(SessionSelection::Slot { track, scene: 0 });
    assert_eq!(
        view.click("Launch Held note on Bass in scene 1").playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 0 })
    );
    let (_, down) = view.frame(vec![]);
    let bass = control(&down, "Edit slot on Bass in scene 1")
        .1
        .bounds()
        .unwrap();
    let audio = control(&down, "Edit slot on Audio in scene 1")
        .1
        .bounds()
        .unwrap();
    let second = control(&down, "Edit slot on Bass in scene 2")
        .1
        .bounds()
        .unwrap();
    assert!(bass.x1 < audio.x0 && bass.y1 < second.y0);

    assert_eq!(view.click("Scenes down").session_grid, Some(Across));
    assert_eq!(view.studio.session_selection(&view.session), selected);
    let (_, across) = view.frame(vec![]);
    let bass = control(&across, "Edit slot on Bass in scene 1")
        .1
        .bounds()
        .unwrap();
    let audio = control(&across, "Edit slot on Audio in scene 1")
        .1
        .bounds()
        .unwrap();
    let second = control(&across, "Edit slot on Bass in scene 2")
        .1
        .bounds()
        .unwrap();
    let stop = control(&across, "Stop Bass").1.bounds().unwrap();
    assert!(bass.y1 < audio.y0 && bass.x1 < second.x0);
    assert!(second.x1 < stop.x0 && stop.x1 < view.width.into());
    let mixer = view.click("Mixer · Bass");
    assert!(mixer.open_mixer);
    assert_eq!(mixer.select_track, Some(track));
    assert_eq!(view.click("Scenes across").session_grid, Some(Down));
    assert_eq!(view.studio.session_selection(&view.session), selected);
}

#[test]
fn grid_arrow_keys_move_selection_without_launching() {
    let mut view = SessionView::new(940.0, session());
    let track = view.session.track_id(0).unwrap();
    let audio = view.session.track_id(1).unwrap();
    for (layout, scene_key, track_key) in [
        (Down, egui::Key::ArrowDown, egui::Key::ArrowRight),
        (Across, egui::Key::ArrowRight, egui::Key::ArrowDown),
    ] {
        view.preferences.session_grid = layout;
        view.focus("Launch Held note on Bass in scene 1");
        for (key, target) in [(scene_key, track), (track_key, audio)] {
            assert_eq!(view.key(key).playback, None);
            assert_eq!(
                view.studio.session_selection(&view.session),
                Some(SessionSelection::Slot {
                    track: target,
                    scene: 1
                })
            );
            view.frame(vec![]);
        }
        assert_eq!(
            view.key(egui::Key::Enter).playback,
            Some(StudioPlayback::LaunchSlot {
                track: audio,
                scene: 1
            })
        );
        view.frame(vec![]);
    }
}

#[test]
fn narrow_toolbar_keeps_recording_and_inspector_reachable_and_reopens_across() {
    let mut view = SessionView::new(350.0, session());
    assert!(view.click("Record Session…").open_session_recording);
    assert_eq!(
        view.click("Session Inspector").session_inspector,
        Some(true)
    );
    assert_eq!(view.click("Scenes down").session_grid, Some(Across));
    let (_, closed_menu) = view.frame(vec![]);
    assert!(
        closed_menu
            .nodes
            .iter()
            .all(|(_, node)| node.label() != Some("New scene"))
    );
    let (_, open_menu) = view.frame(activate(control(&closed_menu, "More Session controls").0));
    let (new_scene, node) = control(&open_menu, "New scene");
    let placement = node.bounds().unwrap();
    assert!(placement.x0 >= 0.0 && placement.x1 <= view.width.into());
    assert_eq!(
        view.frame(activate(new_scene)).0.commands,
        [Command::InsertSessionScene { scene: 8 }]
    );

    view.runtime.session_recording = true;
    assert!(view.click("Stop Session recording").stop_session_recording);
    let (_, tree) = view.frame(vec![]);
    let stop = control(&tree, "Stop All").1.bounds().unwrap();
    assert!(stop.x1 <= view.width.into());

    let mut storage = Storage::default();
    eframe::set_value(&mut storage, "preferences", &view.preferences);
    let mut reopened = SessionView::new(350.0, session());
    reopened.preferences = Preferences::load(Some(&storage));
    assert_eq!(reopened.preferences.session_grid, Across);
    let (_, tree) = reopened.frame(vec![]);
    control(&tree, "Scenes across");
    assert!(control(&tree, "Edit selection").1.is_disabled());
    assert_eq!(reopened.click("Scenes across").session_grid, Some(Down));
}

#[test]
fn across_layout_routes_browser_midi_to_the_slot_under_the_pointer() {
    use crate::workspace_ui::dock::TrackHeadersSide;
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        browser_midi_drop_across(side);
    }
}

fn browser_midi_drop_across(side: crate::workspace_ui::dock::TrackHeadersSide) {
    let mut view = SessionView::new(940.0, session());
    view.preferences.session_grid = Across;
    view.preferences.dock_placement.track_headers = side;
    let (_, tree) = view.frame(vec![]);
    let target = control(&tree, "Queue a stop on Bass in scene 2")
        .1
        .bounds()
        .unwrap();
    let point = egui::pos2(
        ((target.x0 + target.x1) / 2.0) as f32,
        ((target.y0 + target.y1) / 2.0) as f32,
    );
    let pointer = |pressed| egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
        pressed,
    };
    view.frame(vec![egui::Event::PointerMoved(point), pointer(true)]);
    let path = PathBuf::from("synthetic-browser.mid");
    egui::DragAndDrop::set_payload(&view.context, BrowserMidi(path.clone()));
    let input = view.frame(vec![pointer(false)]).0;
    let (MidiDrop::Library(source), track, scene) = input.midi_drop.unwrap() else {
        panic!("expected a Browser MIDI drop");
    };
    assert_eq!(
        (source, track, scene),
        (path, view.session.track_id(0).unwrap(), 1)
    );
}

#[test]
fn across_group_summary_still_targets_folded_nested_tracks() {
    let mut view = SessionView::new(940.0, ProjectSession::new(groups::project()));
    view.preferences.session_grid = Across;
    let group = view.session.track_id(0).unwrap();
    let (_, tree) = view.frame(vec![]);
    let stale_member = control(&tree, "Launch MIDI clip on Viola in scene 1").0;
    assert!(view.click("Collapse Band").playback.is_none());
    let (stale, folded) = view.frame(activate(stale_member));
    assert!(stale.playback.is_none());
    assert!(
        folded
            .nodes
            .iter()
            .all(|(_, node)| node.label() != Some("Edit slot on Viola in scene 1"))
    );
    assert_eq!(
        view.click("Launch Band in scene 1 (2 of 3)").playback,
        Some(StudioPlayback::LaunchSlot {
            track: group,
            scene: 0
        })
    );
    assert_eq!(
        view.click("Stop Band").playback,
        Some(StudioPlayback::StopSlot(group))
    );
}

#[test]
fn f0418_session_cue_fits_both_orientations_and_works_with_an_unavailable_pair() {
    let mut view = SessionView::new(480.0, session());
    let cue = "Cue Bass";
    let (input, tree) = view.frame(vec![]);
    assert!(input.commands.is_empty());
    assert!(tree.nodes.iter().all(|(_, node)| node.label() != Some(cue)));

    let track = view.session.track_id(0).unwrap();
    let pair = ndms_io::ChannelPair { left: 2, right: 3 };
    for (orientation, output) in [
        (Down, crate::mixer::CueOutput::Unavailable(pair)),
        (
            Across,
            crate::mixer::CueOutput::Active("Outputs 3/4".into()),
        ),
    ] {
        view.preferences.session_grid = orientation;
        view.cue_output = output;
        let (_, tree) = view.frame(vec![]);
        let (_, cue_button) = control(&tree, cue);
        let stop = control(&tree, "Stop Bass").1.bounds().unwrap();
        let bounds = cue_button.bounds().unwrap();
        assert!(bounds.x0 >= 0.0 && bounds.x1 <= view.width.into());
        assert!(bounds.x1 <= stop.x0 || stop.x1 <= bounds.x0);
        assert_eq!(cue_button.toggled(), Some(accesskit::Toggled::False));

        let input = view.click(cue);
        assert_eq!(input.commands, [Command::SetCue { track, value: true }]);
        assert_eq!(input.playback, None);
        assert_eq!(input.select_track, None);
        view.session
            .apply(view.session.stamp(), &input.commands)
            .unwrap();
        let (_, tree) = view.frame(vec![]);
        assert_eq!(
            control(&tree, cue).1.toggled(),
            Some(accesskit::Toggled::True)
        );
        view.session.undo(view.session.stamp()).unwrap();
    }
}

#[test]
fn f2112_right_session_headers_keep_narrow_tracks_and_launch_controls_reachable() {
    let mut view = SessionView::new(350.0, session());
    view.preferences.session_grid = Across;
    view.preferences.dock_placement.track_headers =
        crate::workspace_ui::dock::TrackHeadersSide::Right;
    view.cue_output = crate::mixer::CueOutput::Active("Outputs 3/4".into());
    let track = view.session.track_id(0).unwrap();
    let (_, tree) = view.frame(vec![]);
    let at = |label| control(&tree, label).1.bounds().unwrap();
    let header = at("Bass");
    let launch = at("Launch Held note on Bass in scene 1");
    let stop = at("Stop Bass");
    let cue = at("Cue Bass");
    let mixer = at("Mixer · Bass");
    assert!(launch.x0 < header.x0);
    assert!(header.x1 <= stop.x0 && stop.x1 <= cue.x0 && cue.x1 <= mixer.x0);
    assert!(mixer.x1 <= f64::from(view.width));
    assert_eq!(header.y0, stop.y0);
    assert_eq!(header.y0, mixer.y0);

    let focus_on_clip = view.click("Launch Held note on Bass in scene 1");
    assert_eq!(
        focus_on_clip.playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 0 })
    );
    assert_eq!(view.click("Bass").select_track, Some(track));
    assert_eq!(
        view.click("Cue Bass").commands,
        [Command::SetCue { track, value: true }]
    );
    assert_eq!(
        view.click("Stop Bass").playback,
        Some(StudioPlayback::StopSlot(track))
    );
    assert!(view.click("Mixer · Bass").open_mixer);

    assert_eq!(view.click("Scenes across").session_grid, Some(Down));
    let (_, tree) = view.frame(vec![]);
    let header = control(&tree, "Bass").1.bounds().unwrap();
    let launch = control(&tree, "Launch Held note on Bass in scene 1")
        .1
        .bounds()
        .unwrap();
    assert!(header.y1 <= launch.y0 && header.x1 > launch.x0 && header.x0 < launch.x1);
}
