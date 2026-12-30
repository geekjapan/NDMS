// SPDX-License-Identifier: AGPL-3.0-only
// Expected results follow Nota PresetService.cs at ea4778c2: Capture (26-134),
// ApplyInPlace (771-868) and ApplyBandText (746-753).

use std::sync::Arc;

use ndms_custom::{ProgramDigest, SavedState};
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{
    Command, DeviceKind, PreparedFactoryMosaicPreset, ProjectSession, RhythmEdit,
    RhythmMacroDestination, TrackId,
    preset::{self, CustomPreset, MosaicPreset, PresetPatch, PresetTarget, factory_catalog},
};
use serde_json::{Value, json};

fn annotations(text: &[(usize, &str, &str)]) -> Vec<u8> {
    let mut bytes = b"NEQ1".to_vec();
    for band in 0..8 {
        let (_, label, note) = text
            .iter()
            .copied()
            .find(|(at, ..)| *at == band)
            .unwrap_or((band, "", ""));
        for text in [label, note] {
            bytes.extend_from_slice(&(text.len() as u16).to_le_bytes());
            bytes.extend_from_slice(text.as_bytes());
        }
    }
    bytes
}

fn effect(kind: u32, state: Option<&[u8]>) -> (ProjectSession, TrackId) {
    let mut document = ProjectDocument::new();
    let mut device = json!({"builtinKind": kind, "name": "Synthetic"});
    if let Some(state) = state {
        let (next, reference) = document.with_plugin_state(state).unwrap();
        document = next;
        device["state"] = json!(reference);
    }
    let session = ProjectSession::new(
        document
            .with_manifest(
                json!({"formatVersion": 39, "tracks": [{"type": 0, "devices": [device]}]}),
            )
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn instrument(kind: u32) -> (ProjectSession, TrackId) {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(session.stamp(), &[Command::CreateInstrumentTrack { kind }])
        .unwrap();
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn node(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["devices"][0]
}

fn state(session: &ProjectSession, node: &Value) -> Option<Vec<u8>> {
    let reference = node["state"].as_str()?;
    let path = session.document().resolve_bundle_file(reference).unwrap();
    Some(std::fs::read(path).unwrap())
}

#[test]
fn labelled_eqs_stateful_fusion_and_rhythm_can_be_captured() {
    let text = annotations(&[(1, "Mud", "Cut here\n二行目"), (7, "", "Only a note")]);
    for (kind, bytes) in [(0, text.as_slice()), (13, &text), (29, b"fusion state")] {
        let (session, track) = effect(kind, Some(bytes));
        let (builtin, values) = preset::capture(&session, track, DeviceKind::Audio, 0).unwrap();
        assert_eq!(builtin, kind as i32);
        assert!(!values.is_empty());
    }
    let (session, track) = instrument(12);
    let (builtin, values) = preset::capture(&session, track, DeviceKind::Instrument, 0).unwrap();
    assert_eq!((builtin, values.len()), (12, 95));
}

#[test]
fn a_preset_without_band_text_clears_every_label_in_one_undo_step() {
    let text = annotations(&[(0, "Low", ""), (3, "", "Watch this")]);
    for kind in [0, 13] {
        let (mut session, track) = effect(kind, Some(&text));
        let factory = factory_catalog()
            .iter()
            .find(|p| p.kind == DeviceKind::Audio && p.builtin_kind == kind as i32)
            .unwrap();
        let before = session.document().manifest().clone();
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: factory.patch(true).unwrap(),
                    tag: None,
                }],
            )
            .unwrap();
        assert!(node(&session)["state"].is_null(), "{}", factory.id);
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
        assert_eq!(state(&session, node(&session)).as_deref(), Some(&text[..]));
        session.redo(session.stamp()).unwrap();
        assert!(node(&session)["state"].is_null());
    }
}

