// SPDX-License-Identifier: AGPL-3.0-only

use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, EmbeddedSample, MacroMapping, Payload, RackKind, RackState};
use ndms_session::{RackEdit, TrackKind};
use serde_json::json;

use super::super::library::Preferences;
use super::*;

fn fixture(rack: &RackState, samples: Value) -> ProjectSession {
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = match rack.kind {
        RackKind::Instrument | RackKind::Drum => json!([{
            "type":1,
            "instrument":{"kind":if rack.kind == RackKind::Instrument {3} else {4},
                          "state":reference,"mosaicSamples":samples}
        }]),
        RackKind::Audio => json!([{"type":0,"devices":[{"builtinKind":5,"state":reference}]}]),
        RackKind::Midi => json!([{"type":1,"midiEffects":[{"kind":6,"state":reference}]}]),
    };
    ProjectSession::new(doc.with_manifest(manifest).unwrap())
}

fn save_through_browser(
    session: &mut ProjectSession,
    kind: DeviceKind,
    preferences_path: &std::path::Path,
) -> Preset {
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, kind, 0).unwrap();
    let mut browser = PresetState {
        capture: Some(Capture {
            stamp: session.stamp(),
            track,
            device: rack,
            name: "Rack fixture".into(),
        }),
        ..Default::default()
    };
    state_tests::save_capture(&mut browser, session, preferences_path).unwrap()
}

fn example_rack(kind: RackKind) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.macro_names[0] = "Texture".into();
    rack.macro_values[0] = 0.625;
    rack.chains.push(Chain {
        name: "Chain A".into(),
        key: [37, 91],
        velocity: [15, 127],
        gain: 0.75,
        pan: -0.25,
        ..Chain::default()
    });
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -2,
        parameter: 0,
        min: 1.0,
        max: 0.0,
        curve: 2,
    });
    if matches!(kind, RackKind::Instrument | RackKind::Midi) {
        rack.chains[0].midi.push(Child {
            kind: 2,
            ..Child::default()
        });
    }
    if kind != RackKind::Midi {
        rack.chains[0].effects.push(Child {
            kind: 0,
            bypassed: true,
            ..Child::default()
        });
    }
    if kind == RackKind::Instrument {
        rack.chains[0].instrument = Child {
            kind: 4,
            payload: Payload::Rack(Box::new(example_rack(RackKind::Drum))),
            ..Child::default()
        };
    } else if kind == RackKind::Drum {
        rack.chains[0].trigger = 38;
        rack.chains[0].choke_group = 2;
        rack.chains[0].instrument.kind = 1;
        rack.chains[0].sampler = Some(EmbeddedSample {
            root: 60,
            loop_enabled: true,
            channels: 1,
            frames: 2,
            sample_rate: 48_000.0,
            samples: vec![0.25, -0.5],
        });
    }
    rack
}

#[test]
fn browser_rack_presets_roundtrip_all_four_racks_and_undo_as_one_edit() {
    let library = tempfile::tempdir().unwrap();
    let path = library.path().join("browser.json");
    for (kind, device_kind) in [
        (RackKind::Instrument, DeviceKind::Instrument),
        (RackKind::Drum, DeviceKind::Instrument),
        (RackKind::Audio, DeviceKind::Audio),
        (RackKind::Midi, DeviceKind::Midi),
    ] {
        let rack = example_rack(kind);
        let mut session = fixture(&rack, Value::Null);
        let expected = session.stamp();
        let preset = save_through_browser(&mut session, device_kind, &path);
        assert_eq!(session.stamp(), expected);
        assert!(preset.palette_patch().is_none());
        assert!(preset.audition_patch().is_none());
        assert!(preset.mcp_publication().is_none());

        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, device_kind, 0).unwrap();
        session
            .apply(
                expected,
                &[Command::EditRack {
                    rack: device,
                    edit: RackEdit::SetMacro {
                        index: 0,
                        value: Some(0.125),
                        name: Some("Edited".into()),
                    },
                }],
            )
            .unwrap();
        let original_manifest = session.document().manifest().clone();
        let before = session.stamp();
        let commands = devices(&session, track)
            .iter()
            .find(|row| row.id == device)
            .unwrap()
            .commands(&preset)
            .unwrap();
        let mut browser = PresetState {
            apply: Some(PendingApply {
                stamp: before,
                commands,
                usage: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            browser.pump(&mut session, &mut Vec::new()),
            Ok((true, false))
        );
        assert_eq!(session.stamp().revision, before.revision + 1);
        assert_eq!(session.rack_state(device).unwrap(), rack);
        let applied = session.stamp();
        session.undo(applied).unwrap();
        assert_eq!(session.document().manifest(), &original_manifest);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.rack_state(device).unwrap(), rack);

        let mut fresh = ProjectSession::new(ProjectDocument::new());
        let target = match device_kind {
            DeviceKind::Instrument => PresetTarget::NewTrack,
            DeviceKind::Audio | DeviceKind::Midi => {
                let kind = if device_kind == DeviceKind::Audio {
                    TrackKind::Audio
                } else {
                    TrackKind::Instrument
                };
                fresh
                    .apply(
                        fresh.stamp(),
                        &[Command::CreateTrack {
                            kind,
                            name: "Destination".into(),
                        }],
                    )
                    .unwrap();
                PresetTarget::Append(fresh.track_id(0).unwrap())
            }
        };
        let previous = fresh.document().manifest().clone();
        let command = preset.device_command(target).unwrap();
        fresh.apply(fresh.stamp(), &[command]).unwrap();
        let inserted = fresh
            .device_id(fresh.track_id(0).unwrap(), device_kind, 0)
            .unwrap();
        assert_eq!(fresh.rack_state(inserted).unwrap(), rack);
        fresh.undo(fresh.stamp()).unwrap();
        assert_eq!(fresh.document().manifest(), &previous);
    }
}

