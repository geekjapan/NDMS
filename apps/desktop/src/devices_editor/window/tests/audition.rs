// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{EffectId, EffectTarget, EffectTouch, NodeId};
use ndms_racks::{Chain, Child, HostedEffectAddress, Payload, RackKind, RackState};

use super::{
    Action, Command, DesktopTest, DeviceId, DeviceKind, Event, Key, Language, Modifiers,
    ProjectDocument, RackEdit, egui, json,
};
use crate::devices_editor::take_effect_previews;

const UTILITY: i32 = 4;

#[derive(Clone, Copy, Debug)]
enum Host {
    Audio,
    Instrument,
    Drum,
}

#[derive(Clone, Copy, Debug)]
enum Surface {
    Inspector,
    Params,
    Graph,
}

fn effects() -> Vec<Child> {
    [1, UTILITY]
        .map(|kind| Child {
            kind,
            ..Child::default()
        })
        .into()
}

fn project(root: &std::path::Path) -> ProjectDocument {
    std::fs::create_dir_all(root.join("samples")).unwrap();
    std::fs::create_dir_all(root.join("plugin-states")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.2, -0.15]; 144_000],
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    let rack = |kind, chains| RackState {
        chains,
        ..RackState::empty(kind)
    };
    let voice = |name: &str, trigger| Chain {
        name: name.into(),
        trigger,
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        effects: effects(),
        ..Chain::default()
    };
    let audio = rack(
        RackKind::Audio,
        vec![Chain {
            name: "Lead FX".into(),
            effects: effects(),
            ..Chain::default()
        }],
    );
    let drum = rack(RackKind::Drum, vec![voice("Test pad", 36)]);
    let nested = Chain {
        name: "Percussion".into(),
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    };
    for (name, state) in [
        ("audio", audio),
        (
            "keys",
            rack(RackKind::Instrument, vec![voice("Lead synth", -1)]),
        ),
        ("drums", rack(RackKind::Instrument, vec![nested])),
    ] {
        std::fs::write(
            root.join(format!("plugin-states/{name}.bin")),
            state.encode().unwrap(),
        )
        .unwrap();
    }
    let keys = |name: &str| {
        json!({"type":1,"name":name,"volume":0.0,
            "instrument":{"kind":3,"state":format!("plugin-states/{name}.bin")},
            "devices":[{"builtinKind":UTILITY}],
            "midiClips":[{"startBeat":0,"lengthBeats":64,"active":true,
                "notes":[{"pitch":36,"start":0,"length":64,"velocity":0.8}]}]})
    };
    std::fs::write(
        root.join("project.json"),
        json!({"formatVersion":39,"tracks":[
            {"type":0,"name":"audio","audioClips":[{"sample":"samples/input.wav","startBeat":0}],
                "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"}]},
            keys("keys"), keys("drums"),
        ]})
        .to_string(),
    )
    .unwrap();
    ProjectDocument::open(root).unwrap()
}

struct Rig {
    _folder: tempfile::TempDir,
    test: DesktopTest,
    rack: DeviceId,
    target: EffectTarget,
    control: ndms_realtime::Control,
    audio: ndms_realtime::AudioEndpoint,
    untouched: ndms_engine::Renderer,
}

