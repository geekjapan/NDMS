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
        self.frame_modified(events, egui::Modifiers::NONE)
    }

    fn frame_modified(
        &mut self,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> (StudioInput, accesskit::TreeUpdate) {
        self.frame_with_files(events, modifiers, vec![])
    }

    fn frame_with_files(
        &mut self,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
        dropped_files: Vec<egui::DroppedFile>,
    ) -> (StudioInput, accesskit::TreeUpdate) {
        let mut result = StudioInput::default();
        let output = self.context.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(self.width, 520.0),
                )),
                events,
                modifiers,
                dropped_files,
                ..Default::default()
            },
            |context| {
                egui::CentralPanel::default().show(context, |ui| {
                    result = self.studio.show_session_with_layout(
                        ui,
                        &self.session,
                        &self.runtime,
                        TrackMenu {
                            language: self.preferences.language,
                            ..TRACK_MENU
                        },
                        SessionLayout {
                            clipboard: None,
                            orientation: self.preferences.session_grid,
                            inspector: self.preferences.session_inspector,
                            track_headers: self.preferences.dock_placement.track_headers,
                            assets: None,
                            mix: None,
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
fn f1992_grid_arrows_from_clip_body_keep_enter_on_the_clip_editor() {
    let mut view = SessionView::new(940.0, session());
    let audio = view.session.track_id(1).unwrap();
    for (layout, scene_key, track_key) in [
        (Down, egui::Key::ArrowDown, egui::Key::ArrowRight),
        (Across, egui::Key::ArrowRight, egui::Key::ArrowDown),
    ] {
        view.preferences.session_grid = layout;
        view.focus("Held note · Bass · Scene 1");
        for key in [scene_key, track_key] {
            let input = view.key(key);
            assert_eq!(input.playback, None);
            assert!(input.clip_detail.is_none());
            view.frame(vec![]);
        }
        assert_eq!(
            view.studio.session_selection(&view.session),
            Some(SessionSelection::Slot {
                track: audio,
                scene: 1
            })
        );
        let enter = view.key(egui::Key::Enter);
        assert_eq!(enter.playback, None);
        assert!(matches!(enter.clip_detail, Some(SessionClipDetail::Open)));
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
fn session_local_audio_drop_keeps_original_source_after_save_as() {
    use crate::browser::BrowserState;
    use ndms_session::{AudioImportTarget, TrackKind};

    let local = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
    let state = tempfile::tempdir().unwrap();
    let source = local.path().canonicalize().unwrap().join("Pulse.wav");
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25, -0.25]; 240],
    };
    audio.write_wav(&source).unwrap();
    let mut project = ProjectSession::new(ProjectDocument::new());
    project
        .apply(
            project.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Audio".into(),
            }],
        )
        .unwrap();
    let track = project.track_id(0).unwrap();
    let mut view = SessionView::new(940.0, project);
    view.preferences.session_grid = Across;
    let (_, tree) = view.frame(vec![]);
    let cell = control(&tree, "Queue a stop on Audio in scene 2")
        .1
        .bounds()
        .unwrap();
    let point = egui::pos2(
        ((cell.x0 + cell.x1) / 2.0) as f32,
        ((cell.y0 + cell.y1) / 2.0) as f32,
    );
    let drop_files = |view: &mut SessionView, files: &[&std::path::Path]| {
        let dropped = files.iter().map(|path| egui::DroppedFile {
            path: Some(path.to_path_buf()),
            ..Default::default()
        });
        view.frame_with_files(
            vec![egui::Event::PointerMoved(point)],
            egui::Modifiers::NONE,
            dropped.collect(),
        )
        .0
        .audio_drop
    };
    let (drop, actual_track, scene) =
        drop_files(&mut view, &[&source]).expect("drop on vacant audio slot");
    assert_eq!((actual_track, scene), (track, 1));
    let mut browser = BrowserState::default();
    browser.configure(Some(state.path().join("ndms")));
    let target = AudioImportTarget::Session {
        track,
        scene,
        beat: 0.,
    };
    let before = view.session.stamp();
    browser.request_drop(drop, before, target);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !browser
        .pump(&view.context, &mut view.session, Some(track), 0.)
        .unwrap()
    {
        assert!(
            std::time::Instant::now() < deadline,
            "Session import timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let after = view.session.stamp();
    assert_eq!(after.revision, before.revision + 1);
    // A slot with a clip takes the first of the files as well (SessionView.Grid.cs:444).
    let other = local.path().join("Other.wav");
    let (drop, actual_track, scene) =
        drop_files(&mut view, &[&source, &other]).expect("drop on a filled audio slot");
    assert_eq!((actual_track, scene), (track, 1));
    assert!(matches!(drop, crate::browser::AudioDrop::File(path) if path == source));
    let project_path = state.path().join("session.nota");
    ndms_storage::save_as(view.session.document(), &project_path).unwrap();
    let reopened = ProjectDocument::open(&project_path).unwrap();
    let clip = &reopened.manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(clip["scene"], 1);
    assert_eq!(clip["name"], "Pulse");
    assert_eq!(clip["audio"]["source"], source.to_str().unwrap());
    assert!(
        view.session
            .document()
            .resolve_sample(source.to_str().unwrap())
            .is_err()
    );
    assert!(reopened.resolve_sample(source.to_str().unwrap()).is_err());
    std::fs::remove_file(&source).unwrap();
    let sample = reopened
        .resolve_sample(clip["audio"]["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        ndms_media::Audio::read(&sample).unwrap().frames,
        audio.frames
    );
    view.session.undo(after).unwrap();
    assert!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"]
            .as_array()
            .is_none_or(Vec::is_empty)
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
fn f0859_session_input_monitor_changes_only_audio_tracks_and_persists() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["tracks"] = json!([
        {"type":1,"name":"Bass"},
        {"type":0,"name":"Audio"},
        {"type":2,"name":"Room","returnIndex":0}
    ]);
    let session = ProjectSession::new(project.with_manifest(manifest).unwrap());
    let mut view = SessionView::new(570.0, session);
    let track = view.session.track_id(1).unwrap();
    let input_label = "In · Audio";
    let auto_label = "Auto · Audio";
    let (_, tree) = view.frame(vec![]);
    let input = control(&tree, input_label).1;
    assert_eq!(input.toggled(), Some(accesskit::Toggled::False));
    assert_eq!(
        control(&tree, auto_label).1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert!(
        tree.nodes
            .iter()
            .all(|(_, node)| { !matches!(node.label(), Some("In · Bass" | "Auto · Room")) })
    );

    let bounds = input.bounds().unwrap();
    assert!(bounds.x0 >= 0.0 && bounds.x1 <= f64::from(view.width));
    let point = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    view.frame(length_pointer(point, true, egui::Modifiers::NONE));
    let (input, _) = view.frame(length_pointer(point, false, egui::Modifiers::NONE));
    assert_eq!(
        input.commands,
        [Command::SetInputMonitor { track, value: true }]
    );
    assert!(input.playback.is_none() && input.select_track.is_none());
    view.session
        .apply(view.session.stamp(), &input.commands)
        .unwrap();

    view.width = 350.0;
    view.preferences.session_grid = Across;
    view.preferences.dock_placement.track_headers =
        crate::workspace_ui::dock::TrackHeadersSide::Right;
    view.runtime.launch = Err("Audio output is unavailable".into());
    let (_, tree) = view.frame(vec![]);
    let (in_id, input) = control(&tree, input_label);
    let auto = control(&tree, auto_label).1;
    assert_eq!(input.toggled(), Some(accesskit::Toggled::True));
    assert_eq!(auto.toggled(), Some(accesskit::Toggled::False));
    let bounds = auto.bounds().unwrap();
    assert!(bounds.x1 <= f64::from(view.width), "{bounds:?}");
    assert!(view.frame(activate(in_id)).0.commands.is_empty());

    view.runtime.session_recording = true;
    let (_, tree) = view.frame(vec![]);
    let (auto_id, auto) = control(&tree, auto_label);
    assert!(auto.is_disabled());
    assert!(view.frame(activate(auto_id)).0.commands.is_empty());
    view.runtime.session_recording = false;

    view.focus(auto_label);
    let input = view.key(egui::Key::Enter);
    assert_eq!(
        input.commands,
        [Command::SetInputMonitor {
            track,
            value: false
        }]
    );
    view.session
        .apply(view.session.stamp(), &input.commands)
        .unwrap();
    view.session.undo(view.session.stamp()).unwrap();
    let (_, tree) = view.frame(vec![]);
    assert_eq!(
        control(&tree, input_label).1.toggled(),
        Some(accesskit::Toggled::True)
    );

    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("monitor.nota");
    ndms_storage::save_as(view.session.document(), &path).unwrap();
    let mut reopened = SessionView::new(
        570.0,
        ProjectSession::new(ProjectDocument::open(&path).unwrap()),
    );
    let (_, tree) = reopened.frame(vec![]);
    assert_eq!(
        control(&tree, input_label).1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert!(reopened.session.document().manifest()["tracks"][0]["monitor"].is_null());
    assert!(reopened.session.document().manifest()["tracks"][2]["monitor"].is_null());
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
    assert!(
        mixer.x1 <= f64::from(view.width),
        "{header:?} {cue:?} {mixer:?}"
    );
    assert_eq!(header.y0, stop.y0);
    assert_eq!(header.y0, mixer.y0);

    let point = egui::pos2(
        launch.x0 as f32 + 12.0,
        ((launch.y0 + launch.y1) / 2.0) as f32,
    );
    let pointer = |pressed| egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    view.frame(vec![egui::Event::PointerMoved(point), pointer(true)]);
    let (focus_on_clip, _) = view.frame(vec![pointer(false)]);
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
    assert_eq!(header.x0, launch.x0);

    let point = session_point(&mut view, "Launch Held note on Bass in scene 1");
    view.frame(length_pointer(point, true, egui::Modifiers::NONE));
    let (input, _) = view.frame(length_pointer(point, false, egui::Modifiers::NONE));
    assert_eq!(
        input.playback,
        Some(StudioPlayback::LaunchSlot { track, scene: 0 })
    );

    view.width = 620.0;
    view.preferences.language = crate::settings::Language::Japanese;
    let (_, tree) = view.frame(vec![]);
    let header = control(&tree, "Audio").1.bounds().unwrap();
    let launch = control(&tree, "Launch Take on Audio in scene 2")
        .1
        .bounds()
        .unwrap();
    assert_eq!(header.x0, launch.x0);
    assert!(header.y1 <= launch.y0 && header.x1 <= f64::from(view.width));
}

fn length_view() -> (SessionView, TrackId) {
    let mut view = SessionView::new(350., session());
    view.preferences.session_inspector = true;
    view.runtime.launch.as_mut().unwrap().meter_numerator = Some(6);
    let track = view.session.track_id(0).unwrap();
    view.studio.select_slot(view.session.stamp(), track, 0);
    (view, track)
}

fn length_pointer(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers,
        },
    ]
}

fn session_point(view: &mut SessionView, label: &str) -> egui::Pos2 {
    let (_, tree) = view.frame(vec![]);
    let bounds = control(&tree, label).1.bounds().unwrap();
    assert!(bounds.x0 >= 0. && bounds.x1 <= f64::from(view.width));
    egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.) as f32,
        ((bounds.y0 + bounds.y1) / 2.) as f32,
    )
}

fn apply_length(view: &mut SessionView, track: TrackId, input: StudioInput, length: f64) {
    assert!(input.playback.is_none());
    assert_eq!(
        input.commands,
        [Command::SetSessionSlotLength {
            track,
            scene: 0,
            length_beats: length
        }]
    );
    let before = view.session.stamp();
    view.session.apply_manual(before, &input.commands).unwrap();
    view.studio
        .keep_selection_after_edit(before, &view.session, &input.commands);
    assert_eq!(
        view.studio.session_selection(&view.session),
        Some(SessionSelection::Slot { track, scene: 0 })
    );
}

#[test]
fn session_inspector_length_drags_in_beats_and_shift_sixteenths_with_one_undo_each() {
    let (mut view, track) = length_view();
    let original = view.session.document().manifest()["tracks"][0]["sessionSlots"][0].clone();
    for (label, modifier, expected) in [
        ("Length · 0.4.0", egui::Modifiers::NONE, 6.),
        ("Length · 1.0.0", egui::Modifiers::SHIFT, 6.5),
    ] {
        let from = session_point(&mut view, label);
        assert!(
            view.frame_modified(length_pointer(from, true, modifier), modifier)
                .0
                .commands
                .is_empty()
        );
        let to = from - egui::vec2(0., 12.);
        assert!(
            view.frame_modified(vec![egui::Event::PointerMoved(to)], modifier)
                .0
                .commands
                .is_empty()
        );
        let input = view
            .frame(length_pointer(to, false, egui::Modifiers::NONE))
            .0;
        apply_length(&mut view, track, input, expected);
        let mut changed = original.clone();
        changed["lengthBeats"] = json!(expected);
        assert_eq!(
            view.session.document().manifest()["tracks"][0]["sessionSlots"][0],
            changed
        );
    }
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"][0]["lengthBeats"],
        6.
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"][0],
        original
    );
}

#[test]
fn session_inspector_edits_legato_and_velocity_with_one_undo_each() {
    let (mut view, track) = length_view();
    let original = view.session.document().manifest()["tracks"][0]["sessionSlots"][0].clone();
    let apply = |view: &mut SessionView, input: StudioInput| {
        let [command] = &input.commands[..] else {
            panic!("expected one edit, got {:?}", input.commands)
        };
        assert!(matches!(command, Command::SetSessionSlot { scene: 0, .. }));
        let before = view.session.stamp();
        view.session.apply_manual(before, &input.commands).unwrap();
        view.studio
            .keep_selection_after_edit(before, &view.session, &input.commands);
        assert_eq!(
            view.studio.session_selection(&view.session),
            Some(SessionSelection::Slot { track, scene: 0 })
        );
    };
    let toggled = |view: &mut SessionView| {
        let (_, tree) = view.frame(vec![]);
        control(&tree, "Legato").1.toggled()
    };
    assert_eq!(toggled(&mut view), Some(accesskit::Toggled::False));
    let input = view.click("Legato");
    apply(&mut view, input);
    assert_eq!(toggled(&mut view), Some(accesskit::Toggled::True));

    let from = session_point(&mut view, "Velocity");
    let none = egui::Modifiers::NONE;
    let still = [
        length_pointer(from, true, none),
        length_pointer(from, false, none),
    ];
    for events in still {
        assert!(view.frame(events).0.commands.is_empty());
    }
    view.key(egui::Key::Escape);
    view.frame(vec![]);
    assert!(
        view.frame(length_pointer(from, true, none))
            .0
            .commands
            .is_empty()
    );
    let mut to = from;
    for _ in 0..3 {
        to.y -= 40.;
        let input = view.frame(vec![egui::Event::PointerMoved(to)]).0;
        assert!(input.commands.is_empty());
    }
    let input = view.frame(length_pointer(to, false, none)).0;
    apply(&mut view, input);
    let slot = &view.session.document().manifest()["tracks"][0]["sessionSlots"][0];
    let amount = slot["velocityAmount"].as_f64().unwrap();
    assert!((0.5..=0.7).contains(&amount), "{amount}");
    assert_eq!(slot["legato"], true);

    view.session.undo(view.session.stamp()).unwrap();
    let mut legato = original.clone();
    legato["legato"] = json!(true);
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"][0],
        legato
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"][0],
        original
    );
}

#[test]
fn session_inspector_length_accepts_keyboard_musical_input_and_uses_current_meter_presets() {
    let (mut view, track) = length_view();
    view.focus("Length · 0.4.0");
    assert!(view.key(egui::Key::Enter).commands.is_empty());
    assert!(
        view.frame(vec![egui::Event::Text("2.1.2".into())])
            .0
            .commands
            .is_empty()
    );
    let input = view.key(egui::Key::Enter);
    apply_length(&mut view, track, input, 13.5);

    let pos = session_point(&mut view, "Length · 2.1.2");
    let alt = egui::Modifiers::ALT;
    view.frame_modified(length_pointer(pos, true, alt), alt);
    view.frame_modified(length_pointer(pos, false, alt), alt);
    view.frame(vec![egui::Event::Text("0:2:1".into())]);
    let input = view.key(egui::Key::Enter);
    apply_length(&mut view, track, input, 2.25);

    view.focus("Length · 0.2.1");
    view.key(egui::Key::Enter);
    view.frame(vec![egui::Event::Text("256.0.1".into())]);
    assert!(view.key(egui::Key::Enter).commands.is_empty());
    session_point(&mut view, "Length · 0.2.1");

    let menu = session_point(&mut view, "Length presets");
    view.frame(length_pointer(menu, true, egui::Modifiers::NONE));
    view.frame(length_pointer(menu, false, egui::Modifiers::NONE));
    let input = view.click("64 bars");
    apply_length(&mut view, track, input, 384.);
}

#[test]
fn session_inspector_length_discards_stale_input_on_revision_and_meter_changes() {
    let (mut view, track) = length_view();
    for replace in [false, true] {
        view.focus("Length · 0.4.0");
        view.key(egui::Key::Enter);
        view.frame(vec![egui::Event::Text("3.1.0".into())]);
        let before = view.session.stamp();
        if replace {
            let document = view.session.document().clone();
            let mut manifest = document.manifest().clone();
            manifest["tracks"][0]["sessionSlots"][0] =
                json!({"scene": 0, "name": "Replacement", "lengthBeats": 8.});
            view.session
                .replace(document.with_manifest(manifest).unwrap());
            let track = view.session.track_id(0).unwrap();
            view.studio.select_slot(view.session.stamp(), track, 0);
        } else {
            view.runtime.launch.as_mut().unwrap().meter_numerator = Some(4);
        }
        let input = view.key(egui::Key::Enter);
        assert!(input.commands.is_empty());
        assert!(input.playback.is_none());
        let length =
            &view.session.document().manifest()["tracks"][0]["sessionSlots"][0]["lengthBeats"];
        view.runtime.launch.as_mut().unwrap().meter_numerator = Some(6);
        if replace {
            assert_ne!(view.session.stamp().generation, before.generation);
            assert_eq!(*length, 8.);
        } else {
            assert!(length.is_null());
            assert_eq!(
                view.studio.session_selection(&view.session),
                Some(SessionSelection::Slot { track, scene: 0 })
            );
        }
    }
}

#[test]
fn session_inspector_length_double_click_edits_audio_without_rewriting_the_source() {
    let (mut view, _) = length_view();
    view.preferences.session_grid = Across;
    let track = view.session.track_id(1).unwrap();
    view.studio.select_slot(view.session.stamp(), track, 1);
    let pos = session_point(&mut view, "Length · 0.4.0");
    for pressed in [true, false, true, false] {
        let input = view
            .frame(length_pointer(pos, pressed, egui::Modifiers::NONE))
            .0;
        assert!(input.commands.is_empty());
        assert!(input.playback.is_none());
    }
    view.frame(vec![egui::Event::Text("2".into())]);
    let input = view.key(egui::Key::Enter);
    assert_eq!(
        input.commands,
        [Command::SetSessionSlotLength {
            track,
            scene: 1,
            length_beats: 12.
        }]
    );
    assert!(input.playback.is_none());

    let before = view.session.document().manifest()["tracks"][1]["sessionSlots"][0].clone();
    view.session
        .apply_manual(view.session.stamp(), &input.commands)
        .unwrap();
    let mut expected = before.clone();
    expected["lengthBeats"] = json!(12.);
    assert_eq!(
        view.session.document().manifest()["tracks"][1]["sessionSlots"][0],
        expected
    );

    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][1]["sessionSlots"][0],
        before
    );
}

