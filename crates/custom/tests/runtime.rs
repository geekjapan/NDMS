// SPDX-License-Identifier: AGPL-3.0-only

use ndms_custom::{
    Approval, Error, Frame, Kind, MAX_SAMPLE_PCM_BYTES, MAX_SAMPLE_SECONDS, ProcessContext,
    Program, ProgramDigest, SavedState, compiler::compile,
};
use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

#[path = "runtime/budget.rs"]
mod budget;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const FRAMES: usize = 4096;

struct CountingAllocator;

thread_local! {
    static HEAP: Cell<Option<usize>> = const { Cell::new(None) };
}

fn count() {
    let _ = HEAP.try_with(|cell| {
        if let Some(value) = cell.get() {
            cell.set(Some(value + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOC: CountingAllocator = CountingAllocator;

fn realtime<T>(f: impl FnOnce() -> T) -> T {
    HEAP.with(|cell| cell.set(Some(0)));
    let result = f();
    assert_eq!(HEAP.with(|cell| cell.replace(None)), Some(0));
    result
}

fn context(frame: usize) -> ProcessContext {
    ProcessContext {
        start_frame: frame as u64,
        beat: frame as f64 / 24_000.0,
        bpm: 120.0,
        playing: true,
    }
}

fn load(bytes: &[u8]) -> Program {
    Program::load(
        bytes,
        Some(Approval::for_reviewed_digest(ProgramDigest::of(bytes))),
    )
    .unwrap()
}

fn opcode(op: u8, a: u8, b: u8, c: u8, imm: u32) -> [u8; 8] {
    let [i, j, k, l] = imm.to_le_bytes();
    [op, a, b, c, i, j, k, l]
}

fn program(
    kind: Kind,
    voices: u8,
    role: u8,
    registers: u16,
    constants: &[f64],
    ops: &[[u8; 8]],
) -> Vec<u8> {
    program_with_entries(kind, voices, registers, constants, &[(role, ops)])
}

fn program_with_entries(
    kind: Kind,
    voices: u8,
    registers: u16,
    constants: &[f64],
    entries: &[(u8, &[[u8; 8]])],
) -> Vec<u8> {
    let mut bytes = Vec::from(*b"NCDP");
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&[kind as u8, 0, voices]);
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(&9_u16.to_le_bytes());
    let mut constants_body = (constants.len() as u32).to_le_bytes().to_vec();
    for value in constants {
        constants_body.extend_from_slice(&value.to_le_bytes());
    }
    let mut entry = vec![entries.len() as u8];
    let mut code = vec![0; 4];
    let mut offset = 0_u32;
    for &(role, ops) in entries {
        entry.push(role);
        entry.extend_from_slice(&registers.to_le_bytes());
        entry.extend_from_slice(&offset.to_le_bytes());
        entry.extend_from_slice(&(ops.len() as u32).to_le_bytes());
        entry.extend_from_slice(&0_u32.to_le_bytes());
        code.extend(ops.iter().copied().flatten());
        offset += ops.len() as u32;
    }
    code[..4].copy_from_slice(&offset.to_le_bytes());
    let mut meta = vec![0; 32];
    meta.extend_from_slice(&1_u32.to_le_bytes());
    for (tag, body) in [
        (b"PARM", vec![0; 2]),
        (b"CNST", constants_body),
        (b"STAT", vec![0; 8]),
        (b"BUFF", vec![0; 2]),
        (b"INTR", vec![0; 2]),
        (b"ENTR", entry),
        (b"CODE", code),
        (b"LINE", vec![0; 4]),
        (b"META", meta),
    ] {
        bytes.extend_from_slice(tag);
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);
    }
    bytes
}

fn body<'a>(program: &'a mut [u8], tag: &[u8; 4]) -> &'a mut [u8] {
    let mut current = 15;
    while current < program.len() {
        let length =
            u32::from_le_bytes(program[current + 4..current + 8].try_into().unwrap()) as usize;
        if &program[current..current + 4] == tag {
            return &mut program[current + 8..current + 8 + length];
        }
        current += 8 + length;
    }
    panic!("section missing");
}

fn voice_program() -> Vec<u8> {
    program(
        Kind::Instrument,
        4,
        9,
        2,
        &[],
        &[
            opcode(52, 0, 0, 0, 2),
            opcode(52, 1, 0, 0, 3),
            opcode(12, 0, 0, 1, 0),
            opcode(8, 0, 0, 0, 0),
            opcode(8, 0, 0, 0, 1),
            opcode(45, 0, 0, 0, 0),
        ],
    )
}

fn event_program() -> Vec<u8> {
    let mut code: Vec<_> = (0..6).map(|i| opcode(52, i, 0, 0, u32::from(i))).collect();
    code.extend([
        opcode(55, 1, 1, 0, 0),
        opcode(55, 4, 4, 0, 1),
        opcode(51, 0, 0, 0, 0),
        opcode(45, 0, 0, 0, 0),
    ]);
    program(Kind::Midi, 0, 3, 6, &[7.0, 140.0], &code)
}

/// Five notes in one block of this program use up the block's instruction budget.
fn overrunning_midi() -> Vec<u8> {
    compile(
        r#"
        export default device({
            kind: "midi",
            onNote(n) {
                let x = 0;
                for (let i = 0; i < 40; i++) {
                    for (let j = 0; j < 200; j++) x = Math.sin(x + j);
                }
                send({ ...n, pitch: n.pitch + 7, velocity: n.velocity + x * 0 });
                send({ ...n, pitch: n.pitch + 12, at: n.at + 515 });
            }
        });
        "#,
    )
    .unwrap()
}

fn midi(on: bool, offset: u32, pitch: u8, velocity: u8, note_id: u64) -> MidiEvent {
    let kind = if on {
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: ndms_midi::normalized_velocity(velocity),
        }
    } else {
        MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity,
        }
    };
    MidiEvent {
        frame_offset: offset,
        track: 3,
        role: 2,
        channel: 8,
        kind,
    }
}

