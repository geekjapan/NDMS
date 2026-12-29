// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_instruments::REGISTRATIONS;
use ndms_project::ProjectDocument;
use ndms_session::{
    AutomationBreakpoint, AutomationLaneKey, AutomationTarget, Command, DeviceKind,
    ParameterCheckpoint, ProjectSession, RhythmEdit, RhythmMacroDestination,
};
use serde_json::json;

fn session() -> ProjectSession {
    ProjectSession::new(ProjectDocument::new().with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":12},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":36,"start":0,"length":0.25,"velocity":0.8}]}]}]
    })).unwrap())
}

fn render(doc: &ProjectDocument) -> Vec<[f32; 2]> {
    let mut samples = vec![[0.; 2]; 8192];
    assert!(ndms_engine::Renderer::render_audition(doc, 48000, &mut samples, || false).unwrap());
    samples
}

#[test]
fn every_rhythm_card_parameter_records_as_one_named_lane() {
    let mut s = session();
    let track = s.track_id(0).unwrap();
    let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let params = REGISTRATIONS
        .iter()
        .find(|r| r.kind == 12)
        .unwrap()
        .parameters;
    assert_eq!(params.len(), 95);
    let mut writes = Vec::new();
    for (i, param) in params.iter().enumerate() {
        let edit = match i {
            85..=92 => RhythmEdit::SetMacro {
                index: (i - 85) as u8,
                name: None,
                value: Some(0.75),
            },
            93 => RhythmEdit::SelectBank { bank: 3 },
            _ => RhythmEdit::SetParameters {
                values: vec![(i, 0.75)],
            },
        };
        let command = Command::EditRhythm { track, edit };
        let value = if i == 93 { 1. } else { 0.75 };
        assert_eq!(
            s.recordable_parameter(&command),
            Some((AutomationTarget::Device { device, param: i }, value)),
            "{}",
            param.id
        );
        writes.push((
            command,
            vec![AutomationBreakpoint {
                beat: 0.25,
                value,
                curve: 0.,
            }],
        ));
    }
    s.apply_recorded_parameters(s.stamp(), &writes).unwrap();
    let owner = &s.document().manifest()["tracks"][0];
    assert_eq!(owner["automation"].as_array().unwrap().len(), 95);
    for (i, param) in params.iter().enumerate() {
        let lane = &owner["automation"][i];
        assert_eq!(lane["pluginParamId"], param.id);
        assert_eq!(
            AutomationLaneKey::named_instrument(owner, lane),
            Some(AutomationLaneKey(2, -1, i as i64))
        );
    }
    let song = s.document().clone();
    s.undo(s.stamp()).unwrap();
    assert!(s.document().manifest()["tracks"][0]["automation"].is_null());
    s.redo(s.stamp()).unwrap();
    assert_eq!(s.document().manifest(), song.manifest());
    // A single graph drag can take over two lanes in one manual edit.
    s.apply_manual(
        s.stamp(),
        &[Command::EditRhythm {
            track,
            edit: RhythmEdit::SetParameters {
                values: vec![(0, 0.15), (1, 0.35)],
            },
        }],
    )
    .unwrap();
    assert_eq!(s.automation_override_count(), 2);
    let mut lanes: Vec<_> = s.overridden_automation(Some(track)).collect();
    lanes.sort_unstable();
    assert_eq!(lanes, [0, 1]);
}

