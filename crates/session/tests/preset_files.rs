// SPDX-License-Identifier: AGPL-3.0-only
// The values that a preset file sets, worked out by hand from Nota's PresetService.cs at ea4778c2.

use std::{collections::BTreeMap, sync::Arc};

use ndms_instruments::{mosaic_program_text, with_mosaic_program};
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use ndms_session::{
    Command, DeviceKind, ProjectSession, TrackId,
    preset::{CustomPreset, MosaicPreset, PresetPatch, PresetTarget, RackPreset, capture_rack},
};
use serde_json::Value;

type Named = BTreeMap<String, f32>;

fn named(values: &[(&str, f32)]) -> Named {
    values
        .iter()
        .map(|(name, value)| ((*name).into(), *value))
        .collect()
}

fn read(kind: DeviceKind, builtin: i32, values: &[(&str, f32)], positional: &[f32]) -> Named {
    PresetPatch::from_file(kind, builtin, &named(values), positional)
        .unwrap()
        .named_values()
        .unwrap()
}

fn midi_index(kind: i32, name: &str) -> usize {
    let effect = MidiEffectKind::ALL[kind as usize];
    (0..effect.param_count())
        .find(|&index| effect.param(index).unwrap().name == name)
        .unwrap()
}

#[test]
fn midi_presets_from_before_the_current_controls_keep_their_sound() {
    let midi = |kind, values: &[(&str, f32)]| read(DeviceKind::Midi, kind, values, &[]);
    // ChordLegacySwitches (PresetService.cs:299-310): a voice was off at offset 0.
    let chord = midi(1, &[("Voice 1", 4.), ("Voice 2", 0.), ("Voice 3", -7.)]);
    assert_eq!(
        ["On 1", "On 2", "On 3", "On 4"].map(|name| chord[name]),
        [1., 0., 1., 0.]
    );
    let chord = midi(1, &[("Voice 1", 4.), ("On 1", 0.), ("On 2", 1.)]);
    assert_eq!(["On 1", "On 2"].map(|name| chord[name]), [0., 1.]);
    assert_eq!(
        (midi_index(1, "Voice 1"), midi_index(1, "On 1")),
        (0, 16),
        "the switches follow the voices"
    );
    // LengthLegacy (PresetService.cs:312-326): 1/16, 1/8, 1/8D and 1/4 are Divisions 1, 2, 6 and 3.
    for (rate, division) in [(0., 1.), (1., 2.), (2., 6.), (3., 3.), (0.5, 1.), (1.5, 6.)] {
        let length = midi(3, &[("Rate", rate), ("Key to Len", 0.5)]);
        assert_eq!((length["Division"], length["Key to Len"]), (division, -0.5));
    }
    let length = midi(3, &[("Rate", 2.), ("Division", 4.), ("Key to Len", 0.5)]);
    assert_eq!((length["Division"], length["Key to Len"]), (4., 0.5));
    let length = midi(3, &[("Key to Len", 0.5)]);
    assert_eq!(length["Key to Len"], 0.5);
    // VelocityLegacy (PresetService.cs:328-338): any Random amount was on.
    assert_eq!(midi(4, &[("Random", 12.)])["Random On"], 1.);
    assert_eq!(midi(4, &[("Random", 0.)])["Random On"], 0.);
    assert_eq!(
        midi(4, &[("Random", 12.), ("Random On", 0.)])["Random On"],
        0.
    );
    // PresetService.cs:849-853: without names the device keeps every value.
    for kind in 0..MidiEffectKind::ALL.len() as i32 {
        assert!(midi(kind, &[]).is_empty(), "{kind}");
    }
}

