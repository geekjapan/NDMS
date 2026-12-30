// SPDX-License-Identifier: AGPL-3.0-only
// Controller lanes are read where Nota begins a render segment: RenderBlockLoop.cpp:535-590 cuts a
// host call, RenderMidiAndSynth.cpp:714-728 reads the lanes and sends the values that changed.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

use ndms_engine::{LiveMidiEvent, Renderer};
use ndms_midi::{MidiEvent, MidiEventKind};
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

/// Track 0 hears track 1, whose lane for `ctl` runs through the points.
fn project(ctl: u8, points: Value) -> Value {
    json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[
            {"type":1,"instrument":{"kind":0},"midiFrom":1},
            {"type":1,"instrument":{"kind":0},
             "automation":[{"target":7,"paramIndex":ctl,"points":points}],
             "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[
                {"pitch":60,"start":0,"length":4,"velocity":0.8}
             ]}]}
        ]
    })
}

fn ramp() -> Value {
    json!([{"beat":0,"value":0},{"beat":8,"value":1}])
}

/// The ramp at a frame, at 24000 frames a beat.
fn ramp_at(frame: u64) -> f32 {
    (frame as f64 / 24_000.0 / 8.0) as f32
}

fn renderer(manifest: Value) -> Renderer {
    let document = ProjectDocument::new().with_manifest(manifest).unwrap();
    let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
    renderer.reserve_routed_capture(4096).unwrap();
    renderer
}

