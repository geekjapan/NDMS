// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::HashMap, path::Path};

use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
use ndms_session::DeviceKind;
use serde_json::json;

use super::*;

const PLUGIN: PluginId = PluginId::Vst3([42; 16]);
const PARAMETER: u32 = 0xf000_0013;
const MOVE: [u8; 3] = [0xB0, 7, 127];

fn fixture(path: &Path) -> ProjectSession {
    fixture_with(path, PLUGIN, "Other")
}

fn fixture_with(path: &Path, plugin: PluginId, other_track: &str) -> ProjectSession {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(
        path.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": "56f38767-5208-40da-b711-9864a2e70483",
            "tracks": [
                {
                    "type": 1, "name": "Source",
                    "devices": [{"pluginId": plugin, "builtinKind": -1, "params": [], "bypassed": true}],
                },
                {"type": 1, "name": other_track},
            ],
            "transport": {"bpm": 120},
        }).to_string(),
    ).unwrap();
    reopen(path)
}

fn reopen(path: &Path) -> ProjectSession {
    ProjectSession::new(ndms_project::ProjectDocument::open(path).unwrap())
}

fn device(session: &ProjectSession) -> hosted::Device {
    device_for(session, PLUGIN)
}

fn device_for(session: &ProjectSession, plugin: PluginId) -> hosted::Device {
    let track = session.track_id(0).unwrap();
    hosted::Device {
        track,
        generation: session.stamp().generation,
        id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        plugin,
    }
}

fn info() -> PluginInfo {
    PluginInfo {
        descriptor: PluginDescriptor {
            sidechain: None,
            id: PLUGIN,
            name: "Synthetic effect".into(),
            vendor: None,
            category: None,
            version: 1,
            instrument: false,
        },
        sample_rate: 48_000.0,
        latency_frames: 0,
        parameter_timing: ParameterTiming::BlockStart,
        supports_offline_info: false,
        instrument: false,
        parameters: [PARAMETER, 77]
            .into_iter()
            .map(|id| ParameterInfo {
                id,
                name: format!("Control {id}"),
                min: -60.0,
                max: 20.0,
                default: -20.0,
            })
            .collect(),
    }
}

fn simulate(
    controller: &mut Controller,
    session: &ProjectSession,
    surface: Option<&hosted::Surface<'_>>,
    intent: Option<hosted::Intent>,
    packets: &[[u8; 3]],
) -> Vec<hosted::Edit> {
    controller
        .test
        .get_or_insert_with(TestPort::default)
        .queued
        .extend(packets);
    let surfaces = surface.and_then(|surface| hosted::Surfaces::new([*surface]));
    let (commands, edits, _, _) = controller.poll_with_hosted(
        &Context::default(),
        (Some(session), session.track_id(1)),
        (true, false),
        (surfaces.as_ref(), intent),
        &mut |_, _, _, _| {},
        None,
    );
    assert!(
        commands.is_empty(),
        "the plug-in mapping must not move a mixer control"
    );
    edits
}

fn learn(controller: &mut Controller, session: &ProjectSession, surface: &hosted::Surface<'_>) {
    controller.preferences.source = Some(source());
    controller.preferences.auto_mixer = true;
    let address = hosted::Address {
        device: surface.device,
        parameter: surface.info.parameters[0].id,
    };
    assert!(
        simulate(
            controller,
            session,
            Some(surface),
            Some(hosted::Intent::Learn(
                address,
                surface.info.parameters[0].name.clone()
            )),
            &[]
        )
        .is_empty()
    );
    assert!(simulate(controller, session, Some(surface), None, &[MOVE]).is_empty());
    assert_eq!(controller.preferences.bindings.len(), 1);
}