#[test]
fn rhythm_presets_keep_sample_regions_that_they_do_not_name() {
    let (mut session, track) = instrument(12);
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let names: Vec<_> = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 12)
        .unwrap()
        .parameters
        .iter()
        .map(|parameter| parameter.id)
        .collect();
    let at = |id: &str| names.iter().position(|name| *name == id).unwrap();
    let edits: Vec<_> = [
        ("v2_start", 0.25),
        ("v2_length", 0.5),
        ("v2_reverse", 1.0),
        ("v2_tune", 0.9),
    ]
    .into_iter()
    .map(|(id, value)| Command::SetDeviceParameter {
        device,
        index: at(id),
        value,
    })
    .collect();
    session.apply(session.stamp(), &edits).unwrap();
    // A sound-only document, as in ApplyInPlace lines 826-833.
    let named = [("v0_tune".to_owned(), 0.7)].into_iter().collect();
    let patch = preset::PresetPatch::factory(DeviceKind::Instrument, 12, &named, true).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch,
                tag: None,
            }],
        )
        .unwrap();
    let node = &session.document().manifest()["tracks"][0]["instrument"];
    let values = ndms_instruments::read_parameter_values(session.document(), node).unwrap();
    assert_eq!(
        ["v0_tune", "v2_start", "v2_length", "v2_reverse", "v2_tune"].map(|id| values[at(id)]),
        [0.7, 0.25, 0.5, 1.0, 0.35]
    );
}

fn raw(values: &[f32]) -> Vec<f64> {
    values.iter().copied().map(f64::from).collect()
}

fn install(session: &mut ProjectSession, target: PresetTarget, patch: &PresetPatch) {
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target,
                patch: patch.clone(),
                tag: None,
            }],
        )
        .unwrap();
}

fn install_master(session: &mut ProjectSession, patch: &PresetPatch) {
    session
        .apply(
            session.stamp(),
            &[Command::AppendMasterBuiltinEffect {
                kind: patch.builtin_kind,
                preset: Some((patch.clone(), ("synthetic".into(), "Synthetic".into()))),
            }],
        )
        .unwrap();
}

#[test]
fn effect_state_round_trips_onto_new_and_existing_devices() {
    let text = annotations(&[(1, "Mud", "Cut here\n二行目"), (7, "", "Only a note")]);
    let other = annotations(&[(4, "Gone", "Replaced")]);
    for (kind, saved, old, restored, added) in [
        (0, &text[..], &other[..], &text[..], Some(&text[..])),
        (13, &text, &other, &text, Some(&text)),
        // Nota's Fusion takes a restored state without looking at it (Device.h:92-93). The song
        // keeps its own bytes, and a new device gets none.
        (29, b"fusion state", b"older", b"older", None),
    ] {
        let (source, track) = effect(kind, Some(saved));
        let (builtin, mut values) = preset::capture(&source, track, DeviceKind::Audio, 0).unwrap();
        if kind == 29 {
            values[0] = 0.25;
        }
        let captured = preset::capture_effect_state(&source, track, 0).unwrap();
        assert_eq!(&captured[..], saved);
        let patch = PresetPatch::from_values(DeviceKind::Audio, builtin, &raw(&values))
            .unwrap()
            .with_effect_state(captured)
            .unwrap();
        // Labels are user text, so the JSON form of a patch leaves them out.
        assert!(!serde_json::to_string(&patch).unwrap().contains("Mud"));

        let (mut session, track) = effect(kind, Some(old));
        install(
            &mut session,
            PresetTarget::InPlace { track, index: 0 },
            &patch,
        );
        assert_eq!(state_of(&session, 0).as_deref(), Some(restored));
        session.undo(session.stamp()).unwrap();
        assert_eq!(state_of(&session, 0).as_deref(), Some(old));
        session.redo(session.stamp()).unwrap();
        assert_eq!(state_of(&session, 0).as_deref(), Some(restored));
        install(&mut session, PresetTarget::Append(track), &patch);
        assert_eq!(state_of(&session, 1).as_deref(), added);
        install_master(&mut session, &patch);
        let master = &session.document().manifest()["master"]["devices"][0];
        assert_eq!(state(&session, master).as_deref(), added);
        let captured = preset::capture_effect_state(&session, TrackId::MASTER, 0).unwrap();
        assert_eq!(&captured[..], added.unwrap_or_default());
        let blank = patch.clone().with_effect_state([].into()).unwrap();
        let target = PresetTarget::InPlace {
            track: TrackId::MASTER,
            index: 0,
        };
        install(&mut session, target, &blank);
        let master = &session.document().manifest()["master"]["devices"][0];
        assert!(master["state"].is_null());
        install(&mut session, target, &patch);
        let master = &session.document().manifest()["master"]["devices"][0];
        assert_eq!(state(&session, master).as_deref(), added);
        ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    }
    let blank = annotations(&[]);
    let (session, track) = effect(0, Some(&blank));
    assert!(
        preset::capture_effect_state(&session, track, 0)
            .unwrap()
            .is_empty()
    );
}

fn state_of(session: &ProjectSession, index: usize) -> Option<Vec<u8>> {
    let node = &session.document().manifest()["tracks"][0]["devices"][index];
    state(session, node)
}

