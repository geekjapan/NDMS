// SPDX-License-Identifier: AGPL-3.0-only
// Presets on a rack chain follow Nota ea4778c2: RackCard.Chains.cs and PresetService.cs:166-184.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::sync::Arc;

use ndms_custom::SavedState;
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Chain, Child, Payload, RackKind, RackState, grouping::DRUM_BASE};
use ndms_session::{
    Command, DeviceId, DeviceKind, PreparedFactoryMosaicPreset, ProjectSession, RackEdit,
    preset::{CustomPreset, GrainSource, RackPreset, capture_rack},
};
use serde_json::{Value, json};

const GAIN: &str =
    "export default device({params:{gain:percent(0)},process(l,r){return [l*gain,r*gain];}});";
const KIND: DeviceKind = DeviceKind::Instrument;

fn apply(session: &mut ProjectSession, commands: &[Command]) {
    session.apply(session.stamp(), commands).unwrap();
}

fn rack_id(session: &ProjectSession) -> DeviceId {
    let track = session.track_id(0).unwrap();
    session.device_id(track, KIND, 0).unwrap()
}

fn edit(session: &ProjectSession, edit: RackEdit) -> Command {
    let rack = rack_id(session);
    Command::EditRack { rack, edit }
}

fn instrument(session: &ProjectSession) -> &Value {
    &session.document().manifest()["tracks"][0]["instrument"]
}

fn chain(kind: i32) -> Chain {
    Chain {
        instrument: Child {
            kind,
            ..Child::default()
        },
        ..Chain::default()
    }
}

/// An instrument track that plays one note at C2 through this rack.
fn song(kind: i32, rack: &RackState) -> ProjectSession {
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let doc = doc
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{"type":1, "instrument":{"kind":kind,"state":state},"midiClips":[{
                "startBeat":0,"lengthBeats":2,"active":true,
                "notes":[{"pitch":36,"start":0,"length":1,"velocity":0.8}]
            }]}]
        }))
        .unwrap();
    ProjectSession::new(doc)
}

fn play(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, 48_000).unwrap();
    renderer.render(16_384, 128).unwrap().frames
}

fn loud(frames: &[[f32; 2]]) -> bool {
    frames.iter().flatten().any(|x| x.abs() > 1e-4)
}

fn mosaic(step: f32) -> PreparedFactoryMosaicPreset {
    let frames = (0..4_800)
        .map(|i| [((i % 96) as f32 - 48.0) * step; 2])
        .collect();
    let audio = Audio {
        sample_rate: 48_000,
        frames,
    };
    let asset = PreparedAudio::stage(Arc::new(audio), 1).unwrap();
    let program = "mosaic 1\nname Synthetic\nfile bundleSample:0\ngroup\nzone f=0 root=36\n";
    PreparedFactoryMosaicPreset::from_import(program.into(), vec![asset], vec![]).unwrap()
}

/// A kit with a Mosaic pad and a Grain pad, both on the note of the song, and a script.
fn kit() -> (RackPreset, Vec<[f32; 2]>) {
    let mut drum = RackState::empty(RackKind::Drum);
    for kind in [17, 10] {
        drum.chains.push(Chain {
            trigger: 36,
            ..chain(kind)
        });
    }
    let mut session = song(4, &drum);
    let commands = [
        RackEdit::LoadMosaicPreset {
            chain: 0,
            preset: mosaic(0.004),
        },
        RackEdit::LoadGrainSource {
            chain: 1,
            source: GrainSource::Bits,
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 28,
        },
    ]
    .map(|change| edit(&session, change));
    apply(&mut session, &commands);
    let track = session.track_id(0).unwrap();
    let sound = play(session.document());
    assert!(loud(&sound));
    (capture_rack(&session, track, KIND, 0).unwrap(), sound)
}

fn load(session: &ProjectSession, chain: usize, preset: &RackPreset) -> Command {
    let preset = Arc::new(preset.clone());
    edit(session, RackEdit::LoadDrumRackPreset { chain, preset })
}

