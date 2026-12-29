// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_realtime::{Control, GraphStamp, HostedAttachOutcome, HostedAttachReceipt, connect};

use super::*;

const TARGET: GraphStamp = GraphStamp {
    generation: 1,
    revision: 1,
};

thread_local! {
    static HEAP_OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct MeasuredHeap;

#[global_allocator]
static ALLOCATOR: MeasuredHeap = MeasuredHeap;

fn heap_operation() {
    let _ = HEAP_OPERATIONS.try_with(|count| count.set(count.get().map(|count| count + 1)));
}

// SAFETY: Each allocation operation is passed unchanged to the system allocator.
unsafe impl GlobalAlloc for MeasuredHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        heap_operation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        heap_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn heap_operations(callback: impl FnOnce()) -> usize {
    HEAP_OPERATIONS.set(Some(0));
    callback();
    HEAP_OPERATIONS.replace(None).unwrap()
}

fn without_heap(callback: impl FnOnce()) {
    assert_eq!(heap_operations(callback), 0);
}

fn register(
    programs: &mut CustomPrograms,
    id: u64,
    source: &str,
) -> (Approval, Arc<CustomTelemetry>, Value) {
    let bytes = ndms_custom::compiler::compile(source).unwrap();
    let digest = ProgramDigest::of(&bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let telemetry = Arc::new(CustomTelemetry::default());
    let mut row = json!({INSTANCE_FIELD: id, DIGEST_FIELD: digest.to_string()});
    match program.kind() {
        Kind::Audio => row["builtinKind"] = json!(28),
        Kind::Instrument => row["kind"] = json!(20),
        _ => unreachable!(),
    }
    programs
        .register(id, program, Default::default(), telemetry.clone())
        .unwrap();
    (approval, telemetry, row)
}

fn effect(multiply: u32) -> String {
    format!(
        "export default device({{ process(l, r) {{ return [l * {multiply}, r * {multiply}]; }} }});"
    )
}

fn voice(level: f32) -> String {
    format!(
        "export default device({{ kind: 'instrument', voice: {{ process() {{ return [{level}, {level}]; }} }} }});"
    )
}

fn graph(programs: &CustomPrograms, instrument: &Value, insert: Option<&Value>) -> Renderer {
    let mut notes = vec![json!({"pitch": 60, "start": 0.0, "length": 0.5, "velocity": 1.0})];
    if insert.is_none() {
        notes.push(json!({"pitch": 62, "start": 0.016, "length": 0.5, "velocity": 1.0}));
    }
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{
                "type": 1, "volume": 1.0, "pan": 0.0, "instrument": instrument,
                "midiClips": [{"startBeat": 0.0, "lengthBeats": 1.0, "notes": notes}]
            }],
            "master": {"devices": insert.into_iter().collect::<Vec<_>>()}
        }))
        .unwrap();
    Renderer::prepare_with_custom(&document, RATE, programs).unwrap()
}

fn attach(control: &mut Control, graph: Renderer) -> HostedAttachReceipt {
    let request = control.request_hosted_attach(TARGET).unwrap();
    control.publish_hosted_attach(request, graph).unwrap()
}

fn assert_frame(frame: [f32; 2], level: f32) {
    assert!(
        frame
            .into_iter()
            .all(|sample| (sample - level).abs() < 1e-6),
        "{frame:?} expected {level}"
    );
}

#[test]
fn f2356_live_replacement_crossfades_approved_effect_outputs() {
    let mut programs = CustomPrograms::default();
    let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
    let (_, _, old) = register(&mut programs, 2, &effect(2));
    let (mut control, mut audio) = connect(graph(&programs, &instrument, Some(&old)), TARGET);
    control.play();
    let mut first = [[0.0; 2]; 128];
    audio.process(&mut first);
    let old_level = first[0][0];
    assert!(old_level > 0.0);

    let (_, _, replacement) = register(&mut programs, 2, &effect(4));
    let receipt = attach(
        &mut control,
        graph(&programs, &instrument, Some(&replacement)),
    );
    let mut faded = [[0.0; 2]; 512];
    without_heap(|| audio.process(&mut faded[..128]));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    assert_eq!(control.reclaim(), 1);
    for block in faded[128..].chunks_mut(128) {
        without_heap(|| audio.process(block));
    }
    for (i, frame) in faded.into_iter().enumerate() {
        assert_frame(frame, old_level * (1.0 + i.min(480) as f32 / 480.0));
    }
    assert!(heap_operations(|| assert_eq!(control.reclaim(), 0)) > 0);
    assert_eq!(control.snapshot().position, 640);
}