#[test]
fn a_named_rhythm_macro_moves_its_targets_even_from_the_same_value() {
    let (mut session, track) = instrument(12);
    let edit = |edit| Command::EditRhythm { track, edit };
    session
        .apply(
            session.stamp(),
            &[
                edit(RhythmEdit::MapMacro {
                    index: 0,
                    target: RhythmMacroDestination::Parameter { index: 0 },
                    minimum: 0.2,
                    maximum: 0.8,
                }),
                edit(RhythmEdit::SetMacro {
                    index: 0,
                    value: Some(0.75),
                    name: None,
                }),
                edit(RhythmEdit::SetParameters {
                    values: vec![(0, 0.3)],
                }),
            ],
        )
        .unwrap();
    let (builtin, values) = preset::capture(&session, track, DeviceKind::Instrument, 0).unwrap();
    // Native pluginParamSet writes in index order, so the macro wins over parameter 0.
    let patch = PresetPatch::from_values(DeviceKind::Instrument, builtin, &raw(&values)).unwrap();
    install(
        &mut session,
        PresetTarget::InPlace { track, index: 0 },
        &patch,
    );
    let moved = session.rhythm_state(track).unwrap().parameters[0];
    assert!((moved - 0.65).abs() < 1e-6, "{moved}");
}

#[test]
fn a_mosaic_preset_carries_its_program_and_samples() {
    let (mut source, track) = instrument(17);
    let tone = |step: f32| {
        PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48_000,
                frames: (0..480)
                    .map(|i| [((i % 96) as f32 - 48.0) * step; 2])
                    .collect(),
            }),
            1,
        )
        .unwrap()
    };
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:1\nfile bundleSample:0\nfile bundleSample:1\ngroup\nzone f=0 root=60\nzone f=1 root=72\nzone f=2 root=84\n";
    source
        .apply(
            source.stamp(),
            &[Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset: PreparedFactoryMosaicPreset::from_import(
                    program.into(),
                    vec![tone(0.001), tone(0.004)],
                    vec![],
                )
                .unwrap(),
            }],
        )
        .unwrap();
    let captured = MosaicPreset::capture(&source, track).unwrap().unwrap();
    let files: Vec<_> = captured
        .program
        .lines()
        .filter(|line| line.starts_with("file "))
        .collect();
    assert_eq!(
        files,
        [
            "file bundleSample:0",
            "file bundleSample:1",
            "file bundleSample:0"
        ]
    );
    assert_eq!(captured.samples.len(), 2);
    let (builtin, values) = preset::capture(&source, track, DeviceKind::Instrument, 0).unwrap();
    let patch = PresetPatch::from_values(DeviceKind::Instrument, builtin, &raw(&values)).unwrap();
    let loaded = patch
        .clone()
        .with_mosaic(Arc::new(captured.clone()))
        .unwrap();

    let (mut session, track) = instrument(17);
    assert_eq!(MosaicPreset::capture(&session, track).unwrap(), None);
    install(
        &mut session,
        PresetTarget::InPlace { track, index: 0 },
        &loaded,
    );
    assert_eq!(
        MosaicPreset::capture(&session, track).unwrap().as_ref(),
        Some(&captured)
    );
    // A preset without a program keeps the loaded one, as LoadMosaicProgram does.
    let mut patch = patch;
    patch.values[0] = Some(0.125);
    install(
        &mut session,
        PresetTarget::InPlace { track, index: 0 },
        &patch,
    );
    assert_eq!(
        MosaicPreset::capture(&session, track).unwrap().as_ref(),
        Some(&captured)
    );
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(MosaicPreset::capture(&session, track).unwrap(), None);
    install(&mut session, PresetTarget::NewTrack, &loaded);
    let added = session.track_id(1).unwrap();
    assert_eq!(
        MosaicPreset::capture(&session, added).unwrap(),
        Some(captured)
    );
}

