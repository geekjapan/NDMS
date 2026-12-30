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
fn pattern_slot_preview_replaces_notes_and_restores_the_original_without_heap_work() {
    let base = document(None, false);
    let mut renderer = Renderer::prepare(&base, RATE).unwrap();
    let readback = renderer.observe_instruments().unwrap().unwrap();
    let (mut control, mut audio) = connect(renderer, FIRST);
    let mut frames = [[0.; 2]; 128];
    control.play();
    control.queue_slot(FIRST, 0, 0).unwrap();
    audio.process(&mut frames);
    assert_eq!(readback.sounding_notes(0), Some([0, 1 << 8]));

    for (pitch, muted) in [(60, false), (62, false), (62, true)] {
        let mut manifest = base.manifest().clone();
        let hit = &mut manifest["tracks"][0]["sessionSlots"][0]["notes"][0];
        hit["pitch"] = json!(pitch);
        hit["muted"] = json!(muted);
        let edited = base.with_manifest(manifest).unwrap();
        let edit = MidiPreview::prepare_slot_notes(&edited, f64::from(RATE), 0, 0).unwrap();
        control.preview_midi(FIRST, edit).unwrap();
        assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
        let keys = if muted { 0 } else { 1 << pitch };
        assert_eq!(readback.sounding_notes(0), Some([keys, 0]));
    }
    control.cancel_midi_preview();
    assert_eq!(memory_operations(|| audio.process(&mut frames)), (0, 0));
    assert_eq!(readback.sounding_notes(0), Some([0, 1 << 8]));
    assert_eq!(control.snapshot().position, 5 * 128);
    assert!(!control.snapshot().render_faulted);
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
fn session_envelope_preview_replaces_and_restores_only_the_selected_slot_without_allocating() {
    use ndms_engine::WarpClipId;

    let source = super::impulse();
    let mut manifest = source.manifest().clone();
    manifest["sceneCount"] = json!(5);
    manifest["tracks"].as_array_mut().unwrap().truncate(1);
    let track = &mut manifest["tracks"][0];
    let clip = track["audioClips"][0].clone();
    track["sessionSlots"] = json!([
        {"scene":4,"quant":0,"lengthBeats":0.25,"loop":true,"audio":clip},
        {"scene":0,"quant":0,"lengthBeats":4,"audio":clip}
    ]);
    let original = source.with_manifest(manifest).unwrap();
    let render = || connect(Renderer::prepare(&original, RATE).unwrap(), FIRST);
    let (mut control, mut audio) = render();
    let (mut reference, mut clean) = render();
    for sender in [&mut control, &mut reference] {
        sender.play();
        sender.queue_slot(FIRST, 0, 4).unwrap();
    }
    // One quarter of a beat at 120 BPM includes both calibration impulses.
    let mut expected = vec![[0.; 2]; (RATE / 8) as usize];
    let mut actual = expected.clone();
    clean.process(&mut expected);
    audio.process(&mut actual);
    assert_eq!(actual, expected);

    let preview = |target, value| {
        let mut candidate = original.manifest().clone();
        candidate["tracks"][0]["sessionSlots"][0]["audio"]["volumeEnvelope"] =
            json!([{"beat":0, "value":value}]);
        MidiPreview::prepare_clip_envelopes_at(
            &original.with_manifest(candidate).unwrap(),
            RATE.into(),
            target,
        )
        .unwrap()
    };
    let slot = WarpClipId::Session { track: 0, scene: 4 };
    assert!(
        !preview(slot, 0.5).replaces(&preview(WarpClipId::Arrangement { track: 0, clip: 0 }, 0.5))
    );
    for (address, level) in [
        (slot, 0.25_f32),
        (slot, 0.5),
        (WarpClipId::Session { track: 0, scene: 0 }, 1.0),
        (slot, 0.0),
    ] {
        control
            .preview_midi(FIRST, preview(address, level))
            .unwrap();
        clean.process(&mut expected);
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        assert!(!control.midi_preview_rejected());
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));
        for (sample, baseline) in actual.iter().flatten().zip(expected.iter().flatten()) {
            assert!((*sample - *baseline * level).abs() < 1e-6);
        }
    }
    control.cancel_midi_preview();
    clean.process(&mut expected);
    assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
    assert_eq!(actual, expected);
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

