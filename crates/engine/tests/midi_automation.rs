// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use ndms_engine::{MidiPreview, Renderer};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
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

fn fixture(
    doc: &ProjectDocument,
    effects: Value,
    lane: Value,
    second_pitch: u8,
) -> ProjectDocument {
    doc.with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effects,"automation":lane,
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":57,"start":0.002,"length":0.013,"velocity":0.8},
                {"pitch":second_pitch,"start":0.02,"length":0.01,"velocity":0.7}
            ]}]
        }]
    }))
    .unwrap()
}

fn automation(parameter: usize, final_value: f32, suppressed: bool) -> Value {
    json!([{"target":4,"deviceIndex":0,"paramIndex":parameter,"suppressRead":suppressed,"points":[
        {"beat":0.0,"value":0.0},{"beat":0.003,"value":0.0,"curve":0.7},
        {"beat":0.010,"value":final_value}
    ]}])
}

fn render(doc: &ProjectDocument, block: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, 48_000).unwrap();
    let mut pcm = vec![[0.0; 2]; 8192];
    HEAP_OPS.set(Some(0));
    for chunk in pcm.chunks_mut(block) {
        renderer.process(chunk);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(!renderer.faulted());
    pcm
}

fn match_pcm(actual: &[[f32; 2]], expected: &[[f32; 2]]) {
    for (index, (a, b)) in actual
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .enumerate()
    {
        assert!((a - b).abs() <= 1e-6, "sample {index}: {a} vs {b}");
    }
}

#[test]
fn rolling_device_preview_uses_the_prepared_midi_stage_and_named_instrument() {
    use ndms_engine::{MidiPreview, NodeId};

    let project = ProjectDocument::new();
    let scale = json!([{"kind":2,"params":[0,0,0]}]);
    let mut manifest = fixture(&project, scale, automation(2, 0., false), 57)
        .manifest()
        .clone();
    manifest["tracks"][0]["instrument"]["kind"] = json!(5);
    manifest["tracks"][0]["automation"].as_array_mut().unwrap().push(
        json!({"target":3,"deviceIndex":-1,"pluginParamId":"bend","points":[{"beat":0,"value":0.5}]})
    );
    let base = project.with_manifest(manifest.clone()).unwrap();
    for (index, parameter, value) in [(0, 2, 12.), (1, 144, 0.75)] {
        let mut changed = manifest.clone();
        changed["tracks"][0]["automation"][index]["points"]
            .as_array_mut()
            .unwrap()
            .last_mut()
            .unwrap()["value"] = json!(value);
        let changed = project.with_manifest(changed).unwrap();
        let mut preview = MidiPreview::prepare_device_automation(
            &changed,
            48_000.,
            None,
            NodeId::Track(0),
            index,
            parameter,
        )
        .unwrap();
        let expected = render(&changed, 128);
        let plain = render(&base, 128);
        assert_ne!(expected, plain);
        for restore in [false, true] {
            let mut renderer = Renderer::prepare(&base, 48_000).unwrap();
            let mut actual = vec![[0.; 2]; 8192];
            HEAP_OPS.set(Some(0));
            assert!(renderer.swap_midi_preview(&mut preview));
            if restore {
                assert!(renderer.swap_midi_preview(&mut preview));
            }
            for block in actual.chunks_mut(128) {
                renderer.process(block);
            }
            if !restore {
                assert!(renderer.swap_midi_preview(&mut preview));
            }
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            match_pcm(&actual, if restore { &plain } else { &expected });
        }
    }
}

fn chain_rack(kind: RackKind, midi: Child, mapping: Option<MacroMapping>) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.thru = false;
    let mut chain = Chain {
        midi: vec![midi],
        ..Chain::default()
    };
    if kind == RackKind::Instrument {
        chain.instrument.kind = 0;
    }
    rack.chains = vec![chain];
    rack.mappings = mapping.into_iter().collect();
    rack
}

/// Hold two live keys on a stopped transport, the second long after the first.
fn play_stopped(
    doc: &ProjectDocument,
    at: u64,
    preview: Option<&mut ndms_engine::MidiPreview>,
) -> Vec<[f32; 2]> {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let mut renderer = Renderer::prepare(doc, 48_000).unwrap();
    renderer.seek(at);
    if let Some(preview) = preview {
        assert!(renderer.swap_midi_preview(preview));
    }
    let mut pcm = vec![[0.; 2]; 48_000];
    for (index, block) in pcm.chunks_mut(128).enumerate() {
        if let Some(pitch) = [(0, 57), (250, 64)]
            .iter()
            .find_map(|&(at, pitch)| (at == index).then_some(pitch))
        {
            let press = LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::NoteOn {
                    note_id: pitch.into(),
                    pitch,
                    velocity: 0.8,
                },
            });
            renderer.queue_live_midi(&[press]).unwrap();
        }
        HEAP_OPS.set(Some(0));
        renderer.process_live_preview(block, None);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
    }
    assert!(!renderer.faulted());
    assert_eq!(renderer.position(), at);
    pcm
}