fn compare_native(name: &str, result: &[Frame], limit: f32) {
    let Some(directory) = std::env::var_os("NDMS_CUSTOM_NATIVE_DIR") else {
        return;
    };
    let bytes = std::fs::read(Path::new(&directory).join(format!("{name}.f32le"))).unwrap();
    assert_eq!(bytes.len(), result.len() * 8);
    let peak = result
        .iter()
        .flatten()
        .zip(bytes.chunks_exact(4))
        .map(|(sample, bytes)| (sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs())
        .fold(0.0, f32::max);
    eprintln!("{name}: native peak absolute error {peak:e}");
    assert!(peak <= limit, "{name}: peak difference {peak:e}");
}

#[test]
fn pinned_audio_bytecode_runs_reference_waveforms_without_callback_heap() {
    // These published Nota DSP fixtures come from ea4778c2 tests/Nota.SmokeTest/Fixtures/custom.
    let cases = [
        (
            "gain",
            &include_bytes!("fixtures/gain.ncdp")[..],
            [
                [1.0, -0.25],
                [-0.08874574, -0.07008648],
                [0.09268527, 0.343997],
                [-0.3515815, -0.01131697],
            ],
        ),
        (
            "comb",
            &include_bytes!("fixtures/comb.ncdp")[..],
            [
                [0.002548754, 0.9279754],
                [0.0300012, -0.1462043],
                [-0.06114745, 0.1148656],
                [-0.02737909, -0.2815589],
            ],
        ),
        (
            "soft-drive",
            &include_bytes!("fixtures/soft-drive.ncdp")[..],
            [
                [0.2510137, -0.1908028],
                [-0.08522873, -0.0683226],
                [0.08869599, 0.2206875],
                [-0.2223724, -0.01130932],
            ],
        ),
        (
            "tremolo",
            &include_bytes!("fixtures/tremolo.ncdp")[..],
            [
                [0.75, -0.1875],
                [-0.06508505, -0.05140058],
                [0.059725, 0.2216665],
                [-0.1758299, -0.005659744],
            ],
        ),
        (
            "echo",
            &include_bytes!("fixtures/echo.ncdp")[..],
            [
                [1.0, -0.25],
                [-0.08874574, -0.07008648],
                [0.09268527, 0.343997],
                [-0.3515815, -0.01131697],
            ],
        ),
    ];
    for (name, bytes, native) in cases {
        let program = load(bytes);
        let mut dsp = program.prepare(RATE, BLOCK).unwrap();
        let mut seed = 658_373_u32;
        let mut frames: Vec<Frame> = (0..FRAMES)
            .map(|_| {
                [0.0; 2].map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / 16_777_216.0 - 0.5) * 0.8
                })
            })
            .collect();
        frames[0] = [1.0, -0.25];
        for (i, block) in frames.chunks_mut(BLOCK).enumerate() {
            realtime(|| dsp.process_audio(block, None, context(i * BLOCK))).unwrap();
        }
        assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
        for (i, expected) in [0, 127, 833, 2943].into_iter().zip(native) {
            for (got, reference) in frames[i].into_iter().zip(expected) {
                assert!(
                    (got - reference).abs() < 2e-5,
                    "{name} frame {i} {got} vs {reference}"
                );
            }
        }
        compare_native(name, &frames, 2e-5);
    }
}

#[test]
fn polyphonic_voice_process_matches_native_and_releases() {
    let mut instrument = load(&voice_program()).prepare(RATE, BLOCK).unwrap();
    let mut frames = [[0.0; 2]; FRAMES];
    for (i, block) in frames.chunks_mut(BLOCK).enumerate() {
        let event = match i * BLOCK {
            0 => Some(midi(true, 0, 60, 96, 1)),
            256 => Some(midi(true, 0, 67, 64, 2)),
            1024 => Some(midi(false, 0, 60, 0, 1)),
            2048 => Some(midi(false, 0, 67, 0, 2)),
            _ => None,
        };
        realtime(|| instrument.process_instrument(block, event.as_slice(), context(i * BLOCK)))
            .unwrap();
    }
    assert_eq!(frames[0], [96.0 / 127.0; 2]);
    assert_eq!(frames[833], [160.0 / 127.0; 2]);
    assert_eq!(frames[2943], [0.0; 2]);
    compare_native("voice", &frames, 2e-6);

    let mut frames = [[3.0; 2]; BLOCK];
    instrument.reset();
    instrument
        .process_instrument(&mut frames, &[midi(true, 35, 60, 96, 1)], context(0))
        .unwrap();
    assert_eq!(frames[..35], [[0.0; 2]; 35]);
    assert_eq!(frames[35], [96.0 / 127.0; 2]);
    assert_eq!(instrument.active_voices(), 1);
}

#[test]
fn f2392_a_released_voice_rings_until_it_has_been_silent_for_50_ms() {
    // CustomInstrumentDsp.cpp:278-286 has no longest release.
    const LOW: u32 = 8_000;
    let bytes = compile(
        r#"export default device({
            kind: "instrument", voices: 1,
            voice: { process() {
                const y = adsr(note.gate, 1, 1, 1, 24000) * 0.5;
                return [y, y];
            } }
        });"#,
    )
    .unwrap();
    let mut instance = load(&bytes).prepare(LOW, BLOCK).unwrap();
    let mut block = [[0.0; 2]; BLOCK];
    let on = [midi(true, 0, 60, 127, 1)];
    instance
        .process_instrument(&mut block, &on, context(0))
        .unwrap();
    let mut loud = 0;
    let mut frame = 0;
    let off = [midi(false, 0, 60, 0, 1)];
    while instance.active_voices() != 0 {
        let events = if frame == 0 { &off[..] } else { &[] };
        realtime(|| instance.process_instrument(&mut block, events, context(frame + BLOCK)))
            .unwrap();
        if let Some(last) = block.iter().rposition(|out| out[0].abs() >= 1e-5) {
            loud = frame + last;
        }
        frame += BLOCK;
        assert!(frame < 60 * LOW as usize, "the voice never ended");
    }
    assert!(
        loud > 11 * LOW as usize,
        "the release stopped after {loud} frames"
    );
    let quiet = LOW as usize / 20;
    assert!((loud + quiet..=loud + quiet + BLOCK).contains(&frame));
}

#[test]
fn custom_instrument_64_voice_limit_reuses_released_then_oldest_voices() {
    let bytes = ndms_custom::compiler::compile(
        r#"export default device({
            kind: "instrument", voices: 64,
            voice: { process() { return [note.pitch, note.gate]; } }
        });"#,
    )
    .unwrap();
    assert_eq!(ndms_custom::inspect_bytes(&bytes).unwrap().voices, 64);
    let mut instance = load(&bytes).prepare(RATE, BLOCK).unwrap();
    let events: [MidiEvent; 64] =
        std::array::from_fn(|pitch| midi(true, 0, pitch as u8, 127, pitch as u64 + 1));
    let mut output = [[0.0; 2]; 8];
    realtime(|| instance.process_instrument(&mut output, &events, context(0))).unwrap();
    assert_eq!(instance.active_voices(), 64);
    assert_eq!(output[0], [2016.0, 64.0]);

    let events = [
        midi(false, 0, 21, 0, 22),
        midi(false, 0, 9, 0, 10),
        midi(true, 1, 64, 127, 65),
        midi(true, 2, 65, 127, 66),
        midi(true, 3, 66, 127, 67),
        midi(true, 4, 63, 127, 68),
    ];
    realtime(|| instance.process_instrument(&mut output, &events, context(8))).unwrap();
    assert_eq!(
        output[..5],
        [
            [2016.0, 62.0],
            [2071.0, 63.0],
            [2115.0, 64.0],
            [2181.0, 64.0],
            [2181.0, 64.0],
        ]
    );
    assert_eq!(instance.active_voices(), 64);
}