#[test]
fn a_drum_rack_preset_brings_its_pads_samples_and_silent_scripts_to_one_chain() {
    let (preset, sound) = kit();
    // The song already has a Mosaic chain, so the samples of the kit get later slots.
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains = vec![chain(17), chain(10)];
    root.chains[0].mute = true;
    let mut session = song(3, &root);
    let own = RackEdit::LoadMosaicPreset {
        chain: 0,
        preset: mosaic(0.001),
    };
    let grain = RackEdit::LoadGrainSource {
        chain: 1,
        source: GrainSource::Sub,
    };
    let commands = [own, grain].map(|change| edit(&session, change));
    apply(&mut session, &commands);
    let before = session.document().manifest().clone();
    let first = session.rack_state(rack_id(&session)).unwrap().chains[0].clone();

    let command = load(&session, 1, &preset);
    apply(&mut session, &[command]);
    let state = session.rack_state(rack_id(&session)).unwrap();
    assert_eq!(state.chains[0], first);
    let nested = state.chains[1].instrument.payload.rack().unwrap();
    let kinds: Vec<_> = nested.chains.iter().map(|c| c.instrument.kind).collect();
    assert_eq!((nested.kind, kinds), (RackKind::Drum, vec![17, 10]));
    // The kit plays as it did on its own, and its script waits for the user.
    assert!(play(session.document()) == sound);
    let script = &nested.chains[0].effects[0];
    assert!(script.kind == 28 && script.bypassed);
    // The replaced Grain sound leaves with its sample.
    let row = instrument(&session);
    assert_eq!(row["mosaicSamples"].as_array().unwrap().len(), 2);
    let grains = row["rackGrainSamples"].as_array().unwrap();
    assert_eq!(grains.len(), 1);
    let address = (&grains[0]["deviceIndex"], &grains[0]["chain"]);
    assert_eq!(address, (&json!(DRUM_BASE - 1), &json!(1)));

    let after = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), after);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chain.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    assert!(play(&ProjectDocument::open(&path).unwrap()) == sound);
}

#[test]
fn a_kit_replaces_a_kit_and_other_racks_stay_out_of_a_chain() {
    let (preset, sound) = kit();
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains = vec![chain(0)];
    let mut session = song(3, &root);
    let command = load(&session, 0, &preset);
    apply(&mut session, &[command]);
    let placed = session.rack_state(rack_id(&session)).unwrap();
    let layout = session.custom_rack_layout(rack_id(&session));
    let command = load(&session, 0, &preset);
    apply(&mut session, &[command]);
    // The same kit again is a new device, so an approval of the old script does not reach it.
    assert_ne!(session.custom_rack_layout(rack_id(&session)), layout);
    assert!(play(session.document()) == sound);
    let grains = instrument(&session)["rackGrainSamples"].as_array().unwrap();
    assert_eq!(grains.len(), 1);
    let again = session.rack_state(rack_id(&session)).unwrap();
    assert_eq!(again.chains.len(), placed.chains.len());

    // A file without rack contents leaves an empty Drum Rack (PresetService.cs:174-178).
    let command = load(&session, 0, &RackPreset::macros([Some(0.5); 8]));
    apply(&mut session, &[command]);
    let state = session.rack_state(rack_id(&session)).unwrap();
    let nested = state.chains[0].instrument.payload.rack().unwrap();
    assert_eq!(*nested, RackState::empty(RackKind::Drum));
    assert!(instrument(&session)["rackGrainSamples"].is_null());

    let before = session.document().manifest().clone();
    let command = load(&session, 5, &preset);
    assert!(session.apply(session.stamp(), &[command]).is_err());
    assert_eq!(*session.document().manifest(), before);
    // A Drum Rack holds no other rack, inside or outside of a chain.
    let nested = Command::EditNestedDrumRack {
        rack: rack_id(&session),
        outer_chain: 0,
        edit: RackEdit::LoadDrumRackPreset {
            chain: 0,
            preset: Arc::new(preset.clone()),
        },
    };
    assert!(session.apply(session.stamp(), &[nested]).is_err());
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains = vec![chain(0)];
    let mut pads = song(4, &drum);
    let command = load(&pads, 0, &preset);
    assert!(pads.apply(pads.stamp(), &[command]).is_err());
}