#[test]
fn saved_hosted_learn_reloads_the_stable_parameter_and_suppresses_mixer_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("hosted.nota");
    let session = fixture(&path);
    let mut info = info();
    let readings = HashMap::from([(
        PARAMETER,
        Some(hosted::ParameterReading {
            value: -40.0,
            text: None,
        }),
    )]);
    let surface = hosted::Surface {
        device: device(&session),
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    learn(&mut controller, &session, &surface);
    controller.preferences.bindings[0].range = super::super::super::mapping::MappingRange {
        min: 0.25,
        max: 0.75,
        invert: true,
    };
    let mut storage = Storage::default();
    controller.save(&mut storage);

    let reopened = reopen(&path);
    let original_device = surface.device;
    info.parameters[0].name = "Renamed VST3 parameter".into();
    info.parameters.reverse();
    let surface = hosted::Surface {
        device: device(&reopened),
        info: &info,
        readings: &readings,
    };
    assert_ne!(surface.device.id, original_device.id);
    let mut loaded = Controller::load(Some(&storage));
    assert_eq!(loaded.preferences.bindings.len(), 1);
    assert!(simulate(&mut loaded, &reopened, None, None, &[]).is_empty());
    assert!(simulate(&mut loaded, &reopened, None, None, &[MOVE]).is_empty());
    assert!(
        loaded
            .test
            .as_ref()
            .unwrap()
            .reply
            .chunks_exact(3)
            .all(|packet| packet[1] != 7)
    );
    let writes = simulate(
        &mut loaded,
        &reopened,
        Some(&surface),
        None,
        &[[0xB0, 7, 0], MOVE],
    );
    assert_eq!(writes.len(), 1);
    assert_eq!(
        writes[0].address,
        hosted::Address {
            device: surface.device,
            parameter: PARAMETER
        }
    );
    assert_eq!(writes[0].normalized, 0.25);
    assert!(simulate(&mut loaded, &reopened, Some(&surface), None, &[]).is_empty());
    let feedback = &loaded.test.as_ref().unwrap().reply;
    let mut mapped = feedback.chunks_exact(3).filter(|packet| packet[1] == 7);
    assert_eq!(mapped.next(), Some([0xB0, 7, 127].as_slice()));
    assert!(mapped.next().is_none());
}

#[test]
fn hosted_learn_preserves_the_saved_target_on_discard_and_invalidates_a_saved_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("hosted.nota");
    let mut session = fixture(&path);
    let info = info();
    let readings = HashMap::new();
    let mut controller = Controller::default();
    let surface = hosted::Surface {
        device: device(&session),
        info: &info,
        readings: &readings,
    };
    learn(&mut controller, &session, &surface);
    let mut storage = Storage::default();
    controller.save(&mut storage);
    let old = device(&session);

    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice { device: old.id },
                Command::InsertHostedPlugin {
                    track: old.track,
                    index: 0,
                    plugin_id: PLUGIN,
                },
            ],
        )
        .unwrap();
    assert_ne!(device(&session).id, old.id);
    assert_eq!(
        session.document().manifest(),
        reopen(&path).document().manifest()
    );
    let replacement = hosted::Surface {
        device: device(&session),
        info: &info,
        readings: &readings,
    };
    assert!(simulate(&mut controller, &session, Some(&replacement), None, &[MOVE]).is_empty());

    let discarded = reopen(&path);
    let restored = hosted::Surface {
        device: device(&discarded),
        info: &info,
        readings: &readings,
    };
    let mut loaded = Controller::load(Some(&storage));
    assert!(simulate(&mut loaded, &discarded, Some(&restored), None, &[]).is_empty());
    assert_eq!(
        simulate(&mut loaded, &discarded, Some(&restored), None, &[MOVE]).len(),
        1
    );

    session.mark_saved();
    controller.project_saved(&session);
    controller.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    assert!(simulate(&mut loaded, &discarded, Some(&restored), None, &[]).is_empty());
    assert!(simulate(&mut loaded, &discarded, Some(&restored), None, &[MOVE]).is_empty());
    assert!(
        loaded.preferences.bindings[0]
            .label(Some(&discarded))
            .starts_with("Missing target")
    );
}

#[test]
fn hosted_learn_does_not_persist_a_locator_shared_by_two_identical_instances() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("hosted.nota");
    let mut session = fixture(&path);
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 1,
                plugin_id: PLUGIN,
            }],
        )
        .unwrap();
    let destination = tmp.path().join("duplicate.nota");
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    let info = info();
    let readings = HashMap::new();
    let surface = hosted::Surface {
        device: device(&session),
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    learn(&mut controller, &session, &surface);
    let writes = simulate(&mut controller, &session, Some(&surface), None, &[MOVE]);
    assert_eq!(writes[0].address.device, surface.device);
    controller.project_saved(&session);
    assert!(
        controller.preferences.bindings[0]
            .label(Some(&session))
            .contains("target cannot be uniquely restored")
    );
    let mut storage = Storage::default();
    controller.save(&mut storage);
    assert!(
        Controller::load(Some(&storage))
            .preferences
            .bindings
            .is_empty()
    );
}