#[test]
fn browser_rack_preset_reopens_with_transient_mosaic_sample_and_no_original_grant() {
    let root = tempfile::tempdir().unwrap();
    let mut rack = example_rack(RackKind::Instrument);
    let Payload::Rack(drum) = &mut rack.chains[0].instrument.payload else {
        unreachable!()
    };
    drum.chains[0].sampler = None;
    drum.chains[0].instrument = Child {
        kind: 17,
        payload: Payload::Bytes(
            ndms_instruments::with_mosaic_program(
                None,
                "mosaic 1\nfile bundleSample:1\nzone f=0 root=60\n",
            )
            .unwrap(),
        ),
        ..Child::default()
    };
    drum.chains.push(Chain {
        trigger: 40,
        instrument: Child {
            kind: 10,
            ..Child::default()
        },
        ..Chain::default()
    });
    drum.chains[0].effects.push(Child {
        plugin_id: ndms_session::PluginId::Vst2(42).to_string(),
        payload: Payload::Bytes(vec![1, 255, 2]),
        ..Child::default()
    });
    let audio = Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2], [-0.5; 2]],
    });
    let asset = PreparedAudio::stage(audio.clone(), 1).unwrap();
    let source = asset.path().to_owned();
    let temporary = fixture(&rack, json!([{"sample":"missing.wav"},{"sample":source}]));
    let doc = temporary
        .document()
        .with_prepared_audio_asset(asset)
        .unwrap();
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditNestedDrumRack {
                    rack: id,
                    outer_chain: 0,
                    edit: RackEdit::LoadGrainSource {
                        chain: 1,
                        source: GrainSource::Bits,
                    },
                },
                Command::EditNestedDrumRack {
                    rack: id,
                    outer_chain: 0,
                    edit: RackEdit::DuplicateChain { chain: 1, index: 2 },
                },
            ],
        )
        .unwrap();
    let grain_path = session.document().manifest()["tracks"][0]["instrument"]["rackGrainSamples"]
        [0]["sample"]
        .as_str()
        .unwrap()
        .to_owned();
    let preset = save_through_browser(
        &mut session,
        DeviceKind::Instrument,
        &root.path().join("browser.json"),
    );
    let old = session.rack_state(id).unwrap();
    let original = session.document().manifest().clone();
    let mut replacement = preset.rack.as_ref().unwrap().0.as_ref().clone();
    let stamp = session.stamp();
    let preview = |preset: &RackPreset| {
        session.preview_rack_replacement(stamp, id, DeviceKind::Instrument, 3, preset)
    };
    let valid_grain = std::mem::take(&mut replacement.samples[1]);
    assert!(preview(&replacement).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    replacement.samples[1] = valid_grain;
    session
        .commit_preview(preview(&replacement).unwrap())
        .unwrap();
    let applied = session.rack_state(id).unwrap();
    let pad = &applied.chains[0].instrument.payload.rack().unwrap().chains[0];
    assert!(pad.effects[1].bypassed);
    assert_eq!(pad.effects[1].payload.bytes(), Some(&[1, 255, 2][..]));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(id).unwrap(), old);
    assert_eq!(session.document().manifest(), &original);
    assert!(
        session
            .document()
            .resolve_sample(&grain_path)
            .unwrap()
            .exists()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(id).unwrap(), applied);
    drop(session);
    drop(temporary);
    assert!(!source.exists());
    assert!(!std::path::Path::new(&grain_path).exists());
    let portable = &preset.rack.as_ref().unwrap().0;
    assert_eq!(portable.samples.len(), 2);
    assert_eq!(portable.grain_samples.len(), 2);
    assert!(
        portable
            .grain_samples
            .iter()
            .all(|binding| binding.sample == 1)
    );

    let mut destination = ProjectSession::new(ProjectDocument::new());
    let command = preset.device_command(PresetTarget::NewTrack).unwrap();
    destination.apply(destination.stamp(), &[command]).unwrap();
    let project = root.path().join("restored.nota");
    ndms_storage::save_as(destination.document(), &project).unwrap();
    drop(destination);

    let reopened = ProjectSession::new(ProjectDocument::open(&project).unwrap());
    let instrument = &reopened.document().manifest()["tracks"][0]["instrument"];
    let references = instrument["mosaicSamples"].as_array().unwrap();
    assert_eq!(references.len(), 1);
    let reference = references[0]["sample"].as_str().unwrap();
    assert!(reference.starts_with("samples/"));
    let audio_path = reopened.document().resolve_sample(reference).unwrap();
    assert_eq!(Audio::read(&audio_path).unwrap().frames, audio.frames);
    let grains = &reopened.document().manifest()["tracks"][0]["instrument"]["rackGrainSamples"];
    assert_eq!(grains[0]["sample"], grains[1]["sample"]);
    assert_eq!(grains[0]["chain"], 1);
    assert_eq!(grains[1]["chain"], 2);
    assert_eq!(
        GrainSource::from_sampler(&grains[0]),
        Some(GrainSource::Bits)
    );
    let sample = grains[0]["sample"].as_str().unwrap();
    assert!(sample.starts_with("samples/"));
    assert_ne!(sample, reference);
    let grain_path = reopened.document().resolve_sample(sample).unwrap();
    let (expected, _) = GrainSource::Bits.prepare().unwrap();
    assert!(
        Audio::read(&grain_path).unwrap().frames == Audio::read(expected.path()).unwrap().frames
    );
    let track = reopened.track_id(0).unwrap();
    let device = reopened
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let restored = reopened.rack_state(device).unwrap();
    let pad = &restored.chains[0].instrument.payload.rack().unwrap().chains[0];
    assert_eq!(pad.trigger, 38);
    assert_eq!(
        ndms_instruments::mosaic_program_text(pad.instrument.payload.bytes()).unwrap(),
        "mosaic 1\nfile bundleSample:0\nzone f=0 root=60\n"
    );
}

#[test]
fn browser_rack_preset_failures_leave_presets_and_project_unchanged() {
    let mut rack = example_rack(RackKind::Drum);
    rack.chains[0].sampler = None;
    rack.chains[0].instrument = Child {
        kind: 17,
        payload: Payload::Bytes(
            ndms_instruments::with_mosaic_program(
                None,
                "mosaic 1\nfile bundleSample:0\nzone f=0\n",
            )
            .unwrap(),
        ),
        ..Child::default()
    };
    let mut session = fixture(&rack, json!([{"sample":"missing-rack-fixture.wav"}]));
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let stamp = session.stamp();
    let mut presets = Vec::new();
    let mut browser = PresetState {
        capture: Some(Capture {
            stamp,
            track,
            device,
            name: "Missing sample".into(),
        }),
        ..Default::default()
    };
    assert!(browser.pump(&mut session, &mut presets).is_err());
    assert!(presets.is_empty());
    assert_eq!(session.stamp(), stamp);

    let mut preset = RackPreset {
        state: rack.encode().unwrap(),
        samples: vec![b"not a WAV".to_vec()],
        grain_samples: Vec::new(),
        custom_sources: BTreeMap::new(),
        bypassed: false,
    };
    let apply = |session: &mut ProjectSession, preset: &RackPreset| {
        let command = Command::ApplyRackPreset {
            target: PresetTarget::NewTrack,
            kind: DeviceKind::Instrument,
            builtin_kind: 4,
            preset: Arc::new(preset.clone()),
        };
        session.apply(session.stamp(), &[command])
    };
    assert!(apply(&mut session, &preset).is_err());
    preset.state.truncate(4);
    assert!(apply(&mut session, &preset).is_err());
    assert_eq!(session.stamp(), stamp);

    session
        .apply(
            stamp,
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Later".into(),
            }],
        )
        .unwrap();
    browser.capture = Some(Capture {
        stamp,
        track,
        device,
        name: "Stale".into(),
    });
    assert!(
        browser
            .pump(&mut session, &mut presets)
            .unwrap_err()
            .contains("changed")
    );
    assert!(presets.is_empty());
}