#[test]
fn custom_instrument_expression_targets_the_current_note_and_inherits_channel_controls() {
    use ExpressionDimension::{Pitch, Pressure, Timbre};
    use MidiEventKind::{ControlChange, Expression, PolyPressure};

    let bytes = ndms_custom::compiler::compile(
        r#"export default device({
            kind: "instrument", voices: 2,
            voice: { process() {
                return [note.hz / 440, note.pressure + 2 * note.slide + note.gate];
            } }
        });"#,
    )
    .unwrap();
    let mut instance = load(&bytes).prepare(RATE, BLOCK).unwrap();
    let event = |frame_offset, kind| MidiEvent {
        frame_offset,
        kind,
        ..midi(true, 0, 69, 127, 1)
    };
    let expression = |offset, note_id, dimension, value| {
        event(
            offset,
            Expression {
                note_id,
                pitch: 69,
                dimension,
                value,
            },
        )
    };
    let events = [
        event(
            0,
            ControlChange {
                controller: 74,
                value: 127,
            },
        ),
        midi(true, 1, 69, 127, 1),
        midi(true, 2, 81, 127, 2),
        expression(3, 1, Pitch, 12.0),
        expression(3, 1, Pressure, 0.5),
        expression(3, 1, Timbre, 0.25),
        event(
            4,
            PolyPressure {
                pitch: 81,
                value: 127,
            },
        ),
        midi(true, 5, 69, 127, 3),
        expression(6, 1, Pitch, -12.0),
        midi(false, 6, 69, 0, 1),
        midi(false, 7, 69, 0, 3),
    ];
    let mut output = [[0.0; 2]; 8];
    realtime(|| instance.process_instrument(&mut output, &events, context(0))).unwrap();
    assert_eq!(
        output,
        [
            [0.0, 0.0],
            [1.0, 3.0],
            [3.0, 6.0],
            [4.0, 5.0],
            [4.0, 6.0],
            [3.0, 7.0],
            [3.0, 7.0],
            [3.0, 6.0],
        ]
    );
}

#[test]
fn custom_instrument_reads_continuous_controls_between_midi_steps() {
    let bytes = compile(
        r#"export default device({
            kind: "instrument", voices: 1,
            voice: { process() { return [note.hz / 440, note.pressure + 2 * note.slide]; } }
        });"#,
    )
    .unwrap();
    let render = |kind| {
        let mut instance = load(&bytes).prepare(RATE, BLOCK).unwrap();
        let events = [
            midi(true, 0, 69, 127, 1),
            MidiEvent {
                kind,
                ..midi(true, 0, 69, 127, 1)
            },
        ];
        let mut output = [[0.0; 2]; 1];
        realtime(|| instance.process_instrument(&mut output, &events, context(0))).unwrap();
        output[0]
    };
    for kind in [
        MidiEventKind::PitchBend { value: 12_289 },
        MidiEventKind::ChannelPressure { value: 41 },
        MidiEventKind::ControlChange {
            controller: 74,
            value: 93,
        },
    ] {
        assert_eq!(render(kind), render(kind.with_normalized_controller()));
    }
    let bent = render(MidiEventKind::controller(128, 0.500_02));
    assert!((bent[0] - 2_f32.powf(2.0 * 0.500_02 / 12.0)).abs() < 1e-6);
    assert_ne!(bent, render(MidiEventKind::controller(128, 0.5)));
    assert_eq!(render(MidiEventKind::controller(129, 0.503))[1], 0.503);
    assert_eq!(render(MidiEventKind::controller(74, 0.251))[1], 0.502);
}

#[test]
fn midi_preserves_routes_schedules_release_and_cancels_on_revoke() {
    let bytes = event_program();
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    let mut dsp = Program::load(&bytes, Some(approval.clone()))
        .unwrap()
        .prepare(RATE, BLOCK)
        .unwrap();
    let mut emitted = Vec::with_capacity(8);
    for frame in [0, 128, 256, 384] {
        let input = match frame {
            0 => Some(midi(true, 11, 60, 96, 33)),
            256 => Some(midi(false, 11, 60, 0, 33)),
            _ => None,
        };
        realtime(|| {
            dsp.process_midi(BLOCK, input.as_slice(), context(frame), |event| {
                emitted.push((frame + event.frame_offset as usize, event));
            })
        })
        .unwrap();
    }
    assert_eq!(
        emitted,
        [
            (151, midi(true, 23, 67, 96, 33)),
            (407, midi(false, 23, 67, 0, 33))
        ]
    );
    if let Some(directory) = std::env::var_os("NDMS_CUSTOM_NATIVE_DIR") {
        let native = std::fs::read_to_string(Path::new(&directory).join("midi.events")).unwrap();
        assert_eq!(native, "151 1 67 96\n407 0 67 0\n");
    }
    emitted.clear();
    dsp.process_midi(BLOCK, &[midi(true, 11, 60, 99, 34)], context(512), |_| {})
        .unwrap();
    dsp.process_midi(BLOCK, &[], context(640), |_| {}).unwrap();
    approval.revoke();
    assert_eq!(
        realtime(|| dsp.process_midi(BLOCK, &[], context(768), |event| emitted.push((768, event)))),
        Err(Error::Unapproved)
    );
    assert_eq!(emitted, [(768, midi(false, 0, 67, 0, 34))]);
}

#[test]
fn f2356_discarding_an_uncommitted_fade_allows_a_retry_but_never_cancels_retirement() {
    let bytes = include_bytes!("fixtures/gain.ncdp");
    let token = Approval::for_reviewed_digest(ProgramDigest::of(bytes));
    let program = Program::load(bytes, Some(token.clone())).unwrap();
    let mut first = program.prepare(RATE, BLOCK).unwrap();
    let mut retry = program.prepare(RATE, BLOCK).unwrap();
    assert!(first.begin_output_fade());
    assert!(!retry.begin_output_fade());
    drop(first);
    assert!(retry.begin_output_fade());
    assert!(token.retire_for_fade());
    drop(retry);
    assert!(matches!(
        program.prepare(RATE, BLOCK),
        Err(Error::Unapproved)
    ));
}