/// Render host calls in spans of at most `span` frames. A device callback arrives like that.
fn play(renderer: &mut Renderer, calls: &[usize], span: usize) {
    let mut pcm = vec![[0.0; 2]; *calls.iter().max().unwrap()];
    HEAP_OPS.set(Some(0));
    for &frames in calls {
        renderer.begin_device_output_callback(frames);
        for block in pcm[..frames].chunks_mut(span) {
            renderer.process(block);
        }
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(!renderer.faulted());
}

/// Controller values that reached track 0, by frame.
fn heard(renderer: &mut Renderer, ctl: u8) -> Vec<(u64, f32)> {
    let capture = renderer.take_routed_capture();
    let values = capture
        .events
        .iter()
        .filter_map(|event| match event.event.kind {
            MidiEventKind::Controller {
                controller, value, ..
            } if controller == ctl && event.destination() == Some(0) => Some((event.frame, value)),
            _ => None,
        });
    values.collect()
}

fn ramp_from(frames: impl IntoIterator<Item = u64>) -> Vec<(u64, f32)> {
    let values = frames.into_iter().map(|frame| (frame, ramp_at(frame)));
    values.collect()
}

#[test]
fn a_lane_is_read_once_per_host_call_however_the_call_is_divided() {
    for span in [23, 64, 256, 1000] {
        let mut renderer = renderer(project(1, ramp()));
        play(&mut renderer, &[1000, 1000, 441, 64, 700], span);
        assert_eq!(
            heard(&mut renderer, 1),
            ramp_from([0, 1000, 2000, 2441, 2505]),
            "span {span}"
        );
    }
    // An offline render is made of such calls too, without announcing them.
    let mut renderer = renderer(project(1, ramp()));
    renderer.render(20_000, 8192).unwrap();
    assert_eq!(heard(&mut renderer, 1), ramp_from([0, 8192, 16_384]));
}

#[test]
fn a_loop_end_and_a_tempo_change_divide_the_call() {
    for span in [31, 256, 1000] {
        let mut manifest = project(1, ramp());
        manifest["transport"] = json!({
            "bpm":120, "loopOn":true, "loopStart":600.0 / 24_000.0, "loopEnd":1500.0 / 24_000.0
        });
        let mut looped = renderer(manifest);
        play(&mut looped, &[1000, 1000, 1000], span);
        // The second call wraps after 500 frames, the third after 400.
        assert_eq!(
            heard(&mut looped, 1),
            ramp_from([0, 1000, 600, 1100, 600]),
            "span {span}"
        );

        let mut manifest = project(1, ramp());
        manifest["master"] = json!({"automation":[{"target":6,"points":[
            {"beat":0,"value":120},{"beat":300.5 / 24_000.0,"value":120},
            {"beat":300.5 / 24_000.0,"value":60}
        ]}]});
        let mut mapped = renderer(manifest);
        play(&mut mapped, &[1000, 1000], span);
        let heard = heard(&mut mapped, 1);
        let frames: Vec<_> = heard.iter().map(|&(frame, _)| frame).collect();
        assert_eq!(frames, [0, 301, 1000], "span {span}");
        // A beat is 48000 frames after the change.
        for (frame, value) in [(1, 300.5 + 0.25), (2, 300.5 + 699.5 / 2.0)] {
            let expected = value / 24_000.0 / 8.0;
            assert!(
                (f64::from(heard[frame].1) - expected).abs() < 1e-9,
                "{heard:?}"
            );
        }
    }
}

// kCvControlFrames (EngineRuntime.h:637) divides a call where a graph has CV links, and what is
// left of an interval carries over to the next call (RenderBlockLoop.cpp:563-569).
#[test]
fn cv_links_divide_the_call_into_64_frame_intervals_that_carry_over() {
    for span in [10, 64, 256] {
        let mut manifest = project(1, ramp());
        manifest["tracks"][1]["modulators"] = json!([{"id":3,"kind":0,"rateHz":1.0}]);
        manifest["tracks"][1]["devices"] = json!([{"builtinKind":4}]);
        manifest["tracks"][1]["cvLinks"] =
            json!([{"source":3,"targetTrack":1,"device":0,"param":7}]);
        let mut renderer = renderer(manifest);
        play(&mut renderer, &[100, 100, 150], span);
        assert_eq!(
            heard(&mut renderer, 1),
            ramp_from([0, 64, 100, 128, 192, 200, 256, 320]),
            "span {span}"
        );
    }
}

#[test]
fn a_lane_sends_only_values_the_controller_does_not_have() {
    let points = json!([
        {"beat":0,"value":0.25},{"beat":0.05,"value":0.25},{"beat":0.05,"value":0.75},
        {"beat":1,"value":0.75}
    ]);
    let mut renderer = renderer(project(1, points));
    play(&mut renderer, &[256; 4], 256);
    // Nothing repeats, and the step at frame 1200 waits for the next call.
    assert_eq!(heard(&mut renderer, 1), [(0, 0.25)]);
    renderer.reserve_routed_capture(4096).unwrap();
    play(&mut renderer, &[256; 3], 256);
    assert_eq!(heard(&mut renderer, 1), [(1280, 0.75)]);

    // A wheel moved by hand holds until the lane is read again.
    renderer.reserve_routed_capture(4096).unwrap();
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
            track: 1,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::controller(1, 0.5),
        })])
        .unwrap();
    play(&mut renderer, &[256; 2], 256);
    assert_eq!(heard(&mut renderer, 1), [(1792, 0.5), (2048, 0.75)]);

    // A seek releases the controllers, so the same value has to be sent again.
    renderer.reserve_routed_capture(4096).unwrap();
    renderer.seek_while_playing(12_000, |_| {});
    play(&mut renderer, &[256; 2], 256);
    assert_eq!(heard(&mut renderer, 1), [(12_000, 0.75)]);
}

// RenderMidiAndSynth.cpp:714-745 puts the lanes before the live expression of the same frame.
#[test]
fn a_wheel_moved_by_hand_follows_the_lane_of_its_call() {
    let mut renderer = renderer(project(128, json!([{"beat":0,"value":-0.5}])));
    renderer
        .queue_live_midi(&[LiveMidiEvent::new(MidiEvent {
            track: 1,
            role: 0,
            channel: 0,
            frame_offset: 0,
            kind: MidiEventKind::controller(128, 0.5),
        })])
        .unwrap();
    play(&mut renderer, &[512, 512, 512], 256);
    assert_eq!(
        heard(&mut renderer, 128),
        [(0, -0.5), (0, 0.5), (512, -0.5)]
    );
}