#[test]
fn stopped_keys_hear_each_lane_at_the_parked_playhead() {
    let transpose = || Child {
        kind: 2,
        params: vec![0., 0., 0.],
        ..Child::default()
    };
    let project = ProjectDocument::new();
    let (project, midi_rack) = project
        .with_plugin_state(
            &chain_rack(
                RackKind::Midi,
                transpose(),
                Some(MacroMapping {
                    macro_index: 0,
                    chain: 0,
                    device: -1000,
                    parameter: 2,
                    min: 0.,
                    max: 12.,
                    curve: 0,
                }),
            )
            .encode()
            .unwrap(),
        )
        .unwrap();
    let (project, instrument_rack) = project
        .with_plugin_state(
            &chain_rack(RackKind::Instrument, transpose(), None)
                .encode()
                .unwrap(),
        )
        .unwrap();
    let scale = json!([{"kind":2,"params":[0,0,0]}]);
    let rack = json!([{"kind":6,"state":midi_rack}]);
    let analog = json!({"kind":0});
    for (name, instrument, effects, target, value) in [
        (
            "MIDI effect",
            analog.clone(),
            scale,
            json!({"target":4,"deviceIndex":0,"paramIndex":2}),
            12.,
        ),
        (
            "MIDI rack macro",
            analog.clone(),
            rack.clone(),
            json!({"target":4,"deviceIndex":0,"paramIndex":0}),
            1.,
        ),
        (
            "MIDI rack child",
            analog,
            rack,
            json!({"target":4,"deviceIndex":-1000,"chain":0,"slot":-1000,"paramIndex":2}),
            12.,
        ),
        (
            "instrument rack MIDI child",
            json!({"kind":3,"state":instrument_rack}),
            json!([]),
            json!({"target":4,"deviceIndex":-1,"chain":0,"slot":-1000,"paramIndex":2}),
            12.,
        ),
        (
            "instrument parameter",
            json!({"kind":5}),
            json!([]),
            json!({"target":3,"deviceIndex":-1,"pluginParamId":"bend"}),
            0.75,
        ),
        (
            "instrument level",
            json!({"kind":5}),
            json!([]),
            json!({"target":3,"deviceIndex":-1,"pluginParamId":"gain"}),
            0.25,
        ),
    ] {
        let doc = |points: Value| {
            let mut lane = target.clone();
            lane["points"] = points;
            project
                .with_manifest(json!({
                    "formatVersion":39, "transport":{"bpm":120},
                    "tracks":[{"type":1,"instrument":instrument,"midiEffects":effects,
                        "automation":[lane]}]
                }))
                .unwrap()
        };
        let edited = doc(json!([{"beat":0,"value":value}]));
        let held = play_stopped(&edited, 24_000, None);
        let peak = held.iter().flatten().fold(0_f32, |a, b| a.max(b.abs()));
        assert!(peak > 0.01, "{name} reached only {peak}");
        let saved = doc(json!([{"beat":0,"value":0.5}]));
        let idle = play_stopped(&saved, 24_000, None);
        assert!(held != idle, "{name} lane has no effect");
        // The curve leaves this value half a beat past the parked playhead.
        let moving = doc(json!([
            {"beat":0,"value":0},{"beat":1,"value":0},{"beat":1,"value":value},
            {"beat":1.5,"value":value},{"beat":1.75,"value":0}
        ]));
        let actual = play_stopped(&moving, 24_000, None);
        let split = actual.iter().zip(&held).position(|(a, b)| a != b);
        assert_eq!(split, None, "{name} moved away from the parked playhead");

        let parameter = match target["paramIndex"].as_u64() {
            Some(index) => index as usize,
            None => (0..)
                .find(|&index| {
                    ndms_instruments::named_automation_parameter(5, index)
                        == target["pluginParamId"].as_str()
                })
                .unwrap(),
        };
        let mut preview = ndms_engine::MidiPreview::prepare_device_automation(
            &edited,
            48_000.,
            None,
            ndms_engine::NodeId::Track(0),
            0,
            parameter,
        )
        .unwrap();
        assert!(
            play_stopped(&saved, 24_000, Some(&mut preview)) == held,
            "{name} preview is not audible while stopped"
        );
    }
}

#[test]
fn raw_scale_curve_changes_the_following_note_and_keeps_its_old_note_off() {
    let doc = ProjectDocument::new();
    let reference = fixture(&doc, json!([]), json!([]), 69);
    let expected = render(&reference, 128);
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.01));
    let scale = json!([{"kind":2,"params":[0,0,0]}]);
    let automated = fixture(&doc, scale.clone(), automation(2, 12.0, false), 57);
    for block in [23, 128, 256] {
        match_pcm(&render(&automated, block), &expected);
    }
    let dry = fixture(&doc, json!([]), json!([]), 57);
    let suppressed = fixture(&doc, scale, automation(2, 12.0, true), 57);
    match_pcm(&render(&dry, 128), &render(&suppressed, 23));
}