impl Rig {
    fn new(host: Host, surface: Surface) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let mut doc = project(&folder.path().join("rack.nota"));
        let row = match host {
            Host::Audio => 0,
            Host::Instrument => 1,
            Host::Drum => 2,
        };
        // Only the track under test sounds, so the level belongs to its rack.
        let mut manifest = doc.manifest().clone();
        for (index, track) in manifest["tracks"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            track["mute"] = json!(index != row);
            track["volume"] = json!(1.0);
        }
        doc = doc.with_manifest(manifest).unwrap();
        let mut test = DesktopTest::with_project(doc);
        test.app.settings.current.language = Language::English;
        let track = test.session().track_id(row).unwrap();
        let (stage, slot) = match host {
            Host::Audio => (DeviceKind::Audio, Some(0)),
            _ => (DeviceKind::Instrument, None),
        };
        let rack = test.session().device_id(track, stage, 0).unwrap();
        test.dispatch(vec![Action::SelectTrack(track)]);
        match host {
            Host::Audio => {
                test.open_control("Audio Effect Rack");
                test.open_control("Lead FX");
            }
            Host::Instrument => {
                test.open_control("Instrument Rack");
                test.open_control("Lead synth");
            }
            Host::Drum => {
                test.open_control("Instrument Rack");
                test.open_control("Percussion");
                test.open_control("Drum Rack: Dedicated device editor");
                test.until_visible("Dock device editor");
                test.open_control("Chain");
            }
        }
        match surface {
            Surface::Inspector => test.open_control("Utility"),
            Surface::Params => {
                test.open_control("Utility: Device parameters");
                test.until_visible("Gain · dB");
            }
            Surface::Graph => {
                test.open_control("Utility: Dedicated device editor");
                test.until_visible("Balance C");
            }
        }
        let session = test.session();
        let prepare = || ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let untouched = prepare();
        let (control, audio) = ndms_realtime::connect(prepare(), stamp(session));
        let mut rig = Self {
            _folder: folder,
            test,
            rack,
            target: EffectTarget::Rack {
                host: EffectId {
                    node: NodeId::Track(row),
                    slot,
                },
                child: HostedEffectAddress {
                    drum: matches!(host, Host::Drum).then_some(0),
                    chain: 0,
                    slot: 1,
                },
            },
            control,
            audio,
            untouched,
        };
        rig.control.play();
        rig
    }

    /// Scroll the wanted control into the window and return its settled center.
    fn reveal(&mut self, wanted: impl Fn(&egui::accesskit::Node) -> bool) -> egui::Pos2 {
        let mut last = egui::Pos2::ZERO;
        for _ in 0..200 {
            let (tree, _) = self.test.frame(vec![]);
            let bounds = tree
                .nodes
                .iter()
                .find(|(_, node)| wanted(node))
                .expect("drag target")
                .1
                .bounds()
                .unwrap();
            let at = egui::pos2(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            );
            if at.y > 700. {
                self.test.frame(vec![
                    Event::PointerMoved(egui::pos2(at.x, 500.)),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -60.),
                        modifiers: Modifiers::NONE,
                    },
                ]);
            } else if at == last {
                return at;
            }
            last = at;
        }
        panic!("control stayed outside the window at {last:?}");
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<Action>, Vec<EffectTouch>) {
        let (_, actions) = self.test.frame(events);
        let touches = take_effect_previews(&self.test.ctx, self.test.session());
        (actions, touches)
    }

    /// Hold the control and return the last touches sent before release.
    fn drag(&mut self, from: egui::Pos2, to: egui::Pos2) -> Vec<EffectTouch> {
        let before = self.test.session().stamp();
        let mut touches = Vec::new();
        for events in [
            vec![Event::PointerMoved(from), button(from, true)],
            vec![Event::PointerMoved(to)],
            vec![],
        ] {
            let (actions, values) = self.frame(events);
            assert!(actions.is_empty());
            assert_eq!(self.test.session().stamp(), before);
            touches = values;
        }
        touches
    }

    /// Largest left or right level change against the same passage without a touch.
    fn change(&mut self, touches: &[EffectTouch]) -> f64 {
        let stamp = stamp(self.test.session());
        assert!(self.control.preview_effect_parameters(stamp, touches));
        let mut energy = [[0.; 2]; 2];
        for pass in 0..96 {
            let mut blocks = [[[0.; 2]; 128]; 2];
            self.audio.process(&mut blocks[0]);
            self.untouched.process(&mut blocks[1]);
            for (energy, block) in energy.iter_mut().zip(&blocks) {
                for frame in block.iter().filter(|_| pass >= 32) {
                    for side in 0..2 {
                        energy[side] += f64::from(frame[side]).powi(2);
                    }
                }
            }
        }
        let [heard, reference] = energy.map(|sides| sides.map(|sum| (sum / (64. * 128.)).sqrt()));
        assert!(reference.iter().all(|level| *level > 1e-3), "{reference:?}");
        (0..2)
            .map(|side| (heard[side] / reference[side] - 1.).abs())
            .fold(0., f64::max)
    }

    fn child(&self, host: Host) -> Child {
        let rack = self.test.session().rack_state(self.rack).unwrap();
        let rack = match host {
            Host::Drum => rack.chains[0].instrument.payload.rack().unwrap(),
            _ => &rack,
        };
        assert!(rack.chains[0].effects[0].params.is_empty());
        rack.chains[0].effects[1].clone()
    }
}

fn stamp(session: &ndms_session::ProjectSession) -> ndms_realtime::GraphStamp {
    ndms_realtime::GraphStamp {
        generation: session.stamp().generation,
        revision: session.stamp().revision,
    }
}