#[test]
fn f2356_live_replacement_rejects_stale_and_wrong_instance_then_stops_revoked_fade() {
    let mut programs = CustomPrograms::default();
    let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
    let (old_approval, _, old) = register(&mut programs, 2, &effect(2));
    let (mut control, mut audio) = connect(graph(&programs, &instrument, Some(&old)), TARGET);
    control.play();
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    let old_level = block[0][0];

    let (stale, _, staged) = register(&mut programs, 2, &effect(3));
    let receipt = attach(&mut control, graph(&programs, &instrument, Some(&staged)));
    stale.revoke();
    without_heap(|| audio.process(&mut block));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    assert!(block.iter().all(|frame| *frame == [old_level; 2]));
    control.reclaim();

    let (_, _, unrelated) = register(&mut programs, 3, &effect(3));
    let receipt = attach(
        &mut control,
        graph(&programs, &instrument, Some(&unrelated)),
    );
    without_heap(|| audio.process(&mut block));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Rejected));
    assert!(block.iter().all(|frame| *frame == [old_level; 2]));
    control.reclaim();

    let (current, _, replacement) = register(&mut programs, 2, &effect(4));
    let receipt = attach(
        &mut control,
        graph(&programs, &instrument, Some(&replacement)),
    );
    without_heap(|| audio.process(&mut block));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    assert_frame(block[0], old_level);
    old_approval.revoke();
    without_heap(|| audio.process(&mut block));
    assert!(block.iter().all(|frame| *frame == [old_level * 2.0; 2]));
    current.revoke();
    without_heap(|| audio.process(&mut block));
    assert!(block.iter().all(|frame| *frame == [old_level * 0.5; 2]));
}

#[test]
fn f2356_live_replacement_requires_the_exact_predecessor_even_for_identical_bytes() {
    let mut programs = CustomPrograms::default();
    let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
    let (first, _, _) = register(&mut programs, 2, &effect(2));
    let (actual, _, old) = register(&mut programs, 2, &effect(2));
    let mut later = programs.clone();
    let (_, _, next) = register(&mut later, 2, &effect(3));
    assert!(later.expect_predecessor(99, &actual).is_err());
    let mut stale = later.clone();
    stale.expect_predecessor(2, &first).unwrap();
    later.expect_predecessor(2, &actual).unwrap();
    assert!(Renderer::prepare_with_custom(&ProjectDocument::new(), RATE, &later).is_err());
    let (mut control, mut audio) = connect(graph(&programs, &instrument, Some(&old)), TARGET);
    control.play();
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    let before = block[0];
    for (plan, expected) in [
        (&stale, HostedAttachOutcome::Rejected),
        (&later, HostedAttachOutcome::Applied),
    ] {
        let receipt = attach(&mut control, graph(plan, &instrument, Some(&next)));
        without_heap(|| audio.process(&mut block));
        assert_eq!(receipt.outcome(), Some(expected));
        assert_eq!(block[0], before);
        control.reclaim();
    }
}

#[test]
fn f2356_live_replacement_omits_a_faulted_effect() {
    for fault_at in [0.0, 0.004] {
        let mut programs = CustomPrograms::default();
        let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
        let (_, fault, old) = register(
            &mut programs,
            2,
            &format!(
                "export default device({{ process(l, r) {{
                if (beat >= {fault_at}) {{ return [l / r * 1e39, r]; }}
                return [l * 2, r * 2];
            }} }});"
            ),
        );
        let (mut control, mut audio) = connect(graph(&programs, &instrument, Some(&old)), TARGET);
        control.play();
        let mut block = [[0.0; 2]; 64];
        audio.process(&mut block);
        let dry = if fault_at == 0.0 {
            assert_eq!(fault.fault().0, 1);
            block[0][0]
        } else {
            assert_eq!(fault.fault().0, 0);
            block[0][0] / 2.0
        };
        let (_, _, replacement) = register(&mut programs, 2, &effect(4));
        let receipt = attach(
            &mut control,
            graph(&programs, &instrument, Some(&replacement)),
        );
        without_heap(|| audio.process(&mut block));
        assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
        assert!(block.iter().all(|frame| *frame == [dry * 4.0; 2]));
    }
}

#[test]
fn f2392_live_replacement_fades_old_voices_without_replaying_them() {
    let mut programs = CustomPrograms::default();
    let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
    let (mut control, mut audio) = connect(graph(&programs, &instrument, None), TARGET);
    control.play();
    let mut first = [[0.0; 2]; 128];
    audio.process(&mut first);
    let old_level = first[0][0];
    assert!(old_level > 0.0);

    let (_, current, replacement) = register(&mut programs, 1, &voice(0.25));
    let receipt = attach(&mut control, graph(&programs, &replacement, None));
    let mut faded = [[0.0; 2]; 512];
    for block in faded.chunks_mut(128) {
        without_heap(|| audio.process(block));
    }
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    for (i, frame) in faded.into_iter().enumerate() {
        let new_level = if i >= 256 { 2.0 * old_level } else { 0.0 };
        assert_frame(
            frame,
            new_level + old_level * (1.0 - i.min(480) as f32 / 480.0),
        );
    }
    assert_eq!(current.active_voices(), 1);
    assert_eq!(control.reclaim(), 1);
}