#[test]
fn session_inspector_colors_toggle_inheritance_and_keep_the_edited_target() {
    use ndms_session::{SessionScenePatch, SessionSlotPatch};

    let fixture = session().document().clone();
    let mut manifest = fixture.manifest().clone();
    manifest["tracks"][1]["sessionSlots"] = json!([]);
    let session = ProjectSession::new(fixture.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut view = SessionView::new(350.0, session);
    view.preferences.session_inspector = true;
    view.studio.select_slot(view.session.stamp(), track, 0);
    let mut starting = view.session.document().manifest().clone();
    starting["tracks"][0]["sessionSlots"][0]["color"] = json!(-1);
    starting["session"]["scenes"][0]["color"] = json!(-1);
    let label = "Color 9 (Light)";
    let apply = |view: &mut SessionView, input: StudioInput| {
        let before = view.session.stamp();
        view.session.apply_manual(before, &input.commands).unwrap();
        view.studio
            .keep_selection_after_edit(before, &view.session, &input.commands);
    };
    let (_, tree) = view.frame(vec![]);
    let count = tree
        .nodes
        .iter()
        .filter(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Color "))
        })
        .count();
    assert_eq!(count, 18);
    assert!(
        tree.nodes
            .iter()
            .all(|(_, node)| node.label() != Some("Automatic"))
    );
    assert!(control(&tree, label).1.bounds().unwrap().x1 <= f64::from(view.width));
    view.runtime.session_recording = true;
    assert!(view.click(label).commands.is_empty());
    view.runtime.session_recording = false;

    for color in [25, -1] {
        let input = view.click(label);
        assert_eq!(
            input.commands,
            [Command::SetSessionSlot {
                track,
                scene: 0,
                settings: SessionSlotPatch {
                    color: Some(color),
                    ..Default::default()
                },
            }]
        );
        apply(&mut view, input);
        assert_eq!(
            view.studio.session_selection(&view.session),
            Some(SessionSelection::Slot { track, scene: 0 })
        );
        let (_, tree) = view.frame(vec![]);
        assert_eq!(
            control(&tree, label).1.toggled(),
            Some(if color >= 0 {
                accesskit::Toggled::True
            } else {
                accesskit::Toggled::False
            })
        );
    }
    assert_eq!(
        view.session.document().manifest()["tracks"],
        starting["tracks"]
    );
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(
        view.session.document().manifest()["tracks"][0]["sessionSlots"][0]["color"],
        25
    );

    assert_eq!(
        view.click("Launch Intro").playback,
        Some(StudioPlayback::LaunchScene(0))
    );
    let input = view.click("Color 1");
    assert_eq!(
        input.commands,
        [Command::SetSessionScene {
            scene: 0,
            settings: SessionScenePatch {
                color: Some(0),
                ..Default::default()
            },
        }]
    );
    apply(&mut view, input);
    assert_eq!(
        view.studio.session_selection(&view.session),
        Some(SessionSelection::Scene(0))
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session-colors.nota");
    ndms_storage::save_as(view.session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][0]["sessionSlots"][0]["color"],
        25
    );
    assert_eq!(reopened.manifest()["session"]["scenes"][0]["color"], 0);

    let (_, tree) = view.frame(vec![]);
    assert_eq!(
        control(&tree, "Color 1").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    let input = view.click("Color 1");
    apply(&mut view, input);
    assert_eq!(
        view.session.document().manifest()["session"]["scenes"][0],
        starting["session"]["scenes"][0]
    );

    let (_, tree) = view.frame(vec![]);
    let stale = control(&tree, label).0;
    view.session
        .apply_manual(
            view.session.stamp(),
            &[Command::InsertSessionScene { scene: 0 }],
        )
        .unwrap();
    assert!(view.frame(activate(stale)).0.commands.is_empty());
}

#[test]
fn f0897_arrangement_sample_payload_fills_a_vacant_audio_session_slot() {
    use crate::browser::{AudioDrop, ClipSample};
    use ndms_media::Audio;
    use ndms_project::PreparedAudio;
    use ndms_session::{ClipKind, PreparedSampleTarget};
    use std::sync::Arc;

    let audio = Audio {
        sample_rate: 24_000,
        frames: vec![[0.5, -0.25]; 2_400],
    };
    let asset = PreparedAudio::stage(Arc::new(audio.clone()), 2).unwrap();
    let (document, _) = ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "name": "Audio"}],
        }))
        .unwrap()
        .with_prepared_audio_clip(0, asset, 1.)
        .unwrap();
    let mut view = SessionView::new(940., ProjectSession::new(document));
    view.preferences.session_grid = Across;
    let track = view.session.track_id(0).unwrap();
    let clip = view.session.clip_id(track, ClipKind::Audio, 0).unwrap();
    let source = ClipSample {
        stamp: view.session.stamp(),
        clip,
    };
    let original = view.session.document().manifest().clone();
    let (_, tree) = view.frame(vec![]);
    let cell = control(&tree, "Queue a stop on Audio in scene 2")
        .1
        .bounds()
        .unwrap();
    let point = egui::pos2(
        ((cell.x0 + cell.x1) / 2.) as f32,
        ((cell.y0 + cell.y1) / 2.) as f32,
    );
    let release = |view: &mut SessionView| {
        let pointer = |pressed| egui::Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
            pressed,
        };
        view.frame(vec![egui::Event::PointerMoved(point), pointer(true)]);
        egui::DragAndDrop::set_payload(&view.context, source);
        view.frame(vec![pointer(false)]).0.audio_drop
    };
    let Some((AudioDrop::Clip(actual), target, scene)) = release(&mut view) else {
        panic!("the vacant audio slot did not accept the arrangement sample");
    };
    assert_eq!((actual, target, scene), (source, track, 1));
    let edit = view
        .session
        .prepare_clip_sample(
            actual.stamp,
            actual.clip,
            PreparedSampleTarget::SessionAudioSlot {
                track: target,
                scene,
                beat: 0.,
            },
        )
        .unwrap()()
    .unwrap();
    view.session.commit_preview(edit).unwrap();
    let document = view.session.document();
    assert_eq!(
        document.manifest()["tracks"][0]["audioClips"],
        original["tracks"][0]["audioClips"]
    );
    let slot = &document.manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["scene"], 1);
    assert_eq!(slot["audio"]["lengthFrames"], 2_400);
    let path = document
        .resolve_sample(slot["audio"]["sample"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        Audio::read(&path).unwrap().frames[1_200],
        audio.frames[1_200]
    );
    // A filled slot takes the clip as well (MainWindow.Dnd.cs:75).
    let Some((AudioDrop::Clip(_), target, 1)) = release(&mut view) else {
        panic!("the filled audio slot did not accept the arrangement sample");
    };
    assert_eq!(target, track);
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &original);
    assert!(!view.session.can_undo());
}

