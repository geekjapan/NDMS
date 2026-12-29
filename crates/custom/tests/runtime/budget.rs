// SPDX-License-Identifier: AGPL-3.0-only

use super::{Error, Kind, RATE, compile, context, load, midi, opcode, program, realtime};
use ndms_custom::validate_bytes;

#[test]
fn f2356_effect_runs_both_small_and_large_loops_at_the_mix_block_size() {
    for count in [1, 200] {
        let bytes = compile(&format!(
            "export default device({{ process(l,r) {{
                let x = l;
                for (let i=0; i<{count}; i++) {{ x = tanh(x * 0.999 + 0.001); }}
                return [x, r * 0.5];
            }} }});"
        ))
        .unwrap();
        let mut dsp = load(&bytes).prepare(RATE, 256).unwrap();
        let mut block = [[0.25, -0.5]; 256];
        realtime(|| dsp.process_audio(&mut block, None, context(0))).unwrap();
        let expected = (0..count).fold(0.25_f64, |x, _| (x * 0.999 + 0.001).tanh());
        assert_eq!(block, [[expected as f32, -0.25]; 256]);
    }
}

#[test]
fn f2356_partial_chunks_preserve_sidechain_smoothing_clock_and_scope_order() {
    // Writing device state forces the reference to run one sample at a time.
    let source = "export default device({
        inputs:{sidechain:true}, params:{gain:percent(25)},
        init(){prev=0;},
        process(l,r,keyL,keyR){
            const y = lowpass(l + keyL, 3000) * smooth(gain);
            return [scope(y), r + keyR + beat];
        }
    });";
    let reference = source.replace("const y", "prev=l; const y");
    let prepare = |source| {
        let mut dsp = load(&compile(source).unwrap()).prepare(RATE, 128).unwrap();
        dsp.set_parameter(dsp.parameters()[0].slot, 0.95).unwrap();
        dsp
    };
    let mut chunked = prepare(source);
    let mut scalar = prepare(&reference);
    let mut offset = 0;
    for frames in [1, 31, 32, 33, 97] {
        let input: Vec<_> = (0..frames).map(|i| [0.5, i as f32 / 64.0]).collect();
        let key: Vec<_> = (0..frames).map(|i| [i as f32 / 256.0, -0.125]).collect();
        let mut actual = input.clone();
        let mut expected = input;
        realtime(|| chunked.process_audio(&mut actual, Some(&key), context(offset))).unwrap();
        realtime(|| scalar.process_audio(&mut expected, Some(&key), context(offset))).unwrap();
        assert_eq!(actual, expected);
        let mut taps = Vec::new();
        let cursor = chunked.visit_tap(0, offset as u64, |x| taps.push(x));
        assert_eq!(taps, expected.iter().map(|f| f[0]).collect::<Vec<_>>());
        offset += frames;
        assert_eq!(cursor, offset as u64);
    }
}

#[test]
fn f2392_polyphony_does_not_reduce_the_verified_voice_budget() {
    for voices in [1, 8, 16, 32, 64] {
        let bytes = compile(&format!(
            "export default device({{ kind:'instrument', voices:{voices}, voice:{{ process(){{
                let x = sine(note.hz);
                for(let i=0; i<24; i++) {{ x = tanh(x * 0.999 + 0.001); }}
                const y = lowpass(x,2000) * adsr(note.gate,1,10,0.5,50) * 0.01;
                return [y, -y];
            }} }} }});"
        ))
        .unwrap();
        let program = load(&bytes);
        let events: Vec<_> = (0..voices)
            .map(|i| midi(true, 0, 32 + i, 127, u64::from(i) + 1))
            .collect();
        let mut dsp = program.prepare(RATE, 256).unwrap();
        let mut block = [[0.0; 2]; 256];
        realtime(|| dsp.process_instrument(&mut block, &events, context(0))).unwrap();
        assert_eq!(dsp.active_voices(), usize::from(voices));
        assert!(block.iter().any(|f| f[0].abs() > 0.001));
        assert!(block.iter().all(|f| f[0] == -f[1]));

        let mut split = program.prepare(RATE, 4096).unwrap();
        let mut other = [[0.0; 2]; 256];
        realtime(|| split.process_instrument(&mut other[..31], &events, context(0))).unwrap();
        realtime(|| split.process_instrument(&mut other[31..], &[], context(31))).unwrap();
        assert_eq!(block, other);
    }
}

