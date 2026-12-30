// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_custom::{Approval, Program, ProgramDigest, SavedState};
use ndms_engine::custom::{
    CustomPrograms, CustomSample, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD,
};
use ndms_engine::{GraphMap, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const GAIN: &[u8] = include_bytes!("../../../tools/abi/groups/custom/scope_gain.ncdp");
const VOICE: &[u8] = include_bytes!("../../../tools/abi/groups/custom/pitch_voice.ncdp");
const TRANSPOSE: &[u8] = include_bytes!("../../../tools/abi/groups/custom/transpose.ncdp");

fn grant(programs: &mut CustomPrograms, id: u64, bytes: &[u8]) -> (Approval, Arc<CustomTelemetry>) {
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(bytes));
    let program = Program::load(bytes, Some(approval.clone())).unwrap();
    let telemetry = Arc::new(CustomTelemetry::default());
    programs
        .register(id, program, Default::default(), telemetry.clone())
        .unwrap();
    (approval, telemetry)
}

fn reference(kind_field: &str, kind: u32, id: u64, bytes: &[u8]) -> Value {
    json!({kind_field: kind, INSTANCE_FIELD: id, DIGEST_FIELD: ProgramDigest::of(bytes).to_string()})
}

#[test]
fn custom_audio_graph_requires_exact_grant_and_revokes_to_dry() {
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().join("custom.nota");
    std::fs::create_dir(&song).unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.125, -0.25]; 4096],
    }
    .write_pcm16(&song.join("input.wav"))
    .unwrap();
    let manifest = json!({"formatVersion":39, "tracks":[{
        "type":0, "volume":1.0, "pan":0.0,
        "audioClips":[{"sample":"input.wav","startBeat":0.0}],
        "devices":[reference("builtinKind",28,1,GAIN)],
    }]});
    std::fs::write(
        song.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let document = ProjectDocument::open(&song).unwrap();
    assert!(Renderer::prepare(&document, RATE).is_err());

    let mut wrong = manifest.clone();
    wrong["tracks"][0]["devices"][0][DIGEST_FIELD] = json!(ProgramDigest::of(VOICE).to_string());
    let mut programs = CustomPrograms::default();
    let (approval, telemetry) = grant(&mut programs, 1, GAIN);
    assert!(
        Renderer::prepare_with_custom(&document.with_manifest(wrong).unwrap(), RATE, &programs)
            .is_err()
    );

    let mut disabled = manifest;
    disabled["tracks"][0]["devices"][0]["ndmsCustomDisabled"] = json!(true);
    let disabled = document.with_manifest(disabled).unwrap();
    let mut baseline = Renderer::prepare(&disabled, RATE).unwrap();
    let mut dry = [[0.0; 2]; 128];
    let mut pre_fader = [[0.0; 2]; 128];
    baseline
        .process_track_tap(&mut dry, 0, &mut pre_fader)
        .unwrap();

    let mut renderer = Renderer::prepare_with_custom(&document, RATE, &programs).unwrap();
    let mut wet = [[0.0; 2]; 128];
    renderer.process(&mut wet);
    for (wet, dry) in wet.into_iter().flatten().zip(dry.iter().flatten()) {
        assert!((wet - dry * 2.0).abs() < 1e-6);
    }
    assert_eq!(telemetry.fault().0, 0);
    let mut scope = [0.0; 8];
    assert_eq!(telemetry.read_tap(0, &mut scope), 8);
    for (sample, dry) in scope.into_iter().zip(&pre_fader[120..]) {
        assert!((sample - dry[0] * 2.0).abs() < 1e-6);
    }

    approval.revoke();
    renderer.process(&mut wet);
    assert_eq!(telemetry.fault().0, 3);
    baseline.process(&mut dry);
    assert_eq!(wet, dry);
}

#[test]
fn custom_midi_and_instrument_render_in_normal_arrangement() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{
        "type":1, "volume":1.0, "pan":0.0,
        "instrument": reference("kind",20,1,VOICE),
        "midiEffects":[reference("kind",7,2,TRANSPOSE)],
        "midiClips":[{"startBeat":0.0,"lengthBeats":1.0,
            "notes":[{"pitch":60,"start":0.0,"length":0.25,"velocity":1.0}]}]
    }]);
    let doc = doc.with_manifest(manifest).unwrap();
    let mut grants = CustomPrograms::default();
    let (_, voice) = grant(&mut grants, 1, VOICE);
    assert_eq!(voice.active_voices(), 0);
    let (_, midi) = grant(&mut grants, 2, TRANSPOSE);
    let mut with_midi = Renderer::prepare_with_custom(&doc, RATE, &grants).unwrap();
    let mut shifted = [[0.0; 2]; 128];
    with_midi.process(&mut shifted);
    assert_eq!(midi.fault().0, 0);
    assert_eq!(voice.active_voices(), 1);
    with_midi.seek(0);
    assert_eq!(voice.active_voices(), 0);

    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiEffects"][0]["ndmsCustomDisabled"] = json!(true);
    let dry = doc.with_manifest(manifest.clone()).unwrap();
    let mut without_midi = Renderer::prepare_with_custom(&dry, RATE, &grants).unwrap();
    let mut plain = [[0.0; 2]; 128];
    without_midi.process(&mut plain);
    let scale = std::f32::consts::FRAC_1_SQRT_2;
    assert!(
        (shifted[32][0] - 67.0 / 127.0 * scale).abs() < 1e-6,
        "{:?}",
        shifted[32]
    );
    assert!(
        (plain[32][0] - 60.0 / 127.0 * scale).abs() < 1e-6,
        "{:?}",
        plain[32]
    );

    manifest["tracks"][0]["instrument"]["ndmsCustomDisabled"] = json!(true);
    let inactive = doc.with_manifest(manifest).unwrap();
    let mut disabled = Renderer::prepare(&inactive, RATE).unwrap();
    disabled.process(&mut plain);
    assert_eq!(plain, [[0.0; 2]; 128]);
}

