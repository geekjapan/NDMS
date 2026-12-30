// SPDX-License-Identifier: AGPL-3.0-only

use super::{compile, sample_names};
use crate::{
    Error, Program,
    format::{self, Kind, Op, Role},
};

#[test]
fn device_name_uses_the_literal_on_the_device_object() {
    use super::device_name;

    let source = r#"
        // name: "Comment"
        export default device({
            card: { title: "Label", name: "Nested name" },
            'name': "名前",
            process(l, r) { return [l, r]; },
        });
    "#;
    assert_eq!(device_name(source).unwrap().as_deref(), Some("名前"));
    assert_eq!(
        device_name(&source.replace("'name': \"名前\",", "")).unwrap(),
        None
    );
    assert!(device_name(&source.replace("\"名前\"", "42")).is_err());
}

#[test]
fn deterministic_audio_parameters_and_stereo_output_compile_without_approval() {
    let source = r#"
        export default device({
            name: "Synthetic gain",
            params: { gain: percent(50), mode: choice(["A", "B"], "B") },
            process(left, right) {
                const level = smooth(gain);
                return [left * level, right * level];
            },
        });
    "#;
    let bytes = compile(source).unwrap();
    let image = format::parse(&bytes).unwrap();
    assert_eq!(bytes, compile(source).unwrap());
    assert!(matches!(
        Program::load(&bytes, None),
        Err(Error::Unapproved)
    ));
    assert_eq!(image.kind, Kind::Audio);
    assert_eq!(image.params[0].default, 0.5);
    assert!(image.params[0].smoothed);
    assert_eq!(image.params[1].default, 1.0);
    assert_eq!(image.params[1].choices, ["A", "B"]);
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Ldps)
    );
    assert_eq!(
        image
            .code
            .iter()
            .filter(|i| i.op == Op::Stout)
            .map(|i| i.imm)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    assert!(image.lines.iter().any(|line| line.line == 7));
}

#[test]
fn fixed_loop_inlines_helper_and_reads_a_bounded_table() {
    let bytes = compile(
        r#"
        const half = x => x * 0.5;
        const weights = table(4, i => (i + 1) / 4);
        export default device({
            process(l, r) {
                let acc = 0;
                for (let i = 0; i < 4; i++) {
                    acc += half(l) * weights[i];
                }
                return acc > 0 ? acc : -acc;
            }
        });
    "#,
    )
    .unwrap();
    let image = format::parse(&bytes).unwrap();
    assert_eq!(image.buffers[0].initial, [0.25, 0.5, 0.75, 1.0]);
    let loops: Vec<_> = image
        .code
        .iter()
        .filter(|instruction| instruction.op == Op::Loop)
        .collect();
    assert_eq!(loops.len(), 1);
    assert_eq!(loops[0].imm & 0xffff, 4);
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Mulc)
    );
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Jz)
    );
}

#[test]
fn midi_notes_and_ticks_compile_to_bounded_event_records() {
    let bytes = compile(
        r#"
        export default device({
            kind: "midi",
            onNote(n) { send({ ...n, pitch: n.pitch + 7 }); },
            onNoteOff(n) { send(n); },
            onTick(t) { if (t.to > t.from) send(noteOn(64, 0.5, 0)); }
        });
    "#,
    )
    .unwrap();
    let image = format::parse(&bytes).unwrap();
    assert_eq!(image.kind, Kind::Midi);
    for role in [Role::OnNote, Role::OnNoteOff, Role::OnTick] {
        assert!(image.entry(role).is_some());
    }
    assert_eq!(
        image
            .code
            .iter()
            .filter(|instruction| instruction.op == Op::Send)
            .count(),
        3
    );
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Ldev && instruction.imm == 7)
    );
}

#[test]
fn instrument_stereo_processing_uses_voice_state_and_sample_slots() {
    let bytes = compile(
        r#"
        const waveform = sample();
        export default device({
            kind: "instrument", voices: 4,
            voice: {
                noteOn() { phase = 0; },
                process() {
                    phase = wrap(phase + note.hz / sr, 1);
                    const [l, r] = waveform.play(1, 1);
                    return [l * phase, r * phase];
                },
            },
        });
    "#,
    )
    .unwrap();
    let image = format::parse(&bytes).unwrap();
    assert_eq!(image.kind, Kind::Instrument);
    assert_eq!(image.voices, 4);
    assert_eq!(image.voice_state, [0.0]);
    assert!(image.entry(Role::VoiceOn).is_some());
    assert!(image.entry(Role::VoiceProcess).is_some());
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Stv)
    );
    let sample = crate::intrinsics::find_by_name("samplePlay2").unwrap();
    assert_eq!(image.sites[0].intrinsic, sample.id);
}