#[test]
fn f1728_master_mapping_works_until_the_project_closes_like_nota() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("master.nota");
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(
        path.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": "56f38767-5208-40da-b711-9864a2e70483",
            "tracks": [{"type": 1, "name": "Source"}, {"type": 1, "name": "Other"}],
            "master": {"devices": [{"pluginId": PLUGIN, "builtinKind": -1, "params": []}]},
            "transport": {"bpm": 120},
        })
        .to_string(),
    )
    .unwrap();
    let session = reopen(&path);
    let info = info();
    let readings = HashMap::new();
    let surface = hosted::Surface {
        device: hosted::Device {
            track: TrackId::MASTER,
            generation: session.stamp().generation,
            id: session
                .device_id(TrackId::MASTER, DeviceKind::Audio, 0)
                .unwrap(),
            plugin: PLUGIN,
        },
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    learn(&mut controller, &session, &surface);
    let writes = simulate(&mut controller, &session, Some(&surface), None, &[MOVE]);
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].address.device, surface.device);
    assert_eq!(writes[0].normalized, 1.0);
    let label = controller.preferences.bindings[0].label(Some(&session));
    assert!(label.contains("Master"), "{label}");
    assert!(
        label.contains("target cannot be uniquely restored"),
        "{label}"
    );

    let mut storage = Storage::default();
    controller.save(&mut storage);
    assert!(
        Controller::load(Some(&storage))
            .preferences
            .bindings
            .is_empty()
    );
    controller.sync_project(Some(&reopen(&path)));
    assert!(controller.preferences.bindings.is_empty());
}

#[test]
fn vst2_learn_rejects_a_reused_index_during_learning_and_after_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("vst2.nota");
    let plugin = PluginId::Vst2(42);
    let session = fixture_with(&path, plugin, "Other");
    let mut original = info();
    original.descriptor.id = plugin;
    original.parameters[0].id = 0;
    original.parameters[0].name = "Level".into();
    original.parameters[1].id = 1;
    let readings = HashMap::from([(
        0,
        Some(hosted::ParameterReading {
            value: -40.0,
            text: None,
        }),
    )]);
    let dev = device_for(&session, plugin);
    let surface = hosted::Surface {
        device: dev,
        info: &original,
        readings: &readings,
    };
    let mut replacement = original.clone();
    replacement.parameters[0].name = "Cutoff".into();
    let changed = hosted::Surface {
        device: dev,
        info: &replacement,
        readings: &readings,
    };

    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    let intent = hosted::Intent::Learn(
        hosted::Address {
            device: dev,
            parameter: 0,
        },
        "Level".into(),
    );
    simulate(
        &mut controller,
        &session,
        Some(&changed),
        Some(intent.clone()),
        &[],
    );
    assert!(controller.card_controls(Some(&session)).pending.is_none());
    simulate(&mut controller, &session, Some(&surface), Some(intent), &[]);
    simulate(&mut controller, &session, Some(&changed), None, &[MOVE]);
    assert!(controller.preferences.bindings.is_empty());
    assert!(controller.card_controls(Some(&session)).pending.is_none());

    learn(&mut controller, &session, &surface);
    assert!(simulate(&mut controller, &session, Some(&changed), None, &[MOVE]).is_empty());
    assert!(
        controller.preferences.bindings[0]
            .label(Some(&session))
            .starts_with("Missing target")
    );
    let mut storage = Storage::default();
    controller.save(&mut storage);

    let reopened = reopen(&path);
    let dev = device_for(&reopened, plugin);
    let changed = hosted::Surface {
        device: dev,
        ..changed
    };
    let mut loaded = Controller::load(Some(&storage));
    assert!(simulate(&mut loaded, &reopened, Some(&changed), None, &[]).is_empty());
    assert!(simulate(&mut loaded, &reopened, Some(&changed), None, &[MOVE]).is_empty());
    assert!(
        loaded
            .test
            .as_ref()
            .unwrap()
            .reply
            .chunks_exact(3)
            .all(|packet| packet[1] != 7)
    );
    assert!(
        loaded.preferences.bindings[0]
            .label(Some(&reopened))
            .starts_with("Missing target")
    );
    let restored = hosted::Surface {
        device: dev,
        ..surface
    };
    assert_eq!(
        simulate(&mut loaded, &reopened, Some(&restored), None, &[MOVE]).len(),
        1
    );
    assert!(
        !loaded.preferences.bindings[0]
            .label(Some(&reopened))
            .starts_with("Missing target")
    );
}

