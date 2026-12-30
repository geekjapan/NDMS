// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, RhythmEdit, RhythmMacroDestination};
use serde_json::json;

const OPAQUE: &[u8] = &[0x98, 0x37, 0x85, 0xc1, 0x06, 0x89];

fn fixture(with_fx: bool) -> (ProjectSession, Vec<u8>) {
    let mut doc = ProjectDocument::new();
    let mut raw = doc.manifest().clone();
    let mut bytes = Vec::new();
    if with_fx {
        bytes.extend(b"RTH4");
        let rhythm = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|reg| reg.kind == 12)
            .unwrap();
        bytes.extend(
            rhythm
                .parameters
                .iter()
                .flat_map(|param| param.default.to_le_bytes()),
        );
        bytes.extend([0, 0, 0x1a, 0xbc]);
        bytes.resize(bytes.len() + 4 * 8 * 16 * 3 + 8, 0);
        bytes.extend(b"RFX1");
        bytes.push(2);
        for (bypassed, gain) in [(false, 1.5_f32), (true, 9.)] {
            bytes.extend(4_u32.to_le_bytes());
            bytes.push(u8::from(bypassed));
            bytes.extend(1_u32.to_le_bytes());
            bytes.extend(gain.to_le_bytes());
        }
        bytes.extend([0; 7]);
        bytes.extend(4_u32.to_le_bytes());
        bytes.extend(b"Kit!");
        bytes.extend(b"RMC1");
        bytes.extend(1_u32.to_le_bytes());
        for word in [0, 0, 1, 0, (-4.0_f32).to_bits(), 4.0_f32.to_bits(), 0] {
            bytes.extend(word.to_le_bytes());
        }
        bytes.extend(5_u32.to_le_bytes());
        bytes.extend(b"Drive");
        bytes.extend([0; 28]);
        bytes.extend(b"RDS1");
        bytes.extend(0_u32.to_le_bytes());
        bytes.extend((OPAQUE.len() as u32).to_le_bytes());
        bytes.extend(OPAQUE);
        let (staged, state) = doc.with_plugin_state(&bytes).unwrap();
        doc = staged;
        raw["tracks"] = json!([{"type":1,"instrument":{"kind":12,"state":state,"opaque":"keep","rhythmDeviceIds":[[71,72]]}}]);
    } else {
        raw["tracks"] = json!([{"type":1,"instrument":{"kind":12}}]);
    }
    (ProjectSession::new(doc.with_manifest(raw).unwrap()), bytes)
}

fn read_blob(session: &ProjectSession) -> Vec<u8> {
    let doc = session.document();
    let state = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    std::fs::read(doc.resolve_bundle_file(state).unwrap()).unwrap()
}

#[test]
fn rhythm_voice_authoring_commits_color_configuration_for_the_renderer() {
    let (mut session, _) = fixture(false);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    session
        .apply(
            session.stamp(),
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 27 }),
                edit(RhythmEdit::SetVoiceFx {
                    voice: 0,
                    index: 0,
                    values: vec![(28, 1.), (22, 1.), (31, 1.)],
                    bypassed: None,
                }),
            ],
        )
        .unwrap();
    let document = session.document();
    let mut rhythm =
        ndms_instruments::Instrument::prepare(document, &document.manifest()["tracks"][0], 48000)
            .unwrap();
    let mut header = [0.0; 2];
    rhythm.enable_rhythm_observation(|voice, slot, observer| {
        assert_eq!((voice, slot), (0, 0));
        assert_eq!(observer.read_scope(&mut header), 2);
    });
    assert_eq!(header, [48000., 6144.]);
}