#[test]
fn f0120_session_launch_quantization_presets_edit_project_and_undo() {
    for width in [610.0, 940.0] {
        let mut view = SessionView::new(width, session());
        let (_, tree) = view.frame(vec![]);
        let (quant, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == accesskit::Role::ComboBox && node.value() == Some("Q · 1 Bar")
            })
            .expect("current launch quantization");
        view.frame(activate(*quant));
        let (_, menu) = view.frame(vec![]);
        for label in ["None", "1/16", "4 Bars", "8 Bars"] {
            control(&menu, label);
        }
        let (choice, _) = control(&menu, "1/16");
        let input = view.frame(activate(choice)).0;
        let stamp = view.session.stamp();
        let after = view.session.apply(stamp, &input.commands).unwrap();
        assert_eq!(
            view.session.document().manifest()["session"]["launchQuant"],
            json!(0.25)
        );
        let (_, tree) = view.frame(vec![]);
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.value() == Some("Q · 1/16"))
        );
        view.session.undo(after).unwrap();
        assert_eq!(
            view.session.document().manifest()["session"]["launchQuant"],
            json!(4)
        );
    }
}

#[test]
fn f1992_selection_at_the_old_slot_cannot_retarget_a_replacement_after_move() {
    let mut view = SessionView::new(940.0, session());
    let track = view.session.track_id(0).unwrap();
    view.click("Held note · Bass · Scene 1");
    view.session
        .apply(
            view.session.stamp(),
            &[Command::SetSessionSlotLength {
                track,
                scene: 0,
                length_beats: 2.0,
            }],
        )
        .unwrap();
    view.studio.follow_clip_revision(&view.session);
    assert_eq!(
        view.studio.selected_clip_slot(&view.session),
        Some((track, 0))
    );

    view.session
        .apply(
            view.session.stamp(),
            &[
                Command::CopySessionSlot {
                    source_track: track,
                    source_scene: 0,
                    track,
                    scene: 3,
                    move_slot: true,
                },
                Command::CopySessionSlot {
                    source_track: track,
                    source_scene: 3,
                    track,
                    scene: 0,
                    move_slot: false,
                },
            ],
        )
        .unwrap();
    view.studio.follow_clip_revision(&view.session);
    assert_eq!(view.studio.selected_clip_slot(&view.session), None);

    view.click("Held note · Bass · Scene 4");
    view.session
        .apply(
            view.session.stamp(),
            &[Command::ClearSessionSlot { track, scene: 3 }],
        )
        .unwrap();
    view.studio.follow_clip_revision(&view.session);
    assert_eq!(view.studio.session_selection(&view.session), None);
}

