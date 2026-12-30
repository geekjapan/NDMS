// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_instruments::{REGISTRATIONS, read_parameter_values};
use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession,
    preset::{PresetTarget, factory_catalog, state},
    twin::{TwinEdit, TwinPattern, TwinStep},
};
use serde_json::json;

const TWIN: i32 = 18;

fn control(id: &str) -> usize {
    REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == TWIN)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == id)
        .unwrap()
}

fn snapshot(session: &ProjectSession) -> (Vec<f32>, TwinPattern) {
    let document = session.document();
    let instrument = &document.manifest()["tracks"][0]["instrument"];
    (
        read_parameter_values(document, instrument).unwrap(),
        session
            .twin_pattern(session.track_id(0).unwrap(), 3)
            .unwrap(),
    )
}

fn audition(session: &ProjectSession) -> Vec<[f32; 2]> {
    let mut pcm = vec![[0.; 2]; 12_288];
    assert!(Renderer::render_audition(session.document(), 48_000, &mut pcm, || false).unwrap());
    assert!(pcm.iter().flatten().all(|sample| sample.is_finite()));
    pcm
}

#[test]
fn twin_factory_split_recalls_both_parts_preserves_pattern_and_reopens_audibly() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":TWIN},"midiClips":[{
                "startBeat":0,"lengthBeats":1,"notes":[{
                    "pitch":55,"start":0,"length":1,"velocity":0.8
                }]
            }]}]
        }))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditTwin {
                    track,
                    edit: TwinEdit::ReplacePattern {
                        pattern: 3,
                        steps: vec![TwinStep {
                            notes: vec![61],
                            velocity: 83,
                            gate: 42,
                        }],
                        play: true,
                    },
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("lo.a.mmres"),
                    value: 0.21,
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("padx"),
                    value: 0.75,
                },
                Command::SetDeviceParameter {
                    device,
                    index: control("view"),
                    value: 1.0,
                },
            ],
        )
        .unwrap();
    let before = snapshot(&session);
    for (id, edited) in [("lo.a.mmres", 0.21), ("padx", 0.75), ("view", 1.0)] {
        assert_eq!(before.0[control(id)], edited, "{id}");
    }
    assert!(before.1.sequencer_on);
    assert_eq!(before.1.steps[0].notes, [61]);
    let original_pcm = audition(&session);

    let preset = factory_catalog()
        .iter()
        .find(|row| row.id == "twin/Bass + Pad Split")
        .unwrap();
    assert_eq!(
        (preset.kind, preset.builtin_kind, preset.category.as_str()),
        (DeviceKind::Instrument, TWIN, "Split & Layer")
    );
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(true).unwrap(),
                tag: Some((preset.id.clone(), preset.name().into())),
            }],
        )
        .unwrap();
    let recalled = snapshot(&session);
    // Nota ea4778c2, FactoryPresetCatalog.cs: TwParts("Bass + Pad Split").
    for (id, expected) in [
        ("mode", 1.0),
        ("splitkey", 48.0 / 127.0),
        ("share", 0.25),
        ("lo.a.mmres", 0.5),
        ("lo.b.mmres", 0.7),
        ("up.a.ldcut", 0.6),
        ("up.b.ldcut", 0.78),
        ("up.a.o2level", 0.8),
        ("up.b.o2level", 0.8),
        ("padx", 0.5),
        ("view", 1.0),
    ] {
        assert_eq!(recalled.0[control(id)], expected, "{id}");
    }
    assert_eq!(recalled.1.steps, before.1.steps);
    assert!(!recalled.1.sequencer_on);
    let pcm = audition(&session);
    assert!(pcm.iter().flatten().any(|sample| sample.abs() > 1e-4));
    assert_ne!(pcm, original_pcm);

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("twin.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(snapshot(&reopened), recalled);
    let tag = state(
        &reopened,
        reopened.track_id(0).unwrap(),
        DeviceKind::Instrument,
        0,
    );
    assert_eq!(
        (tag.id.as_str(), tag.name.as_str(), tag.modified),
        (preset.id.as_str(), preset.name(), false)
    );
    assert_eq!(audition(&reopened), pcm);

    session.undo(session.stamp()).unwrap();
    assert_eq!(snapshot(&session), before);
    assert!(
        state(&session, track, DeviceKind::Instrument, 0)
            .id
            .is_empty()
    );
    assert_eq!(audition(&session), original_pcm);
    session.redo(session.stamp()).unwrap();
    assert_eq!(snapshot(&session), recalled);
}

