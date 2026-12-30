// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_project::ProjectDocument;
use ndms_session::{ClipKind, Command, ProjectSession, TrackId, twin::*};
use serde_json::{Value, json};

const FACTORY: &[u8] = include_bytes!("../../instruments/tests/twin/twin.bin");
const PARAMS: usize = 1001;
const PATTERN_BYTES: usize = 1 + 64 * 9 + 4 * 131;

fn new(state: &[u8]) -> (ProjectSession, TrackId) {
    let (document, reference) = ProjectDocument::new().with_plugin_state(state).unwrap();
    let document = document
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":18,"state":reference,"unknownKey":"keep"},
                       "midiClips":[]}]
        }))
        .unwrap();
    let session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    (session, track)
}

fn state(session: &ProjectSession) -> Vec<u8> {
    let document = session.document();
    let path = document.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    std::fs::read(document.resolve_bundle_file(path).unwrap()).unwrap()
}

fn parameter_index(id: &str) -> usize {
    REGISTRATIONS
        .iter()
        .find(|r| r.kind == 18)
        .unwrap()
        .parameters
        .iter()
        .position(|p| p.id == id)
        .unwrap()
}

fn parameter(state: &[u8], id: &str) -> f32 {
    f32::from_le_bytes(
        state[8 + parameter_index(id) * 4..][..4]
            .try_into()
            .unwrap(),
    )
}

fn set_raw(state: &mut [u8], id: &str, value: f32) {
    state[8 + parameter_index(id) * 4..][..4].copy_from_slice(&value.to_le_bytes());
}

fn apply(session: &mut ProjectSession, track: TrackId, edit: TwinEdit) {
    session
        .apply(session.stamp(), &[Command::EditTwin { track, edit }])
        .unwrap();
}

fn note(notes: &[u8], velocity: u8, gate: u8) -> TwinStep {
    TwinStep {
        notes: notes.to_vec(),
        velocity,
        gate,
    }
}

fn rendered(document: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut instrument =
        Instrument::prepare(document, &document.manifest()["tracks"][0], 48_000).unwrap();
    let mut pcm = vec![[0.0; 2]; 8192];
    for (block, output) in pcm.chunks_exact_mut(128).enumerate() {
        instrument.set_transport((block * 128) as f64 / 24_000.0, 24_000.0, true);
        instrument.process(output, &[]);
    }
    pcm
}

#[test]
fn replacement_preserves_unedited_native_bytes_and_changes_real_output_in_one_undo() {
    let mut source = FACTORY.to_vec();
    let length = 8 + PARAMS * 4;
    let size = u32::from_le_bytes(source[length..length + 4].try_into().unwrap());
    source[length..length + 4].copy_from_slice(&(size + 3).to_le_bytes());
    source.extend([0xa9, 0x41, 0x52]);
    source.extend(b"opaque suffix");
    let (mut session, track) = new(&source);
    let before = rendered(session.document());
    let rows = vec![note(&[57, 64], 97, 50), note(&[], 100, 50)];
    let preview = session
        .preview(
            session.stamp(),
            &[Command::EditTwin {
                track,
                edit: TwinEdit::ReplacePattern {
                    pattern: 7,
                    steps: rows.clone(),
                    play: true,
                },
            }],
        )
        .unwrap();
    assert!(preview.twin_pattern(track, 7).unwrap().sequencer_on);
    assert!(!session.twin_pattern(track, 7).unwrap().sequencer_on);
    session.commit_preview(preview).unwrap();
    assert_eq!(session.twin_pattern(track, 7).unwrap().steps, rows);
    let after = state(&session);
    let edited_pattern = length + 8 + 7 * PATTERN_BYTES;
    assert_eq!(
        after[length..edited_pattern],
        source[length..edited_pattern]
    );
    assert_eq!(after[edited_pattern + 19..], source[edited_pattern + 19..]);
    assert_eq!(parameter(&after, "seq.pattern"), 1.0);
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["unknownKey"],
        "keep"
    );
    let output = rendered(session.document());
    assert!(output.iter().flatten().all(|sample| sample.is_finite()));
    assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert_ne!(before, output);
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), source);
    assert_eq!(rendered(session.document()), before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(state(&session), after);
    assert_eq!(rendered(session.document()), output);
}

