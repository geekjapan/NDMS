// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ndms_custom::{Approval, Error, compiler};
use serde_json::json;

use super::*;

thread_local! {
    static HEAP_OPERATIONS: Cell<Option<usize>> = const { Cell::new(None) };
}

struct MeteredHeap;

#[global_allocator]
static ALLOCATOR: MeteredHeap = MeteredHeap;

fn record_heap_operation() {
    let _ = HEAP_OPERATIONS.try_with(|count| count.set(count.get().map(|count| count + 1)));
}

// SAFETY: Every operation delegates to System with its original arguments.
unsafe impl GlobalAlloc for MeteredHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_heap_operation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record_heap_operation();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record_heap_operation();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

const NOTE_ON: MidiEvent = MidiEvent {
    frame_offset: 0,
    track: 0,
    role: 0,
    channel: 0,
    kind: MidiEventKind::NoteOn {
        note_id: 1,
        pitch: 60,
        velocity: 1.0,
    },
};

fn prepare(kind: Kind, gain: u32) -> (Approval, CustomDevice) {
    let source = match kind {
        Kind::Audio => format!(
            "export default device({{ process(l, r) {{ return [l * {gain}, r * {gain}]; }} }});"
        ),
        Kind::Instrument => format!(
            "export default device({{ kind: 'instrument', voice: {{ process() {{
                return [{gain} / 8, {gain} / 8];
            }} }} }});"
        ),
        Kind::Midi => unreachable!(),
    };
    let bytes = compiler::compile(&source).unwrap();
    let digest = ProgramDigest::of(&bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let mut programs = CustomPrograms::default();
    programs
        .register(1, program, Default::default(), Arc::default())
        .unwrap();
    let row = json!({INSTANCE_FIELD: 1, DIGEST_FIELD: digest.to_string()});
    let device = programs
        .prepare(&ProjectDocument::new(), &row, kind, 48_000.0, 512)
        .unwrap()
        .unwrap();
    (approval, device)
}

#[test]
fn revoked_successor_cannot_publish_crossfade_pcm() {
    for kind in [Kind::Audio, Kind::Instrument] {
        for revoke_during_fade in [false, true] {
            let (_, mut old) = prepare(kind, 2);
            let (approval, mut next) = prepare(kind, 3);
            let fallback = if kind == Kind::Audio {
                [0.125, -0.25]
            } else {
                [0.0; 2]
            };
            let mut frames = [[0.125, -0.25]; 512];
            let context = ProcessContext::default();
            if kind == Kind::Instrument {
                old.process_instrument(&mut frames, &[NOTE_ON], context)
                    .unwrap();
            }
            next.fade_from(&mut old);
            let mut displaced_rendered = false;

            HEAP_OPERATIONS.set(Some(0));
            let result = next.render_with_fade(&mut frames, kind, |runtime, output, displaced| {
                let result = if kind == Kind::Audio {
                    runtime.process_audio(output, None, context)
                } else {
                    runtime.process_instrument(
                        output,
                        if displaced { &[] } else { &[NOTE_ON] },
                        context,
                    )
                };
                assert!(result.is_ok());
                assert_ne!(output[0], fallback);
                displaced_rendered |= displaced;
                if displaced == revoke_during_fade {
                    approval.revoke();
                }
                result
            });
            assert_eq!(HEAP_OPERATIONS.replace(None), Some(0));
            assert_eq!(result, Err(Error::Unapproved));
            assert_eq!(displaced_rendered, revoke_during_fade);
            assert_eq!(frames, [fallback; 512]);
            assert!(next.take_retired_fade(true, &mut false).is_some());
        }
    }
}

#[test]
fn all_notes_off_cuts_displaced_voices_at_the_event_frame() {
    let (_, mut old) = prepare(Kind::Instrument, 2);
    let (_, mut next) = prepare(Kind::Instrument, 3);
    let context = ProcessContext::default();
    let mut output = [[0.0; 2]; 64];
    old.process_instrument(&mut output, &[NOTE_ON], context)
        .unwrap();
    next.fade_from(&mut old);

    let events = [
        MidiEvent {
            frame_offset: 32,
            kind: MidiEventKind::AllNotesOff,
            ..NOTE_ON
        },
        MidiEvent {
            frame_offset: 48,
            ..NOTE_ON
        },
    ];
    HEAP_OPERATIONS.set(Some(0));
    let result = next.process_instrument(&mut output, &events, context);
    assert_eq!(HEAP_OPERATIONS.replace(None), Some(0));
    result.unwrap();

    assert_eq!(output[0], [0.25; 2]);
    assert!(output[31][0] > 0.0);
    assert_eq!(output[32..48], [[0.0; 2]; 16]);
    assert_eq!(output[48..], [[0.375; 2]; 16]);
}

