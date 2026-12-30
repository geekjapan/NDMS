// SPDX-License-Identifier: AGPL-3.0-only
// Expected behaviour: Nota SessionView.Mixer.cs and SessionView.Toolbar.cs:112-125 at ea4778c2.

use super::*;
use crate::mixer::compact::Readout;
use crate::settings::SessionGridOrientation;
use crate::song::{Assets, Song};
use crate::studio::{SessionLayout, SessionMix, StudioSlots};
use SessionGridOrientation::{Across, Down};
use egui::Rect;
use ndms_engine::MixerLevel;

struct View {
    ctx: egui::Context,
    panel: StudioState,
    session: ProjectSession,
    runtime: StudioRuntime,
    levels: Vec<Option<MixerLevel>>,
    orientation: SessionGridOrientation,
    size: egui::Vec2,
}

impl View {
    fn new(orientation: SessionGridOrientation) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"sceneCount":8,"transport":{"masterVolume":0.5},
                "tracks":[
                    {"type":3,"name":"Band","sends":[0.5]},
                    {"type":1,"name":"Bass","groupId":0,"sends":[0.25,0],"volume":1,"pan":-0.5},
                    {"type":0,"name":"Voice","mute":true},
                    {"type":2,"name":"Room","returnIndex":0},
                    {"type":2,"name":"Hall","returnIndex":1}]
            }))
            .unwrap();
        Self {
            ctx: edit_context(),
            panel: StudioState::default(),
            session: ProjectSession::new(document),
            runtime: StudioRuntime {
                launch: Ok(StudioLaunch {
                    slots: Some(StudioSlots::default()),
                    audio_slots: true,
                    ..Default::default()
                }),
                session_recording: false,
                connectable: false,
            },
            levels: vec![None; 5],
            orientation,
            size: egui::vec2(1900., 900.),
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> (StudioInput, accesskit::TreeUpdate) {
        let song = Song::read(&self.session, &Assets::empty(false));
        let mut input = StudioInput::default();
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    input = self.panel.show_session_with_layout(
                        ui,
                        &self.session,
                        &self.runtime,
                        TRACK_MENU,
                        SessionLayout {
                            orientation: self.orientation,
                            mix: Some(SessionMix {
                                song: &song,
                                levels: Readout {
                                    tracks: &self.levels,
                                    ..Default::default()
                                },
                                beat: 0.,
                                playing: true,
                            }),
                            ..Default::default()
                        },
                        &crate::mixer::CueOutput::Disabled,
                    );
                });
            },
        );
        let tree = output.platform_output.accesskit_update.unwrap();
        (input, tree)
    }

    fn act(&mut self, label: &str, value: Option<f64>) -> StudioInput {
        let (_, tree) = self.frame(vec![]);
        let (target, _) = control(&tree, label);
        let request = accesskit::ActionRequest {
            action: if value.is_some() {
                accesskit::Action::SetValue
            } else {
                accesskit::Action::Click
            },
            target,
            data: value.map(accesskit::ActionData::NumericValue),
        };
        self.frame(vec![egui::Event::AccessKitActionRequest(request)])
            .0
    }

    fn track(&self, index: usize) -> TrackId {
        self.session.track_id(index).unwrap()
    }
}

fn shown(tree: &accesskit::TreeUpdate, label: &str) -> bool {
    tree.nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label))
}

fn is_on(tree: &accesskit::TreeUpdate, switch: &str) -> bool {
    control(tree, switch).1.toggled() == Some(accesskit::Toggled::True)
}

fn place(tree: &accesskit::TreeUpdate, label: &str) -> accesskit::Rect {
    control(tree, label).1.bounds().unwrap()
}

/// SessionView.cs:82: I/O is off, Sends and Mixer are on. Each switch changes the view alone.
#[test]
fn the_sections_follow_their_switches_without_touching_the_project() {
    for orientation in [Down, Across] {
        let mut view = View::new(orientation);
        let send = "Session send A to Room from Bass";
        let parts = [
            ("Show I/O", "MIDI from for Bass"),
            ("Show sends", send),
            ("Show mixer section", "Session volume Bass"),
        ];
        let mut on = [false, true, true];
        for (at, (switch, _)) in parts.into_iter().enumerate() {
            for _ in 0..2 {
                let (_, tree) = view.frame(vec![]);
                for (index, (switch, part)) in parts.into_iter().enumerate() {
                    assert_eq!(shown(&tree, part), on[index], "{orientation:?} {part}");
                    assert_eq!(is_on(&tree, switch), on[index], "{switch}");
                }
                let input = view.act(switch, None);
                assert!(input.commands.is_empty() && input.playback.is_none());
                on[at] = !on[at];
            }
        }
        assert!(!view.session.can_undo());
    }
}

