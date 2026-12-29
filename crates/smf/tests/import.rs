// SPDX-License-Identifier: AGPL-3.0-only

use std::path::PathBuf;

use ndms_engine::Renderer;
use ndms_midi::{MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_smf::{SmfError, import_smf, import_smf_into};
use ndms_transport::{MeterMap, TempoMap};
use serde_json::json;
use tempfile::TempDir;

fn midi(format: u16, division: u16, tracks: &[&[u8]]) -> Vec<u8> {
    let mut bytes = b"MThd\x00\x00\x00\x06".to_vec();
    bytes.extend(format.to_be_bytes());
    bytes.extend((tracks.len() as u16).to_be_bytes());
    bytes.extend(division.to_be_bytes());
    for track in tracks {
        bytes.extend(b"MTrk");
        bytes.extend((track.len() as u32).to_be_bytes());
        bytes.extend(*track);
    }
    bytes
}

fn write(raw: &[u8]) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("isolated-events.mid");
    std::fs::write(&path, raw).unwrap();
    (dir, path)
}

const NOTES: &[u8] = &[
    0, 0xff, 3, 4, b'T', b'e', b's', b't', 0, 0xc1, 21, 0, 0x91, 60, 90, 0x78, 60, 78, 0x78, 0xb1,
    1, 63, 0, 0xd1, 88, 0, 0xe1, 73, 64, 0, 0xa1, 60, 87, 0x78, 0x81, 60, 20, 0x78, 0x91, 60, 0, 0,
    0xff, 0x2f, 0,
];

const DRUMS: &[u8] = &[
    0x92, 0x60, 0x99, 36, 110, 0x78, 0x89, 36, 0, 0, 0xff, 0x2f, 0,
];

const CONDUCTOR: &[u8] = &[
    0, 0xff, 0x51, 3, 7, 0xa1, 0x20, 0, 0xff, 0x58, 4, 4, 2, 24, 8, 0x8f, 0, 0xff, 0x51, 3, 15,
    0x42, 0x40, 0, 0xff, 0x58, 4, 3, 2, 24, 8, 0, 0xff, 0x2f, 0,
];

#[test]
fn multitrack_preserves_ppq_channels_fifo_release_and_discrete_controls() {
    let (_dir, path) = write(&midi(1, 480, &[CONDUCTOR, NOTES, DRUMS]));
    let document = import_smf(&path).unwrap();
    let tracks = document.manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0]["name"], "Test");
    assert_eq!(tracks[0]["instrument"]["kind"], 6);
    assert_eq!(tracks[1]["instrument"]["kind"], 12);
    let map = TempoMap::from_manifest(document.manifest()).unwrap();
    assert_eq!(map.bpm_at(3.99), 120.0);
    assert_eq!(map.bpm_at(4.0), 60.0);
    assert_eq!(map.beat_to_frame(5.0, 48_000), 144_000);
    let meter = MeterMap::from_manifest(document.manifest()).unwrap();
    assert_eq!(meter.at_beat(3.99).marker.numerator, 4);
    assert_eq!(meter.at_beat(4.0).marker.numerator, 3);
    let timeline = MidiTimeline::prepare(&document, &map, 48_000).unwrap();
    let mut events = Vec::new();
    timeline.arrangement_events(0, 192_000, |event| events.push(event));

    let mut notes = Vec::new();
    for event in events.iter().filter(|event| event.track == 0) {
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                assert_eq!((event.channel, pitch), (1, 60));
                notes.push((
                    event.frame_offset,
                    true,
                    note_id,
                    ndms_midi::velocity_byte(velocity),
                ));
            }
            MidiEventKind::NoteOff {
                note_id,
                pitch,
                velocity,
            } => {
                assert_eq!((event.channel, pitch), (1, 60));
                notes.push((event.frame_offset, false, note_id, velocity));
            }
            _ => {}
        }
    }
    assert_eq!(notes.len(), 4);
    assert_eq!(notes[0], (0, true, notes[2].2, 90));
    assert_eq!(notes[1], (6_000, true, notes[3].2, 78));
    assert_eq!(notes[2], (18_000, false, notes[0].2, 20));
    assert_eq!(notes[3], (24_000, false, notes[1].2, 0));
    assert_ne!(notes[0].2, notes[1].2);
    let at = |frame, kind| {
        events.iter().any(|event| {
            event.track == 0
                && event.channel == 1
                && event.frame_offset == frame
                && event.kind == kind
        })
    };
    assert!(at(0, MidiEventKind::ProgramChange { program: 21 }));
    assert!(at(
        12_000,
        MidiEventKind::ControlChange {
            controller: 1,
            value: 63
        }
    ));
    assert!(at(12_000, MidiEventKind::ChannelPressure { value: 88 }));
    assert!(at(12_000, MidiEventKind::PitchBend { value: 8265 }));
    assert!(at(
        12_000,
        MidiEventKind::PolyPressure {
            pitch: 60,
            value: 87
        }
    ));
    assert!(events.iter().any(|event| {
        event.track == 1
            && event.channel == 9
            && event.frame_offset == 144_000
            && matches!(event.kind, MidiEventKind::NoteOn { pitch: 36, .. })
    }));
}