#[test]
fn verified_long_pcm_is_shared_across_live_and_offline_graphs() {
    let bytes = ndms_custom::compiler::compile(
        r#"
        const wave = sample();
        export default device({
            kind: "instrument",
            voices: 2,
            voice: {
                process() {
                    const tail = wave.read(wave.length - 1, 0);
                    return [tail, -tail];
                }
            }
        });
        "#,
    )
    .unwrap();
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    let program = Program::load(&bytes, Some(approval)).unwrap();
    let fingerprint = [1; 32];
    let mut fingerprints = [[0; 32]; 8];
    fingerprints[0] = fingerprint;
    let state =
        SavedState::from_parts(*program.source_fingerprint(), vec![], Some(fingerprints)).unwrap();
    let mut pcm = vec![0.0; 8_000 * 31];
    *pcm.last_mut().unwrap() = 0.25;
    let pcm = Arc::<[f32]>::from(pcm);
    let mut samples = std::array::from_fn(|_| None);
    samples[0] = Some(CustomSample {
        rate: 8_000,
        channels: 1,
        data: Arc::clone(&pcm),
        fingerprint,
    });

    let mut instrument = reference("kind", 20, 1, &bytes);
    instrument["state"] = json!("state.bin");
    let manifest = json!({
        "formatVersion":39,
        "tracks":[{
            "type":1, "volume":1.0, "pan":0.0,
            "instrument":instrument,
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":0.5,"velocity":1.0},
                {"pitch":64,"start":0,"length":0.5,"velocity":1.0}
            ]}]
        }]
    });
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().join("custom.nota");
    std::fs::create_dir(&song).unwrap();
    std::fs::write(song.join("project.json"), manifest.to_string()).unwrap();
    std::fs::write(song.join("state.bin"), state.to_bytes()).unwrap();
    let document = ProjectDocument::open(&song).unwrap();

    let telemetry = Arc::new(CustomTelemetry::default());
    let mut grants = CustomPrograms::default();
    grants
        .register(1, program.clone(), samples.clone(), Arc::clone(&telemetry))
        .unwrap();
    assert!(Renderer::prepare_with_custom(&document, RATE, &grants).is_err());
    grants
        .register_verified(1, program, samples, Arc::clone(&telemetry))
        .unwrap();
    assert_eq!(Arc::strong_count(&pcm), 2);
    let mut live = Renderer::prepare_with_custom(&document, RATE, &grants).unwrap();
    assert_eq!(Arc::strong_count(&pcm), 3);
    let offline = grants.for_offline();
    let mut offline_graph = Renderer::prepare_with_custom(&document, RATE, &offline).unwrap();
    assert_eq!(Arc::strong_count(&pcm), 5);
    drop(offline);
    drop(grants);
    assert_eq!(Arc::strong_count(&pcm), 3);

    let mut rendered = [[0.0; 2]; 128];
    let mut offline_rendered = [[0.0; 2]; 128];
    live.process(&mut rendered);
    offline_graph.process(&mut offline_rendered);
    let peak = 0.5 * std::f32::consts::FRAC_1_SQRT_2;
    assert_eq!(rendered[32], [peak, -peak]);
    assert_eq!(rendered, offline_rendered);
    assert_eq!(telemetry.active_voices(), 2);
}

#[test]
fn approved_custom_instrument_leaf_exposes_normalized_cv_input() {
    let bytes = ndms_custom::compiler::compile(
        r#"
        export default device({
            kind:"instrument", voices: 2,
            params: { gain: percent(50) },
            voice: { process() { return [gain, -gain]; } }
        });
        "#,
    )
    .unwrap();
    let mut programs = CustomPrograms::default();
    let _grant = grant(&mut programs, 1, &bytes);
    let mut manifest = json!({
        "formatVersion":39,
        "tracks":[{
            "type":1,
            "instrument":reference("kind",20,1,&bytes),
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":0.5}
            ]}],
            "modulators":[{"id":0,"kind":4,"depth":0.25}],
            "cvLinks":[{"source":0,"targetKind":1,"device":-1,"param":0}]
        }]
    });
    let doc = ProjectDocument::new()
        .with_manifest(manifest.clone())
        .unwrap();
    let mut renderer = Renderer::prepare_with_custom(&doc, RATE, &programs).unwrap();
    let mut tap = [[0.0; 2]; 8];
    renderer
        .process_track_tap(&mut [[0.0; 2]; 8], 0, &mut tap)
        .unwrap();
    assert_eq!(tap, [[0.25, -0.25]; 8]);

    manifest["tracks"][0]["cvLinks"][0]["param"] = json!(9);
    let invalid = doc.with_manifest(manifest).unwrap();
    // RenderRoutingPlan.cpp 187-192: a parameter past the instrument's count is inert.
    let mut renderer = Renderer::prepare_with_custom(&invalid, RATE, &programs).unwrap();
    renderer
        .process_track_tap(&mut [[0.0; 2]; 8], 0, &mut tap)
        .unwrap();
    assert_eq!(tap, [[0.5, -0.5]; 8]);
}

#[test]
fn routing_chases_held_notes_for_custom_sources_and_midi_processors() {
    let mut programs = CustomPrograms::default();
    let _voice = grant(&mut programs, 1, VOICE);
    let _transpose = grant(&mut programs, 2, TRANSPOSE);
    for (instrument, chain) in [
        (reference("kind", 20, 1, VOICE), json!([])),
        (
            reference("kind", 20, 1, VOICE),
            json!([reference("kind", 7, 2, TRANSPOSE)]),
        ),
        (
            json!({"kind":0}),
            json!([reference("kind", 7, 2, TRANSPOSE)]),
        ),
    ] {
        let song = |volume: f64| {
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"transport":{"bpm":120},
                    "tracks":[{"type":1,"volume":volume,"pan":0,
                        "instrument":instrument,"midiEffects":chain,
                        "midiClips":[{"startBeat":0.0,"lengthBeats":1.0,"active":true,
                        "notes":[{"pitch":60,"start":0.0,"length":0.25,"velocity":1.0}]}]}]
                }))
                .unwrap()
        };
        let (loud, quiet) = (song(1.0), song(0.5));
        let mut before = Renderer::prepare_with_custom(&loud, RATE, &programs).unwrap();
        let mut after = Renderer::prepare_with_custom(&quiet, RATE, &programs).unwrap();
        let mut block = [[0.0; 2]; 128];
        before.process(&mut block);
        assert!(block.iter().flatten().any(|v| v.abs() > 1e-5));
        assert!(after.continue_from(&mut before, &GraphMap::in_place(&loud, &quiet)));
        after.process(&mut block);
        assert!(
            block.iter().flatten().any(|v| v.abs() > 1e-5),
            "lost note with {instrument} / {chain}"
        );
        assert_eq!(after.position(), 256);
    }
}