fn note_burst(voices: u8) -> Vec<ndms_midi::MidiEvent> {
    [true, false]
        .into_iter()
        .flat_map(|on| {
            (0..voices)
                .map(move |i| midi(on, if on { 0 } else { 128 }, 32 + i, 127, u64::from(i) + 1))
        })
        .collect()
}

#[test]
fn f2392_note_handlers_have_independent_call_budgets() {
    let bytes = compile(
        "export default device({kind:'instrument',voices:8,voice:{
        noteOn(){s = 0; for(let i=0;i<100;i++){for(let j=0;j<100;j++){s += 1;}}},
        noteOff(){for(let i=0;i<100;i++){for(let j=0;j<100;j++){s -= 1;}}},
        process(){return s * 0.00001;}
    }});",
    )
    .unwrap();
    let mut dsp = load(&bytes).prepare(RATE, 256).unwrap();
    let events = note_burst(8);
    let mut block = [[0.0; 2]; 256];
    realtime(|| dsp.process_instrument(&mut block, &events, context(0))).unwrap();
    assert_eq!(block[..128], [[0.8; 2]; 128]);
    assert_eq!(block[128..], [[0.0; 2]; 128]);
}

#[test]
fn f2356_f2392_init_block_and_note_handlers_accept_exactly_65536_cost_units() {
    let process = [
        opcode(2, 0, 0, 0, 0),
        opcode(8, 0, 0, 0, 0),
        opcode(8, 0, 0, 0, 1),
        opcode(45, 0, 0, 0, 0),
    ];
    for (kind, voices, role, handler) in [
        (Kind::Audio, 0, 2, 0),
        (Kind::Audio, 0, 2, 1),
        (Kind::Instrument, 8, 9, 7),
        (Kind::Instrument, 8, 9, 8),
    ] {
        // Load + LOOP + 256 * 255 additions + 253 additions + RET.
        let add = opcode(55, 0, 0, 0, 0);
        let mut ops = vec![opcode(2, 0, 0, 0, 0), opcode(44, 1, 0, 0, 0xff_0100)];
        ops.extend([add; 255 + 253]);
        ops.push(opcode(45, 0, 0, 0, 0));
        let make = |code: &[_]| {
            super::program_with_entries(
                kind,
                voices,
                2,
                &[0.125],
                &[(role, &process), (handler, code)],
            )
        };
        let mut dsp = load(&make(&ops)).prepare(RATE, 256).unwrap();
        let mut block = [[0.0; 2]; 256];
        if kind == Kind::Audio {
            realtime(|| dsp.process_audio(&mut block, None, context(0))).unwrap();
            assert_eq!(block, [[0.125; 2]; 256]);
        } else {
            let events = note_burst(voices);
            realtime(|| dsp.process_instrument(&mut block, &events, context(0))).unwrap();
            assert_eq!(block, [[1.0; 2]; 256]);
        }
        ops.insert(ops.len() - 1, add);
        assert_eq!(
            validate_bytes(&make(&ops)),
            Err(Error::Limit("static instruction cost"))
        );
    }
}