#[test]
fn sample_names_include_unused_slots_in_declaration_order() {
    let source = r#"
        // const ignored = sample();
        const Zeta = sample();
        const pitch = 1;
        const alpha_2 = sample();
        export default device({
            kind: "instrument", name: "sample()", voices: 4,
            voice: { process() { return alpha_2.play(1, pitch); } },
        });
    "#;
    assert_eq!(sample_names(source).unwrap(), ["Zeta", "alpha_2"]);

    for source in [
        "export default device({ kind: 'instrument', voice: { process() { return 0; } } });",
        "export default device({});",
        "export default device({ kind: 'midi' });",
    ] {
        assert!(sample_names(source).unwrap().is_empty());
    }
}

#[test]
fn sample_names_require_valid_compiled_source() {
    let device =
        "export default device({ kind: 'instrument', voice: { process() { return 0; } } });";
    let mut source = (0..8)
        .map(|index| format!("const s{index} = sample();"))
        .collect::<String>();
    source.push_str(device);
    assert_eq!(
        sample_names(&source).unwrap(),
        ["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"]
    );

    for source in [
        format!("const s8 = sample(); {source}"),
        format!("const hit = sample(1); {device}"),
        format!("const hit = sample(); const hit = sample(); {device}"),
        format!("const hit = sample(; {device}"),
        "const hit = sample(); export default device({});".into(),
        "const hit = sample(); export default device({kind: 'instrument', voice: {process() {
            let s = 0;
            for (let i = 0; i < 256; i++) {
                for (let j = 0; j < 256; j++) { s = s + 1; }
            }
            return s;
        }}});"
            .into(),
    ] {
        assert_eq!(
            sample_names(&source).unwrap_err(),
            compile(&source).unwrap_err()
        );
    }
}

#[test]
fn unsafe_or_unbounded_source_is_refused_with_locations() {
    for (source, message) in [
        (
            "import thing from 'outside'; export default device({});",
            "only declarations",
        ),
        (
            "export default device({ process(l, r) { return eval(l); } });",
            "unknown DSP function",
        ),
        (
            "export default device({ process(l, r) { while (true) {} } });",
            "no fixed bound",
        ),
        (
            "export default device({ process(l, r) { for (let i = 0; i < 257; i++) {} } });",
            "256",
        ),
        (
            "const f = x => f(x); export default device({ process(l,r) { return f(l); } });",
            "recursive",
        ),
        (
            "export default device({ process(l, r) { return 1e309; } });",
            "finite decimal",
        ),
        (
            "export default device({kind: 'midi', onNote(n){send({...n, id: 33});}});",
            "read-only",
        ),
        (
            "export default device({ kind: 'instrument', voice: {} });",
            "requires process",
        ),
        (
            "export default device({ process(l, r) { return spin(l); } });",
            "unavailable",
        ),
    ] {
        let diagnostic = compile(source).unwrap_err();
        assert_eq!(diagnostic.line, 1, "{source}: {diagnostic}");
        assert!(diagnostic.column > 0);
        assert!(
            diagnostic.message.contains(message),
            "{source}: {diagnostic}"
        );
    }

    let error =
        compile("export default device({\n  process(l, r) {\n    return unknown;\n  }\n});")
            .unwrap_err();
    assert_eq!((error.line, error.column), (3, 12));
}

#[test]
fn compiler_runs_engine_limits_before_providing_bytes() {
    let source = r#"export default device({process(l, r) {
        for (let i = 0; i < 256; i++) {
            for (let j = 0; j < 256; j++) { l = l * 0.5; }
        }
        return l;
    }});"#;
    assert!(
        compile(source)
            .unwrap_err()
            .message
            .contains("static instruction cost")
    );
    let too_deep = format!(
        "export default device({{process(l,r) {{ return {}l{}; }}}});",
        "(".repeat(80),
        ")".repeat(80)
    );
    assert!(compile(&too_deep).unwrap_err().message.contains("nested"));
    assert!(
        compile(&" ".repeat(262_145))
            .unwrap_err()
            .message
            .contains("256 KiB")
    );
}

