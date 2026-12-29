// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent, Renderer};
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

struct CallbackAllocator;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CallbackAllocator = CallbackAllocator;

fn count_heap_op() {
    let _ = HEAP_OPS.try_with(|ops| {
        if let Some(count) = ops.get() {
            ops.set(Some(count + 1));
        }
    });
}

unsafe impl GlobalAlloc for CallbackAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn renderer(tracks: Value) -> Renderer {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120}, "tracks":tracks
        }))
        .unwrap();
    Renderer::prepare(&document, 48_000).unwrap()
}

fn instrument() -> Value {
    json!({"type":1,"instrument":{"kind":0}})
}

fn notes(pitch: u8) -> Value {
    json!([{"startBeat":0,"lengthBeats":1,"notes":[
        {"pitch":pitch,"start":0.005,"length":0.01,"velocity":0.8}
    ]}])
}

fn pcm(mut renderer: Renderer, block: usize) -> Vec<[f32; 2]> {
    let mut output = vec![[0.0; 2]; 1024];
    HEAP_OPS.set(Some(0));
    for frames in output.chunks_mut(block) {
        renderer.process(frames);
    }
    let heap_ops = HEAP_OPS.replace(None);
    assert_eq!(heap_ops, Some(0));
    assert!(!renderer.faulted());
    output
}

fn audible(frames: &[[f32; 2]]) -> bool {
    frames.iter().flatten().any(|x| x.abs() > 1e-4)
}

#[test]
fn later_source_arrangement_stream_matches_direct_pcm_across_blocks() {
    let source_midi = notes(69);
    let expected = pcm(
        renderer(json!([{
            "type":1,"instrument":{"kind":0},"midiClips":source_midi,
        }])),
        128,
    );
    assert!(!audible(&expected[..120]));
    assert!(audible(&expected[120..360]));

    for (primary, sources) in [(1, Value::Null), (-1, json!([2, 1, -2, 500, 1]))] {
        let mut receiver = instrument();
        receiver["midiFrom"] = json!(primary);
        receiver["midiFromTracks"] = sources;
        let mut source = instrument();
        source["midiClips"] = source_midi.clone();
        source["volume"] = json!(0.0);
        let mut empty = instrument();
        empty["volume"] = json!(0.0);
        for block in [23, 128, 256, 512, 1024] {
            let routed = pcm(renderer(json!([receiver, source, empty])), block);
            for (actual, expected) in routed.iter().flatten().zip(expected.iter().flatten()) {
                assert!((actual - expected).abs() <= 1e-6);
            }
        }
    }
}

fn master_midi_key_document() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":1, "mute":true, "instrument":{"kind":0}, "midiClips":[{
                "startBeat":0, "lengthBeats":1, "notes":[
                    {"pitch":60, "start":0, "length":0.02, "velocity":0.8},
                    {"pitch":62, "start":0.02, "length":0.04, "velocity":0.8}
                ]
            }]}],
            "master":{"devices":[{"builtinKind":27,"sidechainSource":0}]}
        }))
        .unwrap()
}

#[test]
fn master_midi_key_uses_the_muted_tracks_events_once_even_in_long_callbacks() {
    let document = master_midi_key_document();
    for block in [127, 256, 1024] {
        let mut player = Renderer::prepare(&document, 48_000).unwrap();
        let observer = player.observe_effects().pop().unwrap().observer.unwrap();
        for expected in [4., 0.] {
            let mut output = [[0.; 2]; 1024];
            HEAP_OPS.set(Some(0));
            for part in output.chunks_mut(block) {
                player.process(part);
            }
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            assert!(!player.faulted());
            let mut scope = [0.0; 1027];
            assert_eq!(observer.read_scope(&mut scope), scope.len());
            assert_eq!(scope[1026], expected, "callback {block}");
        }
    }
}

#[test]
fn stopping_clears_the_arrangement_key_and_accepts_stopped_live_input() {
    let mut player = Renderer::prepare(&master_midi_key_document(), 48_000).unwrap();
    let observer = player.observe_effects().pop().unwrap().observer.unwrap();
    let mask = || {
        let mut scope = [0.0; 1027];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        scope[1026] as u16
    };

    player.process(&mut [[0.0; 2]; 1024]);
    assert_eq!(mask(), 1 << 2);
    player.stop_with_session_changes(0, |_| {});
    let mut preview = [[0.0; 2]; 256];
    player.process_live_preview(&mut preview, None);

    player.queue_live_midi(&[key(0, 67, true)]).unwrap();
    player.process_live_preview(&mut preview, None);
    assert_eq!(mask(), 1 << 7);
    player.queue_live_midi(&[key(0, 67, false)]).unwrap();
    player.process_live_preview(&mut preview, None);
    assert_eq!(mask(), 0);
}

