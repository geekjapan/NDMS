// SPDX-License-Identifier: AGPL-3.0-only
// Pins on racks, chains and Session launches follow Nota ControllerService.cs 940-965 and
// ControlApplier.cs 17, 87-116 at ea4778c2.

use super::*;
use crate::midi_monitor::{rack_learn, session_launch::Edge};
use egui::{Event, FullOutput, Modifiers, PointerButton, Rect};
use ndms_racks::{Chain, RackKind, RackState};
use ndms_session::{DeviceId, DeviceKind, LaunchTarget, RackEdit};

/// Track 1 has an Instrument Rack and an Audio Effect Rack of two chains each.
pub(super) fn racks() -> ProjectSession {
    let mut document = ndms_project::ProjectDocument::new();
    let mut state = |kind| {
        let mut rack = RackState::empty(kind);
        rack.chains = ["Low", "High"]
            .map(|name| Chain {
                name: name.into(),
                ..Chain::default()
            })
            .into();
        let (next, reference) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
        document = next;
        reference
    };
    let (keys, effect) = (state(RackKind::Instrument), state(RackKind::Audio));
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"name":"Drums","type":0},
        {"name":"Keys","type":1,"instrument":{"kind":3,"state":keys},
         "devices":[{"builtinKind":5,"params":[],"state":effect}]}
    ]);
    manifest["sceneCount"] = json!(2);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn rack(session: &ProjectSession, kind: DeviceKind) -> DeviceId {
    session
        .device_id(session.track_id(1).unwrap(), kind, 0)
        .unwrap()
}

fn apply(session: &mut ProjectSession, edits: &[Command]) {
    session.apply_manual(session.stamp(), edits).unwrap();
}

fn mix(chain: usize, volume: f64) -> RackEdit {
    RackEdit::SetChainMix {
        chain,
        volume: Some(volume),
        pan: None,
        mute: None,
        solo: None,
        transpose: None,
    }
}

fn launches(
    controller: &mut Controller,
    session: &ProjectSession,
    editing: bool,
    recording: &[LaunchTarget],
    packets: &[[u8; 3]],
) -> Vec<Edge> {
    controller.sync_project(Some(session));
    let now = midi_host_time();
    controller.queue_timed_for_test(session, packets.iter().map(|&p| (now, p)), true);
    let (commands, _, launches, _) = controller.poll_with_hosted(
        &Context::default(),
        (Some(session), session.track_id(0)),
        (editing, false),
        (None, None),
        &mut |_, _, _, _| {},
        Some((recording, &mut { PACKET_LIMIT })),
    );
    assert!(commands.is_empty(), "{commands:?}");
    launches
}

#[test]
fn a_pinned_fader_moves_a_rack_and_a_chain_over_twice_unity() {
    let mut session = racks();
    let keys = rack(&session, DeviceKind::Instrument);
    let effect = rack(&session, DeviceKind::Audio);
    apply(
        &mut session,
        &[
            pin(Target::RackGain(keys), 105),
            pin(Target::ChainGain(effect, 1), 106),
        ],
    );
    let mut c = controller();
    let edit = |rack, edit| Command::EditRack { rack, edit };
    let edits = poll(&mut c, &session, &[[0xb0, 105, 127], [0xb0, 106, 0]]);
    assert_eq!(edits.len(), 2, "{edits:?}");
    assert!(edits.contains(&edit(keys, RackEdit::SetRackGain { volume: 2.0 })));
    assert!(edits.contains(&edit(effect, mix(1, 0.0))));
    apply(&mut session, &edits);
    assert_eq!(session.rack_state(keys).unwrap().volume, 2.0);
    assert_eq!(session.rack_state(effect).unwrap().chains[1].gain, 0.0);
    assert_eq!(session.rack_state(effect).unwrap().chains[0].gain, 1.0);
    // The fader already stands there, so nothing is written again.
    assert!(poll(&mut c, &session, &[[0xb0, 105, 127]]).is_empty());

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(keys).unwrap().volume, 1.0);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(keys).unwrap().volume, 2.0);
}