#[test]
fn browser_hosted_audio_rack_preset_reopens_with_dormant_effects_and_undo() {
    use ndms_session::PluginId;

    let root = tempfile::tempdir().unwrap();
    let plugin = PluginId::Vst2(42);
    let missing = PluginId::Vst3([0x5a; 16]);
    let mut rack = example_rack(RackKind::Audio);
    rack.chains[0].effects.extend([
        Child {
            plugin_id: plugin.to_string(),
            bypassed: true,
            payload: Payload::Bytes(vec![0xff, 0, 0x41]),
            preview: b"/synthetic/source-only.vst".to_vec(),
            ..Child::default()
        },
        Child {
            plugin_id: missing.to_string(),
            ..Child::default()
        },
    ]);
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 1,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    });
    let mut session = fixture(&rack, Value::Null);
    let track = session.track_id(0).unwrap();
    let source = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack: source,
                edit: RackEdit::ActivateHostedEffect {
                    chain: 0,
                    slot: 1,
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let source_child = session.rack_effect_id(source, 0, 1).unwrap();
    assert!(!session.rack_state(source).unwrap().chains[0].effects[1].bypassed);
    let source_manifest = session.document().manifest().clone();
    let path = root.path().join("browser.json");
    let preset = save_through_browser(&mut session, DeviceKind::Audio, &path);
    assert_eq!(session.document().manifest(), &source_manifest);
    assert_eq!(session.rack_effect_id(source, 0, 1), Some(source_child));
    assert!(preset.audition_patch().is_none());
    assert!(preset.mcp_publication().is_none());

    let previous = session.stamp();
    let in_place = preset
        .device_command(PresetTarget::InPlace { track, index: 0 })
        .unwrap();
    assert!(session.apply(previous, &[in_place]).is_err());
    assert_eq!(session.stamp(), previous);
    assert_eq!(session.document().manifest(), &source_manifest);

    let command = preset.device_command(PresetTarget::Append(track)).unwrap();
    session.apply(previous, &[command]).unwrap();
    let restored = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    assert_eq!(session.stamp().revision, previous.revision + 1);
    assert_ne!(source, restored);
    assert_eq!(session.rack_effect_id(restored, 0, 1), None);
    assert_eq!(session.rack_effect_id(restored, 0, 2), None);
    assert!(
        session
            .hosted_rack_effect(track, restored, source_child, plugin)
            .is_none()
    );
    assert_eq!(session.rack_effect_id(source, 0, 1), Some(source_child));
    rack.chains[0].effects[1].preview.clear();
    rack.chains[0].effects[2].bypassed = true;
    assert_eq!(session.rack_state(restored).unwrap(), rack);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &source_manifest);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(restored).unwrap(), rack);
    assert_eq!(session.rack_effect_id(restored, 0, 1), None);

    let mut destination = fixture(&example_rack(RackKind::Audio), Value::Null);
    let track = destination.track_id(0).unwrap();
    let device = destination.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut forged = preset;
    let mut incoming = rack.clone();
    incoming.chains[0].effects[1].bypassed = false;
    incoming.chains[0].effects[1].preview = b"/synthetic/untrusted.vst".to_vec();
    incoming.chains[0].effects[2].plugin_id = missing.to_string().replace("5a", "5A");
    Arc::make_mut(&mut forged.rack.as_mut().unwrap().0).state = incoming.encode().unwrap();
    let command = forged
        .device_command(PresetTarget::InPlace { track, index: 0 })
        .unwrap();
    destination.apply(destination.stamp(), &[command]).unwrap();
    assert_eq!(destination.rack_state(device).unwrap(), rack);
    assert_eq!(destination.rack_effect_id(device, 0, 1), None);
    let bundle = root.path().join("restored.nota");
    ndms_storage::save_as(destination.document(), &bundle).unwrap();
    let mut restored = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let track = restored.track_id(0).unwrap();
    let device = restored.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert_eq!(restored.rack_state(device).unwrap(), rack);
    assert_eq!(restored.rack_effect_id(device, 0, 1), None);
    assert_eq!(restored.rack_effect_id(device, 0, 2), None);
    assert!(
        !crate::playback::Playback::default()
            .hosted_plan(&restored)
            .unwrap()
            .is_active()
    );
    ndms_engine::Renderer::prepare(restored.document(), 48_000)
        .unwrap()
        .render(64, 64)
        .unwrap();
    restored
        .apply(
            restored.stamp(),
            &[Command::EditRack {
                rack: device,
                edit: RackEdit::ActivateHostedEffect {
                    chain: 0,
                    slot: 1,
                    plugin_id: plugin,
                },
            }],
        )
        .unwrap();
    let new_child = restored.rack_effect_id(device, 0, 1).unwrap();
    assert_ne!(new_child, source_child);
    let effect = restored
        .hosted_rack_effect(track, device, new_child, plugin)
        .unwrap();
    assert_eq!(effect.state.as_ref(), &[0xff, 0, 0x41]);
}

#[test]
fn browser_hosted_instrument_and_drum_rack_presets_restore_unapproved_children() {
    use ndms_session::{PluginId, RackHostedAddress};

    let root = tempfile::tempdir().unwrap();
    for kind in [RackKind::Instrument, RackKind::Drum] {
        let mut rack = example_rack(kind);
        let plugin_child = |plugin: PluginId, bytes: &[u8]| Child {
            plugin_id: plugin.to_string(),
            payload: Payload::Bytes(bytes.to_vec()),
            preview: b"/synthetic/source-only.vst".to_vec(),
            ..Child::default()
        };
        let instrument = PluginId::Vst2(42);
        let effect = PluginId::Vst3([0x5a; 16]);
        rack.chains.push(Chain {
            name: "Hosted branch".into(),
            instrument: plugin_child(instrument, &[0xff, 0, 1]),
            effects: vec![plugin_child(effect, &[0xfe, 0, 2])],
            trigger: 60,
            ..Chain::default()
        });
        rack.mappings.push(MacroMapping {
            chain: 1,
            device: 0,
            ..rack.mappings[0]
        });
        let direct = RackHostedAddress {
            drum: None,
            chain: 1,
            slot: None,
        };
        let mut leaves = vec![
            (direct, instrument, &[0xff, 0, 1][..]),
            (
                RackHostedAddress {
                    slot: Some(0),
                    ..direct
                },
                effect,
                &[0xfe, 0, 2][..],
            ),
        ];
        if let Payload::Rack(nested) = &mut rack.chains[0].instrument.payload {
            let au = PluginId::AuInstrument {
                subtype: *b"test",
                manufacturer: *b"ndms",
            };
            nested.chains[0].sampler = None;
            nested.chains[0].instrument = plugin_child(au, &[0xfd, 0, 3]);
            nested.chains[0].effects.push(plugin_child(effect, &[]));
            let pad = RackHostedAddress {
                drum: Some(0),
                chain: 0,
                slot: None,
            };
            leaves.extend([
                (pad, au, &[0xfd, 0, 3][..]),
                (
                    RackHostedAddress {
                        slot: Some(1),
                        ..pad
                    },
                    effect,
                    &[][..],
                ),
            ]);
        }
        let mut source = fixture(&rack, Value::Null);
        let activate = |rack, address: RackHostedAddress, plugin_id| {
            let edit = RackEdit::ActivateHostedChild {
                chain: address.chain,
                slot: address.slot,
                plugin_id,
            };
            match address.drum {
                Some(outer_chain) => Command::EditNestedDrumRack {
                    rack,
                    outer_chain,
                    edit,
                },
                None => Command::EditRack { rack, edit },
            }
        };
        let track = source.track_id(0).unwrap();
        let old_rack = source.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let commands: Vec<_> = leaves
            .iter()
            .map(|&(address, plugin, _)| activate(old_rack, address, plugin))
            .collect();
        source.apply(source.stamp(), &commands).unwrap();
        let old_ids: Vec<_> = leaves
            .iter()
            .map(|&(address, _, _)| source.rack_hosted_id(old_rack, address).unwrap())
            .collect();
        let before_capture = source.stamp();
        let original = source.rack_state(old_rack).unwrap();
        let preset = save_through_browser(
            &mut source,
            DeviceKind::Instrument,
            &root.path().join("preferences.json"),
        );
        assert_eq!(source.stamp(), before_capture);
        assert_eq!(source.rack_state(old_rack).unwrap(), original);

        let mut destination = fixture(&example_rack(kind), Value::Null);
        let target = if kind == RackKind::Instrument {
            PresetTarget::NewTrack
        } else {
            PresetTarget::InPlace {
                track: destination.track_id(0).unwrap(),
                index: 0,
            }
        };
        let original_song = destination.document().manifest().clone();
        let before = destination.stamp();
        destination
            .apply(before, &[preset.device_command(target).unwrap()])
            .unwrap();
        assert_eq!(destination.stamp().revision, before.revision + 1);
        let track_index = usize::from(kind == RackKind::Instrument);
        let track = destination.track_id(track_index).unwrap();
        let restored = destination
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        assert_ne!(restored, old_rack);
        for &(address, _, _) in &leaves {
            assert_eq!(destination.rack_hosted_id(restored, address), None);
        }
        destination.undo(destination.stamp()).unwrap();
        assert_eq!(destination.document().manifest(), &original_song);
        destination.redo(destination.stamp()).unwrap();

        let bundle = root.path().join(format!("{kind:?}.nota"));
        ndms_storage::save_as(destination.document(), &bundle).unwrap();
        let mut reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = reopened.track_id(track_index).unwrap();
        let restored = reopened
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let readback = reopened.rack_state(restored).unwrap();
        assert_eq!(readback.mappings, original.mappings);
        assert_eq!(readback.macro_names, original.macro_names);
        assert_eq!(readback.macro_values, original.macro_values);
        for &(address, plugin, bytes) in &leaves {
            assert_eq!(reopened.rack_hosted_id(restored, address), None);
            let child = address.child(&readback).unwrap();
            assert_eq!(child.plugin_id, plugin.to_string());
            assert_eq!(child.payload.bytes(), Some(bytes));
            assert!(child.preview.is_empty());
            if address.slot.is_some() {
                assert!(child.bypassed);
            }
        }
        assert!(
            !crate::playback::Playback::default()
                .hosted_plan(&reopened)
                .unwrap()
                .is_active()
        );
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        ndms_engine::Renderer::prepare_with_loading_hosted_sources(
            reopened.document(),
            48_000,
            Vec::new(),
            &Default::default(),
            ndms_engine::StreamingPolicy::Memory,
        )
        .unwrap()
        .render(64, 64)
        .unwrap();

        let commands: Vec<_> = leaves
            .iter()
            .map(|&(address, plugin, _)| activate(restored, address, plugin))
            .collect();
        reopened.apply(reopened.stamp(), &commands).unwrap();
        let fresh_ids: Vec<_> = leaves
            .iter()
            .map(|&(address, _, _)| reopened.rack_hosted_id(restored, address).unwrap())
            .collect();
        assert_eq!(
            fresh_ids
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            leaves.len()
        );
        assert!(old_ids.iter().all(|id| !fresh_ids.contains(id)));
        reopened
            .apply(
                reopened.stamp(),
                &[Command::EditRack {
                    rack: restored,
                    edit: RackEdit::MoveChain { chain: 0, index: 1 },
                }],
            )
            .unwrap();
        for (&(address, plugin, bytes), id) in leaves.iter().zip(fresh_ids) {
            let position = reopened
                .hosted_rack_child(track, restored, id, plugin)
                .unwrap();
            let moved = match address.drum {
                Some(_) => RackHostedAddress {
                    drum: Some(1),
                    ..address
                },
                None => RackHostedAddress {
                    chain: 0,
                    ..address
                },
            };
            assert_eq!(position.address, moved);
            assert_eq!(position.state.as_ref(), bytes);
            assert_eq!(reopened.rack_hosted_id(restored, moved), Some(id));
        }
    }
}