#[test]
fn literal_card_metadata_is_fingerprinted_without_entering_dsp_code() {
    let plain =
        compile(r#"export default device({ name: "Control", process(l, r) { return [l, r]; } });"#)
            .unwrap();
    let with_card = compile(
        r#"export default device({
        name: "Control",
        card: { sections: [{ title: '音 "量"', open: true, value: -0.5, empty: null }] },
        process(l, r) { return [l, r]; }
    });"#,
    )
    .unwrap();
    let image = format::parse(&with_card).unwrap();
    let expected = br#""open":true,"value":-0.5,"empty":null"#;
    assert!(
        with_card
            .windows(expected.len())
            .any(|window| window == expected)
    );
    assert_ne!(
        image.fingerprint,
        format::parse(&plain).unwrap().fingerprint
    );
    assert_eq!(image.code.len(), format::parse(&plain).unwrap().code.len());
    let invalid = compile(r#"export default device({card: { title: env() }});"#).unwrap_err();
    assert!(invalid.message.contains("literal values"));
}

#[test]
fn retired_parameters_reserve_their_old_addresses_on_recompile() {
    let old =
        compile(r#"export default device({params: { gone: percent(40), gain: percent(50) }});"#)
            .unwrap();
    let prior: Vec<_> = format::parse(&old)
        .unwrap()
        .params
        .iter()
        .map(|param| param.id)
        .collect();
    let edited = super::compile_with_slots(
        r#"export default device({
            params: { gain: percent(50), extra: toggle(false) },
            process(l, r) { return [l * smooth(gain), r]; }
        });"#,
        &prior,
    )
    .unwrap();
    let image = format::parse(&edited).unwrap();
    assert_eq!(
        image
            .params
            .iter()
            .map(|param| param.slot)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(image.params[0].smoothed);
    assert!(
        image
            .code
            .iter()
            .any(|instruction| instruction.op == Op::Ldps && instruction.imm == 1)
    );
    assert!(edited.windows(4).any(|window| window == b"SLOT"));
    assert!(super::compile_with_slots("export default device({});", &[1, 1]).is_err());
}

#[test]
fn nota_audio_compiler_matches_full_pinned_programs() {
    // Compiled with Nota ea4778c2's DspCompiler and an empty intrinsic catalogue.
    for (source, golden) in [
        (
            include_str!("../../tests/fixtures/nota-ea4778c2-passthrough.js"),
            include_bytes!("../../tests/fixtures/nota-ea4778c2-passthrough.ncdp").as_slice(),
        ),
        (
            include_str!("../../tests/fixtures/nota-ea4778c2-arrow.js"),
            include_bytes!("../../tests/fixtures/nota-ea4778c2-arrow.ncdp").as_slice(),
        ),
        (
            include_str!("../../tests/fixtures/nota-ea4778c2-gain.js"),
            include_bytes!("../../tests/fixtures/nota-ea4778c2-gain.ncdp").as_slice(),
        ),
        (
            include_str!("../../tests/fixtures/nota-ea4778c2-expr.js"),
            include_bytes!("../../tests/fixtures/nota-ea4778c2-expr.ncdp").as_slice(),
        ),
    ] {
        assert_eq!(super::compile_nota_audio(source).unwrap(), golden);
        assert_ne!(compile(source).unwrap(), golden);
    }
}

/// Nota's instrument starter gives `cents` a range that Nota ignores (DspCompiler.cs:344-358).
#[test]
fn parameter_helpers_ignore_further_arguments() {
    let program = |helper: &str| {
        let source = format!(
            "export default device({{params: {{ a: {helper} }}, process(l, r) {{ return [l * a, r]; }}}});"
        );
        crate::inspect_bytes(&compile(&source).unwrap()).unwrap()
    };
    for (extra, plain, range) in [
        ("cents(7, 0, 50)", "cents(7)", [-1200.0, 1200.0, 7.0]),
        ("percent(50, 10, 90)", "percent(50)", [0.0, 1.0, 0.5]),
        (
            "hz(90, 40, 900, 'x')",
            "hz(90, 40, 900)",
            [40.0, 900.0, 90.0],
        ),
        ("toggle(true, 5)", "toggle(true)", [0.0, 1.0, 1.0]),
    ] {
        let (extra, plain) = (program(extra), program(plain));
        let [a, b] = [&extra, &plain].map(|program| &program.parameters[0]);
        assert_eq!([a.minimum, a.maximum, a.default].map(|v| v as f32), range);
        assert_eq!([b.minimum, b.maximum, b.default].map(|v| v as f32), range);
        assert_eq!((a.id, a.slot, a.curve), (b.id, b.slot, b.curve));
    }
}