#[test]
fn a_future_note_preview_and_commit_play_the_new_pitch_without_interrupting_the_held_voice() {
    let base = document(Some(60), false);
    let mut manifest = base.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"start":0.125,"length":0.125,"pitch":72,"velocity":0.8}));
    let edited = base.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&base, RATE).unwrap(), FIRST);
    let (mut reference, mut plain) = connect(Renderer::prepare(&edited, RATE).unwrap(), FIRST);
    reference.play();
    control.play();
    for block in 0..60 {
        if block == 5 {
            control
                .preview_midi(
                    FIRST,
                    MidiPreview::prepare(&edited, f64::from(RATE)).unwrap(),
                )
                .unwrap();
        }
        if block == 10 {
            control
                .publish_midi_notes(revision(2), Renderer::prepare(&edited, RATE).unwrap())
                .unwrap();
        }
        let mut expected = [[0.0; 2]; 128];
        let mut actual = expected;
        plain.process(&mut expected);
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        assert!(!control.midi_preview_rejected());
        assert!(actual == expected, "voice changed in block {block}");
    }
}

#[test]
fn moving_an_attack_from_the_next_sample_to_the_past_still_starts_the_note() {
    let edited = document(Some(60), false);
    let mut manifest = edited.manifest().clone();
    // At 120 BPM, the first attack is due at frame 3000.
    manifest["tracks"][0]["midiClips"][0]["notes"][0]["start"] = json!(0.125);
    let base = edited.with_manifest(manifest).unwrap();
    let (mut control, mut audio) = connect(Renderer::prepare(&base, RATE).unwrap(), FIRST);
    control.play();
    let mut output = [[0.0; 2]; 500];
    for _ in 0..6 {
        audio.process(&mut output);
        assert_eq!(output, [[0.0; 2]; 500]);
    }
    assert_eq!(control.snapshot().position, 3000);
    control
        .preview_midi(
            FIRST,
            MidiPreview::prepare(&edited, f64::from(RATE)).unwrap(),
        )
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut output)), (0, 0));
    assert!(output.iter().flatten().any(|sample| sample.abs() > 1e-3));
}

fn chord(notes: serde_json::Value, routed: bool) -> ProjectDocument {
    let base = document(None, false);
    let mut manifest = base.manifest().clone();
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks[0]["midiClips"][0]["notes"] = notes;
    if routed {
        tracks[0]["volume"] = json!(0.0);
        tracks[0]["midiEffects"] = json!([{"kind":2,"params":[0,0,12]}]);
        tracks.push(json!({"type":1,"instrument":{"kind":0},"midiFromTracks":[0]}));
    }
    base.with_manifest(manifest).unwrap()
}

#[test]
fn deleting_one_voice_releases_only_that_voice_through_midi_fx_and_routing() {
    compare_chord_edit(true, Publication::Commit);
}

#[test]
fn moving_one_voice_preserves_the_rest_across_preview_and_commit() {
    compare_chord_edit(false, Publication::PreviewThenCommit);
}

enum Publication {
    Commit,
    PreviewThenCommit,
    CommitThenRoute,
}

fn compare_chord_edit(routed: bool, publication: Publication) {
    // The reference plays the same releases and attacks at frame 3000 without an edit.
    let held = json!({"pitch":60,"start":0,"length":0.375});
    let old = json!({"pitch":64,"start":0,"length":0.25});
    let base = chord(json!([old, held]), routed);
    let mut updated = vec![held.clone()];
    let mut reference = vec![json!({"pitch":64,"start":0,"length":0.125}), held];
    if matches!(publication, Publication::PreviewThenCommit) {
        updated.push(json!({"pitch":67,"start":0,"length":0.25}));
        reference.push(json!({"pitch":67,"start":0.125,"length":0.125}));
    }
    let edited = chord(json!(updated), routed);
    let reference = chord(json!(reference), routed);
    compare_note_edit(base, edited, reference, publication);
}