pub(super) fn button(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

pub(super) fn escape() -> Vec<Event> {
    vec![Event::Key {
        key: Key::Escape,
        physical_key: Some(Key::Escape),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]
}

fn gain(node: &egui::accesskit::Node) -> bool {
    node.label() == Some("Gain") && node.numeric_value().is_some()
}

#[test]
fn rack_child_drags_audition_their_own_slot_and_save_one_edit() {
    for (host, surface) in [
        (Host::Audio, Surface::Inspector),
        (Host::Audio, Surface::Params),
        (Host::Audio, Surface::Graph),
        (Host::Instrument, Surface::Params),
        (Host::Drum, Surface::Params),
    ] {
        let name = format!("{host:?} {surface:?}");
        let mut rig = Rig::new(host, surface);
        let original = rig.child(host);
        let (offset, indices): (_, &[u32]) = match surface {
            Surface::Graph => (egui::vec2(45., 0.), &[2, 1]),
            _ => (egui::vec2(0., 60.), &[0]),
        };
        let from = rig.reveal(|node| match surface {
            Surface::Graph => node.label().is_some_and(|text| text.contains("balance")),
            _ => gain(node),
        });
        let to = from + offset;
        let before = rig.change(&[]);
        let touches = rig.drag(from, to);
        assert_eq!(
            touches
                .iter()
                .map(|touch| (touch.0, touch.1))
                .collect::<Vec<_>>(),
            indices.iter().map(|&i| (rig.target, i)).collect::<Vec<_>>(),
            "{name}"
        );
        let active = rig.change(&touches);
        for events in [escape(), vec![Event::PointerMoved(to + egui::vec2(3., 3.))]] {
            let (actions, touches) = rig.frame(events);
            assert!(actions.is_empty() && touches.is_empty(), "{name}");
        }
        let restored = rig.change(&[]);
        eprintln!("{name}: level change before {before}, held {active}, after Esc {restored}");
        assert!(before == 0. && active > 0.05 && restored < 1e-4, "{name}");
        let (actions, touches) = rig.frame(vec![button(to, false)]);
        assert!(actions.is_empty() && touches.is_empty(), "{name}");
        assert!(!rig.test.session().can_undo());

        let held = rig.drag(from, to);
        assert_eq!(held.len(), indices.len(), "{name}");
        let (actions, _) = rig.frame(vec![button(to, false)]);
        assert_eq!(actions.len(), 1, "{name}");
        rig.test.dispatch(actions);
        let saved = rig.child(host);
        for (_, index, value) in &held {
            let index = *index as usize;
            let default = ndms_effects::builtin_parameters(UTILITY as u32).unwrap()[index].default;
            let saved = saved.params.get(index).copied().unwrap_or(default);
            assert_eq!(saved, *value, "{name}");
        }
        let edited = rig.test.session().document().manifest().clone();
        let bundle = tempfile::tempdir().unwrap();
        let path = bundle.path().join("saved.nota");
        ndms_storage::save_as(rig.test.session().document(), &path).unwrap();
        let reopened = ndms_session::ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let row = match host {
            Host::Audio => 0,
            Host::Instrument => 1,
            Host::Drum => 2,
        };
        let track = reopened.track_id(row).unwrap();
        let stage = match host {
            Host::Audio => DeviceKind::Audio,
            _ => DeviceKind::Instrument,
        };
        assert_eq!(
            reopened
                .rack_state(reopened.device_id(track, stage, 0).unwrap())
                .unwrap(),
            rig.test.session().rack_state(rig.rack).unwrap()
        );
        rig.test.dispatch(vec![Action::Undo]);
        assert_eq!(rig.child(host), original, "{name}");
        assert!(!rig.test.session().can_undo(), "{name}");
        rig.test.dispatch(vec![Action::Redo]);
        assert_eq!(rig.test.session().document().manifest(), &edited);
    }
}

#[test]
fn rack_child_audition_drops_a_stale_drag_and_survives_automation_recording() {
    let mut rig = Rig::new(Host::Audio, Surface::Params);
    let from = rig.reveal(gain);
    let to = from + egui::vec2(0., 60.);
    rig.test
        .app
        .dispatch(Action::ToggleTempoRecording, &rig.test.ctx);
    rig.test.app.playback.playing = true;
    rig.test.app.publish_graph_recording(&rig.test.ctx);
    assert_eq!(rig.drag(from, to).len(), 1);
    rig.frame(escape());
    rig.frame(vec![button(to, false)]);

    assert_eq!(rig.drag(from, to).len(), 1);
    let rack = rig.rack;
    rig.test.dispatch(vec![Action::PanelCommands(
        rig.test.session().stamp(),
        vec![Command::EditRack {
            rack,
            edit: RackEdit::SetDeviceParameter {
                chain: 0,
                kind: DeviceKind::Audio,
                slot: 1,
                index: 0,
                value: 3.,
            },
        }],
    )]);
    let edited = rig.test.session().document().manifest().clone();
    for events in [
        vec![Event::PointerMoved(to + egui::vec2(0., 8.))],
        vec![button(to, false)],
    ] {
        let (actions, touches) = rig.frame(events);
        assert!(actions.is_empty() && touches.is_empty());
    }
    assert_eq!(rig.test.session().document().manifest(), &edited);
}