#[test]
fn midi_rack_macro_automation_reaches_a_nested_scale() {
    let mut rack = RackState::empty(RackKind::Midi);
    rack.thru = false;
    rack.chains = vec![Chain {
        midi: vec![Child {
            kind: 2,
            params: vec![0.0, 0.0, 0.0],
            ..Child::default()
        }],
        ..Chain::default()
    }];
    rack.mappings = vec![MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1000,
        parameter: 2,
        min: 0.0,
        max: 12.0,
        curve: 0,
    }];
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let expected = render(&fixture(&doc, json!([]), json!([]), 69), 128);
    let automated = fixture(
        &doc,
        json!([{"kind":6,"state":state}]),
        automation(0, 1.0, false),
        57,
    );
    for block in [31, 128, 256] {
        match_pcm(&render(&automated, block), &expected);
    }
}

#[test]
fn nested_midi_rack_automation_applies_the_outgoing_value_to_the_note_at_the_step() {
    let mut rack = RackState::empty(RackKind::Midi);
    rack.thru = false;
    rack.chains = vec![Chain {
        midi: vec![Child {
            kind: 2,
            params: vec![0.0, 0.0, 0.0],
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let expected = render(&fixture(&doc, json!([]), json!([]), 69), 128);
    let automated = fixture(
        &doc,
        json!([{"kind":6,"state":state}]),
        json!([{
            "target":4, "deviceIndex":-1000, "chain":0, "slot":-1000, "paramIndex":2,
            "points":[{"beat":0.0,"value":0.0},
                      {"beat":0.02,"value":0.0},{"beat":0.02,"value":12.0}]
        }]),
        57,
    );
    for block in [31, 128, 256] {
        match_pcm(&render(&automated, block), &expected);
    }
}

#[test]
fn arpeggiator_automation_bounds_extend_the_offline_tail_and_hold_has_no_end() {
    let doc = ProjectDocument::new();
    let arp = json!([{"kind":0}]);
    let dry = fixture(&doc, arp.clone(), json!([]), 57);
    let slow = fixture(&doc, arp.clone(), automation(0, 5.0, false), 57);
    assert!(
        Renderer::prepare(&slow, 48_000).unwrap().duration_frames()
            > Renderer::prepare(&dry, 48_000).unwrap().duration_frames()
    );
    let long = fixture(&doc, arp.clone(), automation(3, 2.0, false), 57);
    assert!(
        Renderer::prepare(&long, 48_000).unwrap().duration_frames()
            > Renderer::prepare(&dry, 48_000).unwrap().duration_frames()
    );
    // Arpeggiator.cpp:158,184 keeps a latched chord playing and Nota sets no end for the song.
    let held = fixture(&doc, arp, automation(8, 1.0, false), 57);
    assert_eq!(
        Renderer::prepare(&held, 48_000).unwrap().duration_frames(),
        u64::MAX
    );
}

// Nota ea4778c2 hands a Session note's own beats to the chain (RenderSessionAndMonitor.cpp 98-101),
// so half of the length is due before the note's own release.
#[test]
fn session_notes_give_note_length_their_beats() {
    let run = |effects: Value, length: f64| {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "session":{"launchQuantBeats":0,"scenes":[{"name":"Synthetic"}]},
                "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effects,
                    "sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[
                        {"pitch":57,"start":0.02,"length":length,"velocity":0.7}
                    ]}]}]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        renderer.queue_slot(0, 0).unwrap();
        let mut pcm = [[0.0; 2]; 8192];
        for block in pcm.chunks_mut(128) {
            renderer.process(block);
        }
        pcm
    };
    let half = json!([{"kind":3,"params":[1,1,2,250,50]}]);
    let dry = run(json!([]), 0.05);
    assert!(dry.iter().flatten().any(|sample| sample.abs() > 0.01));
    match_pcm(&run(half, 0.1), &dry);
}

// A note chased into the playhead has no length until its release (RenderMidiAndSynth.cpp 150-151).
#[test]
fn a_chased_note_waits_for_its_release_in_note_length() {
    let run = |effects: Value, length: f64| {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effects,
                    "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                        {"pitch":57,"start":0,"length":length,"velocity":0.7}
                    ]}]}]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        renderer.seek(1200);
        let mut pcm = [[0.0; 2]; 8192];
        for block in pcm.chunks_mut(128) {
            renderer.process(block);
        }
        pcm
    };
    // The key goes up 1200 frames after the seek. Half of that has passed by then.
    let half = json!([{"kind":3,"params":[1,1,2,250,50]}]);
    let dry = run(json!([]), 0.1);
    assert!(dry.iter().flatten().any(|sample| sample.abs() > 0.01));
    match_pcm(&run(half, 0.1), &dry);
}