#[test]
fn browser_hosted_rack_presets_reject_untrusted_devices_and_state() {
    let root = tempfile::tempdir().unwrap();
    let mut destination = fixture(&example_rack(RackKind::Audio), Value::Null);
    let track = destination.track_id(0).unwrap();
    let stamp = destination.stamp();
    let manifest = destination.document().manifest().clone();
    let hosted = Child {
        plugin_id: "vst2:0000002a".into(),
        ..Child::default()
    };
    for (kind, is_instrument, child) in [
        (
            RackKind::Audio,
            false,
            Child {
                plugin_id: "/synthetic/untrusted.vst3".into(),
                ..hosted.clone()
            },
        ),
        (
            RackKind::Audio,
            false,
            Child {
                plugin_id: "au:aumu:test:ndms".into(),
                ..hosted.clone()
            },
        ),
        (
            RackKind::Audio,
            false,
            Child {
                payload: Payload::Bytes(vec![0; 32 * 1024 + 1]),
                ..hosted.clone()
            },
        ),
        (
            RackKind::Audio,
            false,
            // Nota also keeps a Custom device that never had a script (PresetService.cs:66-70, 100).
            Child {
                kind: 28,
                payload: Payload::Bytes(b"damaged".to_vec()),
                ..Child::default()
            },
        ),
        (
            RackKind::Instrument,
            false,
            Child {
                plugin_id: "au:aumu:test:ndms".into(),
                ..hosted.clone()
            },
        ),
        (
            RackKind::Instrument,
            true,
            Child {
                plugin_id: "au:aufx:lpas:appl".into(),
                ..hosted.clone()
            },
        ),
        (
            RackKind::Drum,
            true,
            Child {
                payload: Payload::Bytes(vec![0; 32 * 1024 + 1]),
                ..hosted
            },
        ),
        (
            RackKind::Drum,
            false,
            // Nota also keeps a Custom device that never had a script (PresetService.cs:66-70, 100).
            Child {
                kind: 28,
                payload: Payload::Bytes(b"damaged".to_vec()),
                ..Child::default()
            },
        ),
    ] {
        let mut rack = example_rack(kind);
        let branch = &mut rack.chains[0];
        let branch = if kind == RackKind::Instrument {
            let Payload::Rack(nested) = &mut branch.instrument.payload else {
                unreachable!()
            };
            &mut nested.chains[0]
        } else {
            branch
        };
        if is_instrument {
            branch.instrument = child;
            branch.sampler = None;
        } else {
            branch.effects.push(child);
        }
        let (device_kind, builtin_kind, target) = if kind == RackKind::Audio {
            (DeviceKind::Audio, 5, PresetTarget::Append(track))
        } else {
            (
                DeviceKind::Instrument,
                if kind == RackKind::Drum { 4 } else { 3 },
                PresetTarget::NewTrack,
            )
        };
        let source = fixture(&rack, Value::Null);
        assert!(
            preset::capture_rack(&source, source.track_id(0).unwrap(), device_kind, 0).is_err()
        );

        let forged = Preset {
            identity: Arc::new(()),
            file_id: Default::default(),
            file: Default::default(),
            trash_position: None,
            name: "Untrusted fixture".into(),
            family: if kind == RackKind::Audio {
                Family::Audio
            } else {
                Family::Instrument
            },
            kind: builtin_kind,
            params: Vec::new(),
            kept: Vec::new(),
            partial: false,
            compared: 0,
            aurora: None,
            twin: None,
            grain: None,
            sampler: None,
            plugin: None,
            nota_plugins: Default::default(),
            effect_state: None,
            mosaic: None,
            custom: None,
            rack: Some(PortableRack(Arc::new(RackPreset {
                state: rack.encode().unwrap(),
                samples: Vec::new(),
                grain_samples: Vec::new(),
                custom_sources: BTreeMap::new(),
                bypassed: false,
            }))),
        };
        let path = root.path().join("browser.json");
        let mut preferences = Preferences::load(&path).unwrap();
        preferences.presets.push(forged);
        preferences.save(&path).unwrap();
        let preset = Preferences::load(&path).unwrap().presets.pop().unwrap();
        let command = preset.device_command(target).unwrap();
        assert!(destination.apply(stamp, &[command]).is_err());
        assert_eq!(destination.stamp(), stamp);
        assert_eq!(destination.document().manifest(), &manifest);
        assert!(!destination.can_undo());
    }
}