#[test]
fn a_rack_fader_waits_until_the_hardware_reaches_the_volume() {
    let mut session = racks();
    let keys = rack(&session, DeviceKind::Instrument);
    apply(&mut session, &[pin(Target::RackGain(keys), 105)]);
    let mut c = controller();
    c.profile.pickup_choice = Some(true);
    assert!(poll(&mut c, &session, &[[0xb0, 105, 10], [0xb0, 105, 30]]).is_empty());
    let edits = poll(&mut c, &session, &[[0xb0, 105, 70]]);
    let [
        Command::EditRack {
            edit: RackEdit::SetRackGain { volume },
            ..
        },
    ] = edits.as_slice()
    else {
        panic!("{edits:?}");
    };
    assert!((volume - 2.0 * 70.0 / 127.0).abs() < 1e-6, "{volume}");
}

#[test]
fn a_pinned_button_toggles_a_chain_once_per_press() {
    let mut session = racks();
    let effect = rack(&session, DeviceKind::Audio);
    apply(
        &mut session,
        &[
            pin(Target::ChainMute(effect, 0), 105),
            pin(Target::ChainSolo(effect, 1), 106),
        ],
    );
    let mut c = controller();
    for on in [true, false] {
        let edits = poll(
            &mut c,
            &session,
            &[
                [0xb0, 105, 0],
                [0xb0, 105, 127],
                [0xb0, 105, 127],
                [0xb0, 106, 0],
                [0xb0, 106, 127],
            ],
        );
        assert_eq!(
            edits,
            [
                rack_learn::Target {
                    rack: effect,
                    chain: 0,
                    solo: false
                }
                .mix(on),
                rack_learn::Target {
                    rack: effect,
                    chain: 1,
                    solo: true
                }
                .mix(on),
            ]
        );
        apply(&mut session, &edits);
    }
}

#[test]
fn a_pinned_pad_launches_slots_and_scenes_on_the_press_only() {
    let mut session = racks();
    let track = session.track_id(1).unwrap();
    apply(
        &mut session,
        &[pin(Target::Slot(track, 1), 105), pin(Target::Scene(0), 106)],
    );
    let slot = LaunchTarget::Slot { track, scene: 1 };
    let mut c = controller();
    let stamp = session.stamp();
    let taps = [
        [0xb0, 105, 100],
        [0xb0, 105, 0],
        [0xb0, 106, 127],
        [0xb0, 106, 0],
    ];
    assert_eq!(
        launches(&mut c, &session, true, &[], &taps),
        [
            Edge::pinned(stamp, slot),
            Edge::pinned(stamp, LaunchTarget::Scene(0))
        ]
    );
    // While the song cannot be edited, only the slot that records takes the press.
    c.profile_actions_enabled = false;
    assert_eq!(launches(&mut c, &session, false, &[], &taps), []);
    assert_eq!(
        launches(&mut c, &session, false, &[slot], &taps),
        [Edge::pinned(stamp, slot)]
    );
}

#[test]
fn a_removed_chain_or_rack_takes_its_pin_along_and_undo_brings_it_back() {
    let mut session = racks();
    let effect = rack(&session, DeviceKind::Audio);
    let keys = rack(&session, DeviceKind::Instrument);
    apply(
        &mut session,
        &[
            pin(Target::ChainMute(effect, 1), 105),
            pin(Target::RackGain(keys), 106),
        ],
    );
    let mut c = controller();
    let press = [[0xb0, 105, 0], [0xb0, 105, 127]];
    // The row below the removed chain follows it up.
    apply(
        &mut session,
        &[Command::EditRack {
            rack: effect,
            edit: RackEdit::RemoveChain { chain: 0 },
        }],
    );
    assert_eq!(
        poll(&mut c, &session, &press),
        [rack_learn::Target {
            rack: effect,
            chain: 0,
            solo: false
        }
        .mix(true)]
    );
    apply(
        &mut session,
        &[Command::EditRack {
            rack: effect,
            edit: RackEdit::RemoveChain { chain: 0 },
        }],
    );
    // The control goes back to what the profile gives it.
    assert!(
        !matches!(
            poll(&mut c, &session, &press).as_slice(),
            [Command::EditRack { .. }]
        ),
        "the pin outlived its chain"
    );
    let targets = |session: &ProjectSession| {
        let rows = session.controller_overrides();
        rows.into_iter()
            .map(|(target, _)| target)
            .collect::<Vec<_>>()
    };
    assert_eq!(targets(&session), [Target::RackGain(keys)]);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        targets(&session),
        [Target::ChainMute(effect, 1), Target::RackGain(keys)]
    );
    assert_eq!(
        poll(&mut c, &session, &press),
        [rack_learn::Target {
            rack: effect,
            chain: 1,
            solo: false
        }
        .mix(true)]
    );
}