fn wav() -> Vec<u8> {
    let mut wav = b"RIFF".to_vec();
    wav.extend(52_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([3, 0, 1, 0]);
    wav.extend(8_000_u32.to_le_bytes());
    wav.extend(32_000_u32.to_le_bytes());
    wav.extend([4, 0, 32, 0]);
    wav.extend(b"data");
    wav.extend(16_u32.to_le_bytes());
    for value in [0.0_f32, 0.25, -0.25, 0.0] {
        wav.extend(value.to_le_bytes());
    }
    wav
}

#[test]
fn custom_presets_restore_values_scripts_and_samples_without_approving_them() {
    let audio =
        "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});";
    let midi = "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});";
    let synth = "const a=sample(); export default device({kind:'instrument',params:{level:percent(50)},voice:{process(){return [level,level];}}});";
    for (kind, source, samples) in [
        (DeviceKind::Audio, audio, vec![]),
        (DeviceKind::Midi, midi, vec![]),
        (DeviceKind::Instrument, synth, vec![(0, wav())]),
    ] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        if kind != DeviceKind::Instrument {
            session
                .apply(
                    session.stamp(),
                    &[Command::CreateInstrumentTrack { kind: 0 }],
                )
                .unwrap();
        }
        let insert = Command::InsertCustomDevice {
            track: session.track_id(0),
            kind,
            index: 0,
            source: source.into(),
            samples: samples.clone(),
        };
        session.apply(session.stamp(), &[insert]).unwrap();
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, kind, 0).unwrap();
        let blank = session.document().manifest().clone();
        let parameter = CustomPreset::capture(&session, track, kind, 0).unwrap();
        let id = SavedState::from_bytes(&parameter.state).unwrap().values()[0].0;
        session
            .apply(
                session.stamp(),
                &[Command::SetCustomDeviceParameter {
                    device,
                    parameter_id: id,
                    normalized: 0.25,
                }],
            )
            .unwrap();
        let captured = CustomPreset::capture(&session, track, kind, 0).unwrap();
        let state = SavedState::from_bytes(&captured.state).unwrap();
        assert_eq!(state.values(), [(id, 0.25)]);
        let digest = ProgramDigest::from_bytes(*state.source_fingerprint()).to_string();
        // Nota keeps the automation slots behind the source (CustomDeviceService.cs:156).
        let text = captured.scripts[&digest]
            .split("\n// nota:automation-slots ")
            .next();
        assert_eq!(text, Some(source));
        assert_eq!(captured.samples.len(), samples.len());
        for (name, bytes) in &captured.samples {
            assert_eq!(
                (name, bytes),
                (&ProgramDigest::of(&wav()).to_string(), &wav())
            );
        }

        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), blank);
        let apply = |target, preset: &CustomPreset| Command::ApplyCustomPreset {
            target,
            kind,
            preset: Arc::new(preset.clone()),
        };
        let before = session.stamp();
        session
            .apply(
                before,
                &[apply(PresetTarget::InPlace { track, index: 0 }, &captured)],
            )
            .unwrap();
        assert_eq!(
            CustomPreset::capture(&session, track, kind, 0).unwrap(),
            captured
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), blank);
        session.redo(session.stamp()).unwrap();

        let mut fresh = ProjectSession::new(ProjectDocument::new());
        fresh
            .apply(fresh.stamp(), &[Command::CreateInstrumentTrack { kind: 0 }])
            .unwrap();
        let target = if kind == DeviceKind::Instrument {
            PresetTarget::NewTrack
        } else {
            PresetTarget::Append(fresh.track_id(0).unwrap())
        };
        let mut damaged = captured.clone();
        damaged
            .samples
            .values_mut()
            .for_each(|wav| wav.truncate(20));
        let mut unscripted = captured.clone();
        unscripted.scripts.clear();
        // Nota places a device without its script, and it waits (PresetService.cs:886-905).
        let stamp = fresh.stamp();
        fresh.apply(stamp, &[apply(target, &unscripted)]).unwrap();
        assert!(fresh.document().manifest()["scripting"]["devices"].is_null());
        let track = fresh.track_id(usize::from(kind == DeviceKind::Instrument));
        assert_eq!(
            CustomPreset::capture(&fresh, track.unwrap(), kind, 0).unwrap(),
            unscripted
        );
        fresh.undo(fresh.stamp()).unwrap();
        fresh
            .apply(fresh.stamp(), &[apply(target, &damaged)])
            .unwrap();
        let track = fresh
            .track_id(usize::from(kind == DeviceKind::Instrument))
            .unwrap();
        let restored = CustomPreset::capture(&fresh, track, kind, 0).unwrap();
        assert_eq!(
            (&restored.state, &restored.scripts),
            (&captured.state, &captured.scripts)
        );
        assert!(restored.samples.is_empty());
        let row = match kind {
            DeviceKind::Audio => &fresh.document().manifest()["tracks"][0]["devices"][0],
            DeviceKind::Midi => &fresh.document().manifest()["tracks"][0]["midiEffects"][0],
            DeviceKind::Instrument => &fresh.document().manifest()["tracks"][1]["instrument"],
        };
        assert!(row["ndmsCustomProgram"].is_null(), "{row}");
    }
}