#[test]
fn browser_custom_rack_presets_restore_nested_sources_and_reject_dependencies_atomically() {
    use ndms_custom::{ProgramDigest, SavedState};

    const TEXT: &str =
        "export default device({params:{gain:percent(25)},process(l,r){return [l*gain,r*gain];}});";
    let source = format!("{TEXT}\n// nota:automation-slots 123");
    let program = ndms_custom::inspect_bytes(
        &ndms_custom::compiler::compile_with_slots(TEXT, &[123]).unwrap(),
    )
    .unwrap();
    let digest = ProgramDigest::from_bytes(program.source_fingerprint).to_string();
    let file = format!("custom/{digest}.js");
    let state = |samples| {
        SavedState::from_parts(
            program.source_fingerprint,
            vec![(program.parameters[0].id, 0.625)],
            samples,
        )
        .unwrap()
        .to_bytes()
    };
    let mut rack = example_rack(RackKind::Instrument);
    let Payload::Rack(nested) = &mut rack.chains[0].instrument.payload else {
        unreachable!();
    };
    nested.chains[0].effects.push(Child {
        kind: 28,
        params: vec![0.625],
        payload: Payload::Bytes(state(None)),
        ..Child::default()
    });
    let missing = fixture(&rack, Value::Null);
    // Nota saves a rack without looking for its scripts (PresetService.cs:66-70, 100). The preset
    // marks the script as missing, so the device stays off wherever it lands.
    let waiting = preset::capture_rack(
        &missing,
        missing.track_id(0).unwrap(),
        DeviceKind::Instrument,
        0,
    )
    .unwrap();
    assert_eq!(
        waiting.custom_sources,
        BTreeMap::from([(digest.clone(), String::new())])
    );
    assert!(!waiting.is_complete(DeviceKind::Instrument, 3));
    let doc = missing
        .document()
        .with_custom_source(&digest, &source)
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["scripting"] = json!({
        "items": [],
        "devices": [{"fingerprint": digest, "file": file}],
    });
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let root = tempfile::tempdir().unwrap();
    let preset = save_through_browser(
        &mut session,
        DeviceKind::Instrument,
        &root.path().join("browser.json"),
    );
    assert!(preset.mcp_publication().is_none());
    let mut destination = ProjectSession::new(ProjectDocument::new());
    let stamp = destination.stamp();
    let before = destination.document().manifest().clone();
    let portable = preset.rack.as_ref().unwrap().0.as_ref().clone();
    let apply = |session: &mut ProjectSession, portable: RackPreset| {
        let mut browser = PresetState {
            apply: Some(PendingApply {
                stamp: session.stamp(),
                commands: vec![Command::ApplyRackPreset {
                    target: PresetTarget::NewTrack,
                    kind: DeviceKind::Instrument,
                    builtin_kind: 3,
                    preset: Arc::new(portable),
                }],
                usage: None,
            }),
            ..Default::default()
        };
        browser.pump(session, &mut Vec::new())
    };
    let mut missing = portable.clone();
    missing.custom_sources.clear();
    let mut mismatched = portable.clone();
    mismatched.custom_sources.insert(
        digest.clone(),
        "export default device({process(l,r){return [l,r];}});".into(),
    );
    let mut extra = portable.clone();
    extra
        .custom_sources
        .insert("/synthetic/unreferenced.js".into(), source.clone());
    let mut unportable = portable.clone();
    let Payload::Rack(nested) = &mut rack.chains[0].instrument.payload else {
        unreachable!();
    };
    nested.chains[0].effects[1].payload = Payload::Bytes(state(Some([[1; 32]; 8])));
    unportable.state = rack.encode().unwrap();
    for input in [missing, mismatched, extra, unportable] {
        assert!(apply(&mut destination, input).is_err());
        assert_eq!(destination.stamp(), stamp);
        assert_eq!(destination.document().manifest(), &before);
        assert!(!destination.can_undo());
        assert!(
            destination
                .document()
                .read_custom_source(&digest)
                .unwrap()
                .is_none()
        );
    }

    let collision = ProjectDocument::new()
        .with_script_sidecar(&file, b"existing source")
        .unwrap();
    let mut collision = ProjectSession::new(collision);
    assert!(apply(&mut collision, portable.clone()).is_err());
    assert!(!collision.can_undo());
    assert_eq!(
        collision
            .document()
            .read_custom_source(&digest)
            .unwrap()
            .as_deref(),
        Some("existing source")
    );

    assert_eq!(apply(&mut destination, portable), Ok((true, false)));
    let path = root.path().join("nested.nota");
    ndms_storage::save_as(destination.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let id = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let restored = reopened.rack_state(id).unwrap();
    let restored = &restored.chains[0].instrument.payload.rack().unwrap().chains[0].effects[1];
    assert!(restored.bypassed);
    assert_eq!(restored.payload.bytes().unwrap(), &state(None));
    assert_eq!(restored.params, vec![0.625]);
    assert_eq!(
        reopened
            .document()
            .read_custom_source(&digest)
            .unwrap()
            .as_deref(),
        Some(source.as_str())
    );
}

#[test]
fn browser_custom_rack_preset_settings_reject_invalid_sources_without_replacement() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("browser.json");
    let preset = json!({
        "name": "Custom rack fixture",
        "family": "Audio",
        "kind": 5,
        "params": [],
        "rack": {"state":"", "samples":[], "bypassed":false, "custom_sources":null}
    });
    let settings = json!({"presets":[preset]}).to_string();
    let digest = "a".repeat(64);
    let source = "x".repeat(SOURCE_LIMIT);
    let valid = settings.replace(
        "\"custom_sources\":null",
        &format!(r#""custom_sources":{{"{digest}":"{source}"}}"#),
    );
    std::fs::write(&path, valid).unwrap();
    let mut preferences = Preferences::load(&path).unwrap();
    let preset = preferences.presets.pop().unwrap();
    assert_eq!(preset.rack.unwrap().0.custom_sources[&digest], source);

    for (map, error) in [
        (
            format!(
                r#"{{"{digest}":"first","\u0061{}":"second"}}"#,
                &digest[1..]
            ),
            "Duplicate rack Custom source fingerprint",
        ),
        (
            format!(r#"{{"{}":"source"}}"#, digest.to_uppercase()),
            "Invalid rack Custom source fingerprint",
        ),
        (
            format!(r#"{{"{digest}":"{source}x"}}"#),
            "Invalid or oversized rack Custom source",
        ),
    ] {
        let invalid = settings.replace(
            "\"custom_sources\":null",
            &format!("\"custom_sources\":{map}"),
        );
        std::fs::write(&path, &invalid).unwrap();
        let error_message = Preferences::load(&path)
            .err()
            .expect("invalid Browser settings");
        assert!(error_message.contains(error), "{error_message}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }
}

#[test]
fn browser_custom_rack_preset_source_entries_share_one_budget() {
    let first = "a".repeat(64);
    let second = "b".repeat(64);
    let json = format!(r#"{{"{first}":"one","{second}":"two"}}"#);
    let mut input = serde_json::Deserializer::from_str(&json);
    assert_eq!(
        (&mut input)
            .deserialize_map(CustomSources(134))
            .unwrap()
            .len(),
        2
    );
    let mut input = serde_json::Deserializer::from_str(&json);
    let error = (&mut input)
        .deserialize_map(CustomSources(133))
        .unwrap_err();
    assert!(error.to_string().contains(RACK_SIZE_ERROR));
}

#[test]
fn f1659_browser_confirms_rack_replacement_and_restores_exact_bytes() {
    use egui::{Context, Event, RawInput, Rect, accesskit};

    const SOURCE: &str =
        "export default device({params:{gain:percent(25)},process(l,r){return [l*gain,r*gain];}});";
    let program =
        ndms_custom::inspect_bytes(&ndms_custom::compiler::compile(SOURCE).unwrap()).unwrap();
    let fingerprint =
        ndms_custom::ProgramDigest::from_bytes(program.source_fingerprint).to_string();
    let saved = ndms_custom::SavedState::from_parts(
        program.source_fingerprint,
        vec![(program.parameters[0].id, 0.375)],
        None,
    )
    .unwrap();
    let hosted = Child {
        plugin_id: ndms_session::PluginId::Vst2(42).to_string(),
        payload: Payload::Bytes(vec![0xff, 0, 1]),
        preview: b"old preview".to_vec(),
        bypassed: true,
        ..Child::default()
    };
    let custom = Child {
        kind: 28,
        bypassed: false,
        payload: Payload::Bytes(saved.to_bytes()),
        ..Child::default()
    };
    let mut old = example_rack(RackKind::Audio);
    old.chains[0]
        .effects
        .extend([hosted.clone(), custom.clone()]);
    let fixture = fixture(&old, Value::Null);
    let base = fixture
        .document()
        .with_custom_source(&fingerprint, SOURCE)
        .unwrap();
    let mut old_manifest = base.manifest().clone();
    old_manifest["scripting"] = json!({"items": [], "devices": [{
        "fingerprint": fingerprint, "file": format!("custom/{fingerprint}.js")
    }]});
    let old_ref = old_manifest["tracks"][0]["devices"][0]["state"]
        .as_str()
        .unwrap()
        .to_owned();
    let alternate = json!({
        "type": 0, "name": "Other track", "devices": [{"builtinKind": 5, "state": old_ref}]
    });
    old_manifest["tracks"]
        .as_array_mut()
        .unwrap()
        .push(alternate);
    old_manifest["tracks"][0]["name"] = json!("Pinned\nLead\u{202e}");
    old_manifest["tracks"][0]["devices"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"builtinKind": 0}));
    let old_bytes = std::fs::read(base.resolve_bundle_file(&old_ref).unwrap()).unwrap();
    let mut session = ProjectSession::new(base.with_manifest(old_manifest.clone()).unwrap());
    let mut incoming = old.clone();
    incoming.chains[0].name = "Reviewed chain".into();
    incoming.chains[0].effects[1].bypassed = false;
    incoming.chains[0].effects[1].payload = Payload::Bytes(vec![0xfe, 0, 2]);
    incoming.chains[0].effects[2].bypassed = false;
    let reviewed = Preset {
        identity: Arc::new(()),
        file_id: Default::default(),
        file: Default::default(),
        trash_position: None,
        name: "Reviewed rack".into(),
        family: Family::Audio,
        kind: 5,
        params: vec![],
        kept: Vec::new(),
        partial: false,
        compared: 0,
        aurora: None,
        twin: None,
        grain: None,
        sampler: None,
        plugin: None,
        nota_plugins: Default::default(),
        effect_state: None,
        mosaic: None,
        custom: None,
        rack: Some(PortableRack(Arc::new(RackPreset {
            state: incoming.encode().unwrap(),
            samples: vec![],
            grain_samples: Vec::new(),
            custom_sources: BTreeMap::from([(fingerprint, SOURCE.into())]),
            bypassed: false,
        }))),
    };
    let folder = tempfile::tempdir().unwrap();
    let mut prefs = Preferences::load(&folder.path().join("browser.json")).unwrap();
    prefs.presets.push(reviewed);
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    let other_track = session.track_id(1).unwrap();
    let other_rack = session
        .device_id(other_track, DeviceKind::Audio, 0)
        .unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[prefs.presets[0]
                    .device_command(PresetTarget::InPlace { track, index: 1 })
                    .unwrap()]
            )
            .is_err()
    );
    let mut browser = PresetState {
        target: Some(rack),
        query: "Reviewed rack".into(),
        active: Some(0),
        ..Default::default()
    };
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |browser: &mut PresetState,
                 session: &ProjectSession,
                 prefs: &Preferences,
                 selected: TrackId,
                 events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(370., 600.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut rows = crate::browser::audition::rows::Rows::new(None);
                    let stored = (&prefs.presets[..], &prefs.preset_trash[..]);
                    let target = crate::browser::BrowserTarget {
                        session,
                        selected_track: Some(selected),
                        plugins: &[],
                        plugin_visibility: &Default::default(),
                        master_selected: false,
                        blocked: false,
                    };
                    browser.show(ui, &target, stored, false, &mut rows, |_| {});
                });
            },
        )
    };
    let click = |label: &str,
                 browser: &mut PresetState,
                 session: &ProjectSession,
                 prefs: &Preferences,
                 selected| {
        let target = frame(browser, session, prefs, selected, vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.label() == Some(label) && node.supports_action(accesskit::Action::Click))
                    .then_some(id)
            })
            .unwrap_or_else(|| panic!("Missing enabled button {label}"));
        frame(
            browser,
            session,
            prefs,
            selected,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                target,
                action: accesskit::Action::Click,
                data: None,
            })],
        );
    };
    click("Apply preset", &mut browser, &session, &prefs, track);
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((false, false))
    );
    click("Cancel", &mut browser, &session, &prefs, track);
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((false, false))
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    assert_eq!(session.document().manifest(), &old_manifest);

    click("Apply preset", &mut browser, &session, &prefs, track);
    // Replacing the library row while the modal is open cannot change the reviewed payload.
    Arc::make_mut(&mut prefs.presets[0].rack.as_mut().unwrap().0).state = old.encode().unwrap();
    let modal = frame(&mut browser, &session, &prefs, other_track, vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    assert_eq!(browser.target, Some(other_rack));
    for label in ["Track 1 · Audio Effect Rack at position 2", "Pinned�Lead�"] {
        assert!(
            modal
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label) || node.value() == Some(label)),
            "Missing pinned destination label {label}",
        );
    }
    click(
        "Replace rack contents",
        &mut browser,
        &session,
        &prefs,
        other_track,
    );
    assert_eq!(
        browser.pump(&mut session, &mut prefs.presets),
        Ok((true, false))
    );
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(rack));
    assert_eq!(session.rack_state(other_rack).unwrap(), old);
    assert_eq!(session.rack_effect_id(rack, 0, 1), None);
    incoming.chains[0].effects[1].bypassed = true;
    incoming.chains[0].effects[1].preview.clear();
    incoming.chains[0].effects[2].bypassed = true;
    assert_eq!(session.rack_state(rack).unwrap(), incoming);
    let after = session.document().manifest().clone();
    let saved_path = folder.path().join("reviewed.nota");
    ndms_storage::save_as(session.document(), &saved_path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&saved_path).unwrap());
    let restored = reopened
        .device_id(reopened.track_id(0).unwrap(), DeviceKind::Audio, 1)
        .unwrap();
    let restored_state = reopened.rack_state(restored).unwrap();
    assert_eq!(restored_state, incoming);
    let mut approvals = crate::custom_devices::Approvals::default();
    let pending = approvals.reviews(&reopened);
    let target = pending
        .pending
        .iter()
        .find(|target| {
            target
                .location
                .track_card()
                .is_some_and(|card| card.id == restored)
        })
        .unwrap();
    let saved = crate::custom_devices::Review::read(&reopened, target.location).unwrap();
    assert_eq!(saved.source, SOURCE);
    assert!(saved.validation.is_ok());
    let render = |state: &RackState| {
        use ndms_effects::{PrepareSpec, ProcessContext, Processor};
        let mut rack = ndms_racks::AudioRack::prepare(
            state,
            PrepareSpec {
                sample_rate: 48_000,
                max_block: 64,
            },
        )
        .unwrap();
        let mut frames = [[0.625, -0.375]; 64];
        rack.process(
            &mut frames,
            ProcessContext {
                start_frame: 0,
                beat: 0.,
                bpm: 120.,
                playing: true,
                beats_per_bar: 4.,
                sidechain: None,
            },
        );
        frames
    };
    let mut dry = restored_state.clone();
    dry.chains[0].effects.truncate(1);
    let output = render(&restored_state);
    assert!(output[0][0] > 0.);
    assert_eq!(output, render(&dry));

    check_copied_custom_approval(reopened, restored, SOURCE, &program.parameters[0]);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &old_manifest);
    assert_eq!(
        std::fs::read(session.document().resolve_bundle_file(&old_ref).unwrap()).unwrap(),
        old_bytes
    );
    assert_eq!(session.rack_state(rack).unwrap(), old);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    assert_eq!(session.rack_state(rack).unwrap(), incoming);
    assert_eq!(session.rack_effect_id(rack, 0, 1), None);

    browser.target = Some(rack);
    click("Apply preset", &mut browser, &session, &prefs, track);
    session.undo(session.stamp()).unwrap();
    click(
        "Replace rack contents",
        &mut browser,
        &session,
        &prefs,
        track,
    );
    assert!(browser.pump(&mut session, &mut prefs.presets).is_err());
    assert_eq!(session.document().manifest(), &old_manifest);
    assert!(session.can_redo());
}