#[test]
fn side_part_and_matrix_controls_edit_only_their_addressed_fields() {
    let (mut session, track) = new(FACTORY);
    let initial = session.twin_routes(track, TwinPart::Lower).unwrap();
    apply(
        &mut session,
        track,
        TwinEdit::SetMorphSide {
            part: TwinPart::Lower,
            side: TwinSide::A,
            values: vec![("ldcut".into(), 0.29), ("m1amt".into(), 0.92)],
        },
    );
    apply(
        &mut session,
        track,
        TwinEdit::CopySide {
            part: TwinPart::Lower,
            operation: TwinCopy::FirstToSecond,
        },
    );
    let copied = state(&session);
    assert_eq!(parameter(&copied, "lo.b.ldcut"), 0.29);
    assert_eq!(parameter(&copied, "lo.b.m1amt"), 0.92);
    assert_eq!(parameter(&copied, "lo.morph"), 0.0);
    apply(
        &mut session,
        track,
        TwinEdit::SetRoute {
            part: TwinPart::Lower,
            slot: None,
            source: 1,
            destination: 1,
            depth_a: -0.5,
            depth_b: 0.25,
        },
    );
    let route = session
        .twin_routes(track, TwinPart::Lower)
        .unwrap()
        .into_iter()
        .find(|route| !initial.iter().any(|old| old.slot == route.slot))
        .unwrap();
    assert_eq!(route.slot, 7);
    assert_eq!((route.depth_a, route.depth_b), (-0.5, 0.25));
    apply(
        &mut session,
        track,
        TwinEdit::CopyPart {
            operation: TwinCopy::Swap,
        },
    );
    assert!(
        session
            .twin_routes(track, TwinPart::Upper)
            .unwrap()
            .contains(&route)
    );
    let swapped = state(&session);
    assert_eq!(&swapped[8..8 + 21 * 4], &FACTORY[8..8 + 21 * 4]);
    assert_eq!(&swapped[8 + PARAMS * 4..], &FACTORY[8 + PARAMS * 4..]);
    apply(
        &mut session,
        track,
        TwinEdit::RemoveRoute {
            part: TwinPart::Upper,
            slot: 7,
        },
    );
    assert!(
        !session
            .twin_routes(track, TwinPart::Upper)
            .unwrap()
            .contains(&route)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), swapped);
}

#[test]
fn bake_ties_swing_and_tail_and_restore_sequencer_with_the_clip() {
    let mut source = FACTORY.to_vec();
    set_raw(&mut source, "seq.swing", 1.0);
    let (mut session, track) = new(&source);
    apply(
        &mut session,
        track,
        TwinEdit::ReplacePattern {
            pattern: 0,
            play: true,
            steps: vec![
                note(&[60, 64], 91, 101),
                note(&[60], 99, 50),
                note(&[60], 90, 100),
                note(&[67], 80, 101),
            ],
        },
    );
    let sequenced = state(&session);
    apply(
        &mut session,
        track,
        TwinEdit::PatternToClip {
            pattern: 0,
            start_beat: 12.0,
        },
    );
    let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
    assert_eq!(clip["startBeat"], 12.0);
    assert_eq!(clip["lengthBeats"], 1.125);
    let times = |note: &Value| {
        (
            note["pitch"].as_u64().unwrap(),
            note["start"].as_f64().unwrap(),
            note["length"].as_f64().unwrap(),
        )
    };
    assert_eq!(
        clip["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(times)
            .collect::<Vec<_>>(),
        [
            (60, 0.0, 0.5),
            (64, 0.0, 0.25),
            (60, 0.5, 0.25),
            (67, 0.875, 0.25)
        ]
    );
    assert_eq!(
        clip["notes"][0]["velocity"].as_f64().unwrap() as f32,
        91.0f32 / 127.0
    );
    assert!(!session.twin_pattern(track, 0).unwrap().sequencer_on);
    let clip_id = session.clip_id(track, ClipKind::Midi, 0).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), sequenced);
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), None);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.clip_id(track, ClipKind::Midi, 0), Some(clip_id));
    assert!(!session.twin_pattern(track, 0).unwrap().sequencer_on);
}