#[test]
fn effect_presets_read_names_first_and_then_positions() {
    let audio = |kind, values: &[(&str, f32)], positional: &[f32]| {
        read(DeviceKind::Audio, kind, values, positional)
    };
    // EffectNamed (PresetService.cs:372-383): "View" was the graph of an older Lens preset.
    assert_eq!(audio(22, &[("View", 1.)], &[])["Graph"], 1.);
    assert_eq!(audio(22, &[("View", 1.), ("Graph", 0.)], &[])["Graph"], 0.);
    // PresetService.cs:403-406: EQ-3 without Range used the Classic law.
    assert_eq!(audio(16, &[("Low", 0.25)], &[])["Range"], 0.);
    assert_eq!(audio(16, &[("Range", 1.)], &[])["Range"], 1.);
    assert_eq!(audio(16, &[], &[0.5; 10])["Range"], 0.);
    assert_eq!(audio(16, &[], &[1.; 11])["Range"], 1.);
    // PresetService.cs:393-398: names win over positions, and other values stay.
    let controls = ndms_effects::builtin_parameters(8).unwrap();
    let first = controls[0].name;
    let value =
        |step: f32| controls[0].minimum + (controls[0].maximum - controls[0].minimum) * step;
    let positional = audio(8, &[], &[value(0.75)]);
    assert_eq!(positional, named(&[(first, value(0.75))]));
    let both = audio(8, &[(first, value(0.25))], &[value(0.75)]);
    assert_eq!(both[first], value(0.25));
    assert!(both.len() > 1, "unnamed values return to their defaults");
    // The device setter clamps, so a value out of range is not an error.
    let clamped = audio(8, &[(first, f32::INFINITY)], &[]);
    assert_eq!(clamped[first], controls[0].maximum);
    // Names that the device does not have leave every default in place.
    let other = audio(8, &[("Not a control", 1.)], &[]);
    assert!(other.iter().all(|(name, value)| {
        controls
            .iter()
            .any(|control| control.name == name && control.default == *value)
    }));
    // PresetService.cs:399-400: a positional Mix preset from before these controls resets them.
    let crossover = audio(27, &[], &[]);
    assert_eq!(
        crossover.keys().map(String::as_str).collect::<Vec<_>>(),
        ["Mute high", "Mute low", "Post", "Pre", "Pre enabled"]
    );
}

#[test]
fn instrument_presets_reset_everything_but_the_regions_of_loaded_samples() {
    let instrument =
        |kind, values: &[(&str, f32)]| read(DeviceKind::Instrument, kind, values, &[1.; 4]);
    for registration in ndms_instruments::REGISTRATIONS {
        let empty = instrument(registration.kind, &[]);
        for parameter in registration.parameters {
            let region = match registration.kind {
                1 => ["start", "end", "loopstart", "loopend"].contains(&parameter.id),
                12 => ["_start", "_length", "_reverse"]
                    .iter()
                    .any(|suffix| parameter.id.ends_with(suffix)),
                _ => false,
            };
            let expected = (parameter.id != "view" && !region).then_some(parameter.default);
            assert_eq!(
                empty.get(parameter.id).copied(),
                expected,
                "{}",
                parameter.id
            );
        }
    }
    // TrySamplerPresetParam (PresetService.cs:422-441).
    let sampler = instrument(1, &[("attack", 0.25), ("release", 0.75), ("start", 0.5)]);
    assert_eq!(
        ["fattack", "frelease", "start"].map(|name| sampler[name]),
        [0.25, 0.75, 0.5]
    );
    let sampler = instrument(1, &[("attack", 0.25), ("fdecay", 0.5)]);
    assert_ne!(sampler["fattack"], 0.25);
    // External MIDI (kind 19) has no controls, and any other number is a Synth (PresetService.cs:479-480).
    let external = PresetPatch::from_file(DeviceKind::Instrument, 19, &Named::new(), &[]).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    install(&mut session, PresetTarget::NewTrack, &external);
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["kind"],
        19
    );
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let command = Command::ApplyDevicePreset {
        target: PresetTarget::InPlace { track, index: 0 },
        patch: external,
        tag: None,
    };
    let _ = session.apply(session.stamp(), &[command]);
    assert_eq!(session.document().manifest(), &before);
}

fn install(session: &mut ProjectSession, target: PresetTarget, patch: &PresetPatch) {
    let command = Command::ApplyDevicePreset {
        target,
        patch: patch.clone(),
        tag: None,
    };
    session.apply(session.stamp(), &[command]).unwrap();
}