#[test]
fn f1992_launch_context_keeps_selection_and_slot_edit_selects_the_clips_track() {
    for context in [true, false] {
        let mut view = SessionView::new(940.0, session());
        let audio = view.session.track_id(1).unwrap();
        view.click("Held note · Bass · Scene 1");
        let input = if context {
            let (_, tree) = view.frame(vec![]);
            let bounds = control(&tree, "Launch Take on Audio in scene 2")
                .1
                .bounds()
                .unwrap();
            let point = egui::pos2(
                (bounds.x0 + bounds.x1) as f32 * 0.5,
                (bounds.y0 + bounds.y1) as f32 * 0.5,
            );
            view.frame(vec![egui::Event::PointerMoved(point)]);
            let click = |pressed| egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            view.frame(vec![click(true)]);
            view.frame(vec![click(false)]).0
        } else {
            view.click("Edit slot on Audio in scene 2")
        };
        assert_eq!(input.playback, None);
        let (selected_track, target) = if context {
            (
                None,
                SessionSelection::Slot {
                    track: view.session.track_id(0).unwrap(),
                    scene: 0,
                },
            )
        } else {
            (
                Some(audio),
                SessionSelection::Slot {
                    track: audio,
                    scene: 1,
                },
            )
        };
        assert_eq!(input.select_track, selected_track);
        assert_eq!(view.studio.session_selection(&view.session), Some(target));
    }
}