#[test]
fn session_slot_reads_midi_automation_at_block_start() {
    let slot = |pitch| {
        json!([{"scene":0,"lengthBeats":1,"notes":[
            {"pitch":pitch,"start":0.02,"length":0.01,"velocity":0.7}
        ]}])
    };
    let run = |effect: Value, lane: Value, pitch| {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "session":{"launchQuantBeats":0,"scenes":[{"name":"Synthetic"}]},
                "tracks":[{"type":1,"instrument":{"kind":0},"midiEffects":effect,
                    "automation":lane,"sessionSlots":slot(pitch)}]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&doc, 48_000).unwrap();
        renderer.queue_slot(0, 0).unwrap();
        let mut pcm = [[0.0; 2]; 4096];
        HEAP_OPS.set(Some(0));
        for block in pcm.chunks_mut(128) {
            renderer.process(block);
        }
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert!(!renderer.faulted());
        pcm
    };
    let direct = run(json!([]), json!([]), 69);
    assert!(direct.iter().flatten().any(|sample| sample.abs() > 0.01));
    let automated = run(
        json!([{"kind":2,"params":[0,0,0]}]),
        automation(2, 12.0, false),
        57,
    );
    match_pcm(&direct, &automated);
}

#[test]
fn midi_clip_volume_multiplies_arrangement_audio_on_the_mapped_sample_clock() {
    let original = ProjectDocument::new();
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "master":{"automation":[{"target":6,"points":[
            {"beat":0.0,"value":120.0},{"beat":0.04,"value":60.0}
        ]}]},
        "tracks":[{"type":1,"instrument":{"kind":0},"midiClips":[
            {"startBeat":0.01,"lengthBeats":0.10,"notes":[
                {"pitch":57,"start":0.0,"length":0.09,"velocity":0.85}
            ]},
            {"startBeat":0.0396,"lengthBeats":0.0253,"notes":[]},
            {"startBeat":0.02,"lengthBeats":0.05,"active":false,
                "volumeEnvelope":[{"beat":0.0,"value":0.0}]}
        ]}]
    });
    let reference = original.with_manifest(manifest.clone()).unwrap();
    let mut shaped = manifest;
    shaped["tracks"][0]["midiClips"][0]["volumeEnvelope"] = json!([{"beat":0.0,"value":0.25}]);
    shaped["tracks"][0]["midiClips"][1]["volumeEnvelope"] = json!([{"beat":0.0,"value":0.5}]);
    let shaped = original.with_manifest(shaped).unwrap();
    let tempo = ndms_transport::TempoMap::from_manifest(reference.manifest()).unwrap();

    let mut expected = render(&reference, 257);
    let mut overlapping_signal = false;
    for (sample, frame) in expected.iter_mut().enumerate() {
        let frame_in = |start, length| {
            let elapsed = sample as f64;
            (tempo.sample_at(start, 48_000)..tempo.sample_at(start + length, 48_000))
                .contains(&elapsed)
        };
        let first = frame_in(0.01, 0.10);
        let second = frame_in(0.0396, 0.0253);
        overlapping_signal |= first && second && frame[0].abs() > 1e-4;
        let gain = match (first, second) {
            (true, true) => 0.125,
            (true, false) => 0.25,
            (false, true) => 0.5,
            _ => 1.0,
        };
        frame[0] *= gain;
        frame[1] *= gain;
    }
    assert!(overlapping_signal);
    match_pcm(&render(&shaped, 257), &expected);
    match_pcm(&render(&shaped, 128), &expected);
}

fn constant_lane(param: usize, value: f32) -> Value {
    json!({"target":4, "deviceIndex":0, "paramIndex":param, "points":[{"beat":0.0,"value":value}]})
}

fn duration(doc: &ProjectDocument) -> u64 {
    Renderer::prepare(doc, 48_000).unwrap().duration_frames()
}

#[test]
fn automated_length_keeps_each_scheduled_off_and_reserves_the_longest_release() {
    let doc = ProjectDocument::new();
    let ms = json!([{"kind":3,"params":[1,1,1,10]}]);
    let lane = json!([{"target":4,"deviceIndex":0,"paramIndex":3,"points":[
        {"beat":0,"value":25},{"beat":0.01,"value":25},{"beat":0.01,"value":50}
    ]}]);
    let automated = fixture(&doc, ms.clone(), lane, 64);
    let mut expected = fixture(&doc, json!([]), json!([]), 64).manifest().clone();
    let notes = &mut expected["tracks"][0]["midiClips"][0]["notes"];
    notes[0]["length"] = json!(0.05);
    notes[1]["length"] = json!(0.1);
    let expected = render(&doc.with_manifest(expected).unwrap(), 128);
    for block in [23, 128, 257] {
        match_pcm(&render(&automated, block), &expected);
    }
    let dry = duration(&fixture(&doc, json!([]), json!([]), 64));
    assert_eq!(duration(&automated), dry + 2400);
    let mut suppressed = constant_lane(3, 2000.);
    suppressed["suppressRead"] = json!(true);
    assert_eq!(
        duration(&fixture(&doc, ms, json!([suppressed]), 64)),
        dry + 480
    );

    // The longest division (one bar) lies between the two endpoints.
    let lanes = json!([
        constant_lane(2, 0.),
        automation(11, 7., false)[0],
        constant_lane(5, 1.)
    ]);
    let sync = fixture(&doc, json!([{"kind":3,"params":[1,1,1,10]}]), lanes, 64);
    assert_eq!(duration(&sync), dry + 96_000);
}