fn check_copied_custom_approval(
    mut flat: ProjectSession,
    restored: ndms_session::DeviceId,
    source: &str,
    parameter: &ndms_custom::Parameter,
) {
    use crate::custom_devices::{Action, Approvals, Device, Review};
    use ndms_session::{DeviceClipboardDestination, DeviceClipboardSource};
    let mut approvals = Approvals::default();
    // Keep the rack's macros and chain mix. Only the copy on the track can be approved.
    let flat_track = flat.track_id(0).unwrap();
    let snapshot = flat
        .snapshot_device(DeviceClipboardSource::Rack {
            rack: restored,
            outer_chain: None,
            chain: 0,
            kind: DeviceKind::Audio,
            slot: 2,
        })
        .unwrap();
    flat.apply(
        flat.stamp(),
        &[Command::PasteDeviceClipboard {
            snapshot,
            destination: DeviceClipboardDestination::Track {
                track: flat_track,
                index: 2,
            },
        }],
    )
    .unwrap();
    let custom = Device {
        track: flat_track,
        stage: DeviceKind::Audio,
        id: flat.device_id(flat_track, DeviceKind::Audio, 2).unwrap(),
    };
    assert_eq!(
        flat.document().manifest()["tracks"][0]["devices"][2]["bypassed"],
        true
    );
    flat.apply(
        flat.stamp(),
        &[Command::SetDeviceBypass {
            device: custom.id,
            bypassed: false,
        }],
    )
    .unwrap();
    let needs_approval = |approvals: &Approvals| {
        approvals
            .plan(&flat)
            .unwrap()
            .has_unapproved_track_device(0, &flat.document().manifest()["tracks"][0])
    };
    let review = Review::read(&flat, custom).unwrap();
    assert_eq!(review.source, source);
    assert_eq!(review.normalized(parameter), 0.375);
    assert!(needs_approval(&approvals));
    approvals
        .apply(
            &flat,
            Action::Approve {
                stamp: flat.stamp(),
                review,
            },
        )
        .unwrap();
    assert!(!needs_approval(&approvals));
    approvals
        .apply(
            &flat,
            Action::Revoke {
                stamp: flat.stamp(),
                device: custom.into(),
            },
        )
        .unwrap();
    assert!(needs_approval(&approvals));
    assert!(flat.rack_state(restored).unwrap().chains[0].effects[2].bypassed);
}