#[test]
fn the_song_list_names_racks_chains_and_launches() {
    let mut session = racks();
    let effect = rack(&session, DeviceKind::Audio);
    let track = session.track_id(1).unwrap();
    apply(
        &mut session,
        &[
            pin(Target::RackGain(effect), 105),
            pin(Target::ChainGain(effect, 1), 106),
            pin(Target::ChainSolo(effect, 0), 107),
            pin(Target::Slot(track, 1), 108),
            pin(Target::Scene(0), 109),
        ],
    );
    let mut c = controller();
    let ctx = context();
    draw(&mut c, &session, &ctx, Some("Song controller assignments"));
    let labels = ["Rack volume", "High · Volume", "Low · Solo"];
    let shown = labels_of(&mut c, &session, &ctx);
    for label in labels {
        let full = format!("Keys · {label} · Pinned");
        assert!(
            shown.iter().any(|row| row.contains(&full)),
            "{full}: {shown:?}"
        );
    }
    let launches = shown.iter().filter(|row| row.contains("Pinned")).count();
    assert_eq!(launches, 5, "{shown:?}");
}

fn labels_of(c: &mut Controller, session: &ProjectSession, ctx: &Context) -> BTreeSet<String> {
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            c.sync_project(Some(session));
            c.mapping_ui(ui, Some(session), session.track_id(0));
        });
    });
    let tree = output.platform_output.accesskit_update.unwrap();
    tree.nodes
        .iter()
        .filter_map(|(_, node)| Some(node.label().or_else(|| node.value())?.to_owned()))
        .collect()
}

/// A plain control with the Controller menu of `target`.
struct Bench {
    ctx: Context,
    c: Controller,
    session: ProjectSession,
    target: Target,
}

impl Bench {
    fn new(target: impl FnOnce(&ProjectSession) -> Target) -> Self {
        let session = racks();
        Self {
            ctx: context(),
            c: controller(),
            target: target(&session),
            session,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.c.sync_project(Some(&self.session));
        self.ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                self.c.prepare_midi_cards(ctx, Some(&self.session));
                egui::CentralPanel::default().show(ctx, |ui| {
                    let button = ui.button("Button");
                    crate::midi_monitor::target_menu(&button, self.target);
                });
            },
        )
    }

    fn open(&mut self) -> Vec<(egui::accesskit::NodeId, String)> {
        egui::Popup::close_all(&self.ctx);
        let initial = self.frame(vec![]);
        let nodes = initial.platform_output.accesskit_update.unwrap().nodes;
        let button = nodes.iter().find(|(_, n)| n.label() == Some("Button"));
        let bounds = button.unwrap().1.bounds().unwrap();
        let pos = egui::pos2(
            (bounds.x0 + bounds.x1) as f32 / 2.,
            (bounds.y0 + bounds.y1) as f32 / 2.,
        );
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Secondary,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        self.labels(vec![])
    }

    fn labels(&mut self, events: Vec<Event>) -> Vec<(egui::accesskit::NodeId, String)> {
        let nodes = self.frame(events).platform_output.accesskit_update;
        let label = |node: &egui::accesskit::Node| {
            let text = node.label().or_else(|| node.value())?;
            Some(text.trim_end_matches(" ⏵").to_owned())
        };
        let nodes = nodes.unwrap().nodes;
        nodes
            .iter()
            .filter_map(|(id, node)| Some((*id, label(node)?)))
            .collect()
    }

    fn choose(
        &mut self,
        shown: &[(egui::accesskit::NodeId, String)],
        label: &str,
    ) -> Vec<(egui::accesskit::NodeId, String)> {
        let (target, _) = shown
            .iter()
            .find(|(_, text)| text == label)
            .unwrap_or_else(|| panic!("missing {label}: {shown:?}"));
        self.labels(vec![Event::AccessKitActionRequest(ActionRequest {
            target: *target,
            action: Action::Click,
            data: None,
        })]);
        self.labels(vec![])
    }

    fn apply(&mut self) {
        let track = self.session.track_id(0);
        let edits = self.c.poll(
            &self.ctx,
            Some(&self.session),
            track,
            true,
            &mut |_, _, _, _| {},
        );
        assert_eq!(edits.len(), 1, "{edits:?}");
        apply(&mut self.session, &edits);
    }

    fn pinned(&self) -> bool {
        self.session
            .controller_overrides()
            .iter()
            .any(|(target, change)| *target == self.target && matches!(change, Change::Pin { .. }))
    }
}