#[test]
fn invalid_batch_mutates_neither_the_manifest_nor_native_state() {
    let (mut session, track) = new(FACTORY);
    let stamp = session.stamp();
    let edits = [
        TwinEdit::ReplacePattern {
            pattern: 8,
            steps: vec![note(&[60], 91, 50)],
            play: true,
        },
        TwinEdit::ReplacePattern {
            pattern: 0,
            steps: vec![note(&[60, 60], 91, 50)],
            play: true,
        },
        TwinEdit::SetMorphSide {
            part: TwinPart::Lower,
            side: TwinSide::B,
            values: vec![("bad".into(), 1.0)],
        },
        TwinEdit::SetRoute {
            part: TwinPart::Upper,
            slot: Some(0),
            source: 1,
            destination: 1,
            depth_a: 0.5,
            depth_b: 0.5,
        },
        TwinEdit::PatternToClip {
            pattern: 0,
            start_beat: -1.0,
        },
    ];
    for edit in edits {
        let earlier = TwinEdit::SetMorphSide {
            part: TwinPart::Lower,
            side: TwinSide::A,
            values: vec![("ldcut".into(), 0.1)],
        };
        assert!(
            session
                .apply(
                    stamp,
                    &[
                        Command::EditTwin {
                            track,
                            edit: earlier
                        },
                        Command::EditTwin { track, edit }
                    ]
                )
                .is_err()
        );
        assert_eq!(session.stamp(), stamp);
        assert_eq!(state(&session), FACTORY);
        assert!(session.clip_id(track, ClipKind::Midi, 0).is_none());
    }
}

#[test]
fn conflicting_layout_and_unsupported_motion_refuse_baking_without_losing_state() {
    let mut source = FACTORY.to_vec();
    set_raw(&mut source, "mode", 0.5);
    let (mut session, track) = new(&source);
    let clip = TwinEdit::PatternToClip {
        pattern: 0,
        start_beat: 0.0,
    };
    let stamp = session.stamp();
    let error = session
        .apply(
            stamp,
            &[Command::EditTwin {
                track,
                edit: clip.clone(),
            }],
        )
        .unwrap_err();
    assert!(error.to_string().contains("different parts"));
    assert_eq!(state(&session), source);
    assert_eq!(session.stamp(), stamp);

    set_raw(&mut source, "mode", 0.0);
    let lane = 8 + PARAMS * 4 + 4 + 4 + 1 + 64 * 9;
    let target = parameter_index("mode") as i16;
    source[lane..lane + 2].copy_from_slice(&target.to_le_bytes());
    source[lane + 2] = 1;
    source[lane + 3..lane + 5].copy_from_slice(&24_000u16.to_le_bytes());
    let (mut session, track) = new(&source);
    let preview = session.twin_pattern(track, 0).unwrap();
    assert_eq!(preview.motion[0].id, "mode");
    assert_eq!(preview.motion[0].occupied_steps, 1);
    let stamp = session.stamp();
    let error = session
        .apply(stamp, &[Command::EditTwin { track, edit: clip }])
        .unwrap_err();
    assert!(error.to_string().contains("unavailable for playback"));
    assert_eq!(state(&session), source);
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn raw_parameter_commands_preserve_patterns_restore_sound_and_round_trip() {
    use ndms_instruments::read_parameter_values;
    use ndms_session::DeviceKind;

    let extra = [0xa1, 0x51, 0x21, 0x91, 0x11, 0x41, 0x31, 0x71];
    let boundary = 8 + PARAMS * 4;
    let mut raw = FACTORY.to_vec();
    raw[4..8].copy_from_slice(&((PARAMS + 2) as u32).to_le_bytes());
    raw.splice(boundary..boundary, extra);
    raw.extend(b"private extension");
    let mut baseline = raw.clone();
    set_raw(&mut baseline, "seq.on", 1.0);
    let (mut session, track) = new(&baseline);
    apply(
        &mut session,
        track,
        TwinEdit::ReplacePattern {
            pattern: 0,
            play: true,
            steps: vec![note(&[57, 64], 98, 50), note(&[69], 92, 50)],
        },
    );
    let before = state(&session);
    let old_audio = rendered(session.document());
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let index = parameter_index("lo.a.o1level");
    let op = Command::SetDeviceParameter {
        device,
        index,
        value: 0.0,
    };
    let stamp = session.stamp();
    session.apply(stamp, &[op]).unwrap();
    let after = state(&session);
    assert_eq!(&after[boundary..boundary + extra.len()], &extra);
    assert_eq!(
        &after[boundary + extra.len()..],
        &before[boundary + extra.len()..]
    );
    let document = session.document();
    let instrument = &document.manifest()["tracks"][0]["instrument"];
    assert_eq!(
        read_parameter_values(document, instrument).unwrap()[index],
        0.0
    );
    assert_eq!(session.twin_parameters(track).unwrap()[index], 0.0);
    let audio = rendered(document);
    assert_ne!(audio, old_audio);
    let saved_dir = tempfile::tempdir().unwrap();
    let path = saved_dir.path().join("Twin.nota");
    ndms_storage::save_as(document, &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(rendered(&reopened), audio);
    let reopened = ProjectSession::new(reopened);
    assert_eq!(state(&reopened), after);
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), before);
    assert_eq!(rendered(session.document()), old_audio);
    session.redo(session.stamp()).unwrap();
    assert_eq!(state(&session), after);
    assert_eq!(rendered(session.document()), audio);
}