#[test]
fn hosted_learn_distinguishes_duplicate_tracks_from_waiting_for_save() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("duplicate tracks.nota");
    let mut session = fixture_with(&path, PLUGIN, "Source");
    let info = info();
    let readings = HashMap::new();
    let device = device(&session);
    let surface = hosted::Surface {
        device,
        info: &info,
        readings: &readings,
    };
    session
        .apply(
            session.stamp(),
            &[Command::SetVolume {
                track: device.track,
                value: 0.5,
            }],
        )
        .unwrap();

    let mut controller = Controller::default();
    learn(&mut controller, &session, &surface);
    let label = || controller.preferences.bindings[0].label(Some(&session));
    assert!(label().contains("target cannot be uniquely restored"));
    let mut storage = Storage::default();
    controller.save(&mut storage);
    assert!(
        Controller::load(Some(&storage))
            .preferences
            .bindings
            .is_empty()
    );
    assert_eq!(
        simulate(&mut controller, &session, Some(&surface), None, &[MOVE]).len(),
        1
    );

    let mut conflicting = Controller::default();
    conflicting.preferences.source = Some(source());
    let control = decode(&[0x20b0_077f]).control;
    conflicting
        .preferences
        .bind(
            source(),
            control,
            LearnTarget::Selected(Parameter::Pan),
            &session,
            None,
        )
        .unwrap();
    simulate(
        &mut conflicting,
        &session,
        Some(&surface),
        Some(hosted::Intent::Learn(
            hosted::Address {
                device,
                parameter: PARAMETER,
            },
            surface.info.parameters[0].name.clone(),
        )),
        &[],
    );
    simulate(&mut conflicting, &session, Some(&surface), None, &[MOVE]);
    assert!(conflicting.card_controls(Some(&session)).error.is_none());
    let mut storage = Storage::default();
    conflicting.save(&mut storage);
    let mut loaded = Controller::load(Some(&storage));
    loaded.sync_project(Some(&session));
    loaded.test = Some(TestPort::default());
    loaded.test.as_mut().unwrap().queued.push_back(MOVE);
    let track = session.track_id(1).unwrap();
    assert!(matches!(
        loaded.poll(&Context::default(), Some(&session), Some(track), true, &mut |_, _, _, _| {}).as_slice(),
        [Command::SetPan { track: t, .. }] if *t == track
    ));

    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track: session.track_id(1).unwrap(),
                name: "Other".into(),
            }],
        )
        .unwrap();
    simulate(&mut controller, &session, Some(&surface), None, &[]);
    assert!(
        controller.preferences.bindings[0]
            .label(Some(&session))
            .contains("Temporary until project is saved")
    );

    let destination = tmp.path().join("unique tracks.nota");
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    controller.project_saved(&session);
    controller.save(&mut storage);
    assert!(
        !controller.preferences.bindings[0]
            .label(Some(&session))
            .contains("Temporary")
    );
    assert_eq!(
        Controller::load(Some(&storage)).preferences.bindings.len(),
        1
    );
}

