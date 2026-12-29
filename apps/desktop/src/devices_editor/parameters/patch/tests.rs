// SPDX-License-Identifier: AGPL-3.0-only

use super::super::Control;
use super::*;

fn registered(kind: i32) -> &'static [ndms_instruments::Parameter] {
    let mut all = ndms_instruments::REGISTRATIONS.iter();
    all.find(|entry| entry.kind == kind).unwrap().parameters
}

fn defaults(kind: i32) -> Vec<f32> {
    registered(kind).iter().map(|p| p.default).collect()
}

fn text(kind: i32, id: &str, raw: f64) -> String {
    assert!(registered(kind).iter().any(|p| p.id == id), "no {id}");
    quantity(kind, id, &defaults(kind)).unwrap().format(raw)
}

#[test]
fn synth_values_read_as_the_card_writes_them() {
    // SynthInstrumentCard.cs:55-82 at ea4778c2; NotaNum.cs sets the digits.
    for (id, raw, expected) in [
        ("wave", 1. / 3., "Square"),
        ("attack", 0., "1 ms"),
        ("attack", 0.5, "45 ms"),
        ("attack", 1., "2.00 s"),
        ("decay", 0., "2 ms"),
        ("release", 1., "3.00 s"),
        ("sustain", 0., "−∞ dB"),
        ("sustain", 0.5, "−6.0 dB"),
        ("gain", 1., "0.0 dB"),
        ("cutoff", 0., "20 Hz"),
        ("cutoff", 0.8, "4.6 kHz"),
        ("cutoff", 1., "18 kHz"),
        ("resonance", 0.25, "0.25"),
        ("filtype", 1., "BP"),
        ("filenv", 0.5, "0%"),
        ("filenv", 0.75, "+50%"),
        ("pulsewidth", 0., "5%"),
        ("pulsewidth", 0.5, "50%"),
        ("detune", 0.4, "−10 c"),
        ("octave", 0.75, "+1"),
        ("unison", 1., "7"),
        ("spread", 0.3, "30%"),
        ("glide", 0., "0 ms"),
        ("glide", 0.5, "500 ms"),
        ("glide", 1., "2.00 s"),
        ("velamp", 1., "100%"),
        ("pan", 0.5, "C"),
        ("pan", 0.35, "L30"),
        ("voicemode", 0.5, "Mono"),
    ] {
        assert_eq!(text(0, id, raw), expected, "{id} at {raw}");
    }
}

#[test]
fn pendulum_values_read_as_the_card_writes_them() {
    // PendulumModel.cs:29-53 at ea4778c2.
    for (id, raw, expected) in [
        ("balls", 0.5, "4"),
        ("rate", 0.25, "−50%"),
        ("division", 0.5, "1/4"),
        ("freerate", 0., "100 ms"),
        ("freerate", 1., "4.00 s"),
        ("motion", 1., "Bounce"),
        ("quantize", 0.5, "1/16"),
        ("chordsort", 1., "Down"),
        ("notelen", 0., "50 ms"),
        ("tone", 0., "300 Hz"),
        ("tone", 1., "12 kHz"),
        ("attack", 0., "1 ms"),
        ("decay", 0., "10 ms"),
        ("release", 0., "20 ms"),
        ("detune", 0.5, "7 c"),
        ("wave", 0.25, "Glass"),
        ("root", 1., "B"),
        ("scalemode", 1., "Minor penta"),
        ("hold", 1., "On"),
    ] {
        assert_eq!(text(8, id, raw), expected, "{id} at {raw}");
    }
}