fn compare_note_edit(
    base: ProjectDocument,
    edited: ProjectDocument,
    reference: ProjectDocument,
    publication: Publication,
) {
    let (mut control, mut audio) = connect(Renderer::prepare(&base, RATE).unwrap(), FIRST);
    let mut plain = Renderer::prepare(&reference, RATE).unwrap();
    control.play();
    let preview = matches!(publication, Publication::PreviewThenCommit);
    let commit_block = if preview { 9 } else { 6 };
    for block in 0..64 {
        if block == 6 && preview {
            control
                .preview_midi(FIRST, MidiPreview::prepare(&edited, RATE.into()).unwrap())
                .unwrap();
        }
        if block == commit_block {
            control
                .publish_midi_notes(revision(2), Renderer::prepare(&edited, RATE).unwrap())
                .unwrap();
            if matches!(publication, Publication::CommitThenRoute) {
                control
                    .publish_routing_edit(revision(3), Renderer::prepare(&edited, RATE).unwrap())
                    .unwrap();
            }
        }
        let mut expected = [[0.0; 2]; 500];
        let mut actual = expected;
        plain.process(&mut expected);
        assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
        assert!(!control.midi_preview_rejected() && !control.snapshot().render_faulted);
        if block == 6 {
            assert!(expected.iter().flatten().any(|s| s.abs() > 1e-3));
        }
        assert!(actual == expected, "chord changed in block {block}");
    }
}

#[test]
fn editing_at_the_wrap_releases_the_outgoing_chord_and_preserves_live_input() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    for start in [0.0, 0.125, 0.12501] {
        let make = |extra| {
            let base = document(Some(60), true);
            let mut manifest = base.manifest().clone();
            manifest["transport"]["loopStart"] = json!(start);
            manifest["transport"]["loopEnd"] = json!(0.25);
            if extra {
                manifest["tracks"][0]["midiClips"][0]["notes"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"pitch":67,"start":0.2,"length":1,"velocity":0.7}));
            }
            base.with_manifest(manifest).unwrap()
        };
        let base = make(true);
        let edited = make(false);
        let connect_base = || connect(Renderer::prepare(&base, RATE).unwrap(), FIRST);
        let (mut control, mut audio) = connect_base();
        let (mut reference, mut plain) = connect_base();
        let live = |velocity| {
            LiveMidiEvent::new(MidiWireEvent {
                track: 0,
                channel: 1,
                role: 0,
                frame_offset: 0,
                kind: LiveMidiKind::NoteOn {
                    note_id: u64::MAX,
                    pitch: 69,
                    velocity,
                },
            })
        };
        for sender in [&mut control, &mut reference] {
            sender.play();
            sender.enqueue_live_midi(FIRST, &[live(0.8)]).unwrap();
        }
        for block in 0..15 {
            if block == 12 {
                assert_eq!(
                    control.snapshot().position,
                    if start == 0.0 { 0 } else { 3000 }
                );
                control
                    .publish_midi_notes(revision(2), Renderer::prepare(&edited, RATE).unwrap())
                    .unwrap();
            }
            if block == 13 {
                control
                    .enqueue_live_midi(revision(2), &[live(0.0)])
                    .unwrap();
                reference.enqueue_live_midi(FIRST, &[live(0.0)]).unwrap();
            }
            let mut expected = [[0.0; 2]; 500];
            let mut actual = expected;
            plain.process(&mut expected);
            assert_eq!(memory_operations(|| audio.process(&mut actual)), (0, 0));
            assert!(!control.snapshot().render_faulted);
            // The deleted attack would not recur until frame 4800.
            assert!(actual == expected, "loop start {start} block {block}");
            if block >= 12 {
                assert_eq!(
                    control.pressed_pitches(revision(2), 0),
                    if block == 12 { 1 << 69 } else { 0 }
                );
            }
        }
    }
}

