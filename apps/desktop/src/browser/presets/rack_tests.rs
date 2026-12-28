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
    let mut preferences = Preferences::default();
    assert_eq!(
        browser.pump(session, &mut preferences.presets),
        Ok((false, true))
    );
    preferences.save(preferences_path).unwrap();
    Preferences::load(preferences_path)
        .unwrap()
        .presets
        .remove(0)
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
            apply: Some((before, commands)),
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
        let command = preset.rack_command(target).unwrap();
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
    let preset = save_through_browser(
        &mut session,
        DeviceKind::Instrument,
        &root.path().join("browser.json"),
    );
    drop(session);
    drop(temporary);
    assert!(!source.exists());

    let mut destination = ProjectSession::new(ProjectDocument::new());
    let command = preset.rack_command(PresetTarget::NewTrack).unwrap();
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