#[test]
fn user_twin_bank_is_params_free_validated_and_recalled_in_a_single_undo() {
    use ndms_instruments::twin_authoring::{PresetPatterns, TwinProgram};
    use ndms_session::{
        preset::{PresetPatch, capture},
        twin::TwinSequenceEdit as Edit,
    };
    let make = || {
        ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":TWIN}}]
                }))
                .unwrap(),
        )
    };
    let mut donor = make();
    let track = donor.track_id(0).unwrap();
    let change = |change| Command::EditTwin {
        track,
        edit: TwinEdit::Sequence { pattern: 3, change },
    };
    donor
        .apply(
            donor.stamp(),
            &[
                Command::EditTwin {
                    track,
                    edit: TwinEdit::ReplacePattern {
                        pattern: 3,
                        steps: vec![TwinStep {
                            notes: vec![4],
                            velocity: 22,
                            gate: 72,
                        }],
                        play: true,
                    },
                },
                change(Edit::MotionTarget {
                    lane: 3,
                    target: Some(control("padz")),
                }),
                change(Edit::MotionValue {
                    lane: 3,
                    step: 0,
                    value: Some(0.25),
                }),
                Command::SetDeviceParameter {
                    device: donor.device_id(track, DeviceKind::Instrument, 0).unwrap(),
                    index: control("up.b.mmcut"),
                    value: 0.8,
                },
            ],
        )
        .unwrap();
    let (kind, values) = capture(&donor, track, DeviceKind::Instrument, 0).unwrap();
    let values = values.into_iter().map(f64::from).collect::<Vec<_>>();
    let doc = donor.document();
    let program =
        TwinProgram::from_instrument(doc, &doc.manifest()["tracks"][0]["instrument"]).unwrap();
    let bank = program.preset_patterns().unwrap();
    assert_eq!(&bank.bytes()[..8], b"TWN1\0\0\0\0");
    assert_eq!(&bank.bytes()[12..16], b"TWP1");
    for index in [0, 4, 8, 12] {
        let mut invalid = bank.bytes().to_vec();
        invalid[index] ^= 1;
        assert!(PresetPatterns::from_bytes(invalid).is_err());
    }
    assert!(PresetPatterns::from_bytes(bank.bytes()[1..].to_vec()).is_err());
    let patch = PresetPatch::from_values(DeviceKind::Instrument, kind, &values)
        .unwrap()
        .with_twin_patterns(bank.clone())
        .unwrap();
    // A rack chain takes the controls and the patterns too (PresetService.cs:191-200).
    assert!(patch.rack_parameters().is_some());
    assert!(patch.twin_patterns().is_some());
    assert!(
        PresetPatch::factory(DeviceKind::Instrument, 0, &Default::default(), true)
            .unwrap()
            .with_twin_patterns(bank)
            .is_none()
    );
    let mut dest = make();
    let track = dest.track_id(0).unwrap();
    dest.apply(
        dest.stamp(),
        &[Command::SetDeviceParameter {
            device: dest.device_id(track, DeviceKind::Instrument, 0).unwrap(),
            index: control("view"),
            value: 1.,
        }],
    )
    .unwrap();
    let before = snapshot(&dest);
    dest.apply(
        dest.stamp(),
        &[Command::ApplyDevicePreset {
            target: PresetTarget::InPlace { track, index: 0 },
            patch,
            tag: None,
        }],
    )
    .unwrap();
    let mut expected = snapshot(&donor);
    expected.0[control("view")] = 1.;
    assert_eq!(snapshot(&dest), expected);
    let mirror = |s: &ProjectSession| s.twin_motion_lanes(s.track_id(0).unwrap(), 3).unwrap();
    assert_eq!(mirror(&dest), mirror(&donor));
    dest.undo(dest.stamp()).unwrap();
    assert_eq!(snapshot(&dest), before);
    dest.redo(dest.stamp()).unwrap();
    assert_eq!(snapshot(&dest), expected);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("recall.nota");
    ndms_storage::save_as(dest.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(snapshot(&reopened), expected);
    assert_eq!(mirror(&reopened), mirror(&donor));
}

#[test]
fn twin_factory_inventory_loads_all_tones_and_only_sequences_bring_notes() {
    use std::collections::BTreeSet;
    let tones = factory_catalog()
        .iter()
        .filter(|row| row.kind == DeviceKind::Instrument && row.builtin_kind == TWIN)
        .collect::<Vec<_>>();
    assert_eq!(
        tones.iter().map(|r| &r.id).collect::<BTreeSet<_>>().len(),
        117
    );
    assert_eq!(
        tones
            .iter()
            .map(|r| &r.category)
            .collect::<BTreeSet<_>>()
            .len(),
        11
    );
    let mut arps = 0;
    for tone in tones {
        let mut session=ProjectSession::new(ProjectDocument::new().with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":TWIN},"midiClips":[{
                "startBeat":0,"lengthBeats":1,"notes":[{"pitch":52,"start":0,"length":0.5,"velocity":0.65}]
            }]}]
        })).unwrap());
        let track = session.track_id(0).unwrap();
        let patch = tone.patch(true).unwrap();
        assert_eq!(patch.values[control("view")], None);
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
        let values = session.twin_parameters(track).unwrap();
        let sequence = include_str!("twin_sequences.txt")
            .split("\n\n")
            .any(|pinned| pinned.lines().next() == Some(tone.name()));
        let arp = values[control("seq.kind")] >= 0.5;
        let first = session.twin_pattern(track, 0).unwrap();
        assert_eq!(
            first.steps.iter().any(|step| !step.notes.is_empty()),
            sequence && !arp,
            "{}",
            tone.id
        );
        assert_eq!(
            session
                .twin_motion_lanes(track, 0)
                .unwrap()
                .iter()
                .any(|lane| lane.target.is_some()),
            matches!(tone.name(), "Morph Sequence" | "Acid Line Seq"),
            "{}",
            tone.id
        );
        if tone.category == "Sequences" {
            // TwSeq turns the sequencer on (FactoryPresetCatalog.cs:3216).
            assert_eq!(
                values[control("seq.on")],
                f32::from(sequence),
                "{}",
                tone.id
            );
            arps += usize::from(arp);
            assert!(
                audition(&session)
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 1e-6),
                "{}",
                tone.id
            );
        }
    }
    assert_eq!(arps, 6);
}