#[test]
fn f1659_review_accepts_unbypassed_effects_and_refuses_unknown_destinations() {
    let replacement = RackPreset {
        state: example_rack(RackKind::Audio).encode().unwrap(),
        samples: vec![],
        grain_samples: Vec::new(),
        custom_sources: BTreeMap::new(),
        bypassed: false,
    };
    let plugin = ndms_session::PluginId::Vst2(42);
    let mut dormant = example_rack(RackKind::Audio);
    dormant.chains[0].effects.push(Child {
        plugin_id: plugin.to_string(),
        bypassed: true,
        ..Child::default()
    });
    let preview = |session: &ProjectSession| {
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        session.preview_rack_replacement(session.stamp(), rack, DeviceKind::Audio, 5, &replacement)
    };
    assert!(preview(&fixture(&dormant, Value::Null)).is_ok());

    let mut active = dormant.clone();
    active.chains[0].effects[1].bypassed = false;
    let mut unsupported = dormant.clone();
    unsupported.chains[0].effects[0].kind = 999;
    let mut unsupported_instrument = dormant.clone();
    unsupported_instrument.chains[0].instrument.kind = 999;
    let mut opaque = dormant.clone();
    opaque.chains[0].effects[0].payload = Payload::Bytes(b"unknown native data".to_vec());
    let mut unsupported_host = dormant.clone();
    unsupported_host.chains[0].effects[1].plugin_id = "unknown-host".into();
    let mut invalid_custom = dormant.clone();
    invalid_custom.chains[0].effects[1] = Child {
        kind: 28,
        bypassed: true,
        payload: Payload::Bytes(vec![0xff, 0, 1]),
        ..Child::default()
    };
    assert!(preview(&fixture(&active, Value::Null)).is_ok());
    for existing in [
        unsupported,
        unsupported_instrument,
        opaque,
        unsupported_host,
        invalid_custom,
    ] {
        let destination = fixture(&existing, Value::Null);
        assert!(preview(&destination).is_err());
        assert!(!destination.can_undo());
    }
}

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[test]
fn f1659_review_retires_approval_even_for_identical_bypassed_state() {
    use crate::devices_editor::RackHostedRequest;
    use ndms_plugins::{BinaryFormat, StagedBinary};
    use ndms_session::{PluginId, RackHostedAddress};

    let root = tempfile::tempdir().unwrap();
    let path = root
        .path()
        .join(if cfg!(windows) { "Test.dll" } else { "Test.so" });
    std::fs::write(&path, b"synthetic identity only").unwrap();
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let plugin = PluginId::Vst2(42);
    let mut original = example_rack(RackKind::Audio);
    original.chains[0].effects.push(Child {
        plugin_id: plugin.to_string(),
        bypassed: true,
        payload: Payload::Bytes(vec![0xff, 0, 0x42]),
        ..Child::default()
    });
    let mut document = fixture(&original, Value::Null).document().clone();
    let binding = json!({"Kind":23, "TrackIndex":0, "DeviceIndex":0, "ParamIndex":0, "Sub":1});
    document.edit_midi_map().unwrap().push(binding.clone());
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let activate = || Command::EditRack {
        rack,
        edit: RackEdit::ActivateHostedEffect {
            chain: 0,
            slot: 1,
            plugin_id: plugin,
        },
    };
    session.apply(session.stamp(), &[activate()]).unwrap();
    let mut playback = crate::playback::Playback::default();
    let request = RackHostedRequest {
        stamp: session.stamp(),
        track,
        rack,
        rack_slot: Some(0),
        address: RackHostedAddress {
            drum: None,
            chain: 0,
            slot: Some(1),
        },
        plugin,
        enabled: true,
    };
    playback
        .set_rack_hosted(&session, request, Some(binary.clone()))
        .unwrap();
    let old_id = session.rack_effect_id(rack, 0, 1).unwrap();
    assert!(playback.hosted_plan(&session).unwrap().is_active());
    session
        .apply(
            session.stamp(),
            &[Command::EditRack {
                rack,
                edit: RackEdit::SetChildBypass {
                    chain: 0,
                    kind: DeviceKind::Audio,
                    slot: 1,
                    bypassed: true,
                },
            }],
        )
        .unwrap();
    let preset = save_through_browser(
        &mut session,
        DeviceKind::Audio,
        &root.path().join("browser.json"),
    );
    let stamp = session.stamp();
    let preview = session
        .preview_rack_replacement(stamp, rack, DeviceKind::Audio, 5, &preset.rack.unwrap().0)
        .unwrap();
    assert!(
        playback
            .rack_hosted_approvals(&session)
            .contains_key(&old_id)
    );
    session.commit_preview(preview).unwrap();
    assert_eq!(session.stamp().revision, stamp.revision + 1);
    assert_eq!(session.rack_state(rack).unwrap(), original);
    assert!(session.document().midi_map_rows().is_empty());
    assert_eq!(session.rack_effect_id(rack, 0, 1), None);
    assert!(playback.rack_hosted_approvals(&session).is_empty());
    assert!(
        playback
            .set_rack_hosted(&session, request, Some(binary.clone()))
            .is_err()
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rack_effect_id(rack, 0, 1), Some(old_id));
    assert_eq!(session.document().midi_map_rows(), [binding]);
    session.redo(session.stamp()).unwrap();
    assert!(session.document().midi_map_rows().is_empty());
    assert_eq!(session.rack_effect_id(rack, 0, 1), None);
    session.apply(session.stamp(), &[activate()]).unwrap();
    let id = session.rack_effect_id(rack, 0, 1).unwrap();
    assert_ne!(old_id, id);
    assert!(!playback.hosted_plan(&session).unwrap().is_active());
    let fresh = RackHostedRequest {
        stamp: session.stamp(),
        ..request
    };
    assert!(playback.set_rack_hosted(&session, fresh, None).is_err());
    playback
        .set_rack_hosted(&session, fresh, Some(binary))
        .unwrap();
    assert!(playback.hosted_plan(&session).unwrap().is_active());
    assert_eq!(
        session
            .hosted_rack_effect(track, rack, id, plugin)
            .unwrap()
            .state
            .as_ref(),
        &[0xff, 0, 0x42]
    );
}