#[test]
fn resending_a_rhythm_macro_recalls_only_its_targets_and_undo_restores_manual_edits() {
    for dedicated in [false, true] {
        let mut s = session();
        let track = s.track_id(0).unwrap();
        let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let edit = |edit| Command::EditRhythm { track, edit };
        let set = |index, value| Command::SetDeviceParameter {
            device,
            index,
            value,
        };
        let turn = |value: f32| {
            if dedicated {
                edit(RhythmEdit::SetMacro {
                    index: 7,
                    name: None,
                    value: Some(value),
                })
            } else {
                set(92, f64::from(value))
            }
        };
        let stamp = s.stamp();
        assert_eq!(s.apply(stamp, &[turn(0.)]).unwrap(), stamp);
        assert!(s.document().manifest()["tracks"][0]["instrument"]["state"].is_null());
        s.apply(
            stamp,
            &[
                edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }),
                edit(RhythmEdit::MapMacro {
                    index: 7,
                    target: RhythmMacroDestination::Parameter { index: 5 },
                    minimum: 0.,
                    maximum: 1.,
                }),
                edit(RhythmEdit::MapMacro {
                    index: 7,
                    target: RhythmMacroDestination::VoiceEffect {
                        voice: 0,
                        device: 0,
                        parameter: 0,
                    },
                    minimum: 0.,
                    maximum: -12.,
                }),
                turn(0.75),
            ],
        )
        .unwrap();
        let gain = |s: &ProjectSession| s.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0];
        let level = |s: &ProjectSession| s.rhythm_state(track).unwrap().parameters[5];
        assert_eq!((level(&s), gain(&s)), (0.75, -9.));
        s.apply(s.stamp(), &[set(5, 0.25), set(6, 0.625)]).unwrap();
        let manual = render(s.document());
        s.apply(s.stamp(), &[turn(0.75)]).unwrap();
        assert_eq!(level(&s), 0.75);
        assert_eq!(s.rhythm_state(track).unwrap().parameters[6], 0.625);
        let recalled = render(s.document());
        assert_ne!(recalled, manual);
        let stamp = s.stamp();
        assert_eq!(s.apply(stamp, &[turn(0.75)]).unwrap(), stamp);
        s.undo(stamp).unwrap();
        assert_eq!(render(s.document()), manual);
        assert_eq!(s.rhythm_state(track).unwrap().parameters[92], 0.75);
        s.redo(s.stamp()).unwrap();
        assert_eq!(render(s.document()), recalled);

        s.apply(
            s.stamp(),
            &[edit(RhythmEdit::SetVoiceFx {
                voice: 0,
                index: 0,
                values: vec![(0, -3.)],
                bypassed: None,
            })],
        )
        .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("manual.nota");
        ndms_storage::save_as(s.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(render(&reopened), render(s.document()));
        assert_ne!(render(&reopened), recalled);
        s.apply(s.stamp(), &[turn(0.75)]).unwrap();
        assert_eq!(gain(&s), -9.);
        assert_eq!(render(s.document()), recalled);
        s.undo(s.stamp()).unwrap();
        assert_eq!(gain(&s), -3.);
    }
}

#[test]
fn mapped_macro_recovers_its_take_and_survives_manual_override_and_reopen() {
    let mut s = session();
    let track = s.track_id(0).unwrap();
    let edit = |edit| Command::EditRhythm { track, edit };
    let turn = |value| {
        edit(RhythmEdit::SetMacro {
            index: 2,
            value: Some(value),
            name: None,
        })
    };
    s.apply(
        s.stamp(),
        &[
            edit(RhythmEdit::AddVoiceFx { voice: 0, kind: 4 }),
            edit(RhythmEdit::MapMacro {
                index: 2,
                target: RhythmMacroDestination::Parameter { index: 5 },
                minimum: 1.,
                maximum: 0.,
            }),
            edit(RhythmEdit::MapMacro {
                index: 2,
                target: RhythmMacroDestination::VoiceEffect {
                    voice: 0,
                    device: 0,
                    parameter: 0,
                },
                minimum: 0.,
                maximum: -12.,
            }),
        ],
    )
    .unwrap();
    let before = s.document().clone();
    let original = render(&before);
    let writes = BTreeMap::from([(
        4,
        vec![(
            turn(1.),
            vec![
                AutomationBreakpoint {
                    beat: 0.0625,
                    value: 0.,
                    curve: 0.,
                },
                AutomationBreakpoint {
                    beat: 0.125,
                    value: 1.,
                    curve: 0.,
                },
            ],
        )],
    )]);
    let checkpoint = s.command_snapshot().checkpoint_parameters(&writes).unwrap();
    let recovered: ParameterCheckpoint =
        serde_json::from_slice(&serde_json::to_vec(&checkpoint).unwrap()).unwrap();
    let fresh = ProjectSession::new(before.clone());
    let take = recovered
        .prepare(&fresh, fresh.stamp(), 4)
        .unwrap()
        .unwrap();
    s.apply_recorded_parameters(s.stamp(), &writes[&4]).unwrap();
    let recorded = s.document().clone();
    let pcm = render(&recorded);
    assert_eq!(pcm, render(take.document()));
    assert_eq!(&pcm[..1500], &original[..1500]);
    assert!(original[4096..].iter().flatten().any(|v| v.abs() > 0.001));
    assert!(pcm[4096..].iter().flatten().all(|v| *v == 0.));
    assert_eq!(s.rhythm_voice_fx(track, 0).unwrap()[0].parameters[0], -12.);
    assert_eq!(s.rhythm_state(track).unwrap().parameters[5], 0.);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
    s.redo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), pcm);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("rhythm.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(render(&reopened), pcm);
    assert_eq!(
        reopened.manifest()["tracks"][0]["automation"][0]["pluginParamId"],
        "macro3"
    );
    s.apply_manual(s.stamp(), &[turn(0.)]).unwrap();
    assert_eq!(s.automation_override_count(), 1);
    assert_eq!(render(&s.playback_document().unwrap()), original);
    s.reenable_all_automation(s.stamp()).unwrap();
    assert_eq!(render(&s.playback_document().unwrap()), pcm);
}