#[test]
fn unisons_keep_their_own_expression_when_a_shorter_voice_is_deleted() {
    let short = json!({"pitch":60,"start":0.0,"length":0.2,"mpe":{"bend":[0,3]}});
    let long = json!({"pitch":60,"start":0.0,"length":0.5,"mpe":{"bend":[0,-2,0.4,0]}});
    let other = json!({"pitch":60,"start":0.0,"length":0.25,"mpe":{"bendRoute":[0,66]}});
    let base = chord(json!([short, long, other]), false);
    let edited = chord(json!([other, long]), false);
    let reference = chord(
        json!([
            {"pitch":60,"start":0.0,"length":0.125,"mpe":{"bend":[0,3]}},long,other
        ]),
        false,
    );
    compare_note_edit(base, edited, reference, Publication::Commit);
}

#[test]
fn a_newly_audible_note_picks_up_its_bend_at_the_edit() {
    let held = json!({"pitch":60,"start":0.0,"length":0.5});
    let base = chord(json!([held]), false);
    let edited = chord(
        json!([
            held,{"pitch":64,"start":0.0,"length":0.25,"mpe":{"bend":[0,5]}}
        ]),
        false,
    );
    let reference = chord(
        json!([
            held,{"pitch":64,"start":0.125,"length":0.125,"mpe":{"bend":[0,5]}}
        ]),
        false,
    );
    compare_note_edit(base, edited, reference, Publication::Commit);
}

#[test]
fn shifting_4096_held_ids_keeps_their_sound_and_frees_a_slot_for_an_overlapping_unison() {
    let mut notes: Vec<_> = (0..4096)
        .map(|n| {
            json!({
                "pitch":48+n%16, "start":0, "length":0.375,
                "mpe":{"bendRoute":[0,65+(n/16)%16]}
            })
        })
        .collect();
    let base = chord(json!(notes), false);
    let extra = json!({"pitch":48,"start":0.15,"length":0.125});
    notes.push(extra);
    let reference = chord(json!(notes), false);
    notes.rotate_right(1);
    let edited = chord(json!(notes), false);
    compare_note_edit(base, edited, reference, Publication::Commit);
}

#[test]
fn adding_a_midi_route_after_an_insertion_forwards_the_original_release() {
    use ndms_engine::{ExternalMidiEvent, ExternalMidiOutput, MidiEventKind};

    struct Sink(rtrb::Producer<(u8, bool)>);
    impl ExternalMidiOutput for Sink {
        fn submit(&mut self, events: &[ExternalMidiEvent], _: f64) {
            for event in events {
                let edge = match event.kind {
                    MidiEventKind::NoteOn {
                        pitch, velocity, ..
                    } => (pitch, velocity > 0.0),
                    MidiEventKind::NoteOff { pitch, .. } => (pitch, false),
                    _ => continue,
                };
                self.0.push(edge).unwrap();
            }
        }
        fn flush(&mut self) {}
    }

    let make = |insert, connected| {
        let held = json!({"start":0.025,"length":0.225,"pitch":60});
        let notes = if insert {
            json!([{"start":0,"length":0.01,"pitch":62},held])
        } else {
            json!([held])
        };
        let doc = chord(notes, false);
        let mut manifest = doc.manifest().clone();
        let sources = if connected { json!([0]) } else { json!([]) };
        manifest["tracks"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":1,"instrument":{"kind":19},"midiFromTracks":sources}));
        Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap()
    };
    let (mut control, mut audio) = connect(make(false, false), FIRST);
    let (tx, mut rx) = rtrb::RingBuffer::new(16);
    control.play();
    let mut block = [[0.0; 2]; 500];
    for _ in 0..6 {
        audio.process(&mut block);
    }
    control
        .publish_midi_notes(revision(2), make(true, false))
        .unwrap();
    assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    let mut routed = make(true, true);
    assert!(routed.connect_external_midi(1, Box::new(Sink(tx))));
    control
        .publish_external_routes(revision(3), routed)
        .unwrap();
    for _ in 0..8 {
        assert_eq!(memory_operations(|| audio.process(&mut block)), (0, 0));
    }
    assert!(!control.snapshot().render_faulted);
    assert_eq!(rx.pop(), Ok((60, true)));
    assert_eq!(rx.pop(), Ok((60, false)));
    assert!(rx.is_empty());
}

#[test]
fn a_routing_publication_before_the_next_sample_keeps_the_pending_note_change() {
    compare_chord_edit(false, Publication::CommitThenRoute);
}