#[test]
fn f1659_review_replaces_only_owned_chain_mappings_through_save() {
    use ndms_session::{PluginId, RackHostedAddress};

    let root = tempfile::tempdir().unwrap();
    let plugin = PluginId::Vst2(42);
    for (kind, stage, code, host) in [
        (RackKind::Audio, DeviceKind::Audio, 5, 0),
        (RackKind::Instrument, DeviceKind::Instrument, 3, -1),
        (RackKind::Drum, DeviceKind::Instrument, 4, -1),
    ] {
        let mut old = example_rack(kind);
        let branch = match &mut old.chains[0].instrument.payload {
            Payload::Rack(pads) => &mut pads.chains[0],
            _ => &mut old.chains[0],
        };
        branch.effects.push(Child {
            plugin_id: plugin.to_string(),
            payload: Payload::Bytes(vec![0, 255, 4]),
            ..Child::default()
        });
        let old_bytes = old.encode().unwrap();
        let mut document = fixture(&old, Value::Null).document().clone();
        let binding = |target: i32, track: i32, rack: i32| {
            json!({
                "Kind":target, "TrackIndex":track,"DeviceIndex":rack,"ParamIndex":0,
                "Sub":1, "Number":31, "ScopeTrackIndex":0, "Future":"preserved"
            })
        };
        let mut keep = vec![
            binding(11, 0, host),
            binding(13, 0, 1),
            binding(12, 1, host),
            binding(23, 0, 1),
            binding(28, 0, 0),
            binding(100, 0, host),
        ];
        let mut discard = vec![
            binding(12, 0, host),
            binding(13, 0, host),
            binding(14, 0, host),
            binding(23, 0, host),
        ];
        if host == -1 {
            discard.push(binding(24, 0, host));
        }
        let nested = [binding(27, 0, 0), binding(29, 0, 0)];
        if kind == RackKind::Instrument {
            discard.extend(nested);
        } else {
            keep.extend(nested);
        }
        let all = [keep.clone(), discard].concat();
        *document.edit_midi_map().unwrap() = all.clone();
        let source = root.path().join(format!("old-{kind:?}.nota"));
        let mut session = ProjectSession::new(ndms_storage::save_as(&document, &source).unwrap());
        let track = session.track_id(0).unwrap();
        let rack = session.device_id(track, stage, 0).unwrap();
        let address = RackHostedAddress {
            drum: (kind == RackKind::Instrument).then_some(0),
            chain: 0,
            slot: Some(1),
        };
        let edit = RackEdit::ActivateHostedChild {
            chain: 0,
            slot: Some(1),
            plugin_id: plugin,
        };
        let activate = if let Some(outer_chain) = address.drum {
            Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            }
        } else {
            Command::EditRack { rack, edit }
        };
        session.apply(session.stamp(), &[activate]).unwrap();
        let old_id = session.rack_hosted_id(rack, address).unwrap();
        let mut next = preset::capture_rack(&session, track, stage, 0).unwrap();
        let stamp = session.stamp();
        let preview = |preset: &RackPreset| {
            session.preview_rack_replacement(stamp, rack, stage, code, preset)
        };
        let mut broken = next.clone();
        broken.state.truncate(4);
        assert!(preview(&broken).is_err());
        drop(preview(&next).unwrap());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().midi_map_rows(), all);
        assert_eq!(session.rack_hosted_id(rack, address), Some(old_id));
        assert_eq!(session.rack_state(rack).unwrap(), old);
        let mut incoming = RackState::decode(kind, &next.state).unwrap();
        incoming.chains[0].name = "New".into();
        next.state = incoming.encode().unwrap();
        session.commit_preview(preview(&next).unwrap()).unwrap();
        assert_eq!(session.document().midi_map_rows(), keep);
        assert_eq!(session.rack_hosted_id(rack, address), None);
        let copy = root.path().join(format!("replacement-{kind:?}.nota"));
        session
            .mark_saved_as(ndms_storage::save_as(session.document(), &copy).unwrap())
            .unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&copy).unwrap());
        let restored = reopened
            .device_id(reopened.track_id(0).unwrap(), stage, 0)
            .unwrap();
        assert_eq!(reopened.document().midi_map_rows(), keep);
        assert_eq!(reopened.rack_state(restored).unwrap(), incoming);
        assert_eq!(reopened.rack_hosted_id(restored, address), None);
        assert!(address.child(&incoming).unwrap().bypassed);
        session.undo(session.stamp()).unwrap();
        let owner = &session.document().manifest()["tracks"][0];
        let previous = if kind == RackKind::Audio {
            &owner["devices"][0]
        } else {
            &owner["instrument"]
        };
        assert_eq!(session.document().midi_map_rows(), all);
        assert_eq!(session.rack_hosted_id(rack, address), Some(old_id));
        let file = session
            .document()
            .resolve_bundle_file(previous["state"].as_str().unwrap())
            .unwrap();
        assert_eq!(std::fs::read(file).unwrap(), old_bytes);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().midi_map_rows(), keep);
        assert_eq!(session.rack_hosted_id(rack, address), None);
        assert_eq!(session.rack_state(rack).unwrap(), incoming);
    }
}

#[test]
fn f1659_grouped_cards_belong_to_the_old_rack_even_when_plugins_match() {
    let root = tempfile::tempdir().unwrap();
    let plugin = ndms_session::PluginId::Vst2(42).to_string();
    let (document, reference) = ProjectDocument::new().with_plugin_state(&[4, 2]).unwrap();
    let mut session = ProjectSession::new(
        document
            .with_manifest(json!({
                "formatVersion":39, "tracks":[{"type":0,"devices":[
                    {"builtinKind":-1, "pluginId":plugin, "state":reference,
                     "pluginName":"Original", "preset":{"name":"Old"}},
                    {"builtinKind":4}
                ]}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::GroupDeviceCards {
                track,
                midi: (0, 0),
                instrument: false,
                effects: (0, 2),
            }],
        )
        .unwrap();
    let mut preset = preset::capture_rack(&session, track, DeviceKind::Audio, 0).unwrap();
    let mut incoming = RackState::decode(RackKind::Audio, &preset.state).unwrap();
    incoming.chains[0].effects[0].payload = Payload::Bytes(vec![5, 3]);
    preset.state = incoming.encode().unwrap();
    let source = root.path().join("grouped.nota");
    let mut original = ndms_storage::save_as(session.document(), &source).unwrap();
    let old = &original.manifest()["tracks"][0]["devices"][0]["ndmsGroupedCards"];
    assert_eq!(old["devices"][0]["pluginName"], "Original");
    let mut loaded = ProjectSession::new(original.clone());
    let target = |s: &ProjectSession| {
        s.device_id(s.track_id(0).unwrap(), DeviceKind::Audio, 0)
            .unwrap()
    };
    let preview = |s: &ProjectSession| {
        s.preview_rack_replacement(s.stamp(), target(s), DeviceKind::Audio, 5, &preset)
    };
    loaded.commit_preview(preview(&loaded).unwrap()).unwrap();
    let copy = root.path().join("replaced.nota");
    loaded
        .mark_saved_as(ndms_storage::save_as(loaded.document(), &copy).unwrap())
        .unwrap();
    let mut reopened = ProjectSession::new(ProjectDocument::open(&copy).unwrap());
    let rack = target(&reopened);
    reopened
        .apply(reopened.stamp(), &[Command::UngroupDeviceCard { rack }])
        .unwrap();
    let new = &reopened.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(new["pluginId"], plugin);
    assert!(new["preset"].is_null() && new["pluginName"].is_null());
    loaded.undo(loaded.stamp()).unwrap();
    assert_eq!(
        &loaded.document().manifest()["tracks"][0]["devices"][0]["ndmsGroupedCards"],
        old
    );
    loaded.redo(loaded.stamp()).unwrap();
    assert!(loaded.document().manifest()["tracks"][0]["devices"][0]["ndmsGroupedCards"].is_null());

    let mut manifest = original.manifest().clone();
    manifest["tracks"][0]["devices"][0]["ndmsGroupedCards"]["devices"][0]["future"] =
        json!({"extra":true});
    original = original.with_manifest(manifest).unwrap();
    let future = root.path().join("future.nota");
    let document = ndms_storage::save_as(&original, &future).unwrap();
    let unknown = ProjectSession::new(document.clone());
    assert!(preview(&unknown).is_err());
    assert!(!unknown.can_undo());
    assert_eq!(unknown.document().manifest(), document.manifest());
    let mut missing = document.manifest().clone();
    missing["tracks"][0]["devices"][0]
        .as_object_mut()
        .unwrap()
        .remove("ndmsGroupedCards");
    let invalid = document.with_manifest(missing).unwrap();
    assert!(matches!(
        ndms_storage::save_as(&invalid, &root.path().join("discard.nota")),
        Err(ndms_storage::SaveError::Metadata(_))
    ));
    assert_eq!(
        ProjectDocument::open(&future).unwrap().manifest(),
        document.manifest()
    );
}
