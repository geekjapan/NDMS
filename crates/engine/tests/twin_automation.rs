// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_engine::{GraphMap, Renderer};
use ndms_instruments::twin_authoring::twin_parameter_index;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const STATE: &[u8] = include_bytes!("../../instruments/tests/twin/twin.bin");
const RATE: u32 = 48_000;
const BEAT_RATE: f64 = 24_000.0;

struct CountingAllocator;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count_heap_op() {
    let _ = HEAP_OPS.try_with(|ops| {
        if let Some(n) = ops.get() {
            ops.set(Some(n + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn fixture(state: &[u8], lanes: Value) -> ProjectDocument {
    let (doc, state) = ProjectDocument::new().with_plugin_state(state).unwrap();
    doc.with_manifest(json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[{"type":1,"volume":0.5,"instrument":{"kind":18,"state":state},
            "automation":lanes,
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":57,"start":17.000001/BEAT_RATE,"length":6895.0/BEAT_RATE,"velocity":102.0_f32/127.0},
                {"pitch":62,"start":2198.000001/BEAT_RATE,"length":183.0/BEAT_RATE,"velocity":76.0_f32/127.0},
            ]}]
        }]
    })).unwrap()
}

fn cutoff() -> Value {
    json!({
        "target":3,"deviceIndex":-1,"pluginParamId":"lo.a.ldcut","points":[
            {"beat":0,"value":0.06,"curve":0.22},
            {"beat":701.000001/BEAT_RATE,"value":0.84,"curve":-0.7},
            {"beat":1728.0/BEAT_RATE,"value":0.2},
            {"beat":3981.000001/BEAT_RATE,"value":0.69},
        ],
    })
}

fn render(doc: &ProjectDocument, size: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut pcm = vec![[f32::NAN; 2]; 8192];
    HEAP_OPS.set(Some(0));
    for block in pcm.chunks_mut(size) {
        renderer.process(block);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(!renderer.faulted());
    assert_eq!(renderer.position(), 8192);
    assert!(pcm.iter().flatten().all(|sample| sample.is_finite()));
    pcm
}

fn assert_samples(left: &[[f32; 2]], right: &[[f32; 2]]) {
    for (index, (left, right)) in left
        .iter()
        .flatten()
        .zip(right.iter().flatten())
        .enumerate()
    {
        assert!(
            (left - right).abs() < 1e-6,
            "sample {index}: {left} / {right}"
        );
    }
}

#[test]
fn stable_twin_lane_matches_native_breakpoints_in_real_time_and_keeps_state() {
    let doc = fixture(STATE, json!([cutoff()]));
    let pcm = render(&doc, 128);
    let plain = render(&fixture(STATE, json!([])), 128);
    assert!(
        pcm.iter()
            .flatten()
            .zip(plain.iter().flatten())
            .any(|(left, right)| (left - right).abs() > 0.1)
    );

    // Pinned Nota ea4778c2, C ABI rolling 128-frame callbacks at 48 kHz.
    for (frame, expected) in [
        (80, [-0.000_297_177_76, -0.000_182_110_77]),
        (701, [-0.012_459_327, -0.007_635_087]),
        (736, [0.001_647_178_8, 0.001_009_392_7]),
        (1728, [0.048_993_956, 0.030_023_534]),
        (2250, [-0.008_606_927, -0.001_449_613_8]),
        (3982, [-0.014_423_666, -0.008_839_482]),
        (7221, [-0.006_658_245, -0.004_080_179]),
    ] {
        assert_samples(&pcm[frame..=frame], &[expected]);
    }
    assert_samples(&pcm, &render(&doc, 73));
    let reference = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    assert_eq!(
        std::fs::read(doc.resolve_bundle_file(reference).unwrap()).unwrap(),
        STATE
    );
}

#[test]
fn layered_voices_keep_independent_automation_and_empty_or_unknown_lanes_are_inert() {
    let mut layered = STATE.to_vec();
    let mode = twin_parameter_index("mode").unwrap();
    layered[8 + 4 * mode..12 + 4 * mode].copy_from_slice(&0.5_f32.to_le_bytes());
    let original = render(&fixture(&layered, json!([])), 128);
    let lower = cutoff();
    let mut upper = cutoff();
    upper["pluginParamId"] = json!("up.a.ldcut");
    let low_only = render(&fixture(&layered, json!([&lower])), 128);
    let high_only = render(&fixture(&layered, json!([&upper])), 128);
    let both = render(&fixture(&layered, json!([lower, upper])), 128);
    assert!(original != low_only);
    assert!(original != high_only);
    assert!(both != low_only);
    assert!(both != high_only);

    let mut suppressed = cutoff();
    suppressed["suppressRead"] = json!(true);
    let mut retained = cutoff();
    retained["pluginParamId"] = json!("no-longer-installed");
    let mut empty = cutoff();
    empty["points"] = json!([]);
    assert_eq!(
        original,
        render(
            &fixture(&layered, json!([suppressed, retained, empty])),
            128
        )
    );
}

#[test]
fn view_and_numeric_addresses_leave_the_song_playing() {
    let mut config = cutoff();
    config["pluginParamId"] = json!("view");
    let mut numeric = cutoff();
    numeric["target"] = json!(2);
    numeric["paramIndex"] = json!(twin_parameter_index("lo.a.ldcut").unwrap());
    let mut wrong_range = cutoff();
    wrong_range["points"][0]["value"] = json!(1.1);
    // Nota gives the page and a numeric address no target and plays the song
    // (RenderParameterAutomation.cpp:107, EngineAutomation.cpp:122).
    let plain = render(&fixture(STATE, json!([])), 128);
    for lane in [config, numeric] {
        assert_samples(&render(&fixture(STATE, json!([lane])), 128), &plain);
    }
    for (lanes, message) in [
        (
            json!([wrong_range]),
            "invalid normalized instrument automation points",
        ),
        (
            json!([cutoff(), cutoff()]),
            "duplicate built-in instrument automation parameter",
        ),
    ] {
        let err = Renderer::prepare(&fixture(STATE, lanes), RATE)
            .err()
            .unwrap();
        assert!(err.to_string().contains(message), "{err}");
    }
}

fn step_lane(id: &str, before: f32, after: f32) -> Value {
    json!({"target":3,"deviceIndex":-1,"pluginParamId":id,"points":[
        {"beat":0.,"value":before},{"beat":2048./BEAT_RATE,"value":before},
        {"beat":2048./BEAT_RATE,"value":after}
    ]})
}

#[test]
fn graph_replacement_preserves_a_held_twin_voice_and_rejects_pattern_edits() {
    use ndms_instruments::{compatible_control_edit, with_parameter_value};
    let initial = fixture(STATE, json!([]));
    let edit = |id, value| {
        with_parameter_value(18, Some(STATE), twin_parameter_index(id).unwrap(), value).unwrap()
    };
    let changed = fixture(&edit("lo.a.o1wave", 0.125), json!([]));
    let compatible = |doc: &ProjectDocument| {
        let node = |d: &ProjectDocument| d.manifest()["tracks"][0]["instrument"].clone();
        compatible_control_edit(18, (&initial, &node(&initial)), (doc, &node(doc))).unwrap()
    };
    assert!(compatible(&changed));
    let mut pattern = ndms_instruments::twin_authoring::TwinProgram::read(Some(STATE)).unwrap();
    pattern.edit_pattern_action(0, 3, 64, 0.75).unwrap();
    assert!(!compatible(&fixture(
        pattern.edited_state().unwrap(),
        json!([])
    )));
    let reference = render(
        &fixture(STATE, json!([step_lane("lo.a.o1wave", 0.5, 0.125)])),
        128,
    );
    let mut old = Renderer::prepare(&initial, RATE).unwrap();
    let mut next = Renderer::prepare(&changed, RATE).unwrap();
    let map = GraphMap::in_place(&initial, &changed);
    let mut pcm = vec![[0.; 2]; 8192];
    HEAP_OPS.set(Some(0));
    old.process(&mut pcm[..2048]);
    assert!(next.continue_from(&mut old, &map));
    next.process(&mut pcm[2048..]);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(pcm[2048..3000].iter().flatten().any(|x| x.abs() > 0.01));
    assert_samples(&pcm, &reference);
}

fn in_rack(nested: bool, macro_lane: bool, mut lane: Value) -> ProjectDocument {
    use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
    let mut rack = RackState::empty(if nested {
        RackKind::Drum
    } else {
        RackKind::Instrument
    });
    rack.chains.push(Chain {
        trigger: 57,
        instrument: Child {
            kind: 18,
            payload: Payload::Bytes(STATE.to_vec()),
            ..Child::default()
        },
        ..Chain::default()
    });
    let mapping = MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1,
        parameter: twin_parameter_index("lo.a.o1wave").unwrap() as i32,
        min: 0.,
        max: 1.,
        curve: 0,
    };
    if macro_lane {
        lane["pluginParamId"] = json!("macro1");
        rack.macro_values[0] = 0.5;
        rack.mappings.push(mapping);
    } else {
        lane["chain"] = json!(0);
        lane["slot"] = json!(-1);
    }
    if nested {
        let mut outer = RackState::empty(RackKind::Instrument);
        outer.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(rack)),
                ..Child::default()
            },
            ..Chain::default()
        });
        outer.macro_values[0] = 0.5;
        outer.mappings.push(MacroMapping {
            parameter: 0,
            ..mapping
        });
        rack = outer;
    }
    let doc = fixture(&rack.encode().unwrap(), json!([lane]));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["instrument"]["kind"] = json!(3);
    doc.with_manifest(manifest).unwrap()
}