#[test]
fn hosted_instrument_mapping_survives_state_changes_saved_to_a_new_location() {
    let tmp = tempfile::tempdir().unwrap();
    let source_path = tmp.path().join("instrument.nota");
    std::fs::create_dir_all(&source_path).unwrap();
    std::fs::write(
        source_path.join("project.json"),
        json!({
            "formatVersion": 39,
            "uid": "7411adce-f2c7-4f94-a71f-24b830047131",
            "tracks": [
                {"type": 0, "name": "Instrument", "instrument": {"kind": -1, "pluginId": PLUGIN}},
                {"type": 1, "name": "Other"},
            ],
            "transport": {"bpm": 120},
        })
        .to_string(),
    )
    .unwrap();
    let instrument = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        hosted::Device {
            generation: session.stamp().generation,
            track,
            id: session.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            plugin: PLUGIN,
        }
    };
    let mut session = reopen(&source_path);
    let mut info = info();
    info.instrument = true;
    info.descriptor.instrument = true;
    let readings = HashMap::new();
    let device = instrument(&session);
    let surface = hosted::Surface {
        device,
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    learn(&mut controller, &session, &surface);
    let state = b"synthetic VST3 state";
    session
        .apply(
            session.stamp(),
            &[Command::SetHostedPluginState {
                device: device.id,
                expected_state: None,
                bytes: state.to_vec(),
            }],
        )
        .unwrap();
    let destination = tmp.path().join("Saved Instrument.nota");
    let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
    session.mark_saved_as(saved).unwrap();
    controller.project_saved(&session);
    let mut storage = Storage::default();
    controller.save(&mut storage);

    let reopened = reopen(&destination);
    let device = instrument(&reopened);
    let (_, node) = reopened
        .hosted_device(device.track, device.id, PLUGIN)
        .unwrap();
    let reference = node["state"].as_str().unwrap();
    let saved =
        ndms_session::read_hosted_plugin_state(reopened.document(), PLUGIN, reference).unwrap();
    assert_eq!(saved.as_bytes(), state);
    let surface = hosted::Surface {
        device,
        info: &info,
        readings: &readings,
    };
    let mut loaded = Controller::load(Some(&storage));
    assert!(simulate(&mut loaded, &reopened, Some(&surface), None, &[]).is_empty());
    let writes = simulate(&mut loaded, &reopened, Some(&surface), None, &[MOVE]);
    assert_eq!(writes.len(), 1);
    assert_eq!(
        writes[0].address,
        hosted::Address {
            device,
            parameter: PARAMETER
        }
    );
}

/// PluginCard.cs 448 puts the outline on the knob itself.
#[test]
fn f1037_a_click_on_an_outlined_plugin_knob_learns_its_parameter() {
    use crate::midi_monitor::{card_learn, marks};

    let tmp = tempfile::tempdir().unwrap();
    let session = fixture(&tmp.path().join("hosted.nota"));
    let ctx = Context::default();
    let info = info();
    let readings = HashMap::new();
    let device = device(&session);
    let address = hosted::Address {
        device,
        parameter: PARAMETER,
    };
    let surface = hosted::Surface {
        device,
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    simulate(&mut controller, &session, Some(&surface), None, &[]);
    let name = &info.parameters[0].name;
    let place = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(40.0, 40.0));
    let draw = |controller: &Controller, events| {
        controller.prepare_midi_cards(&ctx, Some(&session));
        let mut knob = None;
        let output = ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let response =
                        ui.interact(place, ui.id().with("knob"), egui::Sense::click_and_drag());
                    marks::hosted(ui, &response, address, name);
                    knob = Some(response.clicked() || response.dragged());
                });
            },
        );
        assert_eq!(knob, Some(false), "the knob itself moved");
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.rect == place.expand(2.0) => {
                    Some(shape.stroke.width)
                }
                _ => None,
            })
    };
    assert_eq!(draw(&controller, vec![]), None);
    controller.arm(Some(LearnOrigin::Local));
    draw(&controller, vec![]);
    assert_eq!(draw(&controller, vec![]), Some(1.5));
    let button = |pressed| egui::Event::PointerButton {
        pos: place.center(),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    draw(&controller, vec![egui::Event::PointerMoved(place.center())]);
    draw(&controller, vec![button(true)]);
    draw(&controller, vec![button(false)]);
    let click = hosted::take_intent(&ctx);
    assert_eq!(click, Some(hosted::Intent::Learn(address, name.clone())));
    simulate(&mut controller, &session, Some(&surface), click, &[]);
    assert_eq!(
        controller.card_controls(Some(&session)).pending,
        Some(address)
    );
    let _ = card_learn::take(&ctx);
    draw(&controller, vec![]);
    assert_eq!(draw(&controller, vec![]), Some(2.5));
}