#[test]
fn strata_tempo_chases_custom_session_and_arrangement_voices() {
    use ndms_engine::{EffectId, NodeId};

    let mut programs = CustomPrograms::default();
    let _voice = grant(&mut programs, 1, VOICE);
    let _transpose = grant(&mut programs, 2, TRANSPOSE);
    let tracks = json!([
        {"type":0},
        {"type":1,"volume":1,"pan":0,
            "instrument":reference("kind",20,1,VOICE),
            "midiEffects":[reference("kind",7,2,TRANSPOSE)],
            "devices":[{"builtinKind":15}],
            "sessionSlots":[{"scene":0,"lengthBeats":2,"loop":true,
                "notes":[{"pitch":60,"start":0,"length":1.5,"velocity":1}]}]},
        {"type":1,"volume":1,"pan":0,
            "instrument":reference("kind",20,1,VOICE),
            "midiClips":[{"startBeat":0,"lengthBeats":2,
                "notes":[{"pitch":72,"start":0,"length":1,"velocity":1}]}]}
    ]);
    let prepare = |bpm| {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":bpm},"sceneCount":1,
                "session":{"launchQuant":1},
                "tracks":tracks
            }))
            .unwrap();
        Renderer::prepare_with_custom(&doc, RATE, &programs).unwrap()
    };
    let mut previous = prepare(120);
    previous.queue_slot_immediate(1, 0).unwrap();
    let mut block = [[0.0; 2]; 128];
    let mut tap = block;
    for (track, pitch) in [(1, 67.0), (2, 72.0)] {
        previous
            .process_track_tap(&mut block, track, &mut tap)
            .unwrap();
        assert!((tap[64][0] - pitch / 127.0).abs() < 1e-6);
    }

    assert_eq!(previous.stop_slot(1).unwrap(), 24_000);
    let mut replacement = prepare(60);
    assert!(replacement.continue_strata_tempo_from(
        &mut previous,
        EffectId {
            node: NodeId::Track(1),
            slot: Some(0)
        },
    ));
    assert_eq!(replacement.active_slot(1), Some(0));
    // The playhead keeps its sample: reference Transport.h 47-59.
    assert_eq!(replacement.position(), 256);
    for (track, pitch) in [(1, 67.0), (2, 72.0)] {
        replacement
            .process_track_tap(&mut block, track, &mut tap)
            .unwrap();
        assert!((tap[64][0] - pitch / 127.0).abs() < 1e-6, "track {track}");
    }
    let mut transitions = Vec::new();
    replacement.process_with_session_changes(&mut vec![[0.0; 2]; 48_000], |change| {
        transitions.push((change.track, change.scene, change.frame, change.started));
    });
    assert_eq!(transitions, [(1, 0, 48_000, false)]);
    for track in [1, 2] {
        replacement
            .process_track_tap(&mut block, track, &mut tap)
            .unwrap();
        assert_eq!(tap, [[0.0; 2]; 128]);
    }
}

const MIDI_LIFECYCLE_VOICE: &str = r#"
    export default device({
        kind: "instrument", voices: 4,
        voice: { process() { return [note.pitch / 127 * note.gate, 0]; } }
    });
"#;

const MIDI_WITH_ECHO: &str = r#"
    export default device({
        kind: "midi",
        onNote(n) {
            send({ ...n, pitch: n.pitch + 7 });
            send({ ...n, pitch: n.pitch + 12, at: n.at + 515 });
        }
    });
"#;

fn midi_lifecycle_graph(script: &str, bypassed: bool) -> (Renderer, Arc<CustomTelemetry>) {
    let (_, renderer, telemetry) = midi_lifecycle_song(script, bypassed);
    (renderer, telemetry)
}

fn midi_lifecycle_song(
    script: &str,
    bypassed: bool,
) -> (ProjectDocument, Renderer, Arc<CustomTelemetry>) {
    let voice = ndms_custom::compiler::compile(MIDI_LIFECYCLE_VOICE).unwrap();
    let script = ndms_custom::compiler::compile(script).unwrap();
    let mut programs = CustomPrograms::default();
    grant(&mut programs, 1, &voice);
    let (_, telemetry) = grant(&mut programs, 2, &script);
    let mut effect = reference("kind", 7, 2, &script);
    effect["bypassed"] = json!(bypassed);
    let doc = ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[{
                "type":1,"volume":1,"pan":0,
                "instrument": reference("kind",20,1,&voice),
                "midiEffects":[effect]
            }]}),
        )
        .unwrap();
    let renderer = Renderer::prepare_with_custom(&doc, RATE, &programs).unwrap();
    (doc, renderer, telemetry)
}

/// A Custom MIDI effect counts its own samples (Nota CustomMidiEffectDsp.cpp 484), so what it
/// queued before the seam plays after it, at the distance the script asked for.
#[test]
fn f0142_custom_midi_keeps_its_queue_and_held_notes_across_the_loop_seam() {
    const SEAM: usize = 48_000;
    let voice = ndms_custom::compiler::compile(MIDI_LIFECYCLE_VOICE).unwrap();
    let script = ndms_custom::compiler::compile(MIDI_WITH_ECHO).unwrap();
    let render = |script: &[u8], notes: Value, block: usize| {
        let mut programs = CustomPrograms::default();
        grant(&mut programs, 1, &voice);
        let (_, telemetry) = grant(&mut programs, 2, script);
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120, "loopOn": true, "loopStart": 1, "loopEnd": 2},
                "tracks": [{
                    "type": 1, "volume": 1, "pan": 0,
                    "instrument": reference("kind", 20, 1, &voice),
                    "midiEffects": [reference("kind", 7, 2, script)],
                    "midiClips": [{"lengthBeats": 4, "notes": notes}]
                }]
            }))
            .unwrap();
        let mut graph = Renderer::prepare_with_custom(&doc, RATE, &programs).unwrap();
        let mut tap = vec![[0.0; 2]; SEAM + 24_000];
        for tap in tap.chunks_mut(block) {
            graph
                .process_track_tap(&mut vec![[0.0; 2]; tap.len()], 0, tap)
                .unwrap();
        }
        assert_eq!(telemetry.fault().0, 0);
        tap
    };

    // The note plays 120 frames from 240 frames before the seam. Its echo is 515 frames later.
    let short = json!([{"pitch": 60, "start": 1.99, "length": 0.005, "velocity": 1}]);
    // Held over the seam, it ends there: the loop starts again before this note does.
    let held = json!([{"pitch": 60, "start": 1.99, "length": 0.5, "velocity": 1}]);
    for block in [512, 127] {
        let tap = render(&script, short.clone(), block);
        let at = SEAM - 240;
        assert_eq!(tap[at - 1], [0.0; 2]);
        assert_eq!(tap[at..at + 120], [gated_pitch(67); 120]);
        assert_eq!(tap[at + 120..at + 515], [[0.0; 2]; 395]);
        assert_eq!(tap[at + 515..at + 635], [gated_pitch(72); 120]);
        assert!(
            tap[at + 635..at + 24_000]
                .iter()
                .all(|&out| out == [0.0; 2])
        );

        let tap = render(&script, held.clone(), block);
        assert_eq!(tap[at..SEAM], [gated_pitch(67); 240]);
        assert_eq!(tap[SEAM..at + 515], [[0.0; 2]; 275]);
        assert_eq!(tap[at + 515..at + 755], [gated_pitch(72); 240]);
        assert!(
            tap[at + 755..at + 24_000]
                .iter()
                .all(|&out| out == [0.0; 2])
        );
    }
}