#[test]
fn f2356_only_one_outgoing_instance_can_finish_a_bounded_approved_fade() {
    let bytes = include_bytes!("fixtures/gain.ncdp");
    for revoke_during_fade in [false, true] {
        let token = Approval::for_reviewed_digest(ProgramDigest::of(bytes));
        let program = Program::load(bytes, Some(token.clone())).unwrap();
        let mut outgoing = program.prepare(RATE, BLOCK).unwrap();
        let mut other = program.prepare(RATE, BLOCK).unwrap();
        assert!(realtime(|| outgoing.begin_output_fade()));
        assert!(!other.begin_output_fade());
        assert!(token.retire_for_fade());
        assert!(!token.retire_for_fade());
        assert!(matches!(
            program.prepare(RATE, BLOCK),
            Err(Error::Unapproved)
        ));
        assert!(matches!(
            Program::load(bytes, Some(token.clone())),
            Err(Error::Unapproved)
        ));
        let mut block = [[0.1; 2]; BLOCK];
        assert_eq!(
            other.process_audio(&mut block, None, context(0)),
            Err(Error::Unapproved)
        );
        realtime(|| outgoing.process_audio(&mut block, None, context(0))).unwrap();
        if revoke_during_fade {
            token.revoke();
        } else {
            for start in [128, 256, 384] {
                let n = BLOCK.min(480 - start);
                realtime(|| outgoing.process_audio(&mut block[..n], None, context(start))).unwrap();
            }
        }
        outgoing.reset();
        assert!(!outgoing.begin_output_fade());
        assert!(!token.retire_for_fade());
        let original = block;
        assert_eq!(
            realtime(|| outgoing.process_audio(&mut block[..1], None, context(480))),
            Err(Error::Unapproved)
        );
        assert_eq!(block, original);
    }
}

#[test]
fn exact_approval_state_and_asset_bounds() {
    let original = include_bytes!("fixtures/gain.ncdp");
    let digest = ProgramDigest::of(original);
    let approval = Approval::for_reviewed_digest(digest);
    assert!(matches!(
        Program::load(original, None),
        Err(Error::Unapproved)
    ));
    let mut changed = original.to_vec();
    *changed.last_mut().unwrap() ^= 1;
    assert!(matches!(
        Program::load(&changed, Some(approval.clone())),
        Err(Error::Unapproved)
    ));
    let program = Program::load(original, Some(approval.clone())).unwrap();
    let mut dsp = program.prepare(RATE, BLOCK).unwrap();
    let slot = program.parameters()[0].slot;
    dsp.set_parameter(slot, 0.72).unwrap();
    let state = dsp.saved_state();
    let encoded = state.to_bytes();
    assert_eq!(state, SavedState::from_bytes(&encoded).unwrap());
    dsp.set_parameter(slot, 0.0).unwrap();
    dsp.restore_state(&state).unwrap();
    assert_eq!(dsp.saved_state(), state);
    let mut automated = [[0.25, -0.5]; BLOCK];
    realtime(|| dsp.process_audio(&mut automated, None, context(0))).unwrap();
    assert!(automated[0][0] > 0.25 && automated[0][0] < automated[BLOCK - 1][0]);
    assert!(automated[BLOCK - 1][1] < -0.5);
    let mut other = encoded.clone();
    other[6] ^= 1;
    assert_eq!(
        dsp.restore_state(&SavedState::from_bytes(&other).unwrap()),
        Err(Error::DifferentSource)
    );
    let mut frame = [[0.2, -0.6]];
    approval.revoke();
    assert_eq!(
        realtime(|| dsp.process_audio(&mut frame, None, context(0))),
        Err(Error::Unapproved)
    );
    assert_eq!(frame, [[0.2, -0.6]]);

    let mut instrument = load(&voice_program()).prepare(RATE, BLOCK).unwrap();
    let mut state = instrument.saved_state().to_bytes();
    state[44] = 1;
    let state = SavedState::from_bytes(&state).unwrap();
    instrument.restore_state(&state).unwrap();
    assert_eq!(instrument.saved_state(), state);
    realtime(|| instrument.process_instrument(&mut frame, &[], context(0))).unwrap();
    assert_eq!(frame, [[0.0; 2]]);
    assert_eq!(instrument.saved_state(), state);
    assert!(instrument.set_sample(0, RATE, 2, &[0.0, 0.2]).is_err());
    instrument
        .set_verified_sample(
            0,
            RATE,
            2,
            &[0.0, 0.2],
            state.sample_fingerprints().unwrap()[0],
        )
        .unwrap();
    assert!(instrument.set_sample(8, RATE, 3, &[0.0]).is_err());
    assert!(instrument.set_sample(1, RATE, 1, &[f32::NAN]).is_err());
    assert!(matches!(
        instrument.set_sample(1, RATE, 1, &vec![0.0; RATE as usize * 31]),
        Err(Error::Limit(_))
    ));
}

#[test]
fn f2392_missing_slot_keeps_its_fingerprint_and_only_silences_its_own_reads() {
    let bytes = compile(
        "const a = sample(); const b = sample();
        export default device({kind:'instrument', voice:{process(){
            return [a.play(1,1), b.play(1,1) + b.read(0) + b.length + b.rate / sr];
        }}});",
    )
    .unwrap();
    let program = load(&bytes);
    let mut dsp = program.prepare(RATE, BLOCK).unwrap();
    let mut wanted = [[0; 32]; 8];
    wanted[0] = [1; 32];
    wanted[1] = [2; 32];
    let state =
        SavedState::from_parts(*program.source_fingerprint(), vec![], Some(wanted)).unwrap();
    dsp.set_verified_sample(0, RATE, 1, &[0.25, 0.5, -0.25, -0.5], wanted[0])
        .unwrap();
    dsp.set_verified_sample(1, RATE, 1, &[0.75; 2], [3; 32])
        .unwrap();
    dsp.restore_state(&state).unwrap();
    let mut output = [[0.0; 2]; 2];
    realtime(|| dsp.process_instrument(&mut output, &[midi(true, 0, 60, 127, 1)], context(0)))
        .unwrap();
    assert_eq!(output, [[0.25, 0.0], [0.5, 0.0]]);
    assert_eq!(dsp.active_voices(), 1);
    assert_eq!(dsp.saved_state().to_bytes(), state.to_bytes());
    assert!(
        dsp.set_verified_sample_arc(1, RATE, 1, Arc::from([0.75; 2]), [3; 32])
            .is_err()
    );
    dsp.set_verified_sample_arc(1, RATE, 1, Arc::from([0.125, 0.25]), wanted[1])
        .unwrap();
    realtime(|| dsp.process_instrument(&mut output, &[], context(2))).unwrap();
    assert_eq!(output, [[-0.25, 3.25], [-0.5, 3.375]]);
    assert_eq!(dsp.saved_state(), state);
}