#[test]
fn every_factory_effect_preset_sets_exactly_the_values_it_names() {
    let mut checked = 0;
    for line in include_str!("../src/device/preset/factory.jsonl").lines() {
        if line.starts_with('#') {
            continue;
        }
        let row: Value = serde_json::from_str(line).unwrap();
        if row["kind"] != "audio" {
            continue;
        }
        let kind = row["builtinKind"].as_u64().unwrap() as u32;
        let id = row["id"].as_str().unwrap();
        let (mut session, track) = effect(kind, None);
        let patch = factory_catalog()
            .iter()
            .find(|preset| preset.id == id)
            .unwrap()
            .patch(true)
            .unwrap();
        let target = PresetTarget::InPlace { track, index: 0 };
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target,
                    patch,
                    tag: None,
                }],
            )
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        let parameters = ndms_effects::builtin_parameters(kind).unwrap();
        // A Strata preset is saved from its knobs, not through this capture.
        let values = if kind == 15 {
            let stored = &node(&session)["params"];
            let read = |(index, parameter): (usize, &ndms_effects::ParameterInfo)| {
                stored[index]
                    .as_f64()
                    .map_or(parameter.default, |value| value as f32)
            };
            parameters.iter().enumerate().map(read).collect()
        } else {
            preset::capture(&session, track, DeviceKind::Audio, 0)
                .unwrap()
                .1
        };
        for (name, value) in row["namedParams"].as_object().unwrap() {
            let index = parameters
                .iter()
                .position(|parameter| parameter.name == *name)
                .unwrap_or_else(|| panic!("{id}: no parameter {name}"));
            let (minimum, maximum) = (parameters[index].minimum, parameters[index].maximum);
            // The device setter limits the few values outside its range, as in Nota.
            let expected = (value.as_f64().unwrap() as f32).clamp(minimum, maximum);
            assert_eq!(values[index], expected, "{id}: {name}");
        }
        checked += 1;
    }
    assert!(checked > 600, "{checked}");
}

#[test]
fn a_song_keeps_the_state_that_no_built_in_reads() {
    // Every audio effect except the two that keep recorded audio, and every MIDI effect.
    let audio = (0..31).filter(|kind| {
        ndms_effects::builtin_is_supported(*kind)
            && !matches!(ndms_effects::builtin_id(*kind), Some("strata" | "chamber"))
    });
    for kind in audio {
        let (mut session, track) = effect(kind, Some(b"kept bytes"));
        let kept = |session: &ProjectSession| state_of(session, 0);
        ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();

        let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let index = ndms_effects::builtin_parameters(kind)
            .unwrap()
            .iter()
            .position(|info| info.minimum < info.maximum)
            .unwrap();
        let info = ndms_effects::builtin_parameters(kind).unwrap()[index];
        let value = f64::from(if info.default == info.maximum {
            info.minimum
        } else {
            info.maximum
        });
        session
            .apply(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                }],
            )
            .unwrap();
        assert_eq!(
            kept(&session).as_deref(),
            Some(&b"kept bytes"[..]),
            "{kind}"
        );
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("kept.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        assert_eq!(
            kept(&reopened).as_deref(),
            Some(&b"kept bytes"[..]),
            "{kind}"
        );
        ndms_engine::Renderer::prepare(reopened.document(), 48_000).unwrap();
    }
}

#[test]
fn a_song_keeps_the_state_that_no_midi_effect_reads() {
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(b"kept bytes")
        .unwrap();
    let rows: Vec<_> = ndms_midi_effects::MidiEffectKind::ALL
        .iter()
        .enumerate()
        .map(|(kind, _)| json!({"kind": kind, "params": [], "state": reference}))
        .collect();
    let document = document
        .with_manifest(json!({"formatVersion": 39, "tracks": [
            {"type": 1, "instrument": {"kind": 0}, "midiEffects": rows}
        ]}))
        .unwrap();
    let session = ProjectSession::new(document);
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("kept.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let effects = reopened.document().manifest()["tracks"][0]["midiEffects"]
        .as_array()
        .unwrap();
    assert_eq!(effects.len(), ndms_midi_effects::MidiEffectKind::ALL.len());
    for effect in effects {
        assert_eq!(
            state(&reopened, effect).as_deref(),
            Some(&b"kept bytes"[..])
        );
    }
    ndms_engine::Renderer::prepare(reopened.document(), 48_000).unwrap();
}