#[test]
fn raw_write_migrates_legacy_motion_indexes_and_edits_the_readable_state() {
    use ndms_session::DeviceKind;

    let removed = [
        "fenvdcurve",
        "fenvrcurve",
        "fenvexp",
        "aenvdcurve",
        "aenvrcurve",
        "aenvexp",
        "menvdcurve",
        "menvrcurve",
        "menvexp",
    ];
    let parameters = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 18)
        .unwrap()
        .parameters;
    let present = |param: &ndms_instruments::Parameter| {
        !removed.iter().any(|suffix| param.id.ends_with(suffix))
    };
    let indexes = parameters
        .iter()
        .enumerate()
        .filter(|(_, p)| present(p))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert_eq!(indexes.len(), 965);
    let mut legacy = b"TWN1".to_vec();
    legacy.extend(965u32.to_le_bytes());
    for &index in &indexes {
        legacy.extend(&FACTORY[8 + index * 4..][..4]);
    }
    legacy.extend(&FACTORY[8 + PARAMS * 4..]);
    let lane = 8 + 965 * 4 + 4 + 4 + 1 + 64 * 9;
    let target = parameter_index("up.b.ldcut");
    let old = indexes.iter().position(|index| *index == target).unwrap() as i16;
    legacy[lane..lane + 2].copy_from_slice(&old.to_le_bytes());
    legacy[lane + 3..lane + 5].copy_from_slice(&6_500u16.to_le_bytes());
    legacy.extend(b"foreign bytes");
    let (mut session, track) = new(&legacy);
    let before = session.twin_pattern(track, 0).unwrap();
    assert_eq!(before.motion[0].target, target);
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: parameter_index("up.b.menvexp"),
                value: 0.0,
            }],
        )
        .unwrap();
    let restored = state(&session);
    assert_eq!(
        u32::from_le_bytes(restored[4..8].try_into().unwrap()),
        PARAMS as u32
    );
    assert!(restored.ends_with(b"foreign bytes"));
    assert_eq!(session.twin_pattern(track, 0).unwrap(), before);
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), legacy);

    let (mut broken, track) = new(&FACTORY[..FACTORY.len() - 10]);
    let stamp = broken.stamp();
    let device = broken.device_id(track, DeviceKind::Instrument, 0).unwrap();
    // Nota edits what it could read (Twin.cpp 757-804). The damaged bytes come back with Undo.
    broken
        .apply(
            stamp,
            &[Command::SetDeviceParameter {
                device,
                index: 0,
                value: 0.5,
            }],
        )
        .unwrap();
    let values = ndms_instruments::parameter_values(18, Some(&state(&broken))).unwrap();
    let mut expected = ndms_instruments::parameter_values(18, Some(FACTORY)).unwrap();
    expected[0] = 0.5;
    assert_eq!(values, expected);
    broken.undo(broken.stamp()).unwrap();
    assert_eq!(state(&broken), FACTORY[..FACTORY.len() - 10]);

    let doc = ProjectDocument::new();
    let doc = doc.with_manifest(json!({
        "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":18,"state":"plugin-states/missing.bin"}}]
    })).unwrap();
    let mut missing = ProjectSession::new(doc);
    let stamp = missing.stamp();
    let track = missing.track_id(0).unwrap();
    let device = missing.device_id(track, DeviceKind::Instrument, 0).unwrap();
    assert!(
        missing
            .apply(
                stamp,
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: 0.5,
                }]
            )
            .is_err()
    );
    assert_eq!(missing.stamp(), stamp);
}

