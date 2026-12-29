// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, DeviceKind, ProjectSession, RhythmEdit, RhythmRow, RhythmStep, SampleInstrumentKind,
};
use serde_json::json;

fn legacy() -> (Vec<u8>, Vec<u8>) {
    let mut bytes = b"RTH3".to_vec();
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|reg| reg.kind == 12)
        .unwrap();
    bytes.extend(
        registration
            .parameters
            .iter()
            .take(93)
            .flat_map(|parameter| parameter.default.to_le_bytes()),
    );
    bytes[4..8].copy_from_slice(&0x7fc01234_u32.to_le_bytes());
    bytes.extend([2, 3, 0xf5, 0x9c]);
    let step = bytes.len() + (2 * 8 * 16 + 5 * 16 + 9) * 3;
    bytes.resize(bytes.len() + 4 * 8 * 16 * 3 + 8, 0);
    bytes[step..step + 3].copy_from_slice(&[1, 173, 1]);

    let mut suffix = b"RFX1".to_vec();
    suffix.extend([1, 4, 0, 0, 0, 1, 0, 0, 0, 0]);
    suffix.extend([0; 7]);
    suffix.extend(4u32.to_le_bytes());
    suffix.extend(b"kit!");
    suffix.extend(b"RMC1");
    suffix.extend(0u32.to_le_bytes());
    suffix.extend([0; 32]);
    suffix.extend(b"RDS1");
    suffix.extend(5u32.to_le_bytes());
    suffix.extend([0x9c, 0xc1, 0x61, 0x82, 0x13]);
    bytes.extend(&suffix);
    (bytes, suffix)
}

fn stage(bytes: &[u8]) -> ProjectSession {
    let base = ProjectDocument::new();
    let (base, path) = base.with_plugin_state(bytes).unwrap();
    let mut manifest = base.manifest().clone();
    manifest["tracks"] = json!([{"type":1,
        "instrument":{"kind":12,"state":path,"future":{"keep":{"amount":13}}}}]);
    ProjectSession::new(base.with_manifest(manifest).unwrap())
}

fn bytes(session: &ProjectSession) -> Vec<u8> {
    let document = session.document();
    let reference = document.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    std::fs::read(document.resolve_bundle_file(reference).unwrap()).unwrap()
}

#[test]
fn legacy_rhythm_edits_preserve_raw_suffix_reserved_bytes_and_step_velocity() {
    let (original, suffix) = legacy();
    let mut session = stage(&original);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let start = session.stamp();
    let before = session.rhythm_state(track).unwrap();
    assert_eq!((before.current_bank, before.selected_voice), (2, 3));
    assert_eq!(before.banks[2][5][9].velocity, 173.0 / 255.);
    let cmd = |edit| Command::EditRhythm { track, edit };
    let selected = session
        .preview(
            start,
            &[
                cmd(RhythmEdit::SelectVoice { voice: 5 }),
                cmd(RhythmEdit::CopyBank { from: 2, to: 1 }),
                cmd(RhythmEdit::SelectBank { bank: 1 }),
                cmd(RhythmEdit::ClearVoice { voice: 5 }),
                cmd(RhythmEdit::SetParameters {
                    values: vec![(94, 1.)],
                }),
                cmd(RhythmEdit::SetStep {
                    voice: 1,
                    index: 2,
                    step: RhythmStep {
                        on: true,
                        accent: true,
                        velocity: 0.7,
                    },
                }),
            ],
        )
        .unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), before);
    let updated = selected.rhythm_state(track).unwrap();
    assert_eq!((updated.current_bank, updated.selected_voice), (1, 5));
    assert!(!updated.banks[1][5][9].on);
    assert_eq!(updated.banks[1][5][9].velocity, 173.0 / 255.);
    assert_eq!(updated.banks[1][1][2].velocity, 179.0 / 255.);
    assert!(updated.banks[1][1][2].accent);
    session.commit_preview(selected).unwrap();
    let after = bytes(&session);
    assert_eq!(&after[..4], b"RTH4");
    assert_eq!(&after[4..8], &original[4..8]);
    assert_eq!(&after[4 + 95 * 4 + 2..4 + 95 * 4 + 4], &[0xf5, 0x9c]);
    assert!(after.ends_with(&suffix));
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["future"]["keep"]["amount"],
        13
    );
    assert_eq!(
        session.device_id(track, DeviceKind::Instrument, 0),
        Some(device)
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(bytes(&session), original);
    assert_eq!(session.rhythm_state(track).unwrap(), before);
    assert!(
        session
            .apply(start, &[cmd(RhythmEdit::SelectBank { bank: 1 })])
            .is_err()
    );

    let row = RhythmRow {
        voice: 0,
        steps: [RhythmStep {
            on: false,
            velocity: 0.,
            accent: false,
        }; 16],
    };
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[
                    cmd(RhythmEdit::SelectVoice { voice: 7 }),
                    cmd(RhythmEdit::ReplacePattern {
                        rows: vec![row.clone(), row]
                    })
                ]
            )
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(bytes(&session), original);
    assert!(session.can_redo());
    session.redo(stamp).unwrap();
    assert_eq!(bytes(&session), after);
}

