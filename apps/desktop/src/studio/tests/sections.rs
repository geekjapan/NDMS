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

    /// The view after two frames, which settle its size.
    fn settled(&mut self) -> accesskit::TreeUpdate {
        self.frame(vec![]);
        self.frame(vec![]).1
    }

    fn scroll(&mut self, over: &str, delta: egui::Vec2) -> accesskit::TreeUpdate {
        let tree = self.settled();
        self.frame(wheel(&tree, over, delta));
        for _ in 0..30 {
            self.frame(vec![]);
        }
        self.settled()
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

fn size(rect: accesskit::Rect) -> (f64, f64) {
    (rect.x1 - rect.x0, rect.y1 - rect.y0)
}

fn output(tree: &accesskit::TreeUpdate, text: &str) -> accesskit::Rect {
    let mut nodes = tree.nodes.iter();
    let (_, node) = nodes.find(|(_, node)| node.value() == Some(text)).unwrap();
    node.bounds().unwrap()
}

/// The sections stand under their own columns, below the scenes. They keep their size in a low
/// view, where the scenes scroll in what is left (SessionView.Axis.cs:99, 111).
#[test]
fn sections_stand_under_their_columns_and_the_scenes_scroll_in_a_low_view() {
    let parts = [
        "Session send A to Room from Bass",
        "Session send B to Hall from Bass",
        "Session pan Bass",
        "Session volume Bass",
        "Session mute Bass",
    ];
    let mut view = View::new(Down);
    let (_, tree) = view.frame(vec![]);
    let cell = place(&tree, "Edit slot on Bass in scene 8");
    let launch = place(&tree, "Queue a stop on Bass in scene 8");
    let volume = place(&tree, "Session volume Bass");
    assert!(cell.y1 <= volume.y0 && volume.y1 <= 900.);
    assert!(launch.x0 <= volume.x0 && volume.x1 <= cell.x1);
    assert_eq!(cell.y1 - cell.y0, 58.);
    let wide = parts.map(|part| place(&tree, part));
    assert!(wide.is_sorted_by(|above, below| above.y1 < below.y0));

    view.size.y = 540.;
    let tree = view.settled();
    let first = "Edit slot on Bass in scene 1";
    let top = place(&tree, first).y0;
    assert_eq!(size(place(&tree, first)).1, 58.);
    let low = parts.map(|part| place(&tree, part));
    assert_eq!(low.map(size), wide.map(size));
    assert!(low[4].y1 <= 532.);
    assert!(is_on(&tree, "Show mixer section"));
    let last = "Edit slot on Bass in scene 8";
    let hidden =
        |tree: &accesskit::TreeUpdate| !shown(tree, last) || place(tree, last).y0 > low[0].y0;
    assert!(hidden(&tree));
    let tree = view.scroll(first, egui::vec2(0., -2000.));
    assert!(top <= place(&tree, last).y0 && place(&tree, last).y1 <= low[0].y0);
    assert_eq!(size(place(&tree, last)).1, 58.);
    assert_eq!(parts.map(|part| place(&tree, part)), low);
}

/// Without room for a scene the strip follows the headers, and the view cuts it at its edge.
#[test]
fn a_view_lower_than_the_sections_cuts_them_and_shows_no_scene() {
    let mut view = View::new(Down);
    let cell = "Queue a stop on Bass in scene 1";
    let top = place(&view.settled(), cell).y0;
    let edge = top + 60.;
    view.size.y = edge as f32 + 8.;
    let tree = view.settled();
    let send = place(&tree, "Session send A to Room from Bass");
    assert_eq!(send.y0 - top, 3. + 6.);
    assert!(place(&tree, "Session pan Bass").y1 > edge);
    assert!(place(&tree, "Session volume Bass").y0 > edge);

    let cell = place(&tree, cell);
    let pos = egui::pos2(send.x0 as f32 - 2., (cell.y0 + 40.) as f32);
    assert!(cell.x0 < f64::from(pos.x) && cell.y1 > f64::from(pos.y));
    for pressed in [true, false] {
        let (input, _) = view.frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert!(input.playback.is_none() && input.commands.is_empty());
    }
}

/// Side by side the sections keep their width as well, and the scenes scroll in what is left
/// (SessionView.Axis.cs:100, 110).
#[test]
fn sections_stand_beside_their_lanes_and_the_scenes_scroll_in_a_narrow_view() {
    let parts = ["volume", "pan", "mute", "solo"].map(|part| format!("Session {part} Bass"));
    let mut view = View::new(Across);
    let (_, tree) = view.frame(vec![]);
    let lane = place(&tree, "Edit slot on Bass in scene 1");
    let wide = parts.each_ref().map(|part| place(&tree, part));
    for part in wide {
        assert!(lane.y0 <= part.y0 && part.y1 <= lane.y1 && lane.x1 < part.x0);
    }

    view.size.x = 880.;
    let tree = view.settled();
    let narrow = parts.each_ref().map(|part| place(&tree, part));
    assert_eq!(narrow.map(size), wide.map(size));
    assert!(narrow.iter().all(|part| part.x1 <= 872.));
    let first = "Edit slot on Bass in scene 1";
    let last = "Edit slot on Bass in scene 8";
    let stop = place(&tree, "Stop Bass");
    assert!(place(&tree, first).x1 <= stop.x0);
    assert!(!shown(&tree, last));
    let tree = view.scroll(first, egui::vec2(-4000., 0.));
    assert!(place(&tree, "Bass").x1 <= place(&tree, last).x0);
    assert!(place(&tree, last).x1 <= stop.x0);
    assert_eq!(parts.each_ref().map(|part| place(&tree, part)), narrow);

    // The view cuts what it has no room for at its edge.
    view.size.x = 520.;
    let tree = view.settled();
    assert_eq!(
        size(place(&tree, "Session send A to Room from Bass")).0,
        116.
    );
    assert!(place(&tree, "Session volume Bass").x1 > 512.);
}

/// A lane is as high as a cell or as the tallest section that is on, and the scene heads keep
/// their own height (SessionView.Axis.cs:54, 58, 65-73, 81).
#[test]
fn lanes_are_as_high_as_the_tallest_section() {
    for (on, height) in [
        ([false, false, false], 58.),
        ([true, false, false], 72.),
        ([false, true, false], 58.),
        ([false, false, true], 73.),
        ([true, true, true], 73.),
    ] {
        let mut view = View::new(Across);
        for (switch, on) in ["Show I/O", "Show sends", "Show mixer section"]
            .into_iter()
            .zip(on)
        {
            if is_on(&view.settled(), switch) != on {
                view.act(switch, None);
            }
        }
        let tree = view.settled();
        let head = place(&tree, "Edit scene 1");
        let [band, bass, voice] = [
            "Stop Band in scene 1 (0 of 1)",
            "Edit slot on Bass in scene 1",
            "Edit slot on Voice in scene 1",
        ]
        .map(|cell| place(&tree, cell));
        assert_eq!(size(head).1, 44.);
        assert_eq!(band.y0 - head.y0, 47.);
        for lane in [band, bass, voice] {
            assert_eq!(size(lane).1, height, "{on:?}");
        }
        assert_eq!(bass.y0 - band.y0, height + 3.);
        assert_eq!(voice.y0 - bass.y0, height + 3.);
    }
}

/// Input, monitoring and output are three rows in both orientations (SessionView.Mixer.cs:134).
#[test]
fn the_routing_section_has_three_rows() {
    for orientation in [Down, Across] {
        let mut view = View::new(orientation);
        view.act("Show I/O", None);
        let tree = view.settled();
        let rows = [
            place(&tree, "Session input Voice"),
            place(&tree, "In · Voice"),
            output(&tree, "Output of Voice · Master"),
        ];
        assert!(rows.is_sorted_by(|above, below| above.y1 < below.y0 && above.x0 <= below.x1));
        assert!(rows[0].x0 <= rows[1].x0 && rows[1].x1 <= rows[2].x1);
        if orientation == Across {
            let lane = place(&tree, "Edit slot on Voice in scene 1");
            assert!(lane.y0 <= rows[0].y0 && rows[2].y1 <= lane.y1);
        }
    }
}

/// Without the rail a row's name is its tooltip (SessionView.Mixer.cs:280-284).
#[test]
fn rows_beside_a_lane_name_themselves() {
    let mut view = View::new(Across);
    for (row, name) in [
        ("Session volume Bass", "Volume"),
        ("Session pan Bass", "Pan"),
        ("Session send B to Hall from Bass", "B · Hall"),
    ] {
        let tree = view.settled();
        let told = |tree: &accesskit::TreeUpdate| {
            let mut nodes = tree.nodes.iter();
            nodes.any(|(_, node)| node.value() == Some(name))
        };
        assert!(!told(&tree), "{name}");
        let at = place(&tree, row);
        view.frame(vec![egui::Event::PointerMoved(egui::pos2(
            at.x0.midpoint(at.x1) as f32,
            at.y0.midpoint(at.y1) as f32,
        ))]);
        for _ in 0..60 {
            view.frame(vec![]);
        }
        assert!(told(&view.settled()), "{name}");
        view.frame(vec![egui::Event::PointerGone]);
    }
}