#[test]
fn twin_motion_bakes_native_stable_lanes_and_preserves_points_outside_the_clip() {
    let mut source = FACTORY.to_vec();
    set_raw(&mut source, "seq.rate", 0.6);
    set_raw(&mut source, "seq.swing", 1.0);
    set_raw(&mut source, "lo.a.ldcut", 0.4);
    set_raw(&mut source, "lo.a.ldres", 0.29);
    let (mut prepared, track) = new(&source);
    apply(
        &mut prepared,
        track,
        TwinEdit::ReplacePattern {
            pattern: 0,
            steps: vec![
                note(&[57], 102, 101),
                note(&[57], 76, 100),
                note(&[], 100, 50),
                note(&[62], 93, 100),
            ],
            play: true,
        },
    );
    let mut source = state(&prepared);
    let motion = 8 + PARAMS * 4 + 4 + 4 + 1 + 64 * 9;
    for (lane, id, smooth, steps) in [
        (0, "lo.a.ldcut", true, [4200_u16, 48000, u16::MAX, 21000]),
        (1, "lo.a.ldres", false, [9000_u16, 32000, u16::MAX, 13000]),
    ] {
        let offset = motion + lane * 131;
        let target = parameter_index(id) as i16;
        source[offset..offset + 2].copy_from_slice(&target.to_le_bytes());
        source[offset + 2] = u8::from(smooth);
        for (i, value) in steps.into_iter().enumerate() {
            source[offset + 3 + i * 2..offset + 5 + i * 2].copy_from_slice(&value.to_le_bytes());
        }
    }
    let (document, reference) = ProjectDocument::new().with_plugin_state(&source).unwrap();
    let left = json!({"beat":0.01,"value":0.37,"curve":-0.75,"opaque":"left"});
    let right = json!({"beat":2.0,"value":0.17,"curve":0.5,"opaque":"right"});
    let document = document.with_manifest(json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"volume":0.5,"instrument":{"kind":18,"state":reference},
            "automation":[{"target":3,"deviceIndex":-1,"paramIndex":191,"pluginParamId":"lo.a.ldcut",
                "retained":true,"points":[left,{"beat":0.5,"value":0.99},right]}]}]
    })).unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    apply(
        &mut session,
        track,
        TwinEdit::PatternToClip {
            pattern: 0,
            start_beat: 0.125,
        },
    );
    let manifest = session.document().manifest().clone();
    let clip = &manifest["tracks"][0]["midiClips"][0];
    assert_eq!(clip["lengthBeats"], 1.125);
    assert_eq!(clip["notes"][0]["length"], 0.625);
    assert!(!session.twin_pattern(track, 0).unwrap().sequencer_on);
    let lanes = manifest["tracks"][0]["automation"].as_array().unwrap();
    assert_eq!(lanes.len(), 2);
    assert_eq!(lanes[0]["retained"], true);
    assert_eq!(lanes[1]["pluginParamId"], "lo.a.ldres");
    let at = |lane: usize, beat: f64| {
        lanes[lane]["points"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| (row["beat"].as_f64().unwrap() - beat).abs() < 1e-10)
            .unwrap_or_else(|| panic!("no point at {beat}"))
            .clone()
    };
    assert_eq!(at(0, 0.01), left);
    assert_eq!(at(0, 2.0), right);
    assert_eq!(at(0, 0.625)["value"].as_f64().unwrap() as f32, 0.4);
    assert_eq!(at(1, 0.625)["value"].as_f64().unwrap() as f32, 0.29);
    assert_eq!(
        at(0, 0.375)["value"].as_f64().unwrap() as f32,
        48000.0 / 65534.0
    );
    assert_eq!(
        at(0, 1.25)["value"].as_f64().unwrap() as f32,
        4200.0 / 65534.0
    );
    assert_eq!(
        at(1, 0.4999)["value"].as_f64().unwrap() as f32,
        9000.0 / 65534.0
    );

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("twin-motion.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(reopened.document().manifest()["tracks"], manifest["tracks"]);
    assert_eq!(state(&reopened), state(&session));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(state(&session), source);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
}