fn shows(shown: &[(egui::accesskit::NodeId, String)], label: &str) -> bool {
    shown.iter().any(|(_, text)| text == label)
}

/// ControllerContextMenu.cs 72-153: every bound control reads, pins and restores its hardware.
#[test]
fn the_menu_pins_a_rack_a_chain_a_strip_button_and_the_cue_level() {
    let targets: [fn(&ProjectSession) -> Target; 7] = [
        |s| Target::RackGain(rack(s, DeviceKind::Instrument)),
        |s| Target::ChainGain(rack(s, DeviceKind::Audio), 1),
        |s| Target::ChainMute(rack(s, DeviceKind::Audio), 0),
        |s| Target::ChainSolo(rack(s, DeviceKind::Instrument), 1),
        |s| Target::Mute(s.track_id(1).unwrap()),
        |s| Target::Cue(s.track_id(1).unwrap()),
        |_| Target::CueLevel,
    ];
    for target in targets {
        let mut bench = Bench::new(target);
        let menu = bench.open();
        assert!(shows(&menu, "Not bound") && !shows(&menu, "Unbind"));
        let controls = bench.choose(&menu, "Bind to");
        bench.choose(&controls, "CC 107 · Ch 1");
        bench.apply();
        assert!(bench.pinned(), "{:?}", bench.target);
        let menu = bench.open();
        assert!(shows(&menu, "Pinned · CC 107 · Ch 1"), "{menu:?}");

        // The pin survives saving, and its menu brings the default back.
        let folder = tempfile::tempdir().unwrap();
        let copy =
            ndms_storage::save_as(bench.session.document(), &folder.path().join("Pinned.nota"))
                .unwrap();
        assert_eq!(
            ProjectSession::new(copy).controller_overrides().len(),
            1,
            "{:?}",
            bench.target
        );
        bench.choose(&menu, "Back to default");
        bench.apply();
        assert!(!bench.pinned());
        bench.session.undo(bench.session.stamp()).unwrap();
        assert!(bench.pinned());
        bench.session.redo(bench.session.stamp()).unwrap();
        assert!(!bench.pinned());
    }
}

/// ControllerService.cs 274-275: a transport button names the profile's own control.
#[test]
fn a_transport_button_shows_and_unbinds_its_profile_control() {
    let mut bench = Bench::new(|_| Target::Play);
    let menu = bench.open();
    assert!(!shows(&menu, "Not bound"), "{menu:?}");
    let press = |bench: &mut Bench| {
        for value in [0, 127] {
            for number in 0..120 {
                poll(&mut bench.c, &bench.session, &[[0xb0, number, value]]);
                if let Some((action, _)) = bench.c.profile_action.take()
                    && action == ProfileAction::Play
                {
                    return true;
                }
            }
        }
        false
    };
    assert!(press(&mut bench));
    let menu = bench.open();
    bench.choose(&menu, "Unbind");
    bench.apply();
    assert!(!press(&mut bench));
    let menu = bench.open();
    assert!(shows(&menu, "Not bound"));
    bench.choose(&menu, "Back to default");
    bench.apply();
    assert!(press(&mut bench));
}

#[test]
fn the_menu_stays_closed_without_an_active_controller() {
    let mut bench = Bench::new(|_| Target::CueLevel);
    bench.c.input = None;
    let menu = bench.open();
    assert_eq!(menu.len(), 1, "{menu:?}");
}

type Shown = (String, Rect);