/// A take records the same values: `a_physical_wheel_reaches_both_ends_of_its_recorded_range`.
#[test]
fn an_imported_wheel_plays_like_a_recorded_one_after_saving() {
    // The wheel's top, a quarter down, the centre and the bottom, a beat apart.
    let track: &[u8] = &[
        0, 0x90, 60, 90, 0, 0xe0, 127, 127, 0x83, 0x60, 0xe0, 0, 32, 0x83, 0x60, 0xe0, 0, 64, 0x83,
        0x60, 0xe0, 0, 0, 0x83, 0x60, 0x80, 60, 0, 0, 0xff, 0x2f, 0,
    ];
    let (dir, path) = write(&midi(0, 480, &[track]));
    let bundle = dir.path().join("wheel.nota");
    std::fs::create_dir(&bundle).unwrap();
    let manifest = serde_json::to_vec(import_smf(&path).unwrap().manifest()).unwrap();
    std::fs::write(bundle.join("project.json"), manifest).unwrap();
    let document = ProjectDocument::open(&bundle).unwrap();
    let map = TempoMap::from_manifest(document.manifest()).unwrap();
    let timeline = MidiTimeline::prepare(&document, &map, 48_000).unwrap();
    let mut wheel = Vec::new();
    timeline.arrangement_events(0, 95_000, |event| {
        if let MidiEventKind::Controller {
            controller: 128,
            value,
            ..
        } = event.kind.with_normalized_controller()
        {
            wheel.push((event.frame_offset, value));
        }
    });
    // MpeInput.cpp:39 decodes the wheel over 8191 steps, so both ends reach 1.
    let quarter = -4096.0 / 8191.0;
    let expected = [(0, 1.0), (24_000, quarter), (48_000, 0.0), (72_000, -1.0)];
    assert_eq!(wheel, expected);
}

#[test]
fn format_zero_splits_channels_and_closes_a_held_note_at_track_end() {
    let file = [
        0, 0x99, 36, 100, 0, 0x91, 70, 91, 0x81, 0x70, 0x89, 36, 0, 0, 0xff, 0x2f, 0,
    ];
    let (_dir, path) = write(&midi(0, 480, &[&file]));
    let document = import_smf(&path).unwrap();
    let tracks = document.manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0]["name"], "Ch 2");
    assert_eq!(tracks[0]["midiClips"][0]["notes"][0]["length"], 0.5);
    assert_eq!(tracks[0]["midiClips"][0]["notes"][0]["channel"], 2);
    assert_eq!(tracks[1]["name"], "Drums");
    assert_eq!(tracks[1]["midiClips"][0]["notes"][0]["channel"], 10);
}