fn track() -> (ProjectSession, TrackId) {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let command = Command::CreateInstrumentTrack { kind: 0 };
    session.apply(session.stamp(), &[command]).unwrap();
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn rack(kind: DeviceKind, builtin: i32, target: PresetTarget, preset: &RackPreset) -> Command {
    Command::ApplyRackPreset {
        target,
        kind,
        builtin_kind: builtin,
        preset: Arc::new(preset.clone()),
    }
}

fn chain(instrument: Child, effects: Vec<Child>) -> Chain {
    Chain {
        instrument,
        effects,
        ..Chain::default()
    }
}

#[test]
fn a_rack_preset_without_contents_sets_macros_and_keeps_the_chains() {
    let (mut session, track) = track();
    let values = named(&[("Macro 2", 0.25), ("Macro 8", 4.), ("macro3", 1.)]);
    let preset = RackPreset::from_macros(DeviceKind::Audio, 5, &values).unwrap();
    preset.check(DeviceKind::Audio, 5).unwrap();
    let mut full = RackState::empty(RackKind::Audio);
    full.macro_values[0] = 0.5;
    full.chains = vec![chain(
        Child::default(),
        vec![Child {
            kind: 1,
            ..Child::default()
        }],
    )];
    let full = RackPreset::from_state(
        DeviceKind::Audio,
        5,
        &full.encode().unwrap(),
        &BTreeMap::new(),
        &mut |program| Ok(program.to_owned()),
    )
    .unwrap()
    .0;
    let append = PresetTarget::Append(track);
    session
        .apply(
            session.stamp(),
            &[rack(DeviceKind::Audio, 5, append, &full)],
        )
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[rack(DeviceKind::Audio, 5, append, &preset)],
        )
        .unwrap();
    let state = |session: &ProjectSession, index| {
        let captured = capture_rack(session, track, DeviceKind::Audio, index).unwrap();
        RackState::decode(RackKind::Audio, &captured.state).unwrap()
    };
    let expected = [0., 0.25, 0., 0., 0., 0., 0., 1.];
    let fresh = state(&session, 1);
    assert_eq!((fresh.macro_values, fresh.chains.len()), (expected, 0));
    let place = PresetTarget::InPlace { track, index: 0 };
    session
        .apply(
            session.stamp(),
            &[rack(DeviceKind::Audio, 5, place, &preset)],
        )
        .unwrap();
    let edited = state(&session, 0);
    assert_eq!((edited.macro_values, edited.chains.len()), (expected, 1));
    // MidiRack.cpp:42 and RackCore.h:392-407 name the macros of the other racks.
    let names = |kind, builtin, values: &[(&str, f32)]| {
        let preset = RackPreset::from_macros(kind, builtin, &named(values)).unwrap();
        preset.named_macros(kind, builtin).unwrap()
    };
    assert_eq!(
        names(DeviceKind::Instrument, 3, &[("macro1", 0.5)])["macro1"],
        0.5
    );
    assert_eq!(
        names(DeviceKind::Midi, 6, &[("Macro 1", 0.5)])["Macro 1"],
        0.5
    );
    assert!(names(DeviceKind::Midi, 6, &[]).is_empty());
}

#[test]
fn a_rack_preset_keeps_custom_devices_without_scripts_and_missing_samples() {
    let source = "export default device({params:{gain:percent(50)},process(l,r){return [l,r];}});";
    let (mut author, track) = track();
    let insert = Command::InsertCustomDevice {
        track: Some(track),
        kind: DeviceKind::Audio,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    author.apply(author.stamp(), &[insert]).unwrap();
    let custom = CustomPreset::capture(&author, track, DeviceKind::Audio, 0).unwrap();
    let child = |state: Vec<u8>| Child {
        kind: 28,
        payload: Payload::Bytes(state),
        ..Child::default()
    };
    let program = "mosaic 1\nfile samples:Pack/kick.wav\nzone f=0 klo=0 khi=127\n";
    let mosaic = Child {
        kind: 17,
        payload: Payload::Bytes(with_mosaic_program(None, program).unwrap()),
        ..Child::default()
    };
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains = vec![chain(
        mosaic,
        vec![child(custom.state.clone()), child(Vec::new())],
    )];
    let state = state.encode().unwrap();
    let kind = DeviceKind::Instrument;
    let load = |scripts: &BTreeMap<String, String>| {
        RackPreset::from_state(kind, 3, &state, scripts, &mut |program| {
            Ok(program.to_owned())
        })
        .unwrap()
        .0
    };
    let whole = load(&custom.scripts);
    assert_eq!(whole.custom_sources, custom.scripts);
    let waiting = load(&BTreeMap::new());
    assert_eq!(
        waiting.custom_sources.values().collect::<Vec<_>>(),
        [&String::new()]
    );
    for preset in [&whole, &waiting] {
        preset.check(kind, 3).unwrap();
        assert!(!preset.is_complete(kind, 3));
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[rack(kind, 3, PresetTarget::NewTrack, preset)],
            )
            .unwrap();
        let manifest = session.document().manifest();
        let scripts = manifest["scripting"]["devices"]
            .as_array()
            .map_or(0, Vec::len);
        assert_eq!(scripts, usize::from(std::ptr::eq(preset, &whole)));
        let track = session.track_id(0).unwrap();
        let captured = capture_rack(&session, track, kind, 0).unwrap();
        assert_eq!(&captured, preset);
        let state = RackState::decode(RackKind::Instrument, &captured.state).unwrap();
        let first = &state.chains[0];
        assert!(first.effects.iter().all(|child| child.bypassed));
        assert_eq!(
            mosaic_program_text(first.instrument.payload.bytes()).unwrap(),
            program
        );
    }
}