fn live_note(graph: &mut Renderer, on: bool, id: u64, pitch: u8) {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    let kind = if on {
        LiveMidiKind::NoteOn {
            note_id: id,
            pitch,
            velocity: 1.0,
        }
    } else {
        LiveMidiKind::NoteOff {
            note_id: id,
            pitch,
            velocity: 0,
        }
    };
    graph
        .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })])
        .unwrap();
}

fn lifecycle_block(graph: &mut Renderer, faulted: bool) -> [[f32; 2]; 128] {
    let mut tap = [[0.0; 2]; 128];
    let result = graph.process_track_tap(&mut [[0.0; 2]; 128], 0, &mut tap);
    if faulted {
        assert!(matches!(result, Err(ndms_engine::RenderError::CustomFault)));
    } else {
        result.unwrap();
    }
    tap
}

fn gated_pitch(pitch: u8) -> [f32; 2] {
    [f32::from(pitch) / 127.0, 0.0]
}

/// Nota shares the running devices with the edited song (core/EngineLifecycle.cpp 166-219,
/// `cloneTrack`), so a held voice, a pending MIDI echo and an audio delay go on.
#[test]
fn custom_devices_run_on_when_another_track_joins_in_front() {
    use ndms_engine::{GraphIdentity, StripIds};

    const DELAY: &str = r#"
        const line = buffer(0.1);
        export default device({
            process(l, r) {
                const late = line.read(3000);
                line.write(l + late * 0.7);
                return [l + late, r + late];
            }
        });
    "#;
    let [voice, echo, delay] = [MIDI_LIFECYCLE_VOICE, MIDI_WITH_ECHO, DELAY]
        .map(|script| ndms_custom::compiler::compile(script).unwrap());
    let mut programs = CustomPrograms::default();
    for (id, bytes) in [(1, &voice), (2, &echo), (3, &delay)] {
        grant(&mut programs, id, bytes);
    }
    let played = json!({
        "type":1,"volume":1,"pan":0,
        "instrument":reference("kind",20,1,&voice),
        "midiEffects":[reference("kind",7,2,&echo)],
        "devices":[reference("builtinKind",28,3,&delay)],
        "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":60,"start":0,"length":0.015},{"pitch":50,"start":0.02,"length":1}]}]
    });
    let song = |tracks: Value| {
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks}))
            .unwrap()
    };
    let prepare =
        |doc: &ProjectDocument| Renderer::prepare_with_custom(doc, RATE, &programs).unwrap();
    let play = |graph: &mut Renderer, blocks: usize| {
        let mut pcm = vec![[0.0; 2]; blocks * 128];
        pcm.chunks_mut(128).for_each(|block| graph.process(block));
        pcm
    };
    let before = song(json!([played]));
    let after = song(json!([{"type":1,"instrument":{"kind":0}}, played]));
    let strip = |id| StripIds {
        id,
        instrument: id,
        midi: vec![2; usize::from(id == 1)],
        effects: vec![3; usize::from(id == 1)],
    };
    let (old_ids, new_ids) = ([strip(1)], [strip(9), strip(1)]);
    let graph = |document, tracks| GraphIdentity {
        document,
        tracks,
        master: &[],
    };
    let map = GraphMap::new(graph(&before, &old_ids), graph(&after, &new_ids));

    // The echo of the second note is due 515 frames after it, on the other side of the edit.
    let expected = play(&mut prepare(&before), 200);
    let mut old = prepare(&before);
    let mut actual = play(&mut old, 7);
    let mut next = prepare(&after);
    assert!(next.continue_from(&mut old, &map));
    actual.extend(play(&mut next, 193));
    assert!(expected[7 * 128..].iter().flatten().any(|v| v.abs() > 0.1));
    let difference = actual.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(difference, None);
}

#[test]
fn f2372_live_graph_edit_discards_held_output_and_delayed_echo() {
    let replacement = r#"
        export default device({
            kind: "midi",
            onNote(n) { send({ ...n, pitch: n.pitch + 7, at: n.at + 13 }); },
            onNoteOff(n) { send({ ...n, pitch: n.pitch + 7 }); }
        });
    "#;

    for bypassed in [false, true] {
        let (played, mut before, _) = midi_lifecycle_song(MIDI_WITH_ECHO, false);
        live_note(&mut before, true, 1, 60);
        assert_eq!(lifecycle_block(&mut before, false), [gated_pitch(67); 128]);

        let (edited, mut graph, _) = midi_lifecycle_song(
            if bypassed {
                MIDI_WITH_ECHO
            } else {
                replacement
            },
            bypassed,
        );
        assert!(graph.continue_from(&mut before, &GraphMap::in_place(&played, &edited)));
        drop(before);

        assert_eq!(graph.position(), 128);
        assert_eq!(lifecycle_block(&mut graph, false), [[0.0; 2]; 128]);
        live_note(&mut graph, true, 2, 60);
        let block = lifecycle_block(&mut graph, false);
        let (delay, pitch) = if bypassed { (0, 60) } else { (13, 67) };
        assert!(block[..delay].iter().all(|&sample| sample == [0.0; 2]));
        assert!(
            block[delay..]
                .iter()
                .all(|&sample| sample == gated_pitch(pitch))
        );

        live_note(&mut graph, false, 1, 60);
        for _ in 0..3 {
            assert_eq!(
                lifecycle_block(&mut graph, false),
                [gated_pitch(pitch); 128]
            );
        }
        live_note(&mut graph, false, 2, 60);
        assert_eq!(lifecycle_block(&mut graph, false), [[0.0; 2]; 128]);
    }
}