#[test]
fn sample_toggle_updates_manifest_with_known_reference_and_roundtrips_bytes() {
    let (stored, tail) = legacy();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("source.nota");
    std::fs::create_dir(&bundle).unwrap();
    let samples = bundle.join("samples");
    std::fs::create_dir(&samples).unwrap();
    ndms_media::Audio {
        sample_rate: 48000,
        frames: vec![[0.01, 0.01]; 64],
    }
    .write_wav_with_channels(&samples.join("test.wav"), 1)
    .unwrap();
    std::fs::write(
        bundle.join("project.json"),
        br#"{"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":12}}]}"#,
    )
    .unwrap();
    let document = ProjectDocument::open(&bundle).unwrap();
    let (document, reference) = document.with_plugin_state(&stored).unwrap();
    let mut raw = document.manifest().clone();
    raw["tracks"][0]["instrument"]["state"] = json!(reference);
    raw["tracks"][0]["instrument"]["voiceSamples"] = json!([
        {"voice":2,"sample":"","future":42},
        {"voice":3,"sample":null},
        {"voice":2,"sample":"samples/test.wav","synth":true,"extra":17},
        {"voice":3}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(raw).unwrap());
    let track = session.track_id(0).unwrap();
    let edit = |voice, sample| Command::EditRhythm {
        track,
        edit: RhythmEdit::SetVoiceSource { voice, sample },
    };
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[edit(3, true)]).is_err());
    assert_eq!(session.stamp(), stamp);
    session.apply(stamp, &[edit(2, true)]).unwrap();
    assert!(session.rhythm_state(track).unwrap().sample_sources[2]);
    let sample = &session.document().manifest()["tracks"][0]["instrument"]["voiceSamples"][2];
    assert_eq!(sample["extra"], 17);
    assert_eq!(sample["synth"], false);
    assert!(bytes(&session).ends_with(&tail));
    let destination = tempfile::tempdir().unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &destination.path().join("saved.nota")).unwrap();
    let rows = &saved.manifest()["tracks"][0]["instrument"]["voiceSamples"];
    assert_eq!(rows[0], json!({"voice":2,"sample":"","future":42}));
    assert_eq!(rows[1], json!({"voice":3,"sample":null}));
    assert_eq!(rows[3], json!({"voice":3}));
    session.mark_saved_as(saved).unwrap();
    assert!(session.rhythm_state(track).unwrap().sample_sources[2]);
    session.undo(session.stamp()).unwrap();
    assert!(!session.rhythm_state(track).unwrap().sample_sources[2]);
    assert_eq!(bytes(&session), stored);
    assert!(session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
}

#[test]
fn root_edit_keeps_sample_settings_and_checks_instrument_family() {
    let base = ProjectDocument::new();
    let mut raw = base.manifest().clone();
    raw["tracks"] = json!([
        {"type":1,"instrument":{"kind":1,"sampler":{"rootNote":60,"loop":true,"extra":42}}},
        {"type":1,"instrument":{"kind":10,"sampler":{"rootNote":59,"params":[0.05],"extra":43}}},
    ]);
    let mut session = ProjectSession::new(base.with_manifest(raw).unwrap());
    let sampler = session.track_id(0).unwrap();
    let grain = session.track_id(1).unwrap();
    let stamp = session.stamp();
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetSampleRoot {
                    track: sampler,
                    kind: SampleInstrumentKind::Grain,
                    root: 8
                }]
            )
            .is_err()
    );
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetSampleRoot {
                    track: grain,
                    kind: SampleInstrumentKind::Grain,
                    root: 128
                }]
            )
            .is_err()
    );
    session
        .apply(
            stamp,
            &[
                Command::SetSampleRoot {
                    track: sampler,
                    kind: SampleInstrumentKind::Sampler,
                    root: 48,
                },
                Command::SetSampleRoot {
                    track: grain,
                    kind: SampleInstrumentKind::Grain,
                    root: 36,
                },
            ],
        )
        .unwrap();
    let current = session.document().manifest();
    assert_eq!(
        current["tracks"][0]["instrument"]["sampler"],
        json!({"rootNote":48,"loop":true,"extra":42})
    );
    assert_eq!(
        current["tracks"][1]["instrument"]["sampler"],
        json!({"rootNote":36,"params":[0.05],"extra":43})
    );
    session.undo(session.stamp()).unwrap();
    assert!(!session.is_dirty());
    session.redo(session.stamp()).unwrap();
    assert!(session.is_dirty());
}

fn synthetic_hit(level: f32) -> ndms_project::PreparedAudio {
    ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[level; 2]; 128],
        }),
        1,
    )
    .unwrap()
}