#[test]
fn a_mosaic_preset_keeps_the_references_of_missing_samples() {
    let program =
        "mosaic 1\nname Pack%20Kick\nfile samples:Pack/kick.wav\nzone f=0 klo=0 khi=127\n";
    let preset = MosaicPreset {
        program: program.into(),
        samples: vec![],
    };
    assert!(!preset.is_complete());
    let patch = PresetPatch::from_file(DeviceKind::Instrument, 17, &Named::new(), &[])
        .unwrap()
        .with_mosaic(Arc::new(preset.clone()))
        .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::new());
    install(&mut session, PresetTarget::NewTrack, &patch);
    let track = session.track_id(0).unwrap();
    assert_eq!(
        MosaicPreset::capture(&session, track).unwrap(),
        Some(preset)
    );
    let table: &Value = &session.document().manifest()["tracks"][0]["instrument"]["mosaicSamples"];
    assert!(table.is_null() || table.as_array().is_some_and(Vec::is_empty));
}

#[test]
fn a_custom_preset_without_a_state_sets_the_knobs_of_the_running_script() {
    let source = "export default device({params:{gain:percent(50),mix:percent(100)},process(l,r){return [l*gain*mix,r];}});";
    let (mut session, track) = track();
    let waiting = CustomPreset {
        controls: named(&[("gain", 0.25), ("other", 1.)]),
        ..CustomPreset::default()
    };
    let apply = |target, kind, preset: &CustomPreset| Command::ApplyCustomPreset {
        target,
        kind,
        preset: Arc::new(preset.clone()),
    };
    for kind in [DeviceKind::Audio, DeviceKind::Midi] {
        let command = apply(PresetTarget::Append(track), kind, &waiting);
        session.apply(session.stamp(), &[command]).unwrap();
    }
    let row = &session.document().manifest()["tracks"][0]["devices"][0];
    assert_eq!(
        (&row["builtinKind"], &row["state"]),
        (&28.into(), &Value::Null)
    );
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let write = Command::SetCustomDeviceSource {
        device,
        source: source.into(),
    };
    session.apply(session.stamp(), &[write]).unwrap();
    let named_values = |session: &ProjectSession| {
        CustomPreset::capture(session, track, DeviceKind::Audio, 0)
            .unwrap()
            .named_values(DeviceKind::Audio)
            .unwrap()
    };
    let before = named_values(&session);
    let place = PresetTarget::InPlace { track, index: 0 };
    session
        .apply(
            session.stamp(),
            &[apply(place, DeviceKind::Audio, &waiting)],
        )
        .unwrap();
    let after: BTreeMap<_, _> = named_values(&session).into_iter().collect();
    let mut expected: BTreeMap<_, _> = before.into_iter().collect();
    let gain = expected
        .keys()
        .find(|name| name.eq_ignore_ascii_case("gain"));
    let gain = gain.unwrap().clone();
    expected.insert(gain, 0.25);
    assert_eq!(after, expected);
    // PresetService.cs:886-891 refuses an instrument preset without a state.
    let create = apply(
        PresetTarget::NewTrack,
        DeviceKind::Instrument,
        &CustomPreset::default(),
    );
    session.apply(session.stamp(), &[create]).unwrap();
    let track = session.track_id(1).unwrap();
    let place = PresetTarget::InPlace { track, index: 0 };
    let command = apply(place, DeviceKind::Instrument, &CustomPreset::default());
    assert!(session.apply(session.stamp(), &[command]).is_err());
}
