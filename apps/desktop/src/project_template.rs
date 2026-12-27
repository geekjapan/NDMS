// SPDX-License-Identifier: AGPL-3.0-only
// Default arrangement adapted from Nota's ProjectTemplate.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackKind};
use serde_json::json;

pub(crate) fn new() -> ProjectDocument {
    let mut draft = ProjectSession::new(ProjectDocument::new());
    let instrument = draft.reserve_track();
    let mut commands = vec![
        Command::CreateReservedInstrumentTrack {
            reservation: instrument,
            kind: 6,
        },
        Command::RenameTrack {
            track: instrument.id(),
            name: "Nota Volt".into(),
        },
        Command::CreateMidiClip {
            track: instrument.id(),
            start_beat: 0.0,
            length_beats: 4.0,
        },
        Command::CreateTrack {
            kind: TrackKind::Audio,
            name: "Audio 2".into(),
        },
    ];
    for (name, kind) in [("Reverb", 2), ("Delay", 3)] {
        let bus = draft.reserve_track();
        let wet_only = ndms_effects::builtin_parameters(kind)
            .and_then(|parameters| parameters.iter().position(|param| param.name == "Wet Only"))
            .expect("starter return effect has a Wet Only parameter");
        commands.extend([
            Command::CreateReservedTrack {
                reservation: bus,
                kind: TrackKind::Return,
                name: name.into(),
            },
            Command::InsertDevice {
                track: bus.id(),
                kind: DeviceKind::Audio,
                builtin_kind: kind as i32,
                index: 0,
            },
            Command::SetBuiltinDeviceParameters {
                track: bus.id(),
                chain: DeviceKind::Audio,
                device_index: 0,
                values: vec![(wet_only, 1.0)],
            },
        ]);
    }
    draft
        .apply(draft.stamp(), &commands)
        .expect("desktop project template commands are valid");
    let document = draft.document();
    let mut manifest = document.manifest().clone();
    manifest["mixer"]["panLaw"] = json!("stereo");
    // The workspace opens the document as its clean undo baseline.
    document
        .with_manifest(manifest)
        .expect("desktop project template manifest is valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::{PanLaw, Renderer};

    #[test]
    fn f0096_starter_returns_pass_effect_audio_without_doubling_the_dry_signal() {
        let starter = new();
        let mut manifest = starter.manifest().clone();
        manifest["tracks"][0]["midiClips"][0]["notes"] =
            json!([{"start": 0, "length": 1, "pitch": 60, "velocity": 0.8}]);
        let with_note = starter.with_manifest(manifest.clone()).unwrap();
        let mut renderer = Renderer::prepare(&with_note, 48_000).unwrap();
        assert_eq!(renderer.pan_law(), PanLaw::Stereo);
        let dry = renderer.render(24_000, 256).unwrap();
        assert!(dry.frames[..256].iter().any(|&frame| frame != [0.0; 2]));

        manifest["tracks"][0]["sends"] = json!([1, 1, 0, 0]);
        let with_sends = starter.with_manifest(manifest).unwrap();
        for track in [2, 3] {
            let mut renderer = Renderer::prepare(&with_sends, 48_000).unwrap();
            let mut mix = [[0.0; 2]; 256];
            let mut tap = [[0.0; 2]; 256];
            renderer
                .process_offline_track_tap(&mut mix, track, &mut tap)
                .unwrap();
            assert_eq!(
                mix,
                dry.frames[..256],
                "return {track} doubled the dry signal"
            );
            assert!(tap.iter().all(|&frame| frame == [0.0; 2]));
            let mut wet = false;
            for _ in 0..93 {
                renderer
                    .process_offline_track_tap(&mut mix, track, &mut tap)
                    .unwrap();
                wet |= tap.iter().any(|&frame| frame != [0.0; 2]);
            }
            assert!(wet, "return {track} produced no effect audio");
        }
    }
}
