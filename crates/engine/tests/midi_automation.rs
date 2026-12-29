// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use ndms_engine::Renderer;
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
fn arpeggiator_automation_bounds_extend_the_offline_tail_without_enabling_hold() {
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
    assert!(Renderer::prepare(&fixture(&doc, arp, automation(8, 1.0, false), 57), 48_000).is_err());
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