#[test]
fn rack_leaf_and_nested_macros_change_the_held_voice_and_replay_after_seek() {
    let lane = step_lane("lo.a.o1wave", 0.5, 0.125);
    let plain = step_lane("lo.a.o1wave", 0.5, 0.5);
    let direct = render(&fixture(STATE, json!([lane.clone()])), 128);
    for (nested, via_macro) in [(false, false), (false, true), (true, true)] {
        let doc = in_rack(nested, via_macro, lane.clone());
        let reference = render(&doc, 128);
        let unedited = render(&in_rack(nested, via_macro, plain.clone()), 128);
        assert_eq!(&reference[..2048], &unedited[..2048]);
        assert!(
            reference[2048..]
                .iter()
                .zip(&unedited[2048..])
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.01)
        );
        if !nested {
            assert_samples(&reference, &direct);
        }
        let mut player = Renderer::prepare(&doc, RATE).unwrap();
        let mut pcm = vec![[0.; 2]; 8192];
        HEAP_OPS.set(Some(0));
        player.process(&mut pcm[..4096]);
        player.seek(0);
        for block in pcm.chunks_mut(73) {
            player.process(block);
        }
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert_samples(&pcm, &reference);
    }
}

#[test]
fn rack_twin_validates_normalized_points_and_skips_view() {
    let wide = step_lane("lo.a.o1wave", 0., 1.1);
    assert!(Renderer::prepare(&in_rack(false, false, wide), RATE).is_err());
    // Nota keeps playing beside a page lane (RenderParameterAutomation.cpp:107).
    let still = step_lane("no.such.control", 0., 1.);
    assert_samples(
        &render(&in_rack(false, false, step_lane("view", 0., 1.)), 128),
        &render(&in_rack(false, false, still), 128),
    );
}