/// SessionView.Mixer.cs:122-125, 143-160, 172-235: which controls each kind of column has.
#[test]
fn each_column_has_the_controls_of_its_kind() {
    for orientation in [Down, Across] {
        let mut view = View::new(orientation);
        view.act("Show I/O", None);
        let (_, tree) = view.frame(vec![]);
        for name in ["Band", "Bass", "Voice", "Room", "Hall"] {
            for part in ["volume", "pan", "mute", "solo"] {
                assert!(
                    shown(&tree, &format!("Session {part} {name}")),
                    "{part} {name}"
                );
            }
            let sends = !matches!(name, "Room" | "Hall");
            for bus in ["A to Room", "B to Hall"] {
                assert_eq!(
                    shown(&tree, &format!("Session send {bus} from {name}")),
                    sends
                );
            }
        }
        assert!(shown(&tree, "Session volume Master"));
        for part in [
            "Session pan Master",
            "Session mute Master",
            "Session solo Master",
        ] {
            assert!(!shown(&tree, part), "{part}");
        }
        for output in [
            "Output of Band · Master",
            "Output of Bass · Band",
            "Output of Room · Master",
            "Output of Master · Out 1/2",
        ] {
            let read = |(_, node): &(_, accesskit::Node)| node.value() == Some(output);
            assert!(tree.nodes.iter().any(read), "{output}");
        }
        assert!(shown(&tree, "MIDI from for Bass"));
        assert!(shown(&tree, "Session input Voice"));
        // Monitoring is there once, in the section or in its old place.
        let monitors = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("In · Voice"));
        assert_eq!(monitors.count(), 1);
        let value = |label| control(&tree, label).1.value().unwrap().to_owned();
        assert_eq!(value("Session volume Master"), "−6.0");
        assert_eq!(value("Session pan Bass"), "25L");
        assert_eq!(value("Session send A to Room from Bass"), "25%");
        assert_eq!(value("Session send B to Hall from Bass"), "–");
    }
}

#[test]
fn section_controls_write_the_same_edits_as_the_mixer() {
    for orientation in [Down, Across] {
        let mut view = View::new(orientation);
        let (bass, voice) = (view.track(1), view.track(2));
        for (label, value, command) in [
            (
                "Session volume Bass",
                Some(0.5),
                Command::SetVolume {
                    track: bass,
                    value: 0.5,
                },
            ),
            (
                "Session pan Bass",
                Some(0.25),
                Command::SetPan {
                    track: bass,
                    value: 0.25,
                },
            ),
            (
                "Session send B to Hall from Bass",
                Some(0.75),
                Command::SetSend {
                    track: bass,
                    bus: 1,
                    value: 0.75,
                },
            ),
            (
                "Session volume Master",
                Some(1.25),
                Command::SetMasterVolume { volume: 1.25 },
            ),
            (
                "Session mute Voice",
                None,
                Command::SetMute {
                    track: voice,
                    value: false,
                },
            ),
            (
                "Session solo Bass",
                None,
                Command::SetSolo {
                    track: bass,
                    value: true,
                },
            ),
        ] {
            assert_eq!(view.act(label, value).commands, [command], "{label}");
        }
    }
}

/// The sections stand under their own columns, below the scenes, and give way to the first
/// eight scenes where the view is low.
#[test]
fn sections_stand_under_their_columns_and_leave_eight_scenes_in_a_low_view() {
    let mut view = View::new(Down);
    let (_, tree) = view.frame(vec![]);
    let cell = place(&tree, "Edit slot on Bass in scene 8");
    let launch = place(&tree, "Queue a stop on Bass in scene 8");
    let volume = place(&tree, "Session volume Bass");
    assert!(cell.y1 <= volume.y0 && volume.y1 <= 900.);
    assert!(launch.x0 <= volume.x0 && volume.x1 <= cell.x1);
    assert_eq!(cell.y1 - cell.y0, 58.);
    assert!(place(&tree, "Session send A to Room from Bass").y0 < volume.y0);

    view.size.y = 540.;
    view.frame(vec![]);
    let (_, tree) = view.frame(vec![]);
    assert!(!shown(&tree, "Session volume Bass"));
    assert!(place(&tree, "Edit slot on Bass in scene 8").y1 <= 532.);
    assert!(is_on(&tree, "Show mixer section"));
}

/// Beside the lanes the scenes keep the room they need.
#[test]
fn sections_stand_beside_their_lanes_where_two_scenes_still_fit() {
    let mut view = View::new(Across);
    let (_, tree) = view.frame(vec![]);
    let lane = place(&tree, "Edit slot on Bass in scene 1");
    for part in ["volume", "pan", "mute", "solo"] {
        let part = place(&tree, &format!("Session {part} Bass"));
        assert!(lane.y0 <= part.y0 && part.y1 <= lane.y1 && lane.x1 < part.x0);
    }
    view.size.x = 880.;
    view.frame(vec![]);
    let (_, tree) = view.frame(vec![]);
    assert!(!shown(&tree, "Session volume Bass"));
    assert!(place(&tree, "Edit slot on Bass in scene 2").x1 <= 880.);
}