/// A Custom effect preset whose script mutes the sound.
fn script() -> CustomPreset {
    let mut author = ProjectSession::new(ProjectDocument::new());
    apply(&mut author, &[Command::CreateInstrumentTrack { kind: 0 }]);
    let track = author.track_id(0).unwrap();
    let insert = Command::InsertCustomDevice {
        track: Some(track),
        kind: DeviceKind::Audio,
        index: 0,
        source: GAIN.into(),
        samples: vec![],
    };
    apply(&mut author, &[insert]);
    CustomPreset::capture(&author, track, DeviceKind::Audio, 0).unwrap()
}

#[test]
fn a_custom_effect_preset_joins_a_chain_and_waits_for_approval() {
    let preset = script();
    let mut pads = RackState::empty(RackKind::Drum);
    pads.chains = vec![Chain {
        trigger: 36,
        ..chain(0)
    }];
    let mut layers = RackState::empty(RackKind::Instrument);
    layers.chains = vec![chain(4)];
    layers.chains[0].instrument.payload = Payload::Rack(Box::new(pads.clone()));
    for (kind, root, outer_chain) in [(4, &pads, None), (3, &layers, Some(0)), (3, &layers, None)] {
        let mut session = song(kind, root);
        let dry = play(session.document());
        assert!(loud(&dry));
        let before = session.document().manifest().clone();
        let rack = rack_id(&session);
        let change = RackEdit::AddCustomPreset {
            chain: 0,
            preset: Arc::new(preset.clone()),
        };
        let command = match outer_chain {
            Some(outer_chain) => Command::EditNestedDrumRack {
                rack,
                outer_chain,
                edit: change,
            },
            None => Command::EditRack { rack, edit: change },
        };
        apply(&mut session, &[command]);
        let state = session.rack_state(rack).unwrap();
        let target = match outer_chain {
            Some(outer) => state.chains[outer].instrument.payload.rack().unwrap(),
            None => &state,
        };
        let child = target.chains[0].effects.last().unwrap();
        assert_eq!((child.kind, child.bypassed), (28, false));
        let saved = child.payload.bytes().unwrap();
        assert_eq!(saved, preset.state);
        let digest = *SavedState::from_bytes(saved).unwrap().source_fingerprint();
        let digest = ndms_custom::ProgramDigest::from_bytes(digest).to_string();
        let source = session.document().read_custom_source(&digest).unwrap();
        assert_eq!(source.as_ref(), preset.scripts.get(&digest));
        // The script would mute the chain. It does not run before the user approves it.
        assert!(play(session.document()) == dry);
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), before);
    }
}

#[test]
fn a_custom_effect_preset_without_its_script_waits_in_the_chain() {
    let mut preset = script();
    preset.scripts.clear();
    let mut layers = RackState::empty(RackKind::Instrument);
    layers.chains = vec![chain(0)];
    let mut session = song(3, &layers);
    let dry = play(session.document());
    let add = |preset: &CustomPreset, chain| RackEdit::AddCustomPreset {
        chain,
        preset: Arc::new(preset.clone()),
    };
    let command = edit(&session, add(&preset, 0));
    apply(&mut session, &[command]);
    assert!(play(session.document()) == dry);
    assert!(session.document().manifest()["scripting"]["devices"].is_null());
    let before = session.document().manifest().clone();
    // A chain takes only the scripts of audio effects.
    let source = "export default device({kind:'midi',onNote(n){send(n);}});";
    let mut other = ProjectSession::new(ProjectDocument::new());
    apply(&mut other, &[Command::CreateInstrumentTrack { kind: 0 }]);
    let track = other.track_id(0).unwrap();
    let insert = Command::InsertCustomDevice {
        track: Some(track),
        kind: DeviceKind::Midi,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    apply(&mut other, &[insert]);
    let midi = CustomPreset::capture(&other, track, DeviceKind::Midi, 0).unwrap();
    let broken = CustomPreset {
        state: vec![1],
        ..CustomPreset::default()
    };
    for change in [add(&midi, 0), add(&broken, 0), add(&preset, 3)] {
        let command = edit(&session, change);
        assert!(session.apply(session.stamp(), &[command]).is_err());
        assert_eq!(*session.document().manifest(), before);
    }
}