#[test]
fn a_graph_edit_does_not_release_the_mode_already_selected_by_a_lane() {
    let state = ndms_instruments::with_parameter_value(
        18,
        Some(STATE),
        twin_parameter_index("lo.a.o1wave").unwrap(),
        0.125,
    )
    .unwrap();
    for id in ["mode", "lo.voicemode"] {
        let lane = step_lane(id, 0.5, 0.5);
        let (before, after) = (
            fixture(STATE, json!([lane])),
            fixture(&state, json!([lane])),
        );
        let mut old = Renderer::prepare(&before, RATE).unwrap();
        let mut next = Renderer::prepare(&after, RATE).unwrap();
        let expected = render(
            &fixture(STATE, json!([lane, step_lane("lo.a.o1wave", 0.5, 0.125)])),
            128,
        );
        let mut pcm = vec![[0.; 2]; 8192];
        old.process(&mut pcm[..2048]);
        assert!(next.continue_from(&mut old, &GraphMap::in_place(&before, &after)));
        next.process(&mut pcm[2048..]);
        assert_samples(&pcm, &expected);
    }
}

#[test]
fn all_thousand_audio_ids_reach_the_engine_and_replay_after_seek_without_heap_operations() {
    let params = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == 18)
        .unwrap()
        .parameters;
    let value = |index: usize| (index + 1) as f32 / 1024.;
    let lanes: Vec<_> = params
        .iter()
        .enumerate()
        .filter(|(_, p)| p.id != "view")
        .map(|(i, p)| step_lane(p.id, p.default, value(i)))
        .collect();
    assert_eq!(lanes.len(), 1000);
    let mut renderer = Renderer::prepare(&fixture(STATE, Value::Array(lanes)), RATE).unwrap();
    let mut first = vec![[0.; 2]; 4096];
    let mut second = first.clone();
    HEAP_OPS.set(Some(0));
    renderer.process(&mut first[..2048]);
    for (i, p) in params.iter().enumerate() {
        assert_eq!(
            renderer.instrument_automation_value(0, i),
            (p.id != "view").then_some(p.default),
            "{}",
            p.id
        );
    }
    renderer.process(&mut first[2048..]);
    for (i, p) in params.iter().enumerate() {
        assert_eq!(
            renderer.instrument_automation_value(0, i),
            (p.id != "view").then_some(value(i)),
            "{}",
            p.id
        );
    }
    renderer.seek(0);
    for frames in second.chunks_mut(73) {
        renderer.process(frames);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(!renderer.faulted());
    assert!(first[2400..].iter().flatten().any(|v| v.abs() > 1e-5));
    assert_samples(&first, &second);
}