#[test]
fn removing_an_unmapped_insert_reindexes_remaining_macros_and_preserves_opaque_device_bytes() {
    let (mut session, bytes) = fixture(true);
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let fx = session.rhythm_voice_fx(track, 0).unwrap();
    assert_eq!(
        (fx[0].kind, fx[0].bypassed, fx[0].parameters[0]),
        (4, false, 1.5)
    );
    assert_eq!(
        (fx[1].kind, fx[1].bypassed, fx[1].parameters[0]),
        (4, true, 9.)
    );
    let macros = session.rhythm_macros(track).unwrap();
    let editor = session.rhythm_macro_editor(track).unwrap();
    assert_eq!(editor.macros, macros);
    assert_eq!(editor.effects[0], [Some(fx[0].clone()), None]);
    assert_eq!(macros[0].name, "Drive");
    assert_eq!(macros[0].targets[0].device, 1);
    assert_eq!(macros[0].targets[0].minimum, -4.);
    let edit = |edit| Command::EditRhythm { track, edit };
    let stamp = session.stamp();
    for operation in [
        RhythmEdit::SetVoiceFx {
            voice: 0,
            index: 1,
            values: vec![(0, 1.)],
            bypassed: None,
        },
        RhythmEdit::RemoveVoiceFx { voice: 0, index: 2 },
    ] {
        assert!(session.apply(stamp, &[edit(operation)]).is_err());
        assert_eq!(session.stamp(), stamp);
        assert_eq!(read_blob(&session), bytes);
    }
    let cue = session
        .preview(
            stamp,
            &[edit(RhythmEdit::RemoveVoiceFx { voice: 0, index: 0 })],
        )
        .unwrap();
    assert_eq!(cue.rhythm_macros(track).unwrap()[0].targets[0].device, 0);
    assert_eq!(cue.rhythm_voice_fx(track, 0).unwrap(), fx[1..]);
    session.commit_preview(cue).unwrap();
    let after = read_blob(&session);
    assert!(after.ends_with(OPAQUE));
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["rhythmDeviceIds"],
        json!([[72]])
    );
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(id)
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["opaque"],
        "keep"
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(read_blob(&session), bytes);
    session.redo(session.stamp()).unwrap();
    assert_eq!(read_blob(&session), after);

    let temp = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &temp.path().join("rhythm.nota")).unwrap();
    session.mark_saved_as(saved).unwrap();
    assert_eq!(read_blob(&session), after);
    assert_eq!(
        session.rhythm_macros(track).unwrap()[0].targets[0].device,
        0
    );
}

/// Nota ea4778c2, RhythmMachine.cpp:310-324: a mapping follows its device. The removed one's
/// mappings go and the later devices' shift.
#[test]
fn removing_a_mapped_insert_takes_its_mappings_along() {
    let (mut session, bytes) = fixture(true);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    let mapping = |target| RhythmEdit::MapMacro {
        index: 1,
        target,
        minimum: 0.,
        maximum: 1.,
    };
    let map = |target| edit(mapping(target));
    let on_voice = |device| RhythmMacroDestination::VoiceEffect {
        voice: 0,
        device,
        parameter: 0,
    };
    session
        .apply(
            session.stamp(),
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }),
                edit(RhythmEdit::AddVoiceFx { voice: 1, kind: 4 }),
                edit(RhythmEdit::AddVoiceFx { voice: 1, kind: 4 }),
                map(on_voice(2)),
                map(on_voice(0)),
                map(RhythmMacroDestination::VoiceEffect {
                    voice: 1,
                    device: 1,
                    parameter: 0,
                }),
                map(RhythmMacroDestination::Parameter { index: 5 }),
            ],
        )
        .unwrap();
    let before = read_blob(&session);
    let remove = RhythmEdit::RemoveVoiceFx { voice: 0, index: 1 };
    session.apply(session.stamp(), &[edit(remove)]).unwrap();
    assert_eq!(session.rhythm_voice_fx(track, 0).unwrap().len(), 2);
    let macros = session.rhythm_macros(track).unwrap();
    assert_eq!(
        (macros[0].name.as_str(), macros[0].targets.len()),
        ("Drive", 0)
    );
    let targets: Vec<_> = (macros[1].targets.iter())
        .map(|target| (target.voice, target.device, target.parameter))
        .collect();
    assert_eq!(targets, [(0, 1, 0), (0, 0, 0), (1, 1, 0), (0, -1, 5)]);
    assert!(session.undo(session.stamp()).is_ok());
    assert_eq!(read_blob(&session), before);
    assert_ne!(before, bytes);

    // Scripts stage the same edit.
    let (mut session, _) = fixture(false);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    let mut edits = vec![edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }); 3];
    edits.extend([1, 0, 2, 1].map(|device| edit(mapping(on_voice(device)))));
    session.apply(session.stamp(), &edits).unwrap();
    let mut script = session.script_rhythm_controls(track).unwrap();
    let remove = RhythmEdit::RemoveVoiceFx { voice: 0, index: 1 };
    script.stage(&remove).unwrap();
    session.apply(session.stamp(), &[edit(remove)]).unwrap();
    let macros = session.rhythm_macros(track).unwrap();
    let devices: Vec<_> = macros[1]
        .targets
        .iter()
        .map(|target| target.device)
        .collect();
    assert_eq!(devices, [0, 1]);
    assert_eq!(script.macros(), macros);
}