/// An approval or a new version takes over while the transport runs. The notes of the old
/// version end, its queue is lost and every other device goes on (CustomMidiEffectDsp.cpp:32-41).
#[test]
fn f2372_an_approved_midi_effect_takes_over_while_the_track_plays() {
    let compile = |source: &str| ndms_custom::compiler::compile(source).unwrap();
    let voice = compile(MIDI_LIFECYCLE_VOICE);
    let echo = compile(MIDI_WITH_ECHO);
    let octave = compile(
        r#"export default device({ kind: "midi", onNote(n) { send({ ...n, pitch: n.pitch + 12 }); } });"#,
    );
    let document = |effect: Value, arpeggio: bool| {
        let mut effects = vec![effect];
        if arpeggio {
            effects.insert(0, json!({"kind": 0}));
        }
        ProjectDocument::new()
            .with_manifest(
                json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[{
                    "type":1,"volume":1,"pan":0,
                    "instrument": reference("kind",20,1,&voice), "midiEffects":effects
                }]}),
            )
            .unwrap()
    };
    let mut waiting = reference("kind", 7, 2, &echo);
    waiting["ndmsCustomDisabled"] = json!(true);
    let mut before = CustomPrograms::default();
    grant(&mut before, 1, &voice);
    let mut approved = before.clone();
    let (old, _) = grant(&mut approved, 2, &echo);
    let mut replaced = before.clone();
    let (_, telemetry) = grant(&mut replaced, 2, &octave);
    replaced.expect_predecessor(2, &old).unwrap();
    let prepare = |effect: Value, arpeggio, programs: &CustomPrograms| {
        Renderer::prepare_with_custom(&document(effect, arpeggio), RATE, programs).unwrap()
    };
    let sound = |graph: &mut Renderer| lifecycle_block(graph, false);

    let mut graph = prepare(waiting.clone(), false, &before);
    live_note(&mut graph, true, 1, 60);
    assert_eq!(sound(&mut graph), [gated_pitch(60); 128]);

    let mut next = prepare(reference("kind", 7, 2, &echo), false, &approved);
    assert!(next.continue_hosted_attach_from(&mut graph, true));
    assert_eq!(next.position(), 128);
    assert_eq!(sound(&mut next), [[0.0; 2]; 128]);
    live_note(&mut next, true, 2, 64);
    assert_eq!(sound(&mut next), [gated_pitch(71); 128]);
    live_note(&mut next, false, 1, 60);
    assert_eq!(sound(&mut next), [gated_pitch(71); 128]);

    let mut graph = next;
    let mut next = prepare(reference("kind", 7, 2, &octave), false, &replaced);
    assert!(next.continue_hosted_attach_from(&mut graph, true));
    for _ in 0..6 {
        assert_eq!(sound(&mut next), [[0.0; 2]; 128]);
    }
    live_note(&mut next, true, 3, 64);
    assert_eq!(sound(&mut next), [gated_pitch(76); 128]);
    live_note(&mut next, false, 3, 64);
    assert_eq!(sound(&mut next), [[0.0; 2]; 128]);
    assert_eq!(telemetry.fault().0, 0);

    // A version that nobody approved as the successor of this one cannot take over.
    let mut stranger = before.clone();
    grant(&mut stranger, 2, &octave);
    stranger
        .expect_predecessor(2, &Approval::for_reviewed_digest(ProgramDigest::of(&echo)))
        .unwrap();
    let mut rejected = prepare(reference("kind", 7, 2, &octave), false, &stranger);
    assert!(!rejected.continue_hosted_attach_from(&mut next, true));

    // The arpeggiator before it keeps its held key and its place.
    let mut graph = prepare(waiting, true, &before);
    live_note(&mut graph, true, 1, 60);
    let heard = |graph: &mut Renderer| {
        let mut pitches = Vec::new();
        for frame in (0..100).flat_map(|_| sound(graph)) {
            if frame != [0.0; 2] && !pitches.contains(&frame) {
                pitches.push(frame);
            }
        }
        pitches
    };
    assert_eq!(heard(&mut graph), [gated_pitch(60)]);
    let mut next = prepare(reference("kind", 7, 2, &octave), true, &{
        let mut programs = before.clone();
        grant(&mut programs, 2, &octave);
        programs
    });
    assert!(next.continue_hosted_attach_from(&mut graph, true));
    assert_eq!(heard(&mut next), [gated_pitch(72)]);
}

#[test]
fn f2372_clear_releases_sounding_notes_and_cancels_pending_echoes() {
    let (mut graph, control) = midi_lifecycle_graph(MIDI_WITH_ECHO, false);
    live_note(&mut graph, true, 1, 60);
    for _ in 0..4 {
        assert_eq!(lifecycle_block(&mut graph, false), [gated_pitch(67); 128]);
    }
    let block = lifecycle_block(&mut graph, false);
    assert_eq!(block[..3], [gated_pitch(67); 3]);
    let [held, _] = gated_pitch(67);
    let [echo, _] = gated_pitch(72);
    assert_eq!(block[3..], [[held + echo, 0.0]; 125]);

    live_note(&mut graph, true, 2, 56);
    lifecycle_block(&mut graph, false);
    control.request_clear();
    for _ in 0..5 {
        assert_eq!(lifecycle_block(&mut graph, false), [[0.0; 2]; 128]);
    }
    assert_eq!(control.fault().0, 0);
}

#[test]
fn f2372_midi_fault_releases_notes_and_recovers_to_dry_input() {
    let (mut graph, telemetry) = midi_lifecycle_graph(
        r#"
        export default device({
            kind: "midi",
            onNote(n) {
                send({ ...n, pitch: n.pitch + 7 });
                send({ ...n, pitch: n.pitch + 12, at: n.at + 515 });
                // Five notes in one block use up its instruction budget.
                let x = 0;
                for (let i = 0; i < 40; i++) {
                    for (let j = 0; j < 200; j++) x = Math.sin(x + j);
                }
                send({ ...n, pitch: n.pitch + 128 + x });
            }
        });
        "#,
        false,
    );
    live_note(&mut graph, true, 1, 60);
    assert_eq!(lifecycle_block(&mut graph, false), [gated_pitch(67); 128]);

    for id in 99..104 {
        live_note(&mut graph, true, id, 61);
    }
    assert_eq!(lifecycle_block(&mut graph, true), [[0.0; 2]; 128]);
    assert_ne!(telemetry.fault().0, 0);
    assert!(!graph.faulted());

    live_note(&mut graph, true, 2, 60);
    assert_eq!(lifecycle_block(&mut graph, true), [gated_pitch(60); 128]);
    live_note(&mut graph, false, 1, 60);
    for _ in 0..3 {
        assert_eq!(lifecycle_block(&mut graph, true), [gated_pitch(60); 128]);
    }
    live_note(&mut graph, false, 2, 60);
    assert_eq!(lifecycle_block(&mut graph, true), [[0.0; 2]; 128]);
}

#[test]
fn f2372_custom_instrument_panic_cancels_other_channel_echoes() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let (mut graph, _) = midi_lifecycle_graph(MIDI_WITH_ECHO, false);
    let notes = graph.observe_instruments().unwrap().unwrap();
    let send = |graph: &mut Renderer, channel, kind| {
        graph
            .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel,
                kind,
            })])
            .unwrap();
    };

    send(
        &mut graph,
        1,
        LiveMidiKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 1.0,
        },
    );
    assert_eq!(lifecycle_block(&mut graph, false), [gated_pitch(67); 128]);
    assert_eq!(notes.sounding_notes(0), Some([0, 1 << (67 - 64)]));

    send(&mut graph, 0, LiveMidiKind::AllNotesOff);
    for _ in 0..5 {
        let block = lifecycle_block(&mut graph, false);
        assert!(!block.iter().any(|&sample| sample != [0.0; 2]));
        assert_eq!(notes.sounding_notes(0), Some([0, 0]));
    }
}