#[test]
fn automated_timing_and_groove_match_the_same_saved_settings() {
    use ndms_midi_effects::MidiEffectKind as Kind;
    let doc = ProjectDocument::new();
    for (kind, edits) in [
        (
            Kind::Arpeggiator,
            &[
                (1, 0.),
                (2, 25.),
                (11, 1.),
                (13, 0.5),
                (29, 1.5),
                (45, 1.),
                (61, 3.),
                (77, 12.),
                (93, 1.),
                (109, 96.),
            ][..],
        ),
        (Kind::Chord, &[(6, 5.)][..]),
        (Kind::Random, &[(0, 1.), (3, 0.25)][..]),
        (
            Kind::NoteLength,
            &[
                (2, 2.),
                (4, 150.),
                (5, 1.),
                (6, 0.1),
                (7, -0.2),
                (8, 0.25),
                (9, 0.),
                (10, 1.),
            ][..],
        ),
    ] {
        let mut params = ndms_midi_effects::parameter_values(&json!({"kind":kind as u8})).unwrap();
        let mut lanes = Vec::new();
        for &(param, value) in edits {
            params[param] = value;
            lanes.push(constant_lane(param, value));
        }
        let saved = fixture(
            &doc,
            json!([{"kind":kind as u8,"params":params}]),
            json!([]),
            64,
        );
        let automated = fixture(&doc, json!([{"kind":kind as u8}]), json!(lanes), 64);
        let expected = render(&saved, 128);
        assert!(expected.iter().flatten().any(|v| v.abs() > 0.01));
        assert_eq!(duration(&automated), duration(&saved), "{kind:?}");
        match_pcm(&render(&automated, 37), &expected);
    }
}

fn rack_timing_fixture(kind: RackKind, mapped: bool, automated: bool, fx: u8) -> ProjectDocument {
    let mut rack = RackState::empty(kind);
    rack.thru = false;
    let mut params = ndms_midi_effects::parameter_values(&json!({"kind":fx})).unwrap();
    let controls = if fx == 0 {
        [(0, 7., 4.), (3, 0.1, 2.)]
    } else {
        [(2, 0., 1.), (3, 10., 750.)]
    };
    let mut lanes = vec![];
    for (param, initial, value) in controls {
        params[param] = if automated { initial } else { value };
        if !automated {
            continue;
        }
        if mapped {
            rack.mappings.push(MacroMapping {
                macro_index: 0,
                chain: 0,
                device: -1001,
                parameter: param as i32,
                min: initial,
                max: value,
                curve: 1,
            });
        } else {
            let mut lane = constant_lane(param, value);
            lane["deviceIndex"] = json!(if kind == RackKind::Midi { -1001 } else { -1 });
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1001);
            lanes.push(lane);
        }
    }
    if automated && mapped {
        let mut lane = constant_lane(0, 1.);
        if kind == RackKind::Midi {
            lane["deviceIndex"] = json!(1);
        } else {
            lane["deviceIndex"] = json!(-1);
            lane["target"] = json!(3);
            lane["pluginParamId"] = json!("macro1");
            lane["paramIndex"] = json!(-1);
        }
        lanes.push(lane);
    }
    let mut chain = Chain {
        midi: vec![
            Child {
                kind: 4,
                ..Child::default()
            },
            Child {
                kind: i32::from(fx),
                params,
                ..Child::default()
            },
        ],
        ..Chain::default()
    };
    if kind == RackKind::Instrument {
        chain.instrument.kind = 0;
    }
    rack.chains.push(chain);
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = fixture(&doc, json!([]), json!(lanes), 64)
        .manifest()
        .clone();
    if kind == RackKind::Midi {
        manifest["tracks"][0]["midiEffects"] = json!([{"kind":4},{"kind":6,"state":state}]);
    } else {
        manifest["tracks"][0]["instrument"] = json!({"kind":3,"state":state});
    }
    doc.with_manifest(manifest).unwrap()
}

fn check_rack_timing(kind: RackKind, mapped: bool) {
    for fx in [0, 3] {
        let saved = rack_timing_fixture(kind, false, false, fx);
        let automated = rack_timing_fixture(kind, mapped, true, fx);
        assert_eq!(duration(&automated), duration(&saved), "kind {fx}");
        let expected = render(&saved, 128);
        assert!(expected.iter().flatten().any(|v| v.abs() > 0.01));
        for block in [31, 256] {
            match_pcm(&render(&automated, block), &expected);
        }
    }
}