/// Nota ea4778c2, FactoryPresetCatalog.cs: the rows and the motion of each `TwSeq` call.
#[test]
fn factory_sequences_hold_the_notes_gates_and_motion_of_the_original() {
    use ndms_instruments::twin_authoring::{TwinProgram, twin_parameter_index};
    use ndms_racks::{Chain, Child, RackKind, RackState};
    use ndms_session::RackEdit;
    let text = |step: &TwinStep| {
        const NAMES: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        if step.notes.is_empty() {
            assert_eq!((step.velocity, step.gate), (100, 50), "a rest");
            return ".".to_owned();
        }
        let notes: Vec<_> = (step.notes.iter())
            .map(|&note| format!("{}{}", NAMES[usize::from(note % 12)], note / 12 - 1))
            .collect();
        let gate = match step.gate {
            101 => "tie".to_owned(),
            gate => format!("{gate}%"),
        };
        format!("{}:{}:{gate}", notes.join(" "), step.velocity)
    };
    let mut presets = 0;
    for pinned in include_str!("twin_sequences.txt").trim().split("\n\n") {
        let mut lines = pinned.lines();
        let name = lines.next().unwrap();
        let (lane, rows): (Vec<_>, Vec<_>) = lines.partition(|line| line.starts_with("lane"));
        let preset = factory_catalog()
            .iter()
            .find(|row| row.id == format!("twin/{name}"))
            .unwrap();
        let patch = preset.patch(true).unwrap();
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":TWIN}}]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::ApplyDevicePreset {
                    target: PresetTarget::InPlace { track, index: 0 },
                    patch: patch.clone(),
                    tag: None,
                }],
            )
            .unwrap();
        let steps = session.twin_pattern(track, 0).unwrap().steps;
        assert_eq!(steps.iter().map(text).collect::<Vec<_>>(), rows, "{name}");
        let lanes = session.twin_motion_lanes(track, 0).unwrap();
        for (index, target) in lanes.iter().map(|lane| lane.target).enumerate() {
            let expected = (index == 0 && !lane.is_empty()).then_some(21);
            assert_eq!(target, expected, "{name}");
        }
        assert_eq!(twin_parameter_index("lo.morph"), Some(21));
        if let [lane] = lane[..] {
            let values: Vec<f32> = (lane.split(' ').skip(3))
                .map(|value| value.parse().unwrap())
                .collect();
            assert_eq!(lanes[0].smooth, lane.starts_with("lane 21 true"));
            for (step, value) in lanes[0].values.iter().enumerate() {
                let expected = values
                    .get(step)
                    .map(|value| (value * 65534.0).round_ties_even() / 65534.0);
                assert_eq!(*value, expected, "{name} step {step}");
            }
        }
        for other in 1..8 {
            let steps = session.twin_pattern(track, other).unwrap().steps;
            assert_eq!(steps.len(), 16);
            assert!(steps.iter().all(|step| step.notes.is_empty()), "{name}");
        }

        // The same preset on the chain of an Instrument Rack.
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument: Child {
                kind: TWIN,
                ..Child::default()
            },
            ..Chain::default()
        });
        let (document, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let document = document
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"instrument":{"kind":3,"state":reference}}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let load = [
            RackEdit::SetDeviceParameters {
                chain: 0,
                kind: DeviceKind::Instrument,
                slot: 0,
                values: patch.rack_parameters().unwrap(),
            },
            RackEdit::LoadTwinPatterns {
                chain: 0,
                patterns: patch.twin_patterns().unwrap().clone(),
            },
        ]
        .map(|edit| Command::EditRack { rack: device, edit });
        session.apply(session.stamp(), &load).unwrap();
        let rack = session.rack_state(device).unwrap();
        let program = TwinProgram::read(rack.chains[0].instrument.payload.bytes()).unwrap();
        assert_eq!(
            Some(&program.preset_patterns().unwrap()),
            patch.twin_patterns()
        );
        assert_eq!(program.parameters().unwrap()[control("seq.on")], 1.0);
        presets += 1;
    }
    assert_eq!(presets, 16);
}