#[test]
fn twin_values_read_as_the_card_writes_them() {
    // TwinInstrumentCard.cs:82-137,286-425,647 at ea4778c2.
    for (id, raw, expected) in [
        ("mode", 1., "Split"),
        ("splitkey", 60. / 127., "C4"),
        ("share", 0.5, "6 + 6"),
        ("share", 0., "2 + 10"),
        ("voices", 0.5, "8"),
        ("padx", 0.25, "−50%"),
        ("padz", 0.25, "25%"),
        ("seq.rate", 0.4, "1/8T"),
        ("arp.mode", 0.8, "As played"),
        ("lo.octave", 0., "−2 oct"),
        ("up.pan", 0.65, "R30"),
        ("lo.glide", 0.001, "off"),
        ("lo.glide", 0.5, "158 ms"),
        ("lo.macro3", 0.5, "50%"),
        ("lo.m1.src", 1. / 63., "LFO 1"),
        ("lo.a.o1wave", 0.02, "tri"),
        ("lo.a.o1wave", 0.25, "tri–saw"),
        ("lo.a.o1wave", 0.48, "saw"),
        ("lo.a.o1wave", 0.75, "saw–sqr"),
        ("lo.a.o1wave", 0.98, "square"),
        ("lo.a.o2pw", 1., "95%"),
        ("lo.a.o1coarse", 7. / 48., "−17 st"),
        ("lo.a.o2fine", 0.56, "+6 c"),
        ("lo.a.o1bal", 0., "multi"),
        ("lo.a.noisebal", 0.5, "50%"),
        ("lo.a.o2bal", 0.995, "ladder"),
        ("lo.a.noisecolor", 0.2, "pink"),
        ("lo.a.noisecolor", 0.6, "red"),
        ("lo.b.mmcut", 0.5, "632 Hz"),
        ("lo.b.ldcut", 0.9, "10 kHz"),
        ("lo.b.mmenv", 0.75, "+4.0 oct"),
        ("lo.b.mmmode", 0.17, "BP"),
        ("lo.b.mmmode", 0.5, "HP"),
        ("lo.b.mmmode", 0.83, "notch"),
        ("lo.b.route", 0.01, "series"),
        ("lo.b.route", 0.5, "50%"),
        ("lo.b.route", 0.99, "parallel"),
        ("lo.a.fenva", 0., "0 ms"),
        ("lo.a.fenvd", 0.25, "25 ms"),
        ("lo.a.aenvs", 0.7, "70%"),
        ("lo.a.aenvr", 1., "15.00 s"),
        ("lo.a.menvdly", 0.0019, "off"),
        ("lo.a.menvdly", 0.5, "71 ms"),
        ("lo.a.menvexp", 1., "Exp"),
        ("lo.a.lfo1rate", 0., "0.02 Hz"),
        ("lo.a.lfo1rate", 0.6, "1.9 Hz"),
        ("lo.a.lfo1rate", 1., "40 Hz"),
        ("lo.a.lfo2div", 0., "8 bars"),
        ("lo.a.lfo3fade", 1., "10.00 s"),
        ("lo.a.lfo3curve", 0.5, "0%"),
        ("lo.a.vibamt", 0.5, "0.50 st"),
        ("lo.a.unidetune", 0.3, "±15 c"),
        ("lo.a.spreadmode", 1., "Unison"),
        ("lo.a.modfxtype", 1. / 3., "Flanger"),
        ("lo.a.dlytime", 0., "1 ms"),
        ("lo.a.dlytime", 0.19, "380 ms"),
        ("lo.a.dlydiv", 1., "1/2"),
        ("lo.a.m12amt", 0.25, "−50%"),
    ] {
        assert_eq!(text(18, id, raw), expected, "{id} at {raw}");
    }
}

#[test]
fn every_patch_value_reads_and_types_back() {
    for kind in [0, 8, 18] {
        for parameter in registered(kind).iter().filter(|p| p.id != "view") {
            let unit = quantity(kind, parameter.id, &defaults(kind))
                .unwrap_or_else(|| panic!("{kind} {} has no unit", parameter.id));
            for raw in [f64::from(parameter.default), 0., 0.25, 0.5, 0.75, 1.] {
                let text = unit.format(raw);
                if text == "—" {
                    continue;
                }
                let typed = unit
                    .parse(&text)
                    .unwrap_or_else(|| panic!("{kind} {} did not read {text}", parameter.id));
                assert!((0. ..=1.).contains(&typed), "{} {text}", parameter.id);
                assert_eq!(unit.format(typed), text, "{} at {raw}", parameter.id);
            }
        }
    }
}

#[test]
fn the_voice_count_names_the_limit_of_the_mode() {
    // SynthInstrumentCard.cs:383-390, ConsortInstrumentCard.cs:72-85, TwinInstrumentCard.cs:140-147.
    let label = |kind: i32, values: &[(&str, f64)], active| {
        let parameters: Vec<_> = registered(kind)
            .iter()
            .enumerate()
            .map(|(index, parameter)| Parameter {
                index,
                name: parameter.id.into(),
                value: values
                    .iter()
                    .find(|(id, _)| *id == parameter.id)
                    .map_or(f64::from(parameter.default), |&(_, value)| value),
                low: 0.,
                high: 1.,
                unit: "",
                control: Control::Number { integral: false },
                snapshot: false,
            })
            .collect();
        voices(kind, &parameters, active)
    };
    let text = |kind, values: &[(&str, f64)], active| label(kind, values, active).unwrap();
    assert_eq!(text(0, &[("voicemode", 0.)], 5), "5/16");
    assert_eq!(text(0, &[("voicemode", 0.5)], 3), "1/1");
    assert_eq!(text(15, &[("voicemode", 0.), ("truepoly", 0.)], 1), "Mono");
    assert_eq!(
        text(15, &[("voicemode", 0.5), ("truepoly", 0.)], 2),
        "Duo 2/2"
    );
    assert_eq!(
        text(15, &[("voicemode", 1.), ("truepoly", 0.)], 3),
        "Para 3/4"
    );
    assert_eq!(
        text(15, &[("voicemode", 0.), ("truepoly", 1.)], 9),
        "Poly 9/16"
    );
    assert_eq!(text(18, &[("voices", 0.5)], 6), "6/8");
    assert_eq!(label(1, &[], 6), None);
}