#[test]
fn an_explicit_empty_list_overrides_legacy_and_invalid_links_are_omitted() {
    let mut source = instrument();
    source["midiClips"] = notes(69);
    source["volume"] = json!(0.0);
    for sources in [json!([]), json!([1, 0]), json!([1, 2]), json!([-7, 40])] {
        let mut receiver = instrument();
        receiver["midiFrom"] = json!(1);
        receiver["midiFromTracks"] = sources;
        let sound = pcm(renderer(json!([receiver, source, {"type":0}])), 128);
        assert!(!audible(&sound));
    }
}

fn key(track: usize, pitch: u8, down: bool) -> LiveMidiEvent {
    let note_id = (1 << 63) | u64::from(pitch);
    let kind = if down {
        LiveMidiKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(99),
        }
    } else {
        LiveMidiKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        }
    };
    LiveMidiEvent::new(MidiWireEvent {
        frame_offset: 0,
        track,
        channel: 0,
        role: 0,
        kind,
    })
}

#[test]
fn mutual_links_are_one_hop_and_overlapping_keys_release_with_the_last_owner() {
    let mut dst = instrument();
    dst["midiFromTracks"] = json!([1, 2]);
    let mut src = instrument();
    src["midiFromTracks"] = json!([0]);
    src["volume"] = json!(0.0);
    let mut third = instrument();
    third["volume"] = json!(0.0);
    let mut renderer = renderer(json!([dst, src, third]));
    let receipt = renderer.observe_instruments().unwrap().unwrap();
    let mut frames = [[0.0; 2]; 256];
    renderer.queue_live_midi(&[key(2, 69, true)]).unwrap();
    renderer.process_live_preview(&mut frames, None);
    assert!(audible(&frames));
    let pitch = 1 << (69 - 64);
    assert_eq!(receipt.sounding_notes(0), Some([0, pitch]));
    assert_eq!(receipt.sounding_notes(1), Some([0, 0]));

    renderer
        .queue_live_midi(&[key(1, 69, true), key(2, 69, false)])
        .unwrap();
    renderer.process_live_preview(&mut frames, None);
    assert_eq!(receipt.sounding_notes(0), Some([0, pitch]));
    assert_eq!(receipt.sounding_notes(1), Some([0, pitch]));

    renderer.queue_live_midi(&[key(2, 69, true)]).unwrap();
    renderer.process_live_preview(&mut frames, None);
    renderer.queue_live_midi(&[key(1, 69, false)]).unwrap();
    renderer.process_live_preview(&mut frames, None);
    assert_eq!(receipt.sounding_notes(0), Some([0, pitch]));

    renderer.queue_live_midi(&[key(2, 69, false)]).unwrap();
    renderer.process_live_preview(&mut frames, None);
    assert_eq!(receipt.sounding_notes(0), Some([0, 0]));
    assert_eq!(renderer.position(), 0);
}

#[test]
fn a_routed_note_passes_the_source_effect_only() {
    let scale = |semitones: f32| json!([{"kind":2,"params":[0,0,semitones]}]);
    let mut receiver = instrument();
    receiver["midiFromTracks"] = json!([1]);
    receiver["midiEffects"] = scale(-12.0);
    let mut source = instrument();
    source["midiClips"] = notes(57);
    source["midiEffects"] = scale(12.0);
    source["volume"] = json!(0.0);
    let mut renderer = renderer(json!([receiver, source]));
    let receipt = renderer.observe_instruments().unwrap().unwrap();
    let mut output = [[0.0; 2]; 256];
    renderer.process(&mut output);
    assert!(audible(&output));
    let transposed = [0, 1 << (69 - 64)];
    assert_eq!(receipt.sounding_notes(0), Some(transposed));
    assert_eq!(receipt.sounding_notes(1), Some(transposed));
}

#[test]
fn same_stamp_attach_keeps_a_held_master_midi_key_until_note_off() {
    let document = master_midi_key_document();
    let mut running = Renderer::prepare(&document, 48_000).unwrap();
    let observer = running.observe_effects().pop().unwrap().observer.unwrap();
    let mask = || {
        let mut scope = [0.0; 1027];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        scope[1026] as u16
    };

    running.process(&mut [[0.0; 2]; 1_024]);
    assert_eq!(mask(), 1 << 2);
    let mut next = Renderer::prepare(&document, 48_000).unwrap();
    HEAP_OPS.set(Some(0));
    let adopted = next.continue_hosted_attach_from(&mut running, true);
    next.process(&mut [[0.0; 2]; 256]);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(adopted);
    assert_eq!(mask(), 1 << 2);
    next.process(&mut [[0.0; 2]; 256]);
    assert_eq!(mask(), 0);
}

