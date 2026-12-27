// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{MidiPreview, RenderError, Renderer};
use ndms_project::ProjectDocument;
use serde_json::json;

use super::{FIRST, RATE, memory_operations, revision};
use ndms_realtime::{PublishError, connect};

fn document(pitch: Option<u8>, looped: bool) -> ProjectDocument {
    let notes: Vec<_> = pitch
        .into_iter()
        .map(|pitch| json!({"start":0.0,"length":4.0,"pitch":pitch,"velocity":0.85}))
        .collect();
    let session_slots: Vec<_> = (!looped)
        .then(|| {
            json!({"scene":0,"lengthBeats":4,"notes":[
                {"start":0,"length":4,"pitch":72,"velocity":0.85}
            ]})
        })
        .into_iter()
        .collect();
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"loopOn":looped,"loopStart":0,"loopEnd":1},
            "session":{"launchQuant":0},
            "tracks":[{
                "type":1,
                "instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":notes}],
                "sessionSlots":session_slots
            }]
        }))
        .unwrap()
}

fn preview(pitch: u8, looped: bool) -> MidiPreview {
    MidiPreview::prepare(&document(Some(pitch), looped), f64::from(RATE)).unwrap()
}

#[test]
fn preview_loops_and_saturated_cancel_releases_generated_voices() {
    let mut base = Renderer::prepare(&document(None, true), RATE).unwrap();
    let readback = base.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(base, FIRST);
    let mut frames = [[0.0; 2]; 128];
    control.preview_midi(FIRST, preview(60, true)).unwrap();
    control.play();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(readback.sounding_notes(0), Some([1 << 60, 0]));
    assert!(frames.iter().flatten().any(|sample| sample.abs() > 1e-3));

    control.seek(23_999);
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(control.snapshot().position, 127);
    assert_eq!(readback.sounding_notes(0), Some([1 << 60, 0]));
    control.preview_midi(FIRST, preview(61, true)).unwrap();
    control.preview_midi(FIRST, preview(62, true)).unwrap();
    assert_eq!(
        control.preview_midi(FIRST, preview(63, true)),
        Err(PublishError::Full)
    );
    control.cancel_midi_preview();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(readback.sounding_notes(0), Some([0, 0]));
    assert!(frames.iter().flatten().all(|sample| sample.abs() < 1e-6));
    assert_eq!(control.snapshot().position, 255);
    assert!(!control.snapshot().render_faulted);
    control.preview_midi(FIRST, preview(59, true)).unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(readback.sounding_notes(0), Some([1 << 59, 0]));
}

#[test]
fn scene_launch_and_new_revision_discard_preview_without_note_leaks() {
    let base = document(Some(55), false);
    let mut renderer = Renderer::prepare(&base, RATE).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let mut frames = [[0.0; 2]; 128];
    control.play();
    control.preview_midi(FIRST, preview(60, false)).unwrap();
    audio.process(&mut frames);
    assert_eq!(readback.sounding_notes(0), Some([1 << 60, 0]));
    control.queue_scene(FIRST, 0).unwrap();
    control.preview_midi(FIRST, preview(61, false)).unwrap();
    audio.process(&mut frames);
    assert_eq!(readback.sounding_notes(0), Some([0, 1 << 8]));
    assert_eq!(control.snapshot().active_scene, Some(0));

    control.cancel_midi_preview();
    let next = revision(2);
    let mut renderer = Renderer::prepare(&base, RATE).unwrap();
    let next_readback = renderer.observe_instruments().unwrap().unwrap();
    control.preview_midi(FIRST, preview(62, false)).unwrap();
    control.publish(next, renderer).unwrap();
    assert_eq!(
        control.preview_midi(FIRST, preview(63, false)),
        Err(PublishError::Stale)
    );
    audio.process(&mut frames);
    assert_eq!(control.snapshot().stamp, next);
    assert_eq!(next_readback.sounding_notes(0), Some([1 << 55, 0]));
    assert!(!control.snapshot().render_faulted);
}