#[test]
fn replaced_rhythm_audio_stays_available_to_other_pads_and_undo_only() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":12}}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let a = synthetic_hit(0.25);
    let b = synthetic_hit(-0.5);
    for (voice, asset, grants) in [(0, &a, 1), (1, &a, 1), (0, &b, 2), (1, &b, 1)] {
        session
            .assign_prepared_sample(
                session.stamp(),
                ndms_session::PreparedSampleTarget::RhythmVoice { track, voice },
                asset.clone(),
                60,
                "Sample 1",
            )
            .unwrap();
        assert_eq!(session.document().sample_files().count(), grants);
    }
    assert!(session.document().prepared_audio(a.path()).is_none());
    session.undo(session.stamp()).unwrap();
    assert!(session.document().prepared_audio(a.path()).is_some());
    assert!(session.document().prepared_audio(b.path()).is_some());
    session.redo(session.stamp()).unwrap();
    assert!(session.document().prepared_audio(a.path()).is_none());
    assert!(session.document().prepared_audio(b.path()).is_some());
}

#[test]
fn replacing_a_missing_rhythm_sample_keeps_voice_metadata_and_undo_restores_the_reference() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{
            "kind":12,"voiceSamples":[
                {"voice":2,"sample":"samples/missing.wav","synth":true,"name":"Old",
                 "source":"obsolete.wav","extra":{"color":17}},
                {"voice":2,"sample":"","future":42}
            ]
        }}]}))
        .unwrap();
    let before = document.manifest().clone();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let asset = synthetic_hit(0.25);
    session
        .assign_prepared_sample(
            session.stamp(),
            ndms_session::PreparedSampleTarget::RhythmVoice { track, voice: 2 },
            asset,
            60,
            "Sample 3",
        )
        .unwrap();
    let check = |document: &ProjectDocument| {
        assert!(document.warnings().is_empty(), "{:?}", document.warnings());
        let rows = &document.manifest()["tracks"][0]["instrument"]["voiceSamples"];
        assert_eq!(rows[0]["extra"], json!({"color":17}));
        assert_eq!(rows[0]["name"], "Sample 3");
        assert_eq!(rows[0]["synth"], false);
        assert!(rows[0].get("source").is_none());
        assert_eq!(rows[1], json!({"voice":2,"sample":"","future":42}));
    };
    check(session.document());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.document().warnings().is_empty());
    session.redo(session.stamp()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("restored.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    check(&ProjectDocument::open(&bundle).unwrap());
}

// Nota loads the rows in order: a pad outside the machine is ignored, an absent one is zero and the
// last row for a pad wins (ProjectService.cs 1025, RhythmMachine.cpp 278).
#[test]
fn rhythm_rows_with_repeated_or_unknown_pads_stay_editable() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[{"type":1,"instrument":{
            "kind":12,"voiceSamples":[
                {"voice":2,"sample":"samples/first.wav","synth":true},
                {"voice":99,"sample":"samples/other.wav"},
                {"voice":2,"sample":"samples/last.wav"},
                {"sample":"samples/kick.wav"}
            ]
        }}]}))
        .unwrap();
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let sources = session.rhythm_state(track).unwrap().sample_sources;
    assert_eq!(
        sources,
        [true, false, true, false, false, false, false, false]
    );
    let edit = Command::EditRhythm {
        track,
        edit: RhythmEdit::SetVoiceSource {
            voice: 2,
            sample: false,
        },
    };
    session.apply(session.stamp(), &[edit]).unwrap();
    let rows = &session.document().manifest()["tracks"][0]["instrument"]["voiceSamples"];
    assert_eq!(rows[0]["synth"], true);
    assert_eq!(rows[2]["synth"], true);
    assert!(!session.rhythm_state(track).unwrap().sample_sources[2]);
}

#[test]
fn rhythm_save_keeps_blank_voice_rows_and_refuses_a_missing_asset() {
    for (sample, can_save) in [
        (json!(""), true),
        (json!(null), true),
        (json!("samples/gone.wav"), false),
    ] {
        let base = ProjectDocument::new();
        let mut raw = base.manifest().clone();
        raw["tracks"] = json!([{"type":1,"instrument":{"kind":12,
            "voiceSamples":[{"voice":1,"sample":sample,"future":7}]}}]);
        let document = base.with_manifest(raw).unwrap();
        assert_eq!(
            document.warnings().is_empty(),
            can_save,
            "{:?}",
            document.warnings()
        );
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("kit.nota");
        let result = ndms_storage::save_as(&document, &destination);
        if can_save {
            result.unwrap();
            let saved = ProjectDocument::open(&destination).unwrap();
            assert_eq!(saved.manifest()["tracks"], document.manifest()["tracks"]);
        } else {
            assert!(result.is_err());
            assert!(!destination.exists());
        }
    }
}
