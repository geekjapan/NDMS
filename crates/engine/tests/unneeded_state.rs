// SPDX-License-Identifier: AGPL-3.0-only

//! A song may carry state for a device that keeps none. Nota's `setState` does nothing there
//! (Device.h:92-93 and MidiDevice.h:72-73 at ea4778c2), so the song plays as if it had no state.
//! Chamber and Strata keep recorded audio in theirs. `damaged_state.rs` covers a damaged one.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FRAMES: usize = 4_096;

/// Bytes that no reader accepts. The short one is below every header size.
const BLOBS: [&[u8]; 2] = [&[0xa5; 7], &[0xa5; 64]];

struct Song {
    _dir: tempfile::TempDir,
    doc: ProjectDocument,
}

impl Song {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("synthetic.nota");
        fs::create_dir_all(root.join("samples")).unwrap();
        Audio {
            sample_rate: RATE,
            frames: (0..FRAMES)
                .map(|i| {
                    let phase = i as f32 * std::f32::consts::TAU / RATE as f32;
                    [(phase * 220.0).sin() * 0.3, (phase * 331.0).sin() * 0.2]
                })
                .collect(),
        }
        .write_wav(&root.join("samples/tone.wav"))
        .unwrap();
        fs::write(
            root.join("project.json"),
            r#"{"formatVersion":39,"tracks":[]}"#,
        )
        .unwrap();
        let doc = ProjectDocument::open(&root).unwrap();
        Self { _dir: dir, doc }
    }

    fn audio_track() -> Value {
        json!({"audioClips":[{"sample":"samples/tone.wav","startBeat":0}],"devices":[]})
    }

    fn note_track(instrument: Value) -> Value {
        json!({
            "type":1, "instrument":instrument, "midiEffects":[], "devices":[],
            "midiClips":[{"startBeat":0,"lengthBeats":1,
                "notes":[{"pitch":60,"start":0,"length":0.05,"velocity":0.8}]}]
        })
    }

    /// Render `build(None)` and `build(Some(reference))`, and describe any difference.
    fn compare(&self, bytes: &[u8], build: impl Fn(Option<&str>) -> Value) -> Result<(), String> {
        let render = |doc: &ProjectDocument| -> Result<_, String> {
            let mut engine = Renderer::prepare(doc, RATE).map_err(|error| error.to_string())?;
            Ok(engine
                .render(FRAMES, 256)
                .map_err(|e| e.to_string())?
                .frames)
        };
        let plain = self.doc.with_manifest(build(None)).unwrap();
        let plain = render(&plain).expect("the song plays without state");
        let (stated, reference) = self.doc.with_plugin_state(bytes).unwrap();
        let stated = stated.with_manifest(build(Some(&reference))).unwrap();
        if render(&stated)? == plain {
            Ok(())
        } else {
            Err("the state changed the sound".into())
        }
    }
}

fn row(field: &str, kind: usize, state: Option<&str>) -> Value {
    let mut row = json!({ field: kind });
    if let Some(state) = state {
        row["state"] = json!(state);
    }
    row
}

fn effect_kinds() -> impl Iterator<Item = (usize, &'static str)> {
    (0..64)
        .filter(|kind| ndms_effects::builtin_is_supported(*kind))
        .map(|kind| (kind as usize, ndms_effects::builtin_id(kind).unwrap()))
}

#[test]
fn every_built_in_effect_plays_with_state_that_it_does_not_read() {
    let song = Song::new();
    let mut refused = BTreeMap::new();
    let mut checked = 0;
    for (kind, name) in effect_kinds() {
        for bytes in BLOBS {
            let mut check = |place: &str, result: Result<(), String>| {
                checked += 1;
                if let Err(error) = result {
                    refused.insert(format!("{name} {place} {}", bytes.len()), error);
                }
            };
            check(
                "track",
                song.compare(bytes, |state| {
                    let mut track = Song::audio_track();
                    track["devices"] = json!([row("builtinKind", kind, state)]);
                    json!({"formatVersion":39,"tracks":[track]})
                }),
            );
            check(
                "master",
                song.compare(bytes, |state| {
                    json!({"formatVersion":39,"tracks":[Song::audio_track()],
                        "master":{"devices":[row("builtinKind", kind, state)]}})
                }),
            );
        }
    }
    assert!(checked > 100, "{checked}");
    only_recorded_audio_is_checked(&refused);
}