#[test]
fn twin_recording_keeps_named_lanes_pattern_bytes_and_held_audio_across_undo_and_reopen() {
    use ndms_session::{AutomationBreakpoint, DeviceKind};
    let mut source = FACTORY.to_vec();
    source.extend(b"opaque suffix");
    let (s, _) = new(&source);
    let mut manifest = s.document().manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([{"startBeat":0,"lengthBeats":1,
        "notes":[{"pitch":69,"start":0,"length":0.5,"velocity":0.8}]}]);
    let original = s.document().clone().with_manifest(manifest).unwrap();
    let mut s = ProjectSession::new(original.clone());
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let change = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    let params = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 18)
        .unwrap()
        .parameters;
    for (index, p) in params.iter().enumerate() {
        assert_eq!(
            s.recordable_parameter(&change(index, 0.25)).is_some(),
            p.id != "view",
            "{}",
            p.id
        );
    }
    let point = |beat, value| AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    };
    let ids = [
        "lo.a.o1wave",
        "lo.m64.src",
        "lo.m64.dst",
        "lo.a.m64amt",
        "lo.macro8",
        "up.b.menvexp",
        "seq.swing",
        "arp.gate",
    ];
    let writes = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let value = (i + 1) as f64 / 16.;
            (
                change(parameter_index(id), value),
                vec![point(0.0625, 0.75), point(0.125, value)],
            )
        })
        .collect::<Vec<_>>();
    let (preview, _) = s
        .command_snapshot()
        .prepare_recorded_parameters(&writes)
        .unwrap();
    s.apply_recorded_parameters(s.stamp(), &writes).unwrap();
    let recorded = s.document().clone();
    let lanes = &recorded.manifest()["tracks"][0]["automation"];
    assert_eq!(lanes.as_array().unwrap().len(), ids.len());
    for (i, id) in ids.iter().enumerate() {
        let lane = lanes
            .as_array()
            .unwrap()
            .iter()
            .find(|lane| lane["pluginParamId"] == *id)
            .unwrap();
        assert_eq!(lane["points"][0]["beat"], 0.0625);
        assert_eq!(lane["points"][0]["value"], parameter(&source, id) as f64);
        assert_eq!(lane["points"][2]["value"], (i + 1) as f64 / 16.);
    }
    let render = |doc: &ProjectDocument| {
        let mut pcm = vec![[0.; 2]; 8192];
        assert!(ndms_engine::Renderer::render_audition(doc, 48000, &mut pcm, || false).unwrap());
        pcm
    };
    let before = render(&original);
    let pcm = render(&recorded);
    assert_eq!(pcm, render(preview.document()));
    assert_eq!(before[..1500], pcm[..1500]);
    assert_ne!(before[3000..], pcm[3000..]);
    let edited = state(&s);
    assert_eq!(edited[8 + PARAMS * 4..], source[8 + PARAMS * 4..]);
    s.undo(s.stamp()).unwrap();
    assert_eq!(state(&s), source);
    assert_eq!(render(s.document()), before);
    s.redo(s.stamp()).unwrap();
    assert_eq!(state(&s), edited);
    assert_eq!(render(s.document()), pcm);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Recorded.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        reopened.document().manifest()["tracks"][0]["automation"],
        *lanes
    );
    assert_eq!(state(&reopened), edited);
    assert_eq!(render(reopened.document()), pcm);
}