#[test]
fn pattern_lane_is_sampled_on_the_unswung_step_even_between_control_ticks() {
    use ndms_instruments::twin_authoring::{TwinProgram, TwinStep};
    let mut patch = TwinProgram::read(Some(STATE)).unwrap();
    let step = |notes| TwinStep {
        notes,
        velocity: 100,
        gate: 75,
    };
    patch.replace_pattern(0, &[step(vec![])], true).unwrap();
    patch.replace_pattern(1, &[step(vec![69])], false).unwrap();
    let run = |swing: f32, points: Value, block| {
        let pattern =
            json!({"target":3,"deviceIndex":-1,"pluginParamId":"seq.pattern","points":points});
        let doc = fixture(
            patch.edited_state().unwrap(),
            json!([
                step_lane("seq.rate", 1., 1.),
                step_lane("seq.swing", swing, swing),
                pattern
            ]),
        );
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["midiClips"] = json!([]);
        render(&doc.with_manifest(manifest).unwrap(), block)
    };
    let change =
        |beat| json!([{"beat":0.,"value":0.},{"beat":beat,"value":0.},{"beat":beat,"value":1./7.}]);
    // The first 1/32 step after zero falls on sample 3000, between 32-frame controls.
    let exact = run(0., change(0.125), 128);
    let ramp = json!([{"beat":0.,"value":0.},{"beat":0.25,"value":1./7.}]);
    // First left sample above 1e-6 from the pinned native Twin at 48 kHz.
    let first = |frames: &[[f32; 2]]| frames.iter().position(|v| v[0].abs() > 1e-6);
    assert_eq!(first(&exact), Some(3002));
    assert!(exact[3050..4500].iter().flatten().any(|v| v.abs() > 0.01));
    assert_samples(&run(0., ramp, 73), &exact);
    // A gesture after that grid beat must wait until the next step, even
    // though swing postpones the actual note until sample 4500.
    let delayed = run(1., change(0.14), 73);
    assert_eq!(first(&delayed), Some(6002));
    assert_samples(&delayed, &run(1., change(0.25), 128));
    assert!(delayed[6050..].iter().flatten().any(|v| v.abs() > 0.01));
}