fn only_recorded_audio_is_checked(refused: &BTreeMap<String, String>) {
    let devices: BTreeSet<_> = refused
        .keys()
        .filter_map(|name| name.split(' ').next())
        .collect();
    assert_eq!(
        devices,
        // Chamber.cpp 642-685 and Strata.cpp 371-423 skip bytes that they cannot read.
        BTreeSet::new(),
        "{refused:#?}"
    );
}

#[test]
fn a_missing_state_file_is_reported_only_for_the_effects_that_read_it() {
    let song = Song::new();
    for (kind, name) in effect_kinds() {
        let mut track = Song::audio_track();
        track["devices"] = json!([row("builtinKind", kind, Some("plugin-states/missing.bin"))]);
        let doc = song
            .doc
            .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
            .unwrap();
        // Nota opens the song with an empty state (ProjectService.cs 1642-1646).
        let renderer = Renderer::prepare(&doc, RATE).unwrap();
        assert_eq!(
            renderer.damaged_devices().len(),
            usize::from(ndms_effects::builtin_reads_state(kind as u32)),
            "{name}"
        );
    }
}

#[test]
fn every_built_in_midi_effect_plays_with_state_that_it_does_not_read() {
    let song = Song::new();
    let mut refused = BTreeMap::new();
    let kinds = ndms_midi_effects::MidiEffectKind::ALL;
    for (kind, device) in kinds.iter().enumerate() {
        for bytes in BLOBS {
            if let Err(error) = song.compare(bytes, |state| {
                let mut track = Song::note_track(json!({"kind":0}));
                track["midiEffects"] = json!([row("kind", kind, state)]);
                json!({"formatVersion":39,"tracks":[track]})
            }) {
                refused.insert(format!("{} {}", device.slug(), bytes.len()), error);
            }
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn rack_children_play_with_state_that_they_do_not_read() {
    let song = Song::new();
    let mut refused = BTreeMap::new();
    let child = |kind: usize, bytes: &[u8]| Child {
        kind: kind as i32,
        payload: Payload::Bytes(bytes.to_vec()),
        ..Default::default()
    };
    let mut check = |name: String, plain: RackState, stated: RackState, midi: bool| {
        // The rack blob is the reference here: both songs hold one.
        let render = |rack: RackState| -> Result<_, String> {
            let bytes = rack.encode().map_err(|error| error.to_string())?;
            let (doc, reference) = song.doc.with_plugin_state(&bytes).unwrap();
            let track = if midi {
                let mut track = Song::note_track(json!({"kind":0}));
                track["midiEffects"] = json!([row("kind", 6, Some(&reference))]);
                track
            } else {
                let mut track = Song::audio_track();
                track["devices"] = json!([row("builtinKind", 5, Some(&reference))]);
                track
            };
            let doc = doc
                .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
                .unwrap();
            let mut engine = Renderer::prepare(&doc, RATE).map_err(|error| error.to_string())?;
            Ok(engine
                .render(FRAMES, 256)
                .map_err(|e| e.to_string())?
                .frames)
        };
        let plain = render(plain).expect("the rack plays without state");
        match render(stated) {
            Ok(frames) if frames == plain => {}
            Ok(_) => _ = refused.insert(name, "the state changed the sound".into()),
            Err(error) => _ = refused.insert(name, error),
        }
    };
    for bytes in BLOBS {
        for (kind, name) in effect_kinds() {
            let rack = |bytes| {
                let mut rack = RackState::empty(RackKind::Audio);
                rack.chains.push(Chain {
                    effects: vec![child(kind, bytes)],
                    ..Default::default()
                });
                rack
            };
            check(
                format!("{name} {}", bytes.len()),
                rack(&[]),
                rack(bytes),
                false,
            );
        }
        for (kind, device) in ndms_midi_effects::MidiEffectKind::ALL.iter().enumerate() {
            let rack = |bytes| {
                let mut rack = RackState::empty(RackKind::Midi);
                rack.chains.push(Chain {
                    midi: vec![child(kind, bytes)],
                    ..Default::default()
                });
                rack
            };
            check(
                format!("{} {}", device.slug(), bytes.len()),
                rack(&[]),
                rack(bytes),
                true,
            );
        }
    }
    only_recorded_audio_is_checked(&refused);
}