#[test]
fn sequence_edits_retain_hidden_steps_extensions_and_only_touch_the_requested_fields() {
    let mut bytes = ndms_instruments::twin_authoring::TwinProgram::read(None)
        .unwrap()
        .capture_state()
        .unwrap();
    bytes.extend(b"keep");
    let (mut session, track) = new(&bytes);
    let edit = |change| Command::EditTwin {
        track,
        edit: TwinEdit::Sequence { pattern: 7, change },
    };
    use TwinSequenceEdit::*;
    session
        .apply(
            session.stamp(),
            &[
                edit(Length(64)),
                edit(AddNote { step: 63, pitch: 0 }),
                edit(AddNote {
                    step: 63,
                    pitch: 127,
                }),
                edit(Velocity {
                    step: 63,
                    velocity: 83,
                }),
                edit(Gate {
                    step: 63,
                    gate: 101,
                }),
            ],
        )
        .unwrap();
    let full = state(&session);
    assert!(full.ends_with(b"keep"));
    assert_eq!(
        session.twin_pattern(track, 7).unwrap().steps[63],
        note(&[0, 127], 83, 101)
    );
    session.apply(session.stamp(), &[edit(Length(4))]).unwrap();
    assert_eq!(session.twin_pattern(track, 7).unwrap().steps.len(), 4);
    let stamp = session.stamp();
    for change in [
        Length(0),
        Length(65),
        Gate { step: 0, gate: 102 },
        Velocity {
            step: 0,
            velocity: 0,
        },
        AddNote {
            step: 0,
            pitch: 128,
        },
        Rest(64),
    ] {
        assert!(session.apply(stamp, &[edit(change)]).is_err());
        assert_eq!(session.stamp(), stamp);
    }
    session.apply(stamp, &[edit(Length(64))]).unwrap();
    assert_eq!(state(&session), full);
    session
        .apply(session.stamp(), &[edit(RemoveNote { step: 63, pitch: 0 })])
        .unwrap();
    assert_eq!(
        session.twin_pattern(track, 7).unwrap().steps[63],
        note(&[127], 83, 101)
    );
    session.apply(session.stamp(), &[edit(Rest(63))]).unwrap();
    assert_eq!(
        session.twin_pattern(track, 7).unwrap().steps[63],
        note(&[], 83, 101)
    );
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), full);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.twin_pattern(track, 7).unwrap().steps[63],
        note(&[127], 83, 101)
    );
}

#[test]
fn motion_edit_preserves_unassigned_lanes_and_bakes_only_real_targets() {
    use TwinSequenceEdit::*;
    let (mut session, track) = new(b"TWN1\0\0\0\0");
    let edit = |change| Command::EditTwin {
        track,
        edit: TwinEdit::Sequence { pattern: 4, change },
    };
    let target = parameter_index("up.b.ldcut");
    let value = |lane, step, value| edit(MotionValue { lane, step, value });
    session
        .apply(
            session.stamp(),
            &[
                edit(Length(4)),
                edit(AddNote { step: 1, pitch: 0 }),
                edit(MotionTarget {
                    lane: 3,
                    target: Some(target),
                }),
                edit(Smooth {
                    lane: 3,
                    smooth: true,
                }),
                value(3, 1, Some(0.125)),
                value(3, 3, Some(1.)),
                value(2, 0, Some(0.)),
            ],
        )
        .unwrap();
    let before = state(&session);
    let lanes = session.twin_motion_lanes(track, 4).unwrap();
    assert_eq!(lanes[3].target, Some(target));
    assert!(lanes[3].smooth);
    assert_eq!(lanes[3].values[0], None);
    assert!((lanes[3].values[1].unwrap() - 0.125).abs() < 0.00001);
    assert_eq!(lanes[3].values[3], Some(1.));
    assert_eq!(lanes[2].values[0], Some(0.));
    assert_eq!(lanes[2].target, None);
    let stamp = session.stamp();
    for change in [
        edit(MotionTarget {
            lane: 0,
            target: Some(parameter_index("seq.rate")),
        }),
        value(4, 1, Some(0.)),
        value(0, 64, Some(0.5)),
        value(0, 0, Some(f32::NAN)),
        edit(ClearMotion(4)),
    ] {
        assert!(session.apply(stamp, &[change]).is_err());
        assert_eq!(state(&session), before);
    }
    session.apply(stamp, &[value(3, 1, None)]).unwrap();
    assert_eq!(
        session.twin_motion_lanes(track, 4).unwrap()[3].values[1],
        None
    );
    session
        .apply(session.stamp(), &[edit(ClearMotion(3))])
        .unwrap();
    assert_eq!(session.twin_motion_lanes(track, 4).unwrap()[3], lanes[0]);
    session.undo(session.stamp()).unwrap();
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), before);
    apply(
        &mut session,
        track,
        TwinEdit::PatternToClip {
            pattern: 4,
            start_beat: 8.,
        },
    );
    let automation = &session.document().manifest()["tracks"][0]["automation"];
    assert_eq!(automation.as_array().unwrap().len(), 1);
    assert_eq!(automation[0]["pluginParamId"], "up.b.ldcut");
    session.undo(session.stamp()).unwrap();
    assert_eq!(state(&session), before);
    session.redo(session.stamp()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Motion.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let loaded = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        loaded
            .twin_motion_lanes(loaded.track_id(0).unwrap(), 4)
            .unwrap(),
        lanes
    );
}