#[test]
fn step_input_takes_song_notes_and_short_live_presses_and_detects_overrun() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    let doc = fixture(b"TWN1\0\0\0\0", json!([]));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observer = renderer.observe_instruments().unwrap().unwrap();
    let reader = observer.twin_input(0).unwrap();
    let mut cursor = reader.cursor();
    renderer.process(&mut [[0.; 2]; 128]);
    renderer.process(&mut [[0.; 2]; 128]);
    // Twin::noteOn records whatever plays it, a clip included (TwinVoices.cpp:259-267 at ea4778c2).
    assert_eq!(reader.read(&mut cursor).unwrap(), [(57, 102)]);
    let note = |velocity| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind: LiveMidiKind::NoteOn {
                pitch: 127,
                note_id: 8,
                velocity,
            },
        })
    };
    let events = [note(0.75), note(0.)];
    HEAP_OPS.set(Some(0));
    renderer.queue_live_midi(&events).unwrap();
    renderer.process(&mut [[0.; 2]; 128]);
    renderer.process(&mut [[0.; 2]; 128]);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert_eq!(reader.read(&mut cursor).unwrap(), [(127, 95), (127, 0)]);
    assert!(reader.read(&mut cursor).unwrap().is_empty());
    for _ in 0..129 {
        renderer.queue_live_midi(&events).unwrap();
        renderer.process(&mut [[0.; 2]; 64]);
        renderer.process(&mut [[0.; 2]; 64]);
    }
    assert!(reader.read(&mut cursor).is_none());
    renderer.queue_live_midi(&events).unwrap();
    renderer.process(&mut [[0.; 2]; 128]);
    renderer.process(&mut [[0.; 2]; 128]);
    assert_eq!(reader.read(&mut cursor).unwrap(), [(127, 95), (127, 0)]);
}

/// The recorded notes are the ones the instrument gets, after the track's MIDI effects
/// (TwinVoices.cpp:259-267 and 304-311 at ea4778c2).
#[test]
fn step_input_comes_after_the_midi_effects() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};
    let doc = fixture(b"TWN1\0\0\0\0", json!([]));
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiClips"] = json!([]);
    // Chord adds 4, 7 and 11 semitones.
    manifest["tracks"][0]["midiEffects"] = json!([{"kind":1}]);
    let mut renderer = Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap();
    let observer = renderer.observe_instruments().unwrap().unwrap();
    let reader = observer.twin_input(0).unwrap();
    let mut cursor = reader.cursor();
    let mut play = |velocity| {
        let (pitch, note_id) = (60, 1);
        let kind = match velocity {
            Some(velocity) => LiveMidiKind::NoteOn {
                pitch,
                note_id,
                velocity,
            },
            None => LiveMidiKind::NoteOff {
                pitch,
                note_id,
                velocity: 0,
            },
        };
        let event = LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        });
        renderer.queue_live_midi(&[event]).unwrap();
        // The strum spreads the chord over 90 ms.
        for _ in 0..40 {
            renderer.process_live_preview(&mut [[0.; 2]; 128], None);
        }
        let mut notes = reader.read(&mut cursor).unwrap();
        notes.sort();
        notes
    };
    let pressed = play(Some(0.5));
    let pitches: Vec<_> = pressed.iter().map(|(pitch, _)| *pitch).collect();
    assert_eq!(pitches, [60, 64, 67, 71]);
    assert!(pressed.iter().all(|(_, velocity)| *velocity > 0));
    assert_eq!(play(None), [(60, 0), (64, 0), (67, 0), (71, 0)]);
}