#[test]
fn scene_menu_captures_only_playing_clips_and_names_and_selects_the_new_row() {
    let mut view = SessionView::new(940., session());
    let bass = view.session.track_id(0).unwrap();
    let slots = view
        .runtime
        .launch
        .as_mut()
        .unwrap()
        .slots
        .as_mut()
        .unwrap();
    slots.active.push((bass, 2));
    slots.pending.push((bass, 0));
    let pos = session_point(&mut view, "Edit scene 1");
    for pressed in [true, false] {
        view.frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    let before = view.session.document().manifest().clone();
    let stamp = view.session.stamp();
    let input = view.click("Capture playing clips below");
    view.session.apply_manual(stamp, &input.commands).unwrap();
    view.studio
        .keep_selection_after_edit(stamp, &view.session, &input.commands);
    assert_eq!(
        view.studio.session_selection(&view.session),
        Some(SessionSelection::Scene(1))
    );
    let after = view.session.document().manifest();
    let captured = array(&after["session"]["scenes"])
        .iter()
        .find(|row| row["index"] == 1)
        .unwrap();
    assert_eq!(captured["name"], "Captured");
    assert_eq!(filled_slot(&view.session, bass, 1).unwrap()["name"], "Gate");
    assert!(filled_slot(&view.session, view.session.track_id(1).unwrap(), 1).is_none());
    view.session.undo(view.session.stamp()).unwrap();
    assert_eq!(view.session.document().manifest(), &before);
}

#[test]
fn slot_drag_cannot_commit_after_a_revision_change_escape_or_start_of_recording() {
    for cancel in ["revision", "escape", "record"] {
        let mut view = SessionView::new(940., session());
        let from = session_point(&mut view, "Held note · Bass · Scene 1");
        let to = session_point(&mut view, "Gate · Bass · Scene 3");
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        view.frame(vec![egui::Event::PointerMoved(from), button(from, true)]);
        view.frame(vec![egui::Event::PointerMoved(to)]);
        match cancel {
            "revision" => {
                view.session
                    .apply_manual(
                        view.session.stamp(),
                        &[Command::InsertSessionScene { scene: 0 }],
                    )
                    .unwrap();
            }
            "escape" => {
                view.key(egui::Key::Escape);
            }
            _ => view.runtime.session_recording = true,
        }
        let input = view.frame(vec![button(to, false)]).0;
        assert!(input.commands.is_empty(), "{cancel}");
        assert!(input.playback.is_none(), "{cancel}");
    }
}

#[test]
fn session_headers_show_parent_counts_and_buses_without_adding_launch_targets() {
    let project = super::groups::project();
    let mut manifest = project.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().swap(5, 6);
    for orientation in [Down, Across] {
        let session = ProjectSession::new(project.with_manifest(manifest.clone()).unwrap());
        let mut view = SessionView::new(1920., session);
        view.preferences.session_grid = orientation;
        let (_, tree) = view.frame(vec![]);
        for (name, detail) in [
            ("Band", "Group · 3"),
            ("Strings", "Group · 1 · Band"),
            ("Viola", "MIDI · Strings"),
            ("Idle", "Audio · Band"),
            ("Return", "Return"),
            ("Master", "Out 1/2"),
        ] {
            assert_eq!(control(&tree, name).1.description(), Some(detail), "{name}");
        }
        let position = |name| {
            let rect = control(&tree, name).1.bounds().unwrap();
            if orientation == Down {
                rect.x0
            } else {
                rect.y0
            }
        };
        assert!(position("Outside") < position("Return"));
        assert!(position("Return") < position("Master"));
        assert!(!tree.nodes.iter().any(|(_, node)| matches!(
            node.label(),
            Some(
                "Stop Return"
                    | "Stop Master"
                    | "Queue a stop on Return in scene 1"
                    | "Edit slot on Master in scene 1"
            )
        )));
        view.focus("Edit slot on Outside in scene 1");
        let next = if orientation == Down {
            egui::Key::ArrowRight
        } else {
            egui::Key::ArrowDown
        };
        assert!(view.key(next).select_track.is_none());
        view.click("Collapse Band");
        let (_, folded) = view.frame(vec![]);
        assert_eq!(control(&folded, "Band").1.description(), Some("Group · 3"));
        control(&folded, "Return");
        control(&folded, "Master");
        assert!(
            !folded
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some("Viola"))
        );
        assert_eq!(view.click("Return").select_track, view.session.track_id(5));
    }
}