#[test]
fn routed_custom_replacement_distinguishes_source_release_from_destination_panic() {
    use ndms_custom::{Approval, Program, ProgramDigest, compiler};
    use ndms_engine::custom::{CustomPrograms, DIGEST_FIELD, INSTANCE_FIELD};

    let prepare = |level: f32| {
        let bytes = compiler::compile(&format!(
            "export default device({{ kind: 'instrument', voice: {{
                process() {{ return [note.gate * {level}, note.gate * {level}]; }}
            }} }});"
        ))
        .unwrap();
        let digest = ProgramDigest::of(&bytes);
        let approval = Approval::for_reviewed_digest(digest);
        let program = Program::load(&bytes, Some(approval)).unwrap();
        let mut programs = CustomPrograms::default();
        programs
            .register(1, program, Default::default(), Default::default())
            .unwrap();
        let source = json!({ "type": 1, "volume": 0, "instrument": {"kind": 0} });
        let document = ProjectDocument::new().with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                { "type": 1, "volume": 1.0, "pan": 0.0, "midiFromTracks": [1, 2],
                    "instrument": { "kind": 20, INSTANCE_FIELD: 1, DIGEST_FIELD: digest.to_string() } },
                source, source,
            ],
        })).unwrap();
        Renderer::prepare_with_custom(&document, 48_000, &programs).unwrap()
    };
    let all_notes_off = |track| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track,
            channel: 0,
            role: 0,
            kind: LiveMidiKind::AllNotesOff,
        })
    };

    let mut old = prepare(0.125);
    let mut next = prepare(0.25);
    let mut block = [[0.0; 2]; 64];
    old.queue_live_midi(&[key(1, 60, true), key(2, 64, true)])
        .unwrap();
    old.process(&mut block);
    let scale = std::f32::consts::FRAC_1_SQRT_2;
    let displaced = 0.25 * scale;
    assert!((block[0][0] - displaced).abs() < 1e-6);
    next.queue_live_midi(&[key(1, 61, true), key(2, 65, true)])
        .unwrap();

    HEAP_OPS.set(Some(0));
    assert!(next.continue_hosted_attach_from(&mut old, true));
    next.process(&mut block);
    assert!((block[0][0] - (displaced + 0.5 * scale)).abs() < 1e-6);
    next.queue_live_midi(&[all_notes_off(1)]).unwrap();
    next.process(&mut block);
    let remaining = displaced * (1.0 - 64.0 / 480.0) + 0.25 * scale;
    assert!(
        (block[0][0] - remaining).abs() < 1e-6,
        "{:?} expected {remaining}",
        block[0]
    );

    next.queue_live_midi(&[all_notes_off(0)]).unwrap();
    next.process(&mut block);
    assert_eq!(block, [[0.0; 2]; 64]);

    // Once the outgoing tail is gone, a destination panic still includes every route.
    for _ in 0..8 {
        next.process(&mut block);
    }
    next.queue_live_midi(&[key(1, 62, true), key(2, 67, true)])
        .unwrap();
    next.process(&mut block);
    assert!((block[0][0] - 0.5 * scale).abs() < 1e-6);
    next.queue_live_midi(&[all_notes_off(1)]).unwrap();
    next.process(&mut block);
    assert!((block[0][0] - 0.25 * scale).abs() < 1e-6);
    next.queue_live_midi(&[all_notes_off(0)]).unwrap();
    next.process(&mut block);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert_eq!(block, [[0.0; 2]; 64]);
}

#[test]
fn auto_shift_hears_scale_learn_in_stopped_live_input_without_a_note_sidechain() {
    let mut params = vec![0; 20];
    params[0] = 2;
    params[19] = 1;
    let mut player = renderer(json!([
        {"type":0,"devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":params}]}
    ]));
    let observer = player.observe_effects().pop().unwrap().observer.unwrap();
    assert!(player.midi_key_sources().next().is_none());
    let mut mask = 0;
    for pitch in [71, 64] {
        player.queue_live_midi(&[key(1, pitch, true)]).unwrap();
        HEAP_OPS.set(Some(0));
        player.process_live_preview(&mut [[0.0; 2]; 512], None);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert!(!player.faulted());
        mask |= 1 << (pitch % 12);
        let mut scope = [0.; 1196];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert_eq!((scope[27], scope[26]), (2., mask as f32));
    }
    assert_eq!(player.position(), 0);
}

#[test]
fn auto_shift_distinguishes_the_last_struck_note_from_the_remaining_chord() {
    let mut player = renderer(json!([
        {"type":0,"devices":[{"builtinKind":10,"sidechainSource":1,
            "params":[0,0.25,1,0.15,0.5,1,0.3636,0,1,1]}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[4,9]}]}
    ]));
    assert_eq!(player.midi_key_sources().collect::<Vec<_>>(), [1]);
    let observer = player.observe_effects().pop().unwrap().observer.unwrap();
    for (pitch, down, target, held, mask) in [
        (60, true, 60, 1, 1),
        (67, true, 67, 2, 129),
        (67, false, 60, 1, 1),
        (60, false, 67, 0, 1),
    ] {
        player.queue_live_midi(&[key(1, pitch, down)]).unwrap();
        HEAP_OPS.set(Some(0));
        player.process_live_preview(&mut [[0.; 2]; 512], None);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        let mut scope = [0.; 1196];
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert_eq!(scope[27], 4.);
        assert_eq!(scope[26], mask as f32);
        assert_eq!(&scope[11..15], &[target as f32, 99., held as f32, 1.]);
    }
}