#[test]
fn excessive_chase_density_leaves_the_rolling_graph_intact() {
    let mut base = Renderer::prepare(&document(Some(55), false), RATE).unwrap();
    let readback = base.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(base, FIRST);
    control.play();
    let mut frames = [[0.0; 2]; 128];
    audio.process(&mut frames);
    assert_eq!(readback.sounding_notes(0), Some([1 << 55, 0]));

    let candidate = document(None, false);
    let mut manifest = candidate.manifest().clone();
    let notes: Vec<_> = (0..9000)
        .map(|i| json!({"start":0,"length":2,"pitch":i % 128,"velocity":0.85}))
        .collect();
    manifest["tracks"][0]["midiClips"][0]["notes"] = json!(notes);
    let candidate = candidate.with_manifest(manifest).unwrap();
    assert!(matches!(
        MidiPreview::prepare(&candidate, f64::from(RATE)),
        Err(RenderError::MidiCapacity)
    ));

    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(readback.sounding_notes(0), Some([1 << 55, 0]));
    assert_eq!(control.snapshot().position, 256);
    assert!(!control.snapshot().render_faulted);
}

#[test]
fn automation_preview_restores_original_lane_across_replacements_without_allocating() {
    use ndms_engine::{MixTarget, NodeId};

    let base = document(Some(60), false);
    let with_curve = |target, value| {
        let mut manifest = base.manifest().clone();
        manifest["tracks"][0]["automation"] = json!([
            {"target":target,"points":[{"beat":0,"value":value,"curve":0}]},
        ]);
        base.with_manifest(manifest).unwrap()
    };
    let original = with_curve(0, 0.0);
    let renderer = Renderer::prepare(&original, RATE).unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let volume = MixTarget::Volume(NodeId::Track(0));
    let pan = MixTarget::Pan(NodeId::Track(0));
    let mut frames = [[0.0; 2]; 128];

    control.play();
    for value in [1.0, 0.5] {
        control
            .preview_midi(
                FIRST,
                MidiPreview::prepare_track_automation(&with_curve(0, value), RATE.into(), volume)
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        assert!(frames.iter().flatten().any(|sample| sample.abs() > 1e-3));
    }

    control
        .preview_midi(
            FIRST,
            MidiPreview::prepare_track_automation(&with_curve(1, -1.0), RATE.into(), pan).unwrap(),
        )
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert!(frames.iter().flatten().all(|&sample| sample == 0.0));

    control.cancel_midi_preview();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert!(frames.iter().flatten().all(|&sample| sample == 0.0));
    assert_eq!(control.snapshot().stamp, FIRST);
}

#[test]
fn master_volume_and_pan_previews_use_their_own_curves_and_cancel_in_place() {
    use ndms_engine::{MixTarget, NodeId};
    let base = document(Some(60), false);
    let mut manifest = base.manifest().clone();
    manifest["masterVolumeAutomation"] = json!([{"beat":0,"value":0.0}]);
    manifest["master"] = json!({"automation":[{"target":1,"points":[{"beat":0,"value":-1.0}]}]});
    let candidate = base.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&base, RATE).unwrap(), FIRST);
    control.play();
    let mut frames = [[0.0; 2]; 128];
    for target in [
        MixTarget::Volume(NodeId::Master),
        MixTarget::Pan(NodeId::Master),
    ] {
        let curve = MidiPreview::prepare_track_automation(&candidate, RATE.into(), target).unwrap();
        control.preview_midi(FIRST, curve).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        assert!(frames.iter().all(|f| f[1] == 0.0));
        assert_eq!(
            frames.iter().any(|f| f[0].abs() > 1e-3),
            matches!(target, MixTarget::Pan(_))
        );
    }
    control.cancel_midi_preview();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert!(frames.iter().any(|f| f[1].abs() > 1e-3));
    assert_eq!(control.snapshot().stamp, FIRST);
}

#[test]
fn folding_between_note_preview_and_the_audio_block_still_plays_the_preview() {
    let mut base = Renderer::prepare(&document(None, true), RATE).unwrap();
    let readback = base.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(base, FIRST);
    control.play();
    for i in 0..2 {
        let stamp = if i == 0 { FIRST } else { revision(i) };
        let note = 60 + i as u8;
        control.preview_midi(stamp, preview(note, true)).unwrap();
        control.publish_device_fold(revision(i + 1)).unwrap();
        assert_eq!(
            memory_operations(|| audio.process(&mut [[0.0; 2]; 32])),
            (0, 0)
        );
        assert_eq!(readback.sounding_notes(0), Some([1 << note, 0]));
        control.reclaim();
    }
}