#[test]
fn verified_pcm_validates_before_replacing_stereo_data() {
    let bytes = compile(
        r#"
        const wave = sample();
        export default device({
            kind: "instrument",
            voice: {
                process() {
                    return [wave.read(1.5, 0), wave.read(wave.length - 1, 1)];
                },
            },
        });
        "#,
    )
    .unwrap();
    let program = load(&bytes);
    let mut instrument = program.prepare(RATE, BLOCK).unwrap();
    let mut wanted = [[0; 32]; 8];
    let fingerprint = [1; 32];
    wanted[0] = fingerprint;
    let state =
        SavedState::from_parts(*program.source_fingerprint(), vec![], Some(wanted)).unwrap();
    instrument.restore_state(&state).unwrap();

    let stereo = Arc::from([0.0, 0.0, 0.25, -0.25, 0.75, -0.75].as_slice());
    instrument
        .set_verified_sample_arc(0, RATE, 2, Arc::clone(&stereo), fingerprint)
        .unwrap();
    for (rate, channels, data, digest, error) in [
        (
            7_999,
            2,
            Arc::clone(&stereo),
            fingerprint,
            Error::Format("sample layout"),
        ),
        (
            RATE,
            2,
            Arc::from([0.0].as_slice()),
            fingerprint,
            Error::Format("sample layout"),
        ),
        (
            RATE,
            2,
            Arc::from([0.0, f32::NAN].as_slice()),
            fingerprint,
            Error::Format("non-finite sample"),
        ),
        (
            RATE,
            2,
            Arc::clone(&stereo),
            [2; 32],
            Error::Format("sample fingerprint does not match saved slot"),
        ),
        (
            RATE,
            2,
            Arc::from([]),
            fingerprint,
            Error::Format("missing verified sample"),
        ),
    ] {
        assert_eq!(
            instrument.set_verified_sample_arc(0, rate, channels, data, digest),
            Err(error)
        );
    }
    assert_eq!(instrument.saved_state(), state);
    let events = [MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 1.0,
        },
    }];
    let mut output = [[0.0; 2]];
    realtime(|| instrument.process_instrument(&mut output, &events, context(0))).unwrap();
    assert_eq!(output, [[0.5, -0.75]]);
    assert_eq!(Arc::strong_count(&stereo), 2);
}

#[test]
fn verified_pcm_duration_and_budget_apply_across_slots() {
    let program = load(&voice_program());
    let mut instrument = program.prepare(RATE, BLOCK).unwrap();
    let fingerprint = [1; 32];
    let state = SavedState::from_parts(
        *program.source_fingerprint(),
        vec![],
        Some([fingerprint; 8]),
    )
    .unwrap();
    instrument.restore_state(&state).unwrap();

    let pcm = Arc::<[f32]>::from(vec![0.0; 8_001 * MAX_SAMPLE_SECONDS]);
    assert_eq!(
        instrument.set_verified_sample_arc(0, 8_000, 1, Arc::clone(&pcm), fingerprint),
        Err(Error::Limit("sample duration"))
    );
    for slot in 0..6 {
        instrument
            .set_verified_sample_arc(slot, 8_001, 1, Arc::clone(&pcm), fingerprint)
            .unwrap();
    }
    assert_eq!(
        instrument.set_verified_sample_arc(6, 8_001, 1, Arc::clone(&pcm), fingerprint),
        Err(Error::Limit("sample byte limit"))
    );
    instrument
        .set_verified_sample_arc(5, 8_001, 1, Arc::clone(&pcm), fingerprint)
        .unwrap();
    assert_eq!(
        instrument.set_verified_sample(6, RATE, 1, &[0.0], fingerprint),
        Err(Error::Limit("sample byte limit"))
    );
    assert_eq!(
        instrument.set_verified_sample(6, 8_001, 1, &pcm, fingerprint),
        Err(Error::Limit("sample duration"))
    );
    let remaining = MAX_SAMPLE_PCM_BYTES / size_of::<f32>() - 6 * pcm.len();
    let shorter = Arc::<[f32]>::from(vec![0.0; remaining / 2]);
    for slot in 6..8 {
        instrument
            .set_verified_sample_arc(slot, 8_001, 1, Arc::clone(&shorter), fingerprint)
            .unwrap();
    }
    assert_eq!(
        instrument.set_verified_sample_arc(7, 8_001, 1, Arc::clone(&pcm), fingerprint),
        Err(Error::Limit("sample byte limit"))
    );
    assert_eq!(Arc::strong_count(&shorter), 3);
    assert_eq!(Arc::strong_count(&pcm), 7);
}