#[test]
fn f2372_native_instruments_cancel_other_channel_echoes_on_panic() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let bytes = ndms_custom::compiler::compile(MIDI_WITH_ECHO).unwrap();
    let mut programs = CustomPrograms::default();
    grant(&mut programs, 2, &bytes);

    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        ..Chain::default()
    });
    let (project, rack_state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let synth = json!({"kind":0});
    for (instrument, routed) in [
        (synth.clone(), false),
        (synth.clone(), true),
        (json!({"kind":3,"state":rack_state}), false),
    ] {
        let mut tracks = vec![json!({
            "type":1, "instrument":instrument,
            "midiEffects":[reference("kind",7,2,&bytes)]
        })];
        if routed {
            tracks.push(json!({"type":1, "instrument":synth, "midiFromTracks":[0]}));
        }
        let document = project
            .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
            .unwrap();
        let mut graph = Renderer::prepare_with_custom(&document, RATE, &programs).unwrap();
        let notes = graph.observe_instruments().unwrap().unwrap();
        let send = |graph: &mut Renderer, channel, kind| {
            graph
                .queue_live_midi(&[LiveMidiEvent::new(MidiWireEvent {
                    frame_offset: 0,
                    track: 0,
                    role: 0,
                    channel,
                    kind,
                })])
                .unwrap();
        };

        send(
            &mut graph,
            1,
            LiveMidiKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 1.0,
            },
        );
        assert!(
            lifecycle_block(&mut graph, false)
                .iter()
                .any(|&sample| sample != [0.0; 2])
        );
        for track in 0..tracks.len() {
            assert_eq!(notes.sounding_notes(track), Some([0, 1 << (67 - 64)]));
        }
        send(&mut graph, 0, LiveMidiKind::AllNotesOff);
        for _ in 0..5 {
            lifecycle_block(&mut graph, false);
            for track in 0..tracks.len() {
                assert_eq!(
                    notes.sounding_notes(track),
                    Some([0, 0]),
                    "receiver {instrument}"
                );
            }
        }
    }
}

#[test]
fn approved_custom_cv_uses_the_bound_audio_and_midi_slots_and_respects_disable() {
    let audio = ndms_custom::compiler::compile(
        r#"
        export default device({
            params: { gain: percent(50) },
            process(l, r) { return [gain * l, gain * r]; }
        });
    "#,
    )
    .unwrap();
    let midi = ndms_custom::compiler::compile(
        r#"
        export default device({
            kind: "midi", params: { shift: percent(50) },
            onNote(n) { send({ ...n, pitch: n.pitch + shift * 12 }); }
        });
    "#,
    )
    .unwrap();
    let voice = ndms_custom::compiler::compile(MIDI_LIFECYCLE_VOICE).unwrap();
    let mut programs = CustomPrograms::default();
    grant(&mut programs, 1, &voice);
    grant(&mut programs, 2, &audio);
    grant(&mut programs, 3, &midi);
    let mut manifest = json!({
        "formatVersion":39,
        "tracks":[{
            "type":1,"volume":1.0,"pan":0.0,
            "instrument":reference("kind",20,1,&voice),
            "devices":[reference("builtinKind",28,2,&audio)],
            "midiEffects":[{"kind":1,"bypassed":true},reference("kind",7,3,&midi)],
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":0.5,"velocity":1.0}
            ]}],
            "modulators":[{"id":0,"kind":4,"depth":0.25}],
            "cvLinks":[{"source":0,"targetKind":0,"device":0,"param":0},
                       {"source":0,"targetKind":2,"device":1,"param":0}]
        }]
    });
    let render = |manifest: &Value, pitch: f32, gain: f32| {
        let doc = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap();
        let mut renderer = Renderer::prepare_with_custom(&doc, RATE, &programs).unwrap();
        let mut pcm = [[0.0; 2]; 128];
        renderer.process(&mut pcm);
        let expected = gain * (pitch / 127.0) * std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            (pcm[64][0] - expected).abs() < 1e-6,
            "{:?}, expected {expected}",
            pcm[64]
        );
    };
    render(&manifest, 63.0, 0.25);
    manifest["tracks"][0]["devices"][0]["ndmsCustomDisabled"] = json!(true);
    render(&manifest, 63.0, 1.0);
    manifest["tracks"][0]["midiEffects"][1]["ndmsCustomDisabled"] = json!(true);
    render(&manifest, 60.0, 1.0);
}

fn automation_project(lane: Value) -> (Value, CustomPrograms) {
    // Slot zero belonged to a removed parameter. The remaining knob is at slot one.
    let mut programs = CustomPrograms::default();
    let mut bind = |field, kind, id, source: &str| {
        let bytes = ndms_custom::compiler::compile_with_slots(source, &[1234]).unwrap();
        grant(&mut programs, id, &bytes);
        reference(field, kind, id, &bytes)
    };
    let voice = bind(
        "kind",
        20,
        1,
        r#"export default device({
        kind:"instrument", voices: 2, params: { level: percent(50) },
        voice: { process() { return [note.pitch / 127 * note.gate * level, 0]; } }
    });"#,
    );
    let midi = bind(
        "kind",
        7,
        2,
        r#"export default device({
        kind:"midi", params: { shift: percent(50) },
        onNote(n) { send({ ...n, pitch: n.pitch + shift * 12 }); }
    });"#,
    );
    let audio = bind(
        "builtinKind",
        28,
        3,
        r#"export default device({
        params: { gain: percent(50) },
        process(l, r) { return [gain * l, gain * r]; }
    });"#,
    );
    let mut lane = lane;
    lane["points"] = json!([{"beat":0.0,"value":0.25},{"beat":0.02,"value":1.0}]);
    let manifest = json!({"formatVersion":39,"transport":{"bpm":120.0},"tracks":[{
        "type":1, "volume":1.0,"pan":0.0, "instrument":voice,
        "midiEffects":[{"kind":1,"bypassed":true}, midi],
        "devices":[audio], "automation":[lane],
        "midiClips":[{"startBeat":0.0,"lengthBeats":1.0,"notes":[
            {"pitch":60,"start":0.0,"length":0.01,"velocity":1.0},
            {"pitch":60,"start":0.04,"length":0.01,"velocity":1.0}
        ]}]
    }]});
    (manifest, programs)
}

fn check_automated_notes(
    manifest: &Value,
    programs: &CustomPrograms,
    pitches: [f32; 2],
    gains: [f32; 2],
) {
    let doc = ProjectDocument::new()
        .with_manifest(manifest.clone())
        .unwrap();
    let mut live = Renderer::prepare_with_custom(&doc, RATE, programs).unwrap();
    let mut pcm = vec![[0.0; 2]; 1152];
    for block in pcm.chunks_mut(73) {
        live.process(block);
    }
    let mut export = Renderer::prepare_with_custom(&doc, RATE, programs).unwrap();
    let mut offline = vec![[0.0; 2]; pcm.len()];
    export.process_offline(&mut offline).unwrap();
    for (i, frame) in [32, 1030].into_iter().enumerate() {
        let expected = gains[i] * pitches[i] / 127.0 * std::f32::consts::FRAC_1_SQRT_2;
        for output in [&pcm, &offline] {
            assert!(
                (output[frame][0] - expected).abs() < 1e-6,
                "at {frame}: {} != {expected}",
                output[frame][0]
            );
        }
    }
}