#[test]
fn merge_appends_atomically_at_the_requested_beat_and_keeps_transport() {
    let (_dir, path) = write(&midi(1, 480, &[CONDUCTOR, NOTES, DRUMS]));
    let doc = ProjectDocument::new();
    let mut base = doc.manifest().clone();
    base["transport"]["bpm"] = json!(93);
    base["tracks"] = json!([{"type":1,"name":"Existing"}]);
    let doc = doc.with_manifest(base).unwrap();
    let merged = import_smf_into(&doc, &path, 2.75).unwrap();
    assert_eq!(merged.manifest()["transport"], doc.manifest()["transport"]);
    assert_eq!(merged.manifest()["tracks"][0], doc.manifest()["tracks"][0]);
    assert_eq!(
        merged.manifest()["tracks"][1]["midiClips"][0]["startBeat"],
        2.75
    );
    assert_eq!(
        merged.manifest()["tracks"][2]["midiClips"][0]["startBeat"],
        2.75
    );
    assert_eq!(doc.manifest()["tracks"].as_array().unwrap().len(), 1);
    assert!(matches!(
        import_smf_into(&doc, &path, f64::NAN),
        Err(SmfError::Placement)
    ));
}

#[test]
fn rejects_invalid_files_before_creating_any_project() {
    let valid = midi(0, 480, &[NOTES]);
    let mut wrong_count = valid.clone();
    wrong_count[11] = 2;
    for file in [
        vec![],
        b"not a MIDI file".to_vec(),
        valid[..valid.len() - 3].to_vec(),
        wrong_count,
        midi(0, 480, &[&[0, 0x90, 60, 80]]),
        midi(0, 480, &[&[0, 0xff, 0x2f, 0, 0, 0xff, 0x2f, 0]]),
        midi(0, 480, &[&[0, 0xff, 0x2f, 1, 0]]),
        midi(0, 0, &[NOTES]),
    ] {
        let (_dir, path) = write(&file);
        assert!(matches!(
            import_smf(&path),
            Err(SmfError::Format(_) | SmfError::Parse(_))
        ));
    }
    let (_dir, path) = write(&midi(0, 0xe728, &[NOTES]));
    assert!(matches!(import_smf(&path), Err(SmfError::Unsupported(_))));
    let (_dir, path) = write(&midi(0, 480, &[&[0, 0xff, 0x2f, 0]]));
    assert!(matches!(import_smf(&path), Err(SmfError::Empty)));
}

#[test]
fn declines_conductor_maps_that_v39_cannot_represent() {
    let mid_bar = &[1, 0xff, 0x58, 4, 3, 2, 24, 8, 0, 0xff, 0x2f, 0];
    let (_dir, path) = write(&midi(1, 480, &[mid_bar, NOTES]));
    assert!(matches!(
        import_smf(&path),
        Err(SmfError::Unsupported("time signature change inside a bar"))
    ));
    assert!(import_smf_into(&ProjectDocument::new(), &path, 0.0).is_ok());

    let (_dir, path) = write(&midi(2, 480, &[CONDUCTOR, NOTES]));
    assert!(matches!(
        import_smf(&path),
        Err(SmfError::Unsupported(
            "format 2 tracks have independent tempo or meter maps"
        ))
    ));
}

#[test]
fn imports_audible_source_note_at_the_renderer_frame() {
    let source = [
        0x81, 0x70, 0x90, 64, 110, 0x81, 0x70, 0x80, 64, 0, 0, 0xff, 0x2f, 0,
    ];
    let (_dir, path) = write(&midi(0, 480, &[&source]));
    let document = import_smf(&path).unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    let mut frame = 0;
    let mut first = None;
    let mut peak = 0_f32;
    for _ in 0..192 {
        let mut block = [[0.0_f32; 2]; 128];
        renderer.process(&mut block);
        for [left, right] in block {
            let value = left.abs().max(right.abs());
            if value > 1e-7 && first.is_none() {
                first = Some(frame);
            }
            peak = peak.max(value);
            frame += 1;
        }
    }
    assert!(!renderer.faulted());
    assert!((12_000..12_128).contains(&first.unwrap()));
    assert!(peak > 0.01);
}