#[test]
fn midi_rack_child_timing_lanes_reach_the_second_slot() {
    check_rack_timing(RackKind::Midi, false);
}

#[test]
fn midi_rack_macro_drives_both_child_timing_controls() {
    check_rack_timing(RackKind::Midi, true);
}

#[test]
fn instrument_rack_child_timing_lanes_reach_the_second_slot() {
    check_rack_timing(RackKind::Instrument, false);
}

#[test]
fn instrument_rack_macro_drives_both_child_timing_controls() {
    check_rack_timing(RackKind::Instrument, true);
}

#[test]
fn tempo_automation_keeps_delays_and_arp_lanes_aligned_across_loop_wraps() {
    let mut lane = constant_lane(3, 0.45);
    lane["points"] = json!([{"beat":0.,"value":0.3},{"beat":0.3,"value":1.4}]);
    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120,"loopOn":true,"loopStart":0.001,"loopEnd":0.42},
        "master":{"automation":[{"target":6,"points":[{"beat":0.,"value":150.},
            {"beat":0.24,"value":80.},{"beat":0.24,"value":65.}]}]},
        "tracks":[{"type":1,"instrument":{"kind":0},
            "midiEffects":[{"kind":0,"params":[7,1,8,1]},{"kind":5,"params":[1,0,0,0.12,0,0,0,0,0,1]},
                {"kind":3,"params":[1,1,1,60]}],
            "automation":[lane,{"target":4,"deviceIndex":2,"paramIndex":3,
                "points":[{"beat":0,"value":19},{"beat":0.4,"value":90}]}],
            "midiClips":[{"startBeat":0,"lengthBeats":0.5,
                "notes":[{"pitch":60,"start":0.012,"length":0.39,"velocity":0.8}]}]
        }]
    })).unwrap();
    let render = |doc: &ProjectDocument, block, offline| {
        let mut renderer = Renderer::prepare(doc, 48_000).unwrap();
        let mut pcm = vec![[0.; 2]; 45000];
        HEAP_OPS.set(Some(0));
        for chunk in pcm.chunks_mut(block) {
            if offline {
                renderer.process_offline(chunk).unwrap();
            } else {
                renderer.process(chunk);
            }
        }
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert!(!renderer.faulted());
        assert!(renderer.position() < 20_000);
        assert!(pcm[30_000..].iter().any(|f| f[0].abs() > 0.01));
        pcm
    };
    // Nota passes a MIDI effect one mean tempo per call (RenderBlockLoop.cpp 581-595), so these
    // notes move by a sample with the block length. PCM of the pinned engine on the left channel.
    const PINNED: [(usize, [f32; 3]); 11] = [
        (600, [0.027776815, 0.027776815, 0.027776815]),
        (1340, [0.030_344_713, 0.030_238_662, 0.030_238_662]),
        (3350, [0.019_821_71, 0.019_821_71, 0.013_500_418]),
        (8000, [0.015_827_281, 0.015_827_281, 0.015_827_281]),
        (15704, [0.011_546_222, 0.0114089735, 0.011_271_726]),
        (17512, [0.013_500_418, 0.019_821_71, 0.019_821_71]),
        (21850, [0.019_821_71, 0.013_500_418, 0.019_821_71]),
        (29867, [0.011_546_222, 0.011_271_726, 0.011_271_726]),
        (31675, [0.013_500_418, 0.019_821_71, 0.019_821_71]),
        (36013, [0.019_821_71, 0.019_821_71, 0.013_500_418]),
        (44000, [0.009_900_383, 0.009_900_383, 0.009_726_886]),
    ];
    for (column, (block, offline)) in [(23, false), (128, false), (379, true)]
        .into_iter()
        .enumerate()
    {
        let pcm = render(&doc, block, offline);
        for (frame, expected) in PINNED {
            let (actual, expected) = (pcm[frame][0], expected[column]);
            assert!(
                (actual - expected).abs() <= 1e-6,
                "block {block}, frame {frame}: {actual} vs {expected}"
            );
        }
    }
    // One tempo for the whole song leaves nothing to average.
    let mut flat = doc.manifest().clone();
    flat["master"] = json!({});
    let flat = doc.with_manifest(flat).unwrap();
    let reference = render(&flat, 128, false);
    match_pcm(&render(&flat, 23, false), &reference);
    match_pcm(&render(&flat, 379, true), &reference);
}

