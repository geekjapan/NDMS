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
fn arpeggiator_rate_automation_extends_an_offline_tail_without_enabling_hold() {
    let doc = ProjectDocument::new();
    let arp = json!([{"kind":0}]);
    let dry = fixture(&doc, arp.clone(), json!([]), 57);
    let slow = fixture(&doc, arp.clone(), automation(0, 5.0, false), 57);
    assert!(
        Renderer::prepare(&slow, 48_000).unwrap().duration_frames()
            > Renderer::prepare(&dry, 48_000).unwrap().duration_frames()
    );
    assert!(Renderer::prepare(&fixture(&doc, arp, automation(8, 1.0, false), 57), 48_000).is_err());
}