#[test]
fn f2372_midi_automation_reaches_approved_stage_and_skips_disabled_device() {
    let (mut manifest, programs) =
        automation_project(json!({"target":4, "deviceIndex":1,"paramIndex":1}));
    check_automated_notes(&manifest, &programs, [63., 72.], [0.25; 2]);
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(true);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.25; 2]);
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(false);
    manifest["tracks"][0]["midiEffects"][1]["ndmsCustomDisabled"] = json!(true);
    check_automated_notes(&manifest, &programs, [60.; 2], [0.25; 2]);
}

#[test]
fn f2372_instrument_automation_resolves_exact_name_and_legacy_slot() {
    let (mut manifest, programs) = automation_project(
        json!({"target":3, "deviceIndex":-1,"paramIndex":-1,"pluginParamId":"level"}),
    );
    for id in ["level", "slot1"] {
        manifest["tracks"][0]["automation"][0]["pluginParamId"] = json!(id);
        check_automated_notes(&manifest, &programs, [66.; 2], [0.125, 0.5]);
    }
    for id in ["Level", "slot0", "retired"] {
        manifest["tracks"][0]["automation"][0]["pluginParamId"] = json!(id);
        check_automated_notes(&manifest, &programs, [66.; 2], [0.25; 2]);
    }
}

#[test]
fn f2372_audio_automation_survives_removal_of_the_target_knob() {
    let (mut manifest, programs) =
        automation_project(json!({"target":2,"deviceIndex":0,"paramIndex":1}));
    check_automated_notes(&manifest, &programs, [66.; 2], [0.125, 0.5]);
    manifest["tracks"][0]["automation"][0]["paramIndex"] = json!(0);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.25; 2]);
}

fn custom_rack_project(
    kind: ndms_racks::RackKind,
    bypassed: bool,
) -> (ProjectDocument, CustomPrograms) {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let mut programs = CustomPrograms::default();
    grant(&mut programs, 1, VOICE);
    // The same effect has a track grant. A child with matching bytes has no grant.
    grant(&mut programs, 2, GAIN);
    let description = ndms_custom::inspect_bytes(GAIN).unwrap();
    let state = SavedState::from_parts(description.source_fingerprint, vec![], None).unwrap();
    let mut rack = RackState::empty(kind);
    let mut chain = Chain {
        effects: vec![Child {
            kind: 28,
            bypassed,
            payload: Payload::Bytes(state.to_bytes()),
            ..Child::default()
        }],
        ..Chain::default()
    };
    let mut track = json!({"type":1,"volume":1.0,"pan":0.0,
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"velocity":1.0,"start":0,"length":0.5}]}],
        "automation":[{"target":2,"chain":0,"slot":0,"paramIndex":0,"points":[{"beat":0,"value":0.25}]}]
    });
    if matches!(kind, RackKind::Instrument | RackKind::Drum) {
        chain.instrument.kind = 0;
        if kind == RackKind::Drum {
            chain.trigger = 60;
        }
    }
    rack.chains.push(chain);
    let (doc, path) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    if kind == RackKind::Audio {
        track["instrument"] = reference("kind", 20, 1, VOICE);
        track["devices"] = json!([{"builtinKind":5,"state":path}]);
        track["automation"][0]["deviceIndex"] = json!(0);
    } else {
        let instrument = if kind == RackKind::Drum { 4 } else { 3 };
        track["instrument"] = json!({"kind":instrument,"state":path});
        track["automation"][0]["deviceIndex"] = json!(-1);
    }
    (
        doc.with_manifest(json!({"formatVersion":39,"tracks":[track]}))
            .unwrap(),
        programs,
    )
}

fn check_inactive_rack_automation(kind: ndms_racks::RackKind) {
    let mut reference = None;
    for bypassed in [true, false] {
        let (doc, programs) = custom_rack_project(kind, bypassed);
        let original = doc.manifest().clone();
        let mut dry = original.clone();
        dry["tracks"][0]["automation"] = json!([]);
        for project in [&doc.with_manifest(dry).unwrap(), &doc] {
            let mut renderer = Renderer::prepare_with_custom(project, RATE, &programs).unwrap();
            let mut pcm = [[0.; 2]; 512];
            renderer.process_offline(&mut pcm).unwrap();
            assert!(pcm.iter().any(|frame| frame[0] != 0.));
            assert_eq!(&pcm, reference.get_or_insert(pcm));
        }
        assert_eq!(doc.manifest(), &original);
    }
}

#[test]
fn f2372_audio_rack_keeps_unapproved_custom_lanes_dormant() {
    check_inactive_rack_automation(ndms_racks::RackKind::Audio);
}

#[test]
fn f2372_instrument_rack_keeps_unapproved_custom_lanes_dormant() {
    check_inactive_rack_automation(ndms_racks::RackKind::Instrument);
}

#[test]
fn f2372_drum_rack_keeps_unapproved_custom_lanes_dormant() {
    check_inactive_rack_automation(ndms_racks::RackKind::Drum);
}

#[test]
fn f2372_midi_and_instrument_custom_programs_remain_track_only() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(Chain {
        midi: vec![Child {
            kind: 7,
            ..Child::default()
        }],
        ..Chain::default()
    });
    assert!(midi.encode().is_err());
    midi.chains[0].midi[0].kind = 1;
    assert!(midi.encode().is_ok());
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 20,
            ..Child::default()
        },
        ..Chain::default()
    });
    assert!(rack.encode().is_err());
    rack.chains[0].instrument.kind = 0;
    assert!(rack.encode().is_ok());
}

#[test]
fn f2372_master_custom_fx_obeys_automation_and_suppression() {
    let (mut manifest, programs) =
        automation_project(json!({"target":2,"deviceIndex":0,"paramIndex":1}));
    manifest["master"]["devices"] = manifest["tracks"][0]["devices"].take();
    manifest["master"]["automation"] = manifest["tracks"][0]["automation"].take();
    manifest["tracks"][0]["devices"] = json!([]);
    manifest["tracks"][0]["automation"] = json!([]);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.125, 0.5]);
    manifest["master"]["automation"][0]["suppressRead"] = json!(true);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.25; 2]);
}

#[test]
fn f2372_custom_instrument_cv_follows_automation_in_render_order() {
    let (mut manifest, programs) =
        automation_project(json!({"target":3,"deviceIndex":-1,"pluginParamId":"level"}));
    manifest["tracks"][0]["modulators"] = json!([{"id":0,"kind":4,"depth":0.25}]);
    manifest["tracks"][0]["cvLinks"] = json!([{"source":0,"targetKind":1,"device":-1,"param":1}]);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.125; 2]);
}

