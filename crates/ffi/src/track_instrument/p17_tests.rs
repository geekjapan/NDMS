// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::path::Path;

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
use ndms_media::Audio;
use ndms_project::ProjectDocument;

use super::*;
use crate::{
    devices::nota_track_instrument_kind,
    nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
    nota_transport_is_playing, nota_transport_play, nota_transport_stop,
    plugin_host::device::{nota_plugin_param_get, nota_plugin_param_set},
    tracks::nota_engine_duplicate_track,
};

struct TestEngine(*mut NotaEngine);

impl TestEngine {
    fn new() -> Self {
        let handle = nota_engine_create();
        assert!(!handle.is_null());
        Self(handle)
    }

    fn render(&self, output: &mut [[f32; 2]], rate: f64) {
        assert_eq!(
            unsafe {
                nota_engine_render_offline_at(
                    self.0,
                    output.as_mut_ptr().cast(),
                    output.len() as i32,
                    rate,
                )
            },
            NotaResult::Ok
        );
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
    }

    fn install(&self, document: ProjectDocument) {
        assert!(access(self.0, false, false, |engine| {
            engine.edit_document(false, |_| Ok((document, ()))).is_ok()
        }));
    }
}

impl Drop for TestEngine {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[test]
fn duplicated_p17_instruments_keep_independent_parameters_after_reopen() {
    let engine = TestEngine::new();
    let mut pairs = Vec::new();
    for device in REGISTRATIONS.iter().filter(|device| device.kind >= 2) {
        let original = by_name(engine.0, device.slug);
        assert!(original > 0, "{}", device.slug);
        let set = |track, value| nota_plugin_param_set(engine.0, track, -1, 0, value);
        let read = |track| nota_plugin_param_get(engine.0, track, -1, 0);

        assert_eq!(set(original, 0.0), NotaResult::Ok, "{}", device.slug);
        assert_eq!(read(original), 0.0, "{}", device.slug);
        let duplicate = nota_engine_duplicate_track(engine.0, original);
        assert!(duplicate > 0 && duplicate != original, "{}", device.slug);
        assert_eq!(nota_track_instrument_kind(engine.0, duplicate), device.kind);
        assert_eq!(read(duplicate), 0.0, "{}", device.slug);
        assert_eq!(set(duplicate, 1.0), NotaResult::Ok, "{}", device.slug);
        assert_eq!(read(duplicate), 1.0, "{}", device.slug);
        assert_eq!(read(original), 0.0, "{}", device.slug);
        pairs.push((original, duplicate, device));
    }

    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("Duplicates.nota");
    assert!(access(engine.0, false, false, |engine| {
        ndms_storage::save_as(engine.document(), &path).is_ok()
    }));
    drop(engine);

    let reopened = ProjectDocument::open(&path).unwrap();
    let engine = TestEngine::new();
    for &(original, duplicate, _) in &pairs {
        assert_eq!(nota_engine_add_empty_instrument_track(engine.0), original);
        assert_eq!(nota_engine_add_empty_instrument_track(engine.0), duplicate);
    }
    engine.install(reopened);
    for (original, duplicate, device) in pairs {
        assert_eq!(nota_track_instrument_kind(engine.0, original), device.kind);
        assert_eq!(nota_track_instrument_kind(engine.0, duplicate), device.kind);
        assert_eq!(
            nota_plugin_param_get(engine.0, original, -1, 0),
            0.0,
            "{}",
            device.slug
        );
        assert_eq!(
            nota_plugin_param_get(engine.0, duplicate, -1, 0),
            1.0,
            "{}",
            device.slug
        );
    }
}

#[test]
fn stopping_transport_cuts_a_sustained_arrangement_note() {
    let take = |pedal| {
        let engine = TestEngine::new();
        let track = access(engine.0, 0, 0, |engine| {
            let mut track = row(json!({"kind": 6}));
            track["midiClips"] = json!([{
                "startBeat": 0.0, "lengthBeats": 4.0, "active": true,
                "notes": [{"pitch": 60, "start": 0.0, "length": 0.125, "velocity": 0.8}],
                "controllers": [{"ctl": 64, "beats":[0.0], "values":[pedal], "curves":[0.0]}]
            }]);
            engine.add_track_row(track).unwrap()
        });
        let volt = REGISTRATIONS
            .iter()
            .find(|device| device.kind == 6)
            .unwrap();
        let release = volt
            .parameters
            .iter()
            .position(|param| param.id == "release")
            .unwrap();
        assert_eq!(
            nota_plugin_param_set(engine.0, track, -1, release as i32, 0.0),
            NotaResult::Ok
        );

        let mut output = [[0.0; 2]; 4096];
        assert_eq!(nota_transport_play(engine.0), NotaResult::Ok);
        engine.render(&mut output, 48_000.0);
        (engine, output)
    };
    let (_, released) = take(0.0);
    let (engine, held) = take(1.0);
    assert!(
        released[..3000]
            .iter()
            .flatten()
            .any(|value| value.abs() > 1e-4)
    );
    assert!(
        released[3600..]
            .iter()
            .flatten()
            .all(|value| value.abs() < 1e-6)
    );
    assert!(
        held[3600..]
            .iter()
            .flatten()
            .any(|value| value.abs() > 1e-4)
    );
    assert_ne!(nota_transport_is_playing(engine.0), 0);
    assert_eq!(nota_transport_stop(engine.0), NotaResult::Ok);
    let mut output = held;
    engine.render(&mut output, 48_000.0);
    assert_eq!(nota_transport_is_playing(engine.0), 0);
    assert!(output.iter().all(|frame| *frame == [0.0; 2]));
}

fn with_tone(document: &ProjectDocument, folder: &Path) -> ProjectDocument {
    let path = folder.join("tone.wav");
    Audio {
        sample_rate: 48_000,
        frames: (0..48_000)
            .map(|i| {
                let phase = std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0;
                [phase.sin() * 0.5; 2]
            })
            .collect(),
    }
    .write_wav_with_channels(&path, 1)
    .unwrap();
    let document = document.with_sample_file(folder, &path).unwrap();
    let program = "mosaic 1\nfile bundleSample:0\nzone f=0 root=60\n";
    let bytes = ndms_instruments::with_mosaic_program(None, program).unwrap();
    let (document, state) = document.with_plugin_state(&bytes).unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"]["state"] = json!(state);
    manifest["tracks"][0]["instrument"]["mosaicSamples"] =
        json!([{"sample": path.canonicalize().unwrap()}]);
    document.with_manifest(manifest).unwrap()
}

#[test]
fn changing_offline_rate_discards_active_voices_and_uses_the_new_rate() {
    let scratch = tempfile::tempdir().unwrap();
    for device in REGISTRATIONS.iter().filter(|device| device.kind >= 2) {
        let changed = TestEngine::new();
        let track = by_name(changed.0, device.slug);
        let fresh = TestEngine::new();
        assert_eq!(by_name(fresh.0, device.slug), track);
        if device.kind == 8 {
            let quantize = device
                .parameters
                .iter()
                .position(|param| param.id == "quantize")
                .unwrap();
            for engine in [&fresh, &changed] {
                assert_eq!(
                    nota_plugin_param_set(engine.0, track, -1, quantize as i32, 0.0),
                    NotaResult::Ok
                );
            }
        }
        if device.kind == 17 {
            let mut document = None;
            access(changed.0, (), (), |engine| {
                document = Some(engine.document().clone());
            });
            let document = with_tone(&document.unwrap(), scratch.path());
            changed.install(document.clone());
            fresh.install(document);
        }
        let pitch = if device.kind == 12 { 36 } else { 60 };
        // Queue render events directly to isolate old voices from held-note replay.
        let play = |handle| {
            assert!(access(handle, false, false, |engine| {
                engine
                    .route_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                        frame_offset: 0,
                        track: 0,
                        role: 0,
                        channel: 0,
                        kind: LiveMidiKind::NoteOn {
                            note_id: 1,
                            pitch,
                            velocity: ndms_midi::normalized_velocity(102),
                        },
                    })])
                    .is_ok()
            }));
        };
        let mut before = [[0.0; 2]; 4096];
        changed.render(&mut before, 44_100.0);
        play(changed.0);
        changed.render(&mut before, 44_100.0);
        assert!(
            before.iter().flatten().any(|sample| sample.abs() > 1e-4),
            "{}",
            device.slug
        );

        let mut after = [[0.0; 2]; 4096];
        changed.render(&mut after, 96_000.0);
        assert!(
            after.iter().all(|frame| *frame == [0.0; 2]),
            "{}",
            device.slug
        );

        let mut expected = [[0.0; 2]; 4096];
        fresh.render(&mut expected, 96_000.0);
        play(fresh.0);
        play(changed.0);
        fresh.render(&mut expected, 96_000.0);
        changed.render(&mut after, 96_000.0);
        assert!(
            expected.iter().flatten().any(|sample| sample.abs() > 1e-4),
            "{}",
            device.slug
        );
        assert!(
            after == expected,
            "{} differs from a fresh renderer at the new rate",
            device.slug
        );
    }
}