#[test]
fn bounded_utility_and_eq_edits_validate_parameters_and_leave_other_voices_alone() {
    let (mut session, _) = fixture(false);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    let stamp = session.stamp();
    session
        .apply(
            stamp,
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }),
                edit(RhythmEdit::SetVoiceFx {
                    voice: 0,
                    index: 0,
                    values: vec![(0, 6.)],
                    bypassed: None,
                }),
                edit(RhythmEdit::AddVoiceFx { voice: 1, kind: 0 }),
            ],
        )
        .unwrap();
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0],
        6.
    );
    assert_eq!(session.rhythm_voice_fx(track, 1).unwrap()[0].kind, 0);
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    assert_eq!(
        session
            .apply(
                stamp,
                &[edit(RhythmEdit::SetVoiceFx {
                    voice: 0,
                    index: 0,
                    values: vec![(0, 6.)],
                    bypassed: None
                })]
            )
            .unwrap(),
        stamp
    );
    assert!(
        session
            .apply(
                stamp,
                &[
                    edit(RhythmEdit::SetVoiceFx {
                        voice: 0,
                        index: 0,
                        values: vec![(0, 12.)],
                        bypassed: None
                    }),
                    edit(RhythmEdit::SetVoiceFx {
                        voice: 0,
                        index: 0,
                        values: vec![(0, 25.)],
                        bypassed: None
                    }),
                ]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    session
        .apply(
            stamp,
            &[edit(RhythmEdit::SetVoiceFx {
                voice: 0,
                index: 0,
                values: Vec::new(),
                bypassed: Some(true),
            })],
        )
        .unwrap();
    assert!(session.rhythm_voice_fx(track, 0).unwrap()[0].bypassed);
    session.undo(session.stamp()).unwrap();
    assert!(!session.rhythm_voice_fx(track, 0).unwrap()[0].bypassed);
}

#[test]
fn macro_map_rename_and_turn_apply_values_to_every_target_in_one_revision() {
    let (mut session, _) = fixture(false);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    assert_eq!(session.rhythm_macros(track).unwrap()[0].name, "Macro 1");
    let stamp = session.stamp();
    session
        .apply(
            stamp,
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }),
                edit(RhythmEdit::MapMacro {
                    index: 0,
                    target: RhythmMacroDestination::Parameter { index: 0 },
                    minimum: 0.2,
                    maximum: 0.8,
                }),
                edit(RhythmEdit::MapMacro {
                    index: 0,
                    target: RhythmMacroDestination::VoiceEffect {
                        voice: 0,
                        device: 0,
                        parameter: 0,
                    },
                    minimum: -8.,
                    maximum: 8.,
                }),
                edit(RhythmEdit::SetMacro {
                    index: 0,
                    name: Some("Pulse".into()),
                    value: Some(0.75),
                }),
            ],
        )
        .unwrap();
    let changed = session.document().manifest().clone();
    assert!((session.rhythm_state(track).unwrap().parameters[0] - 0.65).abs() < 1e-6);
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0],
        4.
    );
    let macros = session.rhythm_macros(track).unwrap();
    assert_eq!(macros[0].targets.len(), 2);
    assert_eq!(macros[0].name, "Pulse");
    assert_eq!(macros[0].value, 0.75);
    assert_eq!(macros[0].targets[0].voice, 0);
    assert_eq!(macros[0].targets[0].device, -1);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_macros(track).unwrap()[0].name, "Macro 1");
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    assert_eq!(session.rhythm_macros(track).unwrap(), macros);

    session
        .apply(
            session.stamp(),
            &[
                edit(RhythmEdit::UnmapMacro { mapping: 0 }),
                edit(RhythmEdit::SetMacro {
                    index: 0,
                    name: None,
                    value: Some(0.25),
                }),
            ],
        )
        .unwrap();
    assert!((session.rhythm_state(track).unwrap().parameters[0] - 0.65).abs() < 1e-6);
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0],
        -4.
    );
    assert_eq!(
        session.rhythm_macros(track).unwrap()[0].targets[0].mapping,
        0
    );
    session
        .apply(
            session.stamp(),
            &[edit(RhythmEdit::ClearMacroMappings { index: 0 })],
        )
        .unwrap();
    assert!(session.rhythm_macros(track).unwrap()[0].targets.is_empty());
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0],
        -4.
    );
}