#[test]
fn f2372_suppressed_audio_knob_does_not_drive_another_custom_parameter() {
    let (mut manifest, programs) =
        automation_project(json!({"target":2,"deviceIndex":0,"paramIndex":1,"suppressRead":true}));
    manifest["tracks"][0]["cvLinks"] = json!([{
        "sourceKind":1,"sourceDevice":0,"sourceParam":1,"targetKind":1,"device":-1,"param":1
    }]);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.25; 2]);
    manifest["tracks"][0]["automation"][0]["suppressRead"] = json!(false);
    check_automated_notes(&manifest, &programs, [66.; 2], [0.0625, 1.0]);
}

fn check_rack_grant(kind: ndms_racks::RackKind, nested: bool, master: bool) {
    use ndms_engine::{EffectId, NodeId};
    use ndms_racks::{Chain, Child, HostedEffectAddress, Payload, RackKind, RackState};
    let (doc, mut programs) = custom_rack_project(kind, false);
    let mut manifest = doc.manifest().clone();
    let audio = kind == RackKind::Audio;
    let track = &mut manifest["tracks"][0];
    let row = if audio {
        &mut track["devices"][0]
    } else {
        &mut track["instrument"]
    };
    let mut state = ndms_racks::read_state(&doc, kind, row["state"].as_str()).unwrap();
    let bytes=ndms_custom::compiler::compile_with_slots(
        "export default device({params:{level:percent(50)},process(l,r){return [l*level,r*level];}});",&[1234]
    ).unwrap();
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let id = ndms_custom::inspect_bytes(&bytes).unwrap().parameters[0].id;
    let saved =
        SavedState::from_parts(*program.source_fingerprint(), vec![(id, 0.75)], None).unwrap();
    let effect = Child {
        kind: 28,
        payload: Payload::Bytes(saved.to_bytes()),
        ..Default::default()
    };
    state.chains[0].effects = vec![effect.clone(), effect];
    if nested {
        let mut parent = RackState::empty(RackKind::Instrument);
        parent.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(state)),
                ..Default::default()
            },
            ..Default::default()
        });
        row["kind"] = json!(3);
        state = parent;
    }
    let (doc, path) = doc.with_plugin_state(&state.encode().unwrap()).unwrap();
    row["state"] = json!(path);
    let lane = &mut track["automation"][0];
    lane["slot"] = json!(1);
    lane["paramIndex"] = json!(1);
    if nested {
        lane["deviceIndex"] = json!(ndms_racks::grouping::DRUM_BASE);
    }
    if master {
        let devices = track["devices"].take();
        let automation = track["automation"].take();
        track["devices"] = json!([]);
        track["automation"] = json!([]);
        manifest["master"] = json!({"devices":devices,"automation":automation});
    }
    let owner = EffectId {
        node: if master {
            NodeId::Master
        } else {
            NodeId::Track(0)
        },
        slot: audio.then_some(0),
    };
    let address = HostedEffectAddress {
        drum: nested.then_some(0),
        chain: 0,
        slot: 1,
    };
    let telemetry = Arc::new(CustomTelemetry::default());
    let render = |manifest: &Value, programs: &CustomPrograms, offline: bool| {
        let doc = doc.with_manifest(manifest.clone()).unwrap();
        let mut renderer = Renderer::prepare_with_custom(&doc, RATE, programs).unwrap();
        let mut pcm = vec![[0.; 2]; 512];
        if offline {
            renderer.process_offline(&mut pcm).unwrap();
        } else {
            for block in pcm.chunks_mut(73) {
                renderer.process(block);
            }
        }
        pcm
    };
    let dry = render(&manifest, &programs, false);
    assert!(dry.iter().any(|x| x[0].abs() > 0.00001));
    programs
        .register_rack_effect(3, owner, address, program, telemetry.clone())
        .unwrap();
    assert!(
        programs
            .prepare(
                &doc,
                &reference("builtinKind", 28, 3, &bytes),
                ndms_custom::Kind::Audio,
                48000.,
                128
            )
            .unwrap()
            .is_none()
    );
    let check = |manifest: &Value, gain: f32, offline: bool| {
        let bank = if offline {
            programs.for_offline()
        } else {
            programs.clone()
        };
        for (wet, dry) in render(manifest, &bank, offline)
            .iter()
            .flatten()
            .zip(dry.iter().flatten())
        {
            assert!(
                (wet - dry * gain).abs() < 0.000001,
                "{kind:?} {nested} {master} actual {wet}, dry {dry}, expected factor {gain}"
            );
        }
    };
    check(&manifest, 0.25, false);
    telemetry.preview_parameters([(1, 0.125)].into_iter());
    check(&manifest, 0.125, false);
    check(&manifest, 0.25, true);
    telemetry.preview_parameters(std::iter::empty());
    let lane = if master {
        &mut manifest["master"]
    } else {
        &mut manifest["tracks"][0]
    };
    lane["automation"][0]["suppressRead"] = json!(true);
    check(&manifest, 0.75, true);
    // EngineCvTopology.cpp:70-86 lets a cable drive a Custom knob in a chain.
    let lane = if master {
        &mut manifest["master"]
    } else {
        &mut manifest["tracks"][0]
    };
    lane["modulators"] = json!([{"id":0,"kind":4,"depth":1.0}]);
    lane["cvLinks"] = json!([{
        "source":0, "targetKind":0, "targetChain":0, "targetSlot":1, "param":1,
        "device":match (audio, nested) {
            (true, _) => 0,
            (_, false) => -1,
            (_, true) => ndms_racks::grouping::DRUM_BASE,
        },
        "base":0.75, "depth":-0.5
    }]);
    check(&manifest, 0.25, false);
    check(&manifest, 0.25, true);
    let mut graph =
        Renderer::prepare_with_custom(&doc.with_manifest(manifest).unwrap(), RATE, &programs)
            .unwrap();
    approval.revoke();
    let mut output = vec![[0.; 2]; dry.len()];
    for block in output.chunks_mut(73) {
        graph.process(block);
    }
    assert_eq!(output, dry);
}

#[test]
fn f2356_audio_rack_executes_only_the_reviewed_insert() {
    check_rack_grant(ndms_racks::RackKind::Audio, false, false);
    check_rack_grant(ndms_racks::RackKind::Audio, false, true);
}

#[test]
fn f2356_instrument_rack_reads_its_custom_fx_lane() {
    check_rack_grant(ndms_racks::RackKind::Instrument, false, false);
}

#[test]
fn f2356_drum_rack_reads_its_custom_fx_lane() {
    check_rack_grant(ndms_racks::RackKind::Drum, false, false);
    check_rack_grant(ndms_racks::RackKind::Drum, true, false);
}