/// The mixer, the rack cards and the transport open the menu on their own controls.
#[test]
fn the_controls_on_screen_open_the_controller_menu() {
    let (mut app, ctx) =
        crate::midi_monitor::keylab_for_test(json!({"formatVersion":39,"tracks":[]}));
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let workspace = crate::Workspace::new(racks().document().clone(), &ctx, false);
    let track = workspace.session.track_id(1).unwrap();
    let generation = workspace.session.stamp().generation;
    let device = rack(&workspace.session, DeviceKind::Audio);
    app.midi_monitor
        .plug_for_test(&workspace.session, "KL Essential 61 mk3 MIDI", &[]);
    app.workspace = Some(workspace);
    app.show_mixer = true;
    let open = crate::Action::OpenMixerDevices(generation, track, Some(device));
    app.dispatch(open, &ctx);
    let mut frame = |events: Vec<Event>| {
        let session = &app.workspace.as_ref().unwrap().session;
        ctx.begin_pass(egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1800., 1400.),
            )),
            ..Default::default()
        });
        app.device_editor.refresh(session, Some(track));
        app.midi_monitor.prepare_hosted_card(&ctx, Some(session));
        app.draw(&ctx, &mut Vec::new());
        let nodes = ctx.end_pass().platform_output.accesskit_update;
        let row = |node: egui::accesskit::Node| {
            let label = node.label().or_else(|| node.value())?.to_owned();
            let b = node.bounds()?;
            let [min, max] =
                [(b.x0, b.y0), (b.x1, b.y1)].map(|(x, y)| egui::pos2(x as f32, y as f32));
            Some((label, Rect::from_min_max(min, max)))
        };
        let nodes = nodes.unwrap().nodes.into_iter();
        nodes.filter_map(|(_, node)| row(node)).collect::<Vec<_>>()
    };
    // The rack card is taller than the device panel, so scroll to each control on it.
    let dock = Rect::from_min_max(egui::pos2(0., 1110.), egui::pos2(1800., 1370.));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut reveal =
        |frame: &mut dyn FnMut(Vec<Event>) -> Vec<Shown>, name: &str, on_card: bool| {
            let mut last = None;
            loop {
                let shown = frame(vec![]);
                assert!(std::time::Instant::now() < deadline, "missing {name}");
                let named = |row: &&Shown| row.0 == name && (!on_card || row.1.min.y > dock.min.y);
                // A caption shares the name of the field at its right.
                let rows = shown.iter().filter(named).map(|row| row.1);
                let field = rows.max_by(|a, b| a.min.x.total_cmp(&b.min.x));
                let at = field.map(|bounds| bounds.center());
                match at {
                    Some(at) if on_card && !dock.contains(at) => {
                        frame(vec![
                            Event::PointerMoved(dock.center()),
                            Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0., -60.),
                                modifiers: Modifiers::NONE,
                            },
                        ]);
                    }
                    Some(at) if last == Some(at) => return at,
                    _ => last = at,
                }
            }
        };
    let press = |frame: &mut dyn FnMut(Vec<Event>) -> Vec<Shown>, pos, button| {
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    };
    // The transport lists the entry below MIDI Learn. The others open it directly.
    let opened = |shown: &[Shown]| {
        let entry = |row: &Shown| ["Bind to ⏵", "Controller ⏵"].contains(&row.0.as_str());
        shown.iter().any(entry)
    };
    // Each group opens the sections that hold its controls.
    for (sections, on_card, controls) in [
        (
            &[][..],
            false,
            &["Mute Keys", "Solo Drums", "Stop", "Record"][..],
        ),
        (&["Rack settings"], true, &["Rack gain", "M", "S"]),
        (
            &["Low", "Chain settings"],
            true,
            &["Chain gain", "Mute chain"],
        ),
    ] {
        for section in sections {
            let at = reveal(&mut frame, section, true);
            press(&mut frame, at, PointerButton::Primary);
        }
        for name in controls {
            let at = reveal(&mut frame, name, on_card);
            let shown = frame(vec![]);
            assert!(!opened(&shown));
            press(&mut frame, at, PointerButton::Secondary);
            let menu = frame(vec![]);
            assert!(
                opened(&menu),
                "{name}: {:?}",
                menu.iter()
                    .map(|row| &row.0)
                    .filter(|label| !shown.iter().any(|row| row.0 == **label))
                    .collect::<Vec<_>>()
            );
            egui::Popup::close_all(&ctx);
        }
    }
}