#[test]
fn structural_and_invalid_controls_cannot_be_recorded_as_macro_moves() {
    let s = session();
    let track = s.track_id(0).unwrap();
    for edit in [
        RhythmEdit::SetMacro {
            index: 0,
            name: Some("Gain".to_string()),
            value: Some(0.5),
        },
        RhythmEdit::SetMacro {
            index: 8,
            name: None,
            value: Some(0.5),
        },
        RhythmEdit::SetMacro {
            index: 2,
            name: None,
            value: Some(f32::NAN),
        },
        RhythmEdit::SetParameters {
            values: vec![(85, 0.25)],
        },
        RhythmEdit::SetParameters {
            values: vec![(0, 0.25), (1, 0.5)],
        },
        RhythmEdit::SetParameters {
            values: vec![(0, -0.5)],
        },
        RhythmEdit::SelectVoice { voice: 1 },
    ] {
        assert!(
            s.recordable_parameter(&Command::EditRhythm { track, edit })
                .is_none()
        );
    }
}

#[test]
fn replacing_a_kit_rebinds_the_saved_lane_to_the_new_decay_range() {
    use ndms_session::FactoryKitDestination;

    let mut s = session();
    let track = s.track_id(0).unwrap();
    let install = |s: &mut ProjectSession, name| {
        s.prepare_factory_kit(s.stamp(), FactoryKitDestination::Existing(track))
            .unwrap()
            .prepare(name, || false)
            .unwrap()
            .commit(s)
            .unwrap();
    };
    install(&mut s, "kompakt");
    let turn = |track| Command::EditRhythm {
        track,
        edit: RhythmEdit::SetMacro {
            index: 1,
            value: Some(0.),
            name: None,
        },
    };
    s.apply_recorded_parameters(
        s.stamp(),
        &[(
            turn(track),
            vec![AutomationBreakpoint {
                beat: 0.,
                value: 0.,
                curve: 0.,
            }],
        )],
    )
    .unwrap();
    let original = render(s.document());
    assert_eq!(s.rhythm_state(track).unwrap().parameters[1], 0.25);
    let lanes = s.document().manifest()["tracks"][0]["automation"].clone();
    install(&mut s, "micron");
    let updated = render(s.document());
    assert_ne!(updated, original);
    assert_eq!(s.document().manifest()["tracks"][0]["automation"], lanes);
    assert_eq!(s.rhythm_state(track).unwrap().parameters[1], 1.);
    let mut manual = ProjectSession::new(s.document().clone());
    let track = manual.track_id(0).unwrap();
    manual.apply_manual(manual.stamp(), &[turn(track)]).unwrap();
    assert_eq!(manual.rhythm_state(track).unwrap().parameters[1], 0.35);
    assert_eq!(manual.automation_override_count(), 1);
    assert_eq!(render(&manual.playback_document().unwrap()), updated);
    s.undo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), original);
    s.redo(s.stamp()).unwrap();
    assert_eq!(render(s.document()), updated);
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("replacement.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    assert_eq!(render(&ProjectDocument::open(&path).unwrap()), updated);
}