#[test]
fn rejects_corrupt_bytecode_and_excessive_entry_cost_without_panicking() {
    use ndms_custom::validate_bytes;
    let original = include_bytes!("fixtures/gain.ncdp");
    for end in 0..original.len() {
        assert!(
            validate_bytes(&original[..end]).is_err(),
            "accepted truncation at {end}"
        );
    }
    for (tag, offset, value) in [
        (b"CODE", 0, u32::MAX),
        (b"CNST", 0, u32::MAX),
        (b"STAT", 0, u32::MAX),
    ] {
        let mut corrupt = original.to_vec();
        body(&mut corrupt, tag)[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(validate_bytes(&corrupt).is_err());
    }
    assert_eq!(
        validate_bytes(&vec![0; (2 << 20) + 1]),
        Err(Error::Limit("program bytes"))
    );
    let invalid = [
        vec![opcode(59, 0, 0, 0, 0)],
        vec![opcode(2, 1, 0, 0, 0)],
        vec![opcode(42, 0, 0, 0, 0)],
        vec![
            opcode(42, 0, 0, 0, 2),
            opcode(44, 0, 0, 0, 0x1_0001),
            opcode(0, 0, 0, 0, 0),
        ],
        vec![opcode(44, 0, 0, 0, 0x1_0101), opcode(0, 0, 0, 0, 0)],
        vec![
            opcode(44, 0, 0, 0, 0x2_0100),
            opcode(44, 0, 0, 0, 0x1_0100),
            opcode(1, 0, 0, 0, 0),
        ],
        vec![opcode(46, 0, 0, 0, 0)],
    ];
    for code in invalid {
        assert!(validate_bytes(&program(Kind::Audio, 0, 2, 1, &[1.0], &code)).is_err());
    }

    let exploding = load(&program(
        Kind::Audio,
        0,
        2,
        1,
        &[1e300],
        &[opcode(2, 0, 0, 0, 0), opcode(8, 0, 0, 0, 0)],
    ));
    let mut dsp = exploding.prepare(RATE, BLOCK).unwrap();
    let mut buffer = [[1.0, -1.0]; BLOCK];
    assert_eq!(
        realtime(|| dsp.process_audio(&mut buffer, None, context(0))),
        Err(Error::Fault("non-finite DSP output"))
    );
    assert_eq!(buffer, [[1.0, -1.0]; BLOCK]);
    assert!(dsp.is_faulted());

    let mut excessive_midi = load(&event_program()).prepare(RATE, BLOCK).unwrap();
    let excessive = vec![midi(true, 0, 60, 96, 1); 2049];
    assert_eq!(
        realtime(|| excessive_midi
            .process_midi(BLOCK, &excessive, context(0), |_| panic!("unexpected MIDI"))),
        Err(Error::Limit("events per block"))
    );
}

#[test]
fn approved_audio_fades_from_dry_over_ten_milliseconds_without_heap_activity() {
    let bytes = ndms_custom::compiler::compile(
        "export default device({ process(l, r) { return [2 * l, 0.5 * r]; } });",
    )
    .unwrap();
    let approval = Approval::for_reviewed_digest(ProgramDigest::of(&bytes));
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let input = [0.25, -0.5];
    for (rate, fade_frames) in [(44_100, 441), (48_000, 480)] {
        let mut runtime = program.prepare(rate, BLOCK).unwrap();
        runtime.fade_in_after_approval();
        for start in (0..fade_frames + BLOCK).step_by(BLOCK) {
            let mut frames = [input; BLOCK];
            realtime(|| runtime.process_audio(&mut frames, None, context(start))).unwrap();
            for (offset, [left, right]) in frames.into_iter().enumerate() {
                let mix = (start + offset).min(fade_frames) as f32 / fade_frames as f32;
                assert!((left - (0.25 + mix * 0.25)).abs() < 1e-7);
                assert!((right - (-0.5 + mix * 0.25)).abs() < 1e-7);
            }
        }
    }

    let mut fading = program.prepare(RATE, BLOCK).unwrap();
    fading.fade_in_after_approval();
    let mut frames = [input; BLOCK];
    realtime(|| fading.process_audio(&mut frames, None, context(0))).unwrap();
    assert_ne!(frames[BLOCK - 1], input);
    approval.revoke();
    frames.fill(input);
    assert_eq!(
        realtime(|| fading.process_audio(&mut frames, None, context(BLOCK))),
        Err(Error::Unapproved)
    );
    assert_eq!(frames, [input; BLOCK]);
}

#[test]
fn newly_approved_audio_fault_preserves_the_entire_dry_block() {
    let program = load(
        &ndms_custom::compiler::compile(
            "export default device({ process(l, r) {
                if (l > 2) { return [l * 1e38, r]; }
                return [l * 2, r];
            } });",
        )
        .unwrap(),
    );
    let mut runtime = program.prepare(RATE, BLOCK).unwrap();
    runtime.fade_in_after_approval();
    let mut input = [[0.25, -0.25]; BLOCK];
    input[32][0] = 4.0;
    let mut frames = input;
    assert_eq!(
        realtime(|| runtime.process_audio(&mut frames, None, context(0))),
        Err(Error::Fault("non-finite DSP output"))
    );
    assert_eq!(frames, input);
    frames.fill([0.25, -0.25]);
    assert_eq!(
        realtime(|| runtime.process_audio(&mut frames, None, context(BLOCK))),
        Err(Error::Fault("instance stopped after a fault"))
    );
    assert_eq!(frames, [[0.25, -0.25]; BLOCK]);
}

/// The notes that a device started in one block and the ones that it ended.
fn notes_of(
    dsp: &mut ndms_custom::Instance,
    frame: usize,
    input: &[MidiEvent],
    emitted: &mut Vec<MidiEvent>,
) -> [usize; 2] {
    emitted.clear();
    realtime(|| dsp.process_midi(BLOCK, input, context(frame), |event| emitted.push(event)))
        .unwrap();
    assert!(!dsp.is_faulted());
    assert!(emitted.is_sorted_by_key(|event| event.frame_offset));
    let on = |event: &&MidiEvent| matches!(event.kind, MidiEventKind::NoteOn { .. });
    let started = emitted.iter().filter(on).count();
    [started, emitted.len() - started]
}

/// Only the notes that do not fit are dropped, and every note that plays is released
/// (CustomMidiEffectDsp.cpp:47-72, 193-225).
#[test]
fn f2372_notes_over_a_limit_are_dropped_and_the_device_keeps_playing() {
    let program = |body: &str| {
        let source =
            format!("export default device({{ kind: \"midi\", onNote(n) {{ {body} }} }});");
        load(&compile(&source).unwrap())
            .prepare(RATE, BLOCK)
            .unwrap()
    };
    let mut emitted = Vec::with_capacity(1024);
    let chord = |on, keys: u8| (0..keys).map(move |key| midi(on, 3, key, 96, u64::from(key)));

    let mut dsp = program("for (let i = 0; i < 17; i++) send(n);");
    let press = [midi(true, 5, 61, 96, 1)];
    assert_eq!(notes_of(&mut dsp, 0, &press, &mut emitted), [16, 0]);
    let release = [midi(false, 9, 61, 0, 1)];
    assert_eq!(notes_of(&mut dsp, 128, &release, &mut emitted), [0, 16]);
    assert_eq!(notes_of(&mut dsp, 256, &press, &mut emitted), [16, 0]);

    let mut dsp = program(
        "const large = Math.exp(n.pitch * 10);
         const bad = large * large;
         send({ ...n, pitch: bad });
         send({ ...n, velocity: bad });
         send({ ...n, at: bad });
         send({ ...n, pitch: n.pitch + 1 });",
    );
    assert_eq!(notes_of(&mut dsp, 0, &press, &mut emitted), [1, 0]);
    assert_eq!(emitted, [midi(true, 5, 62, 96, 1)]);
    assert_eq!(notes_of(&mut dsp, 128, &release, &mut emitted), [0, 1]);

    // 512 notes can sound at once.
    let mut dsp = program("for (let i = 0; i < 16; i++) send(n);");
    let press: Vec<_> = chord(true, 40).collect();
    let release: Vec<_> = chord(false, 40).collect();
    assert_eq!(notes_of(&mut dsp, 0, &press, &mut emitted), [512, 0]);
    assert_eq!(notes_of(&mut dsp, 128, &release, &mut emitted), [0, 512]);
    assert_eq!(notes_of(&mut dsp, 256, &press[..1], &mut emitted), [16, 0]);

    // 512 notes can wait for a later block. A release without room there takes back the
    // waiting note instead, so that none hangs.
    let mut dsp = program("for (let i = 0; i < 16; i++) send({ ...n, at: n.at + 1000 });");
    assert_eq!(notes_of(&mut dsp, 0, &press, &mut emitted), [0, 0]);
    assert_eq!(notes_of(&mut dsp, 128, &release, &mut emitted), [0, 0]);
    let mut played = [0, 0];
    for block in 2..16 {
        let [started, ended] = notes_of(&mut dsp, block * BLOCK, &[], &mut emitted);
        played = [played[0] + started, played[1] + ended];
    }
    assert_eq!(played, [256, 256]);
    realtime(|| dsp.stop_midi(|_| panic!("a note was left sounding"))).unwrap();
}