#[test]
fn resending_a_macro_keeps_implicit_insert_defaults_when_the_last_mapping_matches() {
    let (session, mut bytes) = fixture(true);
    // The old Utility record stores only gain. Width defaults to 100.
    let count = bytes.windows(4).position(|tag| tag == b"RMC1").unwrap() + 4;
    bytes[count..count + 4].copy_from_slice(&2_u32.to_le_bytes());
    let records = [50_f32, 100.].into_iter().flat_map(|width| {
        [0, 0, 0, 2, width.to_bits(), 0, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
    });
    bytes.splice(count + 4..count + 4 + 28, records);
    let (doc, state) = session.document().with_plugin_state(&bytes).unwrap();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["state"] = json!(state);
    let mut session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let write = |value| Command::SetDeviceParameter {
        device,
        index: 85,
        value,
    };
    let stamp = session.stamp();
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[2],
        100.
    );
    assert_eq!(session.apply(stamp, &[write(0.)]).unwrap(), stamp);
    assert_eq!(read_blob(&session), bytes);
    session.apply(stamp, &[write(0.25)]).unwrap();
    assert_eq!(
        session.rhythm_voice_fx(track, 0).unwrap()[0].parameters[2],
        75.
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(read_blob(&session), bytes);
}

#[test]
fn rhythm_range_reapplies_one_macro_preserving_mapping_order_curve_and_history() {
    let (mut session, _) = fixture(false);
    let track = session.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    session
        .apply(
            session.stamp(),
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 1, kind: 4 }),
                edit(RhythmEdit::MapMacro {
                    index: 3,
                    target: RhythmMacroDestination::Parameter { index: 59 },
                    minimum: 0.,
                    maximum: 1.,
                }),
                edit(RhythmEdit::MapMacro {
                    index: 0,
                    target: RhythmMacroDestination::VoiceEffect {
                        voice: 1,
                        device: 0,
                        parameter: 0,
                    },
                    minimum: -6.,
                    maximum: 6.,
                }),
                edit(RhythmEdit::SetMacro {
                    index: 0,
                    name: None,
                    value: Some(0.25),
                }),
            ],
        )
        .unwrap();
    let mut blob = read_blob(&session);
    let second_curve = blob.windows(4).position(|bytes| bytes == b"RMC1").unwrap() + 8 + 28 + 24;
    blob[second_curve..second_curve + 4].copy_from_slice(&1_u32.to_le_bytes());
    let (doc, state) = session.document().with_plugin_state(&blob).unwrap();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["state"] = json!(state);
    let mut session = ProjectSession::new(doc.with_manifest(raw).unwrap());
    let track = session.track_id(0).unwrap();
    let range = |mapping, minimum, maximum| Command::EditRhythm {
        track,
        edit: serde_json::from_value(json!({
            "op":"set_macro_range", "mapping":mapping, "minimum":minimum, "maximum":maximum
        }))
        .unwrap(),
    };
    let before = session.rhythm_macros(track).unwrap();
    let stamp = session.stamp();
    for invalid in [range(2, 0., 1.), range(0, -1., 1.), range(1, 25., -8.)] {
        assert!(session.apply(stamp, &[invalid]).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    session.apply(stamp, &[range(1, 8., -8.)]).unwrap();
    let after = session.rhythm_macros(track).unwrap();
    assert_eq!(after[3], before[3]);
    let target = &after[0].targets[0];
    assert_eq!(
        (target.mapping, target.curve, target.minimum, target.maximum),
        (1, 1, 8., -8.)
    );
    assert_eq!(
        session.rhythm_voice_fx(track, 1).unwrap()[0].parameters[0],
        7.
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(read_blob(&session), blob);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_macros(track).unwrap(), after);
}