#[test]
fn f2392_live_replacement_keeps_held_input_without_retriggering() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let mut programs = CustomPrograms::default();
    let (_, _, instrument) = register(&mut programs, 1, &voice(0.125));
    let (mut control, mut audio) = connect(graph(&programs, &instrument, None), TARGET);
    control.play();
    let pitch = 67;
    let note_id = (1 << 63) | u64::from(pitch);
    let live = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    control
        .enqueue_live_midi(
            TARGET,
            &[
                live(LiveMidiKind::NoteOn {
                    note_id,
                    pitch,
                    velocity: 1.0,
                }),
                live(LiveMidiKind::ControlChange {
                    controller: 1,
                    value: 127,
                }),
            ],
        )
        .unwrap();
    let mut block = [[0.0; 2]; 64];
    audio.process(&mut block);
    assert_eq!(control.pressed_pitches(TARGET, 0), 1 << pitch);
    assert_eq!(control.delivered_controller(0, 1), Some(1.0));

    let (_, current, replacement) = register(&mut programs, 1, &voice(0.25));
    let receipt = attach(&mut control, graph(&programs, &replacement, None));
    without_heap(|| audio.process(&mut block));
    assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
    assert_eq!(control.pressed_pitches(TARGET, 0), 1 << pitch);
    assert_eq!(control.delivered_controller(0, 1), Some(1.0));
    assert_eq!(current.active_voices(), 0);

    control
        .enqueue_live_midi(
            TARGET,
            &[live(LiveMidiKind::NoteOff {
                note_id,
                pitch,
                velocity: 0,
            })],
        )
        .unwrap();
    without_heap(|| audio.process(&mut block));
    assert_eq!(control.pressed_pitches(TARGET, 0), 0);
    assert_eq!(current.active_voices(), 0);
}

#[test]
fn f2392_live_replacement_carries_channel_expression_into_fresh_notes() {
    use ndms_engine::{LiveMidiEvent, LiveMidiKind, MidiWireEvent};

    let live = |kind| {
        LiveMidiEvent::new(MidiWireEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        })
    };
    let note = |pitch| {
        live(LiveMidiKind::NoteOn {
            note_id: (1 << 63) | u64::from(pitch),
            pitch,
            velocity: 1.0,
        })
    };
    let graph = |programs: &CustomPrograms, instrument: Value| {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{ "type": 1, "volume": 1.0, "pan": 0.0, "instrument": instrument }],
            }))
            .unwrap();
        Renderer::prepare_with_custom(&document, RATE, programs).unwrap()
    };
    for sounding in [false, true] {
        let mut programs = CustomPrograms::default();
        let (_, old, instrument) = register(&mut programs, 1, &voice(0.125));
        let (mut control, mut audio) = connect(graph(&programs, instrument), TARGET);
        control.play();
        let mut events = vec![
            live(LiveMidiKind::PitchBend { value: 12288 }),
            live(LiveMidiKind::ChannelPressure { value: 127 }),
            live(LiveMidiKind::ControlChange {
                controller: 74,
                value: 127,
            }),
        ];
        if sounding {
            events.push(note(60));
        }
        control.enqueue_live_midi(TARGET, &events).unwrap();
        let mut block = [[0.0; 2]; 128];
        without_heap(|| audio.process(&mut block));
        assert_eq!(old.active_voices(), u32::from(sounding));

        let (_, current, replacement) = register(
            &mut programs,
            1,
            "export default device({ kind: 'instrument', voice: {
                process() { return [note.hz / 880 + note.slide / 4, note.pressure / 4]; }
            } });",
        );
        let receipt = attach(&mut control, graph(&programs, replacement));
        for _ in 0..4 {
            without_heap(|| audio.process(&mut block));
        }
        assert_eq!(receipt.outcome(), Some(HostedAttachOutcome::Applied));
        assert_eq!(current.active_voices(), 0);
        control.enqueue_live_midi(TARGET, &[note(69)]).unwrap();
        without_heap(|| audio.process(&mut block));
        let scale = std::f32::consts::FRAC_1_SQRT_2;
        // The wheel reaches 4096 of its 8191 steps up, over two semitones (MpeInput.cpp:39).
        let bend = 2.0 * 4096.0 / 8191.0;
        let left = (2.0_f32.powf(bend / 12.0) / 2.0 + 0.25) * scale;
        let right = 0.25 * scale;
        assert!(
            block
                .iter()
                .all(|[l, r]| (l - left).abs() < 1e-6 && (r - right).abs() < 1e-6),
            "{:?} expected [{left}, {right}]",
            block[0]
        );
        assert_eq!(current.active_voices(), 1);
    }
}