#[test]
fn hosted_card_learn_arms_only_a_readable_parameter_and_cancels_by_address() {
    use eframe::egui::accesskit::{Action, ActionRequest};

    let tmp = tempfile::tempdir().unwrap();
    let session = fixture(&tmp.path().join("hosted.nota"));
    let ctx = Context::default();
    ctx.enable_accesskit();
    let info = info();
    let readings = HashMap::new();
    let device = device(&session);
    let address = hosted::Address {
        device,
        parameter: PARAMETER,
    };
    let surface = hosted::Surface {
        device,
        info: &info,
        readings: &readings,
    };
    let mut controller = Controller::default();
    controller.preferences.source = Some(source());
    simulate(&mut controller, &session, Some(&surface), None, &[]);
    let draw = |controller: &Controller, readable, events| {
        hosted::prepare_card(&ctx, controller.card_controls(Some(&session)));
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    hosted::card_controls(ui, address, &info.parameters[0].name, readable);
                });
            },
        )
        .platform_output
        .accesskit_update
        .unwrap()
    };
    let button = |tree: &egui::accesskit::TreeUpdate, label| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
            .0
    };
    let click = |target| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })
    };
    let label = format!("MIDI Learn {}", info.parameters[0].name);
    let disabled = draw(&controller, false, vec![]);
    draw(&controller, false, vec![click(button(&disabled, &label))]);
    assert_eq!(hosted::take_intent(&ctx), None);

    let enabled = draw(&controller, true, vec![]);
    draw(&controller, true, vec![click(button(&enabled, &label))]);
    let click = hosted::take_intent(&ctx);
    assert_eq!(
        click,
        Some(hosted::Intent::Learn(
            address,
            info.parameters[0].name.clone()
        ))
    );
    simulate(&mut controller, &session, Some(&surface), click, &[]);
    assert_eq!(
        controller.card_controls(Some(&session)).pending,
        Some(address)
    );

    simulate(
        &mut controller,
        &session,
        Some(&surface),
        Some(hosted::Intent::Cancel(hosted::Address {
            device,
            parameter: 77,
        })),
        &[],
    );
    assert_eq!(
        controller.card_controls(Some(&session)).pending,
        Some(address)
    );
    simulate(
        &mut controller,
        &session,
        Some(&surface),
        Some(hosted::Intent::Cancel(address)),
        &[],
    );
    assert!(controller.card_controls(Some(&session)).pending.is_none());
}

#[test]
fn f1055_surface_hosted_relative_steps_accumulate_across_ordered_actions_until_readback() {
    let directory = tempfile::tempdir().unwrap();
    let session = fixture(directory.path());
    let address = hosted::Address {
        device: device(&session),
        parameter: PARAMETER,
    };
    let mut controller = Controller::default();
    controller.preferences.source = Some(Port {
        id: 8,
        name: "Synthetic MCU".into(),
    });
    controller.rematch_profile(&Catalog::default());
    controller.profile_actions_enabled = true;
    controller.queue_physical_for_test(&session, &[[0xb0, 16, 4], [0x90, 94, 127], [0xb0, 16, 4]]);
    let knob = |value| {
        vec![surface::DeviceKnob::Hosted {
            address,
            name: "Synthetic parameter".into(),
            value,
        }]
    };
    let poll = |controller: &mut Controller, budget: &mut usize| {
        controller
            .poll_with_hosted(
                &Context::default(),
                (Some(&session), session.track_id(0)),
                (true, false),
                (None, None),
                &mut |_, _, _, _| {},
                Some((&[], budget)),
            )
            .1
    };
    let mut budget = 3;
    controller.set_device_knobs(knob(0.5));
    let edits = poll(&mut controller, &mut budget);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].normalized, 0.53125);
    assert!(matches!(
        controller.profile_action.take(),
        Some((ProfileAction::Play, _))
    ));
    controller.set_device_knobs(knob(0.5));
    let edits = poll(&mut controller, &mut budget);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].normalized, 0.5625);
    controller.set_device_knobs(knob(0.53125));
    controller.queue_physical_for_test(&session, &[[0xb0, 16, 4]]);
    let edits = poll(&mut controller, &mut 1);
    assert_eq!(edits[0].normalized, 0.59375);
    // A different device, project, or unusable host snapshot drops the prior delta.
    controller.set_device_knobs(Vec::new());
    controller.set_device_knobs(knob(0.25));
    controller.queue_physical_for_test(&session, &[[0xb0, 16, 4]]);
    let edits = poll(&mut controller, &mut 1);
    assert_eq!(edits[0].normalized, 0.28125);
}