#[test]
fn f0463_session_master_header_checks_the_dragged_kind_and_recording_at_release() {
    use crate::devices_editor::{DeviceEditor, TrackDrop};
    use egui::{Event, Modifiers};
    for (orientation, label, recording, copy, allowed) in [
        (Down, "Utility", false, false, true),
        (Across, "Utility", false, true, true),
        (Down, "Velocity", false, true, false),
        (Across, "Synth", false, false, false),
        (Down, "Utility", true, false, false),
        (Across, "Utility", true, true, false),
    ] {
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"name":"Source","type":1,
                        "midiEffects":[{"kind":4,"folded":true}],
                        "instrument":{"kind":0,"folded":true},
                        "devices":[{"builtinKind":4,"folded":true}]}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let ctx = edit_context();
        let mut studio = StudioState::default();
        let mut editor = DeviceEditor::default();
        let mut draw = |events, recording| {
            let mut runtime = edit_runtime();
            runtime.session_recording = recording;
            frame(&ctx, events, |ui| {
                egui::SidePanel::right("device-header")
                    .exact_width(240.)
                    .show_inside(ui, |ui| {
                        editor.show_dock(ui, &session, Some(track), Language::English, &mut vec![]);
                    });
                studio.show_session_with_layout(
                    ui,
                    &session,
                    &runtime,
                    TRACK_MENU,
                    SessionLayout {
                        orientation,
                        ..Default::default()
                    },
                    &crate::mixer::CueOutput::Disabled,
                )
            })
            .1
        };
        let tree = draw(vec![], false);
        let center = |label| {
            let rect = control(&tree, label).1.bounds().unwrap();
            egui::pos2(
                ((rect.x0 + rect.x1) / 2.) as f32,
                ((rect.y0 + rect.y1) / 2.) as f32,
            )
        };
        let from = center(label);
        let to = center("Master");
        draw(length_pointer(from, true, Modifiers::NONE), false);
        draw(vec![Event::PointerMoved(to)], false);
        assert!(egui::DragAndDrop::has_any_payload(&ctx), "{label}");
        draw(
            length_pointer(
                to,
                false,
                if copy {
                    Modifiers::ALT
                } else {
                    Modifiers::NONE
                },
            ),
            recording,
        );
        let drop = TrackDrop::take(&ctx);
        assert_eq!(
            drop.is_some(),
            allowed,
            "{orientation:?}, {label}, recording={recording}"
        );
        if let Some(drop) = drop {
            let commands = editor.transfer_to_track(&session, drop).unwrap();
            session.apply(session.stamp(), &commands).unwrap();
            let after = session.document().manifest();
            assert_eq!(after["master"]["devices"], before["tracks"][0]["devices"]);
            assert_eq!(
                after["tracks"][0]["devices"].as_array().unwrap().len(),
                usize::from(copy)
            );
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
    }
}