#[test]
fn f2356_live_dsp_keeps_the_first_fault_and_its_position_until_reset() {
    let (_, mut device) = prepare(Kind::Audio, 2);
    device.after(
        Duration::ZERO,
        &Err(Error::Limit("runtime instruction budget")),
        48,
        7.25,
    );
    assert_eq!(device.telemetry.fault(), (5, 7.25, -1));
    device.after(
        Duration::ZERO,
        &Err(Error::Fault("non-finite DSP output")),
        48,
        11.0,
    );
    assert_eq!(device.telemetry.fault(), (1, 11.0, -1));
    device.after(
        Duration::ZERO,
        &Err(Error::Fault("instance stopped after a fault")),
        48,
        12.5,
    );
    assert_eq!(device.telemetry.fault(), (1, 11.0, -1));
}

#[test]
fn f2356_live_dropout_is_distinct_from_the_instruction_budget_and_can_be_reset() {
    for kind in [Kind::Audio, Kind::Instrument] {
        let (_, mut device) = prepare(kind, 2);
        device.realtime_deadlines = true;
        HEAP_OPERATIONS.set(Some(0));
        device.after(Duration::from_micros(2500), &Ok(()), 48, 4.5);
        assert_eq!(HEAP_OPERATIONS.replace(None), Some(0));
        assert_eq!(device.telemetry.fault(), (2, 4.5, -1));
        assert_eq!(device.telemetry.overrun_ms(), 1.5);
        assert!(device.faulted());
        let mut output = [[0.125; 2]; 48];
        let render = |device: &mut CustomDevice, output: &mut [[f32; 2]]| {
            let _started = device.before();
            let result = device.render_with_fade(output, kind, |runtime, frames, _| {
                if kind == Kind::Audio {
                    runtime.process_audio(frames, None, ProcessContext::default())
                } else {
                    runtime.process_instrument(frames, &[NOTE_ON], ProcessContext::default())
                }
            });
            device.after(Duration::from_micros(10), &result, 48, 6.0);
        };
        render(&mut device, &mut output);
        assert_eq!(device.telemetry.fault(), (2, 4.5, -1));
        let fallback = if kind == Kind::Audio { 0.125 } else { 0.0 };
        assert_eq!(output, [[fallback; 2]; 48]);
        device.telemetry.request_clear();
        render(&mut device, &mut output);
        assert_eq!(device.telemetry.fault().0, 0);
        assert_eq!(device.telemetry.overrun_ms(), 0.0);
        assert_eq!(output, [[0.25; 2]; 48]);
        assert!(!device.faulted());
    }
}

#[test]
fn f2356_offline_copy_ignores_wall_time_but_keeps_the_instruction_budget() {
    let bytes = compiler::compile("export default device({process(l,r){return [l,r];}});").unwrap();
    let digest = ProgramDigest::of(&bytes);
    let program = Program::load(&bytes, Some(Approval::for_reviewed_digest(digest))).unwrap();
    let mut programs = CustomPrograms::default();
    programs.enable_realtime_deadlines();
    programs
        .register(1, program, Default::default(), Arc::default())
        .unwrap();
    let offline = programs.for_offline();
    let row = json!({INSTANCE_FIELD:1,DIGEST_FIELD:digest.to_string()});
    for (set, expected) in [(&offline, 0), (&programs, 2)] {
        let mut device = set
            .prepare(&ProjectDocument::new(), &row, Kind::Audio, 48_000.0, 48)
            .unwrap()
            .unwrap();
        device.after(Duration::from_millis(2), &Ok(()), 48, 1.0);
        assert_eq!(device.telemetry.fault().0, expected);
        if expected == 0 {
            device.after(
                Duration::ZERO,
                &Err(Error::Limit("runtime instruction budget")),
                48,
                2.0,
            );
            assert_eq!(device.telemetry.fault().0, 5);
        }
    }
}