#[test]
fn rack_twin_edits_change_one_chain_and_refuse_a_clip() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::{DeviceKind, RackEdit, twin::TwinSource};

    let twin = || Chain {
        instrument: Child {
            kind: 18,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut nested = RackState::empty(RackKind::Drum);
    nested.chains = vec![twin(), twin()];
    let mut root = RackState::empty(RackKind::Instrument);
    root.chains = vec![twin(), Chain::default()];
    root.chains[1].instrument = Child {
        kind: 4,
        payload: ndms_racks::Payload::Rack(Box::new(nested)),
        ..Default::default()
    };
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&root.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"instrument":{"kind":3,"state":state}}]}))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let add = |pitch| TwinEdit::Sequence {
        pattern: 0,
        change: TwinSequenceEdit::AddNote { step: 2, pitch },
    };
    let commands = [
        Command::EditRack {
            rack,
            edit: RackEdit::EditTwin {
                chain: 0,
                edit: add(61),
            },
        },
        Command::EditNestedDrumRack {
            rack,
            outer_chain: 1,
            edit: RackEdit::EditTwin {
                chain: 1,
                edit: add(72),
            },
        },
    ];
    session.apply(session.stamp(), &commands).unwrap();
    let root = session.rack_state(rack).unwrap();
    let nested = root.chains[1].instrument.payload.rack().unwrap();
    let notes = |child: &Child| {
        let state = TwinSource::Chain(child.payload.bytes().unwrap_or_default());
        session.twin_pattern(state, 0).unwrap().steps[2]
            .notes
            .clone()
    };
    assert_eq!(notes(&root.chains[0].instrument), [61]);
    assert!(notes(&nested.chains[0].instrument).is_empty());
    assert_eq!(notes(&nested.chains[1].instrument), [72]);

    let before = session.document().manifest().clone();
    let clip = TwinEdit::PatternToClip {
        pattern: 0,
        start_beat: 0.0,
    };
    for (chain, edit) in [(0, clip), (1, add(60))] {
        let edit = Command::EditRack {
            rack,
            edit: RackEdit::EditTwin { chain, edit },
        };
        assert!(session.apply(session.stamp(), &[edit]).is_err());
    }
    assert_eq!(*session.document().manifest(), before);
}

/// Nota opens the same card on a rack chain (InstrumentEdit.cs:25-83 at ea4778c2).
#[test]
fn a_twin_on_a_rack_chain_takes_the_edits_of_a_track() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use ndms_session::RackEdit;

    let twin = || Chain {
        instrument: Child {
            kind: 18,
            payload: Payload::Bytes(FACTORY.to_vec()),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![Chain::default(), twin()];
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let document = document
        .with_manifest(json!({"formatVersion":39,
            "tracks":[{"type":1,"instrument":{"kind":3,"state":reference},"midiClips":[]}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let rack = session
        .device_id(track, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    let chain = |edit| Command::EditRack {
        rack,
        edit: RackEdit::EditTwin { chain: 1, edit },
    };
    let bytes = |session: &ProjectSession| {
        let state = session.rack_state(rack).unwrap();
        state.chains[1].instrument.payload.bytes().unwrap().to_vec()
    };
    let (mut alone, single) = new(FACTORY);
    let edits = [
        TwinEdit::ReplacePattern {
            pattern: 2,
            steps: vec![note(&[60, 64], 90, 80), note(&[67], 100, 50)],
            play: true,
        },
        TwinEdit::Sequence {
            pattern: 2,
            change: TwinSequenceEdit::Length(8),
        },
        TwinEdit::CopySide {
            part: TwinPart::Lower,
            operation: TwinCopy::Swap,
        },
        TwinEdit::SetRoute {
            part: TwinPart::Lower,
            slot: None,
            source: 1,
            destination: 1,
            depth_a: 0.75,
            depth_b: 0.25,
        },
    ];
    for edit in edits {
        apply(&mut alone, single, edit.clone());
        session.apply(session.stamp(), &[chain(edit)]).unwrap();
        assert_eq!(bytes(&session), state(&alone));
    }
    let routes = |session: &ProjectSession| {
        let state = bytes(session);
        let routes = session.twin_routes(TwinSource::Chain(&state), TwinPart::Lower);
        routes.unwrap().len()
    };
    let edited = routes(&session);
    session.undo(session.stamp()).unwrap();
    assert_eq!(routes(&session) + 1, edited);
}