/// A waiting queue that is full ends a sounding note now instead of later.
#[test]
fn f2372_a_full_queue_still_ends_a_sounding_note() {
    let bytes = compile(
        r#"
        export default device({
            kind: "midi",
            onNote(n) {
                if (n.pitch == 60) {
                    send(n);
                } else {
                    for (let i = 0; i < 16; i++) send({ ...n, at: n.at + 1000 });
                }
            },
            onNoteOff(n) { send({ ...n, at: n.at + 1000 }); }
        });
        "#,
    )
    .unwrap();
    let mut dsp = load(&bytes).prepare(RATE, BLOCK).unwrap();
    let mut emitted = Vec::with_capacity(1024);
    let mut press = vec![midi(true, 0, 60, 96, 100)];
    press.extend((0..40).map(|key| midi(true, 3, key, 96, u64::from(key))));
    assert_eq!(notes_of(&mut dsp, 0, &press, &mut emitted), [1, 0]);
    let release = [midi(false, 9, 60, 0, 100)];
    assert_eq!(notes_of(&mut dsp, 128, &release, &mut emitted), [0, 1]);
    assert_eq!(emitted, [midi(false, 127, 60, 0, 100)]);
}

#[test]
fn f2372_midi_fault_recovery_keeps_sample_offsets_and_needs_no_heap() {
    let mut dsp = load(&overrunning_midi()).prepare(RATE, BLOCK).unwrap();
    let mut emitted = Vec::with_capacity(2);
    let mut process = |dsp: &mut ndms_custom::Instance, frame, input: &[MidiEvent]| {
        emitted.clear();
        let result = realtime(|| {
            dsp.process_midi(BLOCK, input, context(frame), |event| emitted.push(event))
        });
        (result, [emitted.first().copied(), emitted.get(1).copied()])
    };

    assert_eq!(
        process(&mut dsp, 0, &[midi(true, 11, 60, 96, 1)]),
        (Ok(()), [Some(midi(true, 11, 67, 96, 1)), None])
    );
    assert_eq!(
        process(&mut dsp, 128, &[midi(true, 7, 61, 96, 99); 5]),
        (
            Err(Error::Limit("runtime instruction budget")),
            [Some(midi(false, 0, 67, 0, 1)), None]
        )
    );
    assert_eq!(
        process(
            &mut dsp,
            256,
            &[midi(true, 19, 60, 96, 2), midi(false, 27, 60, 0, 1)]
        ),
        (
            Err(Error::Fault("instance stopped after a fault")),
            [Some(midi(true, 19, 60, 96, 2)), None]
        )
    );
    realtime(|| dsp.reset());
    assert_eq!(
        process(
            &mut dsp,
            384,
            &[midi(false, 31, 60, 0, 2), midi(true, 33, 60, 96, 3)]
        ),
        (
            Ok(()),
            [
                Some(midi(false, 0, 60, 0, 2)),
                Some(midi(true, 33, 67, 96, 3))
            ]
        )
    );
}

#[test]
fn f2372_all_notes_off_preserves_other_channels_while_faulted() {
    let mut dsp = load(&overrunning_midi()).prepare(RATE, BLOCK).unwrap();
    let targeted = midi(true, 11, 60, 96, 1);
    let untouched = MidiEvent {
        frame_offset: 17,
        channel: 9,
        ..targeted
    };
    let panic = MidiEvent {
        frame_offset: 21,
        kind: MidiEventKind::AllNotesOff,
        ..targeted
    };
    let targeted_off = midi(false, 27, 60, 43, 1);
    let untouched_off = MidiEvent {
        channel: untouched.channel,
        ..midi(false, 31, 60, 73, 1)
    };

    assert_eq!(
        realtime(|| dsp.process_midi(BLOCK, &[targeted; 5], context(0), |_| {
            panic!("faulting block emitted MIDI")
        })),
        Err(Error::Limit("runtime instruction budget"))
    );

    let mut emitted = Vec::with_capacity(3);
    for (frame, input, expected) in [
        (
            BLOCK,
            [targeted, untouched].as_slice(),
            [targeted, untouched].as_slice(),
        ),
        (2 * BLOCK, [panic].as_slice(), [panic].as_slice()),
        (
            3 * BLOCK,
            [targeted_off, untouched_off].as_slice(),
            [untouched_off].as_slice(),
        ),
    ] {
        emitted.clear();
        assert_eq!(
            realtime(|| dsp.process_midi(BLOCK, input, context(frame), |event| emitted.push(event))),
            Err(Error::Fault("instance stopped after a fault"))
        );
        assert_eq!(emitted, expected);
    }
}

#[test]
fn f2372_all_notes_off_preserves_other_channels_and_their_delayed_notes() {
    let bytes = compile(
        r#"
        export default device({
            kind: "midi",
            onNote(n) {
                send({ ...n, pitch: n.pitch + 7 });
                send({ ...n, pitch: n.pitch + 12, at: n.at + 140 });
            }
        });
        "#,
    )
    .unwrap();
    let mut dsp = load(&bytes).prepare(RATE, BLOCK).unwrap();
    let note = |on, offset, pitch, channel| MidiEvent {
        channel,
        ..midi(on, offset, pitch, 96, 1)
    };
    let panic = MidiEvent {
        frame_offset: 19,
        kind: MidiEventKind::AllNotesOff,
        ..note(true, 11, 60, 8)
    };
    let mut emitted = Vec::with_capacity(4);
    for (frame, input, expected) in [
        (
            0,
            [note(true, 11, 60, 8), note(true, 11, 60, 9)].as_slice(),
            [note(true, 11, 67, 8), note(true, 11, 67, 9)].as_slice(),
        ),
        (
            BLOCK,
            [panic].as_slice(),
            [panic, note(true, 23, 72, 9)].as_slice(),
        ),
        (
            2 * BLOCK,
            [note(false, 19, 60, 8), note(false, 21, 60, 9)].as_slice(),
            [note(false, 21, 67, 9)].as_slice(),
        ),
        (
            3 * BLOCK,
            [].as_slice(),
            [note(false, 33, 72, 9)].as_slice(),
        ),
    ] {
        emitted.clear();
        realtime(|| dsp.process_midi(BLOCK, input, context(frame), |event| emitted.push(event)))
            .unwrap();
        assert_eq!(emitted, expected);
    }
}