#[test]
fn a_gate_after_automated_length_uses_the_generated_note_pair() {
    let doc = ProjectDocument::new();
    let effects = json!([{"kind":3,"params":[1,1,1,20]}, {"kind":3,"params":[1,1,2,20,150]}]);
    let reference = fixture(&doc, effects.clone(), json!([]), 64);
    let automated = fixture(&doc, effects, json!([constant_lane(3, 20.)]), 64);
    // At 120 BPM / 48 kHz, 0.02 + (0.06 - 0.02) * 1.5 is 1 ULP below 0.08 (frame 1920),
    // which MidiNoteLength.cpp flushes at the end of a block ending on 1920 (15 * 128).
    let expected = render(&reference, 256);
    let mut manual = fixture(&doc, json!([]), json!([]), 64).manifest().clone();
    for note in manual["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
    {
        note["length"] = json!(0.06);
    }
    match_pcm(&expected, &render(&doc.with_manifest(manual).unwrap(), 128));
    match_pcm(&render(&automated, 31), &expected);
    match_pcm(&render(&automated, 128), &render(&reference, 128));
}

#[test]
fn instrument_rack_gate_shortens_clip_notes_and_extends_upstream_releases() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        midi: vec![Child {
            kind: 3,
            params: vec![1., 1., 2.],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut lane = constant_lane(4, 50.);
    lane["deviceIndex"] = json!(-1);
    lane["chain"] = json!(0);
    lane["slot"] = json!(-1000);
    let mut manifest = fixture(&doc, json!([]), json!([lane]), 64)
        .manifest()
        .clone();
    manifest["tracks"][0]["instrument"] = json!({"kind":3,"state":state});
    let gate = doc.with_manifest(manifest.clone()).unwrap();
    let direct = fixture(
        &doc,
        json!([{"kind":3,"params":[1,1,2,250,50]}]),
        json!([]),
        64,
    );
    match_pcm(&render(&gate, 73), &render(&direct, 128));

    // A two-second generated note has no clip duration to reuse in the gate.
    manifest["tracks"][0]["midiEffects"] = json!([{"kind":3,"params":[1,1,1,2000]}]);
    manifest["tracks"][0]["automation"][0]["points"][0]["value"] = json!(200.);
    let long = doc.with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&long, 48_000).unwrap();
    let frames = renderer.duration_frames() as usize;
    let audio = renderer.render(frames.max(210_000) + 1024, 97).unwrap();
    assert!(
        audio.frames[191_000..192_000]
            .iter()
            .any(|frame| frame[0].abs() > 0.01)
    );
    assert!(frames >= 192_480, "predicted release at {frames}");
    assert!(
        audio.frames[frames..]
            .iter()
            .all(|frame| frame[0].abs() < 1e-5)
    );
}

#[test]
fn release_trigger_in_an_instrument_branch_ignores_notes_outside_its_zone() {
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        key: [60, 90],
        velocity: [95, 127],
        midi: vec![Child {
            kind: 3,
            params: vec![1., 1., 1., 25.],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (doc, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut lane = constant_lane(5, 1.);
    lane["deviceIndex"] = json!(-1);
    lane["chain"] = json!(0);
    lane["slot"] = json!(-1000);
    let mut manifest = fixture(&doc, json!([]), json!([lane]), 64)
        .manifest()
        .clone();
    let track = &mut manifest["tracks"][0];
    track["instrument"] = json!({"kind":3,"state":state});
    // Both 57 (out of key range) and 64 at velocity 89 must be silent.
    let excluded = doc.with_manifest(manifest.clone()).unwrap();
    assert!(render(&excluded, 43).iter().all(|f| *f == [0.; 2]));
    manifest["tracks"][0]["midiClips"][0]["notes"][1]["velocity"] = json!(1.);
    let admitted = doc.with_manifest(manifest).unwrap();
    let pcm = render(&admitted, 43);
    assert!(pcm[..720].iter().all(|f| *f == [0.; 2]));
    assert!(pcm[720..1200].iter().any(|f| f[0].abs() > 0.01));
    match_pcm(&pcm, &render(&admitted, 256));
}

#[test]
fn automated_arp_rate_and_gate_match_nota_0641_note_edges() {
    // Original MidiDevice::processWithAutomation -> Arpeggiator with a single
    // 7200-sample input at 120 BPM and 48 kHz. All three block sizes produced
    // the same attacks (0, 3000, 6000) and releases (1500, 4500, 7500).
    let doc = ProjectDocument::new();
    let mut manifest = fixture(
        &doc,
        json!([{"kind":0}]),
        json!([
            constant_lane(0, 7.),
            constant_lane(3, 0.5),
            constant_lane(110, 127.),
            constant_lane(125, 0.)
        ]),
        64,
    )
    .manifest()
    .clone();
    manifest["tracks"][0]["midiClips"][0]["notes"] = json!([
        {"pitch":61,"start":0.,"length":0.30,"velocity":1.}
    ]);
    let automated = doc.with_manifest(manifest.clone()).unwrap();
    let track = &mut manifest["tracks"][0];
    track["automation"] = json!([]);
    track["midiEffects"] = json!([]);
    track["midiClips"][0]["notes"] = json!([
        {"pitch":61,"start":0.,"length":0.0625,"velocity":1.},
        {"pitch":61,"start":0.125,"length":0.0625,"velocity":1.},
        {"pitch":61,"start":0.25,"length":0.0625,"velocity":1.}
    ]);
    let reference = render(&doc.with_manifest(manifest).unwrap(), 128);
    assert!(reference[6100..6500].iter().any(|f| f[0].abs() > 0.01));
    for block in [23, 128, 257] {
        match_pcm(&render(&automated, block), &reference);
    }
}

/// Nota sends a controller lane at the playhead only when its value changes, whoever plays the
/// notes, and leaves the notes alone (`RenderMidiAndSynth.cpp:711-722`).
#[test]
fn controller_lane_previews_bend_held_notes_in_the_arrangement_and_in_session() {
    const BLOCK: usize = 128;
    let beat = |block: usize| (block * BLOCK) as f64 / 24_000.0;
    let (drag, back) = (40, 90);
    let run = |session: bool, points: Value, preview: Option<Value>| {
        let doc = |points: &Value| {
            let notes = json!([{"pitch":57,"start":0,"length":4,"velocity":0.8}]);
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39, "transport":{"bpm":120},
                    "session":{"launchQuantBeats":0,"scenes":[{"name":"Synthetic"}]},
                    "tracks":[{"type":1,"instrument":{"kind":0},
                        "automation":[{"target":7,"paramIndex":128,"points":points}],
                        "midiClips": if session { json!([]) } else {
                            json!([{"startBeat":0,"lengthBeats":4,"notes":notes}]) },
                        "sessionSlots": if session {
                            json!([{"scene":0,"lengthBeats":4,"notes":notes}])
                        } else { json!([]) }}]
                }))
                .unwrap()
        };
        let mut renderer = Renderer::prepare(&doc(&points), 48_000).unwrap();
        if session {
            renderer.queue_slot(0, 0).unwrap();
        }
        let mut edit = preview.map(|points| {
            MidiPreview::prepare_controller_automation(&doc(&points), 48_000., None).unwrap()
        });
        let mut pcm = vec![[0.0; 2]; 140 * BLOCK];
        HEAP_OPS.set(Some(0));
        for (index, block) in pcm.chunks_mut(BLOCK).enumerate() {
            if let Some(edit) = &mut edit
                && (index == drag || index == back)
            {
                assert!(renderer.swap_midi_preview(edit), "session {session}");
            }
            renderer.process(block);
        }
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert!(!renderer.faulted());
        assert_eq!(renderer.active_slot(0), session.then_some(0));
        pcm
    };
    let bent = json!([{"beat":0,"value":-0.75}]);
    // Nota reads a lane at block start and returns the pre-step value at the exact beat of an
    // interior step (AutomationTypes.cpp:11-26), so place the reference edges just before the swap.
    let edge = |block: usize| beat(block) - 1e-6;
    // The first point of an empty lane gives the wheel back when the drag is cancelled.
    for (rest, before) in [(0.25, json!([{"beat":0,"value":0.25}])), (0.0, json!([]))] {
        let steps = json!([
            {"beat":0,"value":rest}, {"beat":edge(drag),"value":rest},
            {"beat":edge(drag),"value":-0.75}, {"beat":edge(back),"value":-0.75},
            {"beat":edge(back),"value":rest}
        ]);
        for session in [false, true] {
            let still = run(session, before.clone(), None);
            let expected = run(session, steps.clone(), None);
            assert!(still[drag * BLOCK..] != expected[drag * BLOCK..]);
            match_pcm(&run(session, before.clone(), Some(bent.clone())), &expected);
        }
    }
}

#[test]
fn synth_hears_pitch_and_pressure_changes_smaller_than_a_midi_step() {
    let doc = ProjectDocument::new();
    for (ctl, low, high) in [(128, 0.5, 0.50002), (129, 0.749, 0.751)] {
        for automation in [false, true] {
            let project = |value: f32| {
                let mut track = json!({"type":1,"instrument":{"kind":0},
                    "midiClips":[{"lengthBeats":1,"notes":[
                        {"pitch":60,"start":0.01,"length":0.25,"velocity":1.0}
                    ]}]
                });
                if automation {
                    track["automation"] = json!([{"target":7,"paramIndex":ctl,
                        "points":[{"beat":0.005,"value":value}]}]);
                } else {
                    track["midiClips"][0]["controllers"] =
                        json!([{"ctl":ctl,"beats":[0.005],"values":[value]}]);
                }
                doc.with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},
                    "tracks":[track]}))
                    .unwrap()
            };
            let a = render(&project(low), 128);
            let b = render(&project(high), 128);
            assert!(a.iter().flatten().any(|s| s.abs() > 0.01));
            assert!(a != b, "ctl {ctl}, automation {automation}");
            match_pcm(&render(&project(high), 23), &b);
        }
    }
}