#[test]
fn f2356_f2392_verified_loop_cost_is_inclusive_at_4096_per_sample() {
    for (kind, voices, role) in [(Kind::Audio, 0, 2), (Kind::Instrument, 64, 9)] {
        // Load, LOOP + 255 * 16 additions, 11 additions, two stores, RET. NOP costs zero.
        let add = opcode(55, 0, 0, 0, 0);
        let mut ops = vec![opcode(2, 0, 0, 0, 0), opcode(44, 1, 0, 0, 0x10_00ff)];
        ops.extend([add; 16 + 11]);
        ops.extend([
            opcode(0, 0, 0, 0, 0),
            opcode(8, 0, 0, 0, 0),
            opcode(8, 0, 0, 0, 1),
            opcode(45, 0, 0, 0, 0),
        ]);
        let make = |code: &[_]| program(kind, voices, role, 2, &[1.0 / 4096.0], code);
        let mut dsp = load(&make(&ops)).prepare(RATE, 4096).unwrap();
        let mut block = [[0.0; 2]; 256];
        if kind == Kind::Audio {
            realtime(|| dsp.process_audio(&mut block, None, context(0))).unwrap();
        } else {
            realtime(|| {
                dsp.process_instrument(&mut block, &[midi(true, 0, 60, 127, 1)], context(0))
            })
            .unwrap();
        }
        assert_eq!(block, [[4092.0 / 4096.0; 2]; 256]);
        ops[29] = add;
        assert_eq!(
            validate_bytes(&make(&ops)),
            Err(Error::Limit("static instruction cost"))
        );
    }
}

#[test]
fn f2356_f2392_independent_frames_share_dispatch_cost_like_nota() {
    for (kind, voices, role) in [(Kind::Audio, 0, 2), (Kind::Instrument, 64, 9)] {
        // Eight groups of 32 frames fit the runtime budget. Dispatching the
        // verified NOPs separately for every frame would stop both programs.
        let ops = [
            opcode(44, 0, 0, 0, 0x3_0100),
            opcode(0, 0, 0, 0, 0),
            opcode(0, 0, 0, 0, 0),
            opcode(0, 0, 0, 0, 0),
            opcode(2, 0, 0, 0, 0),
            opcode(8, 0, 0, 0, 0),
            opcode(8, 0, 0, 0, 1),
        ];
        let mut dsp = load(&program(kind, voices, role, 1, &[0.125], &ops))
            .prepare(RATE, 256)
            .unwrap();
        let mut block = [[0.0; 2]; 256];
        if kind == Kind::Audio {
            realtime(|| dsp.process_audio(&mut block, None, context(0))).unwrap();
            assert_eq!(block, [[0.125; 2]; 256]);
        } else {
            let events: Vec<_> = (0..8)
                .map(|i| midi(true, 0, 32 + i, 127, u64::from(i) + 1))
                .collect();
            realtime(|| dsp.process_instrument(&mut block, &events, context(0))).unwrap();
            assert_eq!(block, [[1.0; 2]; 256]);
        }
    }
}

#[test]
fn f2356_f2392_repeated_nops_exhaust_the_runtime_budget_and_latch_the_fault() {
    let nop = opcode(0, 0, 0, 0, 0);
    let ops = [
        opcode(44, 0, 0, 0, 0x5_0100),
        opcode(44, 1, 0, 0, 0x4_0100),
        nop,
        nop,
        nop,
        nop,
    ];
    for (kind, voices, role) in [(Kind::Audio, 0, 2), (Kind::Instrument, 1, 9)] {
        let mut dsp = load(&program(kind, voices, role, 2, &[], &ops))
            .prepare(RATE, 256)
            .unwrap();
        let state = dsp.saved_state();
        let mut block = [[0.25, -0.5]; 256];
        let error = realtime(|| {
            if kind == Kind::Audio {
                dsp.process_audio(&mut block, None, context(0))
            } else {
                dsp.process_instrument(&mut block, &[midi(true, 0, 60, 127, 1)], context(0))
            }
        });
        assert!(matches!(
            error,
            Err(Error::Instruction { instruction: 2, .. })
        ));
        assert!(dsp.is_faulted());
        assert_eq!(dsp.active_voices(), 0);
        let fallback = if kind == Kind::Audio {
            [0.25, -0.5]
        } else {
            [0.0; 2]
        };
        assert_eq!(block, [fallback; 256]);
        realtime(|| dsp.reset());
        assert!(!dsp.is_faulted());
        assert_eq!(dsp.saved_state(), state);
    }
}