#[test]
fn f2372_track_panic_passes_one_event_at_capacity_without_heap() {
    let bytes = compile("export default device({ kind: \"midi\", onNote(n) { send(n); } });");
    let program = load(&bytes.unwrap());
    let overrunning = load(&overrunning_midi());
    let input = std::array::from_fn::<_, 512, _>(|index| midi(true, 11, 60, 96, index as u64));
    let panic = MidiEvent {
        channel: 9,
        frame_offset: 25,
        kind: MidiEventKind::AllNotesOff,
        ..input[0]
    };
    let mut emitted = Vec::with_capacity(input.len() + 1);
    for faulted in [false, true] {
        let upstream = if faulted { &overrunning } else { &program };
        let mut upstream = upstream.prepare(RATE, BLOCK).unwrap();
        let mut downstream = program.prepare(RATE, BLOCK).unwrap();
        let expected = if faulted {
            assert_eq!(
                realtime(|| upstream.process_midi(
                    BLOCK,
                    &[midi(true, 11, 61, 96, 0); 5],
                    context(0),
                    |_| panic!("faulting block emitted MIDI"),
                )),
                Err(Error::Limit("runtime instruction budget"))
            );
            Err(Error::Fault("instance stopped after a fault"))
        } else {
            Ok(())
        };
        emitted.clear();
        assert_eq!(
            realtime(|| upstream.process_midi_with_track_panic(
                BLOCK,
                &input,
                context(BLOCK),
                true,
                |event| emitted.push(event),
            )),
            expected
        );
        assert_eq!(emitted, input);
        realtime(|| {
            downstream.process_midi_with_track_panic(BLOCK, &emitted, context(BLOCK), true, |_| {})
        })
        .unwrap();

        emitted.clear();
        assert_eq!(
            realtime(|| upstream.process_midi_with_track_panic(
                BLOCK,
                &[panic],
                context(2 * BLOCK),
                true,
                |event| emitted.push(event),
            )),
            expected
        );
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0], panic);
        realtime(|| {
            downstream.process_midi_with_track_panic(
                BLOCK,
                &emitted,
                context(2 * BLOCK),
                true,
                |_| {},
            )
        })
        .unwrap();
        for runtime in [&mut upstream, &mut downstream] {
            realtime(|| runtime.stop_midi(|_| panic!("a track panic left a note sounding")))
                .unwrap();
        }
    }
}

#[test]
fn f2372_explicit_pitch_release_and_copied_release_have_distinct_ownership() {
    let bytes = compile(
        r#"
        export default device({
            kind: "midi",
            onNote(n) {
                if (n.pitch == 60) send(n);
                if (n.pitch == 61) {
                    const end = noteOff(60, n.at + 9);
                    send({ ...end, velocity: 0 });
                }
            },
            onNoteOff(n) {
                const ended = { ...n, pitch: 60 };
                send(ended);
            }
        });
        "#,
    )
    .unwrap();
    let mut dsp = load(&bytes).prepare(RATE, BLOCK).unwrap();
    let mut emitted = Vec::with_capacity(2);

    for (frame, input, expected) in [
        (
            0,
            [midi(true, 11, 60, 96, 1), midi(false, 17, 62, 0, 0)],
            [Some(midi(true, 11, 60, 96, 1)), None],
        ),
        (
            128,
            [midi(true, 17, 61, 96, 2), midi(false, 27, 62, 0, 3)],
            [Some(midi(false, 26, 60, 0, 1)), None],
        ),
        (
            256,
            [midi(true, 19, 60, 96, 0), midi(false, 31, 60, 0, 0)],
            [
                Some(midi(true, 19, 60, 96, 0)),
                Some(midi(false, 31, 60, 0, 0)),
            ],
        ),
    ] {
        emitted.clear();
        realtime(|| dsp.process_midi(BLOCK, &input, context(frame), |event| emitted.push(event)))
            .unwrap();
        assert!(
            emitted.iter().copied().eq(expected.into_iter().flatten()),
            "{emitted:?}"
        );
    }
}

#[test]
fn f2392_expression_on_the_press_frame_reaches_the_retriggered_sample_voice() {
    let bytes = compile(
        r#"
        const empty = sample();
        const wave = sample();
        export default device({kind:"instrument", voices:2, voice:{
            noteOn(){first=wave.read(0)+empty.length;},
            noteOff(){first=0;},
            process(){
                const [l,r]=wave.play(note.hz/440,1);
                return [l*note.gate*note.pressure, first*note.slide+r*note.gate];
            }
        }});
    "#,
    )
    .unwrap();
    let mut instrument = load(&bytes).prepare(RATE, BLOCK).unwrap();
    instrument
        .set_sample(1, RATE / 2, 2, &[0.25, -0.25, 0.5, -0.5, 0.75, -0.75])
        .unwrap();
    let event = |offset, kind| MidiEvent {
        kind,
        ..midi(true, offset, 69, 127, 1)
    };
    let pressure = |offset| {
        event(
            offset,
            MidiEventKind::PolyPressure {
                pitch: 69,
                value: 127,
            },
        )
    };
    let expression = |offset, note_id, dimension, value| {
        event(
            offset,
            MidiEventKind::Expression {
                pitch: 69,
                note_id,
                dimension,
                value,
            },
        )
    };
    let mut frames = [[0.; 2]; 9];
    let input = [
        pressure(1),
        expression(1, 1, ExpressionDimension::Timbre, 0.5),
        midi(true, 1, 69, 127, 1),
        expression(3, 1, ExpressionDimension::Pitch, 12.),
        expression(6, 2, ExpressionDimension::Timbre, 1.),
        pressure(6),
        midi(true, 6, 69, 127, 2),
        midi(false, 7, 69, 0, 1),
        midi(false, 8, 69, 0, 2),
    ];
    realtime(|| instrument.process_instrument(&mut frames, &input, context(0))).unwrap();
    assert_eq!(
        frames,
        [
            [0., 0.],
            [0.25, -0.125],
            [0.375, -0.25],
            [0.5, -0.375],
            [0.75, -0.625],
            [0.25, -0.125],
            [0.25, 0.],
            [0.375, -0.125],
            [0., 0.]
        ]
    );
}
