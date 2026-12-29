// SPDX-License-Identifier: AGPL-3.0-only
// Consort readouts follow ConsortInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::{devices_editor::parameters::units::Quantity, mixer::parse_parameter_quantity};

const FEET: [&str; 5] = ["32′", "16′", "8′", "4′", "2′"];
const SYNC: [&str; 14] = [
    "8 bar", "4 bar", "2 bar", "1 bar", "1/2", "1/4.", "1/4", "1/8.", "1/4T", "1/8", "1/8T",
    "1/16", "1/16T", "1/32",
];
const PERCENT: Quantity = Quantity::Linear(0., 100., "%", 0);
const TENTHS: Quantity = Quantity::Linear(0., 10., "", 1);
const SWITCH: Quantity = Quantity::Choices(&["Off", "On"]);

#[derive(Clone, Copy, PartialEq)]
pub(in crate::devices_editor) enum Scale {
    Feet,
    Signed(f64, &'static str, usize),
    Volume,
    Glide,
    Contour(f64, f64),
    Cutoff,
    LfoRate,
    LfoPitch,
}

impl Scale {
    pub(in crate::devices_editor) fn format(self, raw: f64) -> String {
        match self {
            Self::Feet => FEET[(raw * 4.).round() as usize].into(),
            Self::Signed(max, unit, precision) => {
                let v = (raw * 2. - 1.) * max;
                let space = if matches!(unit, "" | "%") { "" } else { " " };
                if v.abs() < 0.005 {
                    format!("{:.precision$}{space}{unit}", 0.)
                } else {
                    format!("{v:+.precision$}{space}{unit}").replace('-', "−")
                }
            }
            Self::Volume => {
                let gain = 2. * raw * raw;
                if gain <= 1e-4 {
                    "−∞ dB".into()
                } else {
                    format!("{:.1} dB", 20. * gain.log10()).replace('-', "−")
                }
            }
            Self::Glide if raw < 0.002 => "off".into(),
            Self::Glide => {
                let ms = 5. * 1000f64.powf(raw);
                if ms >= 1000. {
                    format!("{:.1} s", ms / 1000.)
                } else if ms >= 99.5 {
                    format!("{ms:.0} ms")
                } else {
                    format!("{:.1} ms", ms).replace(".0 ", " ")
                }
            }
            Self::Contour(lo, hi) => {
                let ms = lo * (hi / lo).powf(raw);
                if ms < 999.5 {
                    format!("{ms:.0} ms")
                } else {
                    format!("{:.2} s", ms / 1000.)
                }
            }
            Self::Cutoff => {
                let hz = 20. * 1000f64.powf(raw);
                if hz >= 1000. {
                    format!("{:.1} kHz", hz / 1000.)
                } else {
                    format!("{hz:.0} Hz")
                }
            }
            Self::LfoRate => {
                let hz = 0.05 * 600f64.powf(raw);
                let mut number = format!("{hz:.2}");
                if number.ends_with('0') {
                    number.pop();
                }
                format!("{number} Hz")
            }
            Self::LfoPitch => {
                let b = raw * 2. - 1.;
                let cents = b * b.abs() * 1200.;
                if cents.abs() < 0.5 {
                    "0 c".into()
                } else {
                    format!("{cents:+.0} c").replace('-', "−")
                }
            }
        }
    }

    pub(in crate::devices_editor) fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let raw = match self {
            Self::Feet => {
                let feet = text.trim_end_matches(['′', '\'']);
                FEET.iter().position(|s| s.trim_end_matches('′') == feet)? as f64 / 4.
            }
            Self::Signed(max, unit, _) => 0.5 + 0.5 * parse_parameter_quantity(text, unit)? / max,
            Self::Volume => {
                let db = text.to_ascii_lowercase().replace('−', "-");
                if matches!(db.trim_end_matches("db").trim(), "-∞" | "-inf") {
                    return Some(0.);
                }
                (10f64.powf(parse_parameter_quantity(&db, "db")? / 20.) / 2.).sqrt()
            }
            Self::Glide if text.eq_ignore_ascii_case("off") => 0.,
            Self::Glide => {
                let ms = parse_parameter_quantity(text, "ms")?;
                if ms <= 0. {
                    0.
                } else {
                    (ms / 5.).log(1000.).max(0.002)
                }
            }
            Self::Contour(lo, hi) => return Quantity::Log(lo, hi, "ms", 0).parse(text),
            Self::Cutoff => return Quantity::Log(20., 20_000., "Hz", 0).parse(text),
            Self::LfoRate => return Quantity::Log(0.05, 30., "Hz", 2).parse(text),
            Self::LfoPitch => {
                let cents = parse_parameter_quantity(&text.replace('¢', "c"), "c")?;
                0.5 + 0.5 * cents.signum() * (cents.abs() / 1200.).sqrt()
            }
        };
        raw.is_finite().then(|| raw.clamp(0., 1.))
    }
}

pub(in crate::devices_editor) fn display(
    id: &str,
    values: &[f32],
) -> Option<(&'static str, Quantity)> {
    use Quantity::{Choices, Consort, Linear, Log};
    use Scale::*;
    const WAVE: Quantity = Quantity::Choices(&["Triangle", "Saw", "Square", "Pulse"]);
    const FREQ: Quantity = Quantity::Consort(Scale::Signed(7., "st", 2));
    const CURVE: Quantity = Quantity::Consort(Scale::Signed(100., "%", 0));
    const ATTACK: Quantity = Quantity::Consort(Scale::Contour(1., 10_000.));
    const DECAY: Quantity = Quantity::Consort(Scale::Contour(3., 15_000.));
    const SHAPE: Quantity = Quantity::Choices(&["Lin", "Exp"]);
    Some(match id {
        "tune" => ("Master tune", Consort(Signed(2., "st", 1))),
        "bend" => ("Pitch bend", Consort(Signed(100., "%", 0))),
        "modwheel" => ("Mod wheel", PERCENT),
        "aftertouch" => ("Aftertouch", PERCENT),
        "bendrange" => ("Bend range", Linear(1., 12., "st", 0)),
        "volume" => ("Output volume", Consort(Volume)),
        "oversample" => ("Oversample", Choices(&["×1", "×2", "×4"])),
        "voicemode" => ("Voice mode", Choices(&["Mono", "Duo", "Para"])),
        "truepoly" => ("True poly · 16", SWITCH),
        "multitrig" => ("Multi trig", SWITCH),
        "unison" => ("Unison detune", SWITCH),
        "drift" => ("Drift", PERCENT),
        "glide" => ("Glide", Consort(Glide)),
        "glidetype" => ("Glide type", Choices(&["LCR", "LCT", "EXP"])),
        "glidegated" => ("Gated glide", SWITCH),
        "velvca" => ("Velocity → VCA", SWITCH),
        "atcut" => ("Aftertouch → cut", SWITCH),
        "o1oct" => ("Osc 1 octave", Consort(Feet)),
        "o1wave" => ("Osc 1 wave", WAVE),
        "o2oct" => ("Osc 2 octave", Consort(Feet)),
        "o2freq" => ("Osc 2 frequency", FREQ),
        "o2wave" => ("Osc 2 wave", WAVE),
        "o2sync" => ("Osc 2 sync → 1", SWITCH),
        "o3oct" => ("Osc 3 octave", Consort(Feet)),
        "o3freq" => ("Osc 3 frequency", FREQ),
        "o3wave" => ("Osc 3 wave", WAVE),
        "o4oct" => ("Osc 4 octave", Consort(Feet)),
        "o4freq" => ("Osc 4 frequency", FREQ),
        "o4wave" => ("Osc 4 wave", WAVE),
        "o4sync" => ("Osc 4 sync → 3", SWITCH),
        "pw" => ("Pulse width", PERCENT),
        "mix1" => ("Mixer osc 1", TENTHS),
        "mix2" => ("Mixer osc 2", TENTHS),
        "mix3" => ("Mixer osc 3", TENTHS),
        "mix4" => ("Mixer osc 4", TENTHS),
        "mixnoise" => ("Mixer noise", TENTHS),
        "mixext" => ("Mixer EXT", TENTHS),
        "noisecolor" => ("Noise color", Choices(&["White", "Pink"])),
        "mixdrive" => ("Mixer drive", SWITCH),
        "filtmode" => (
            "Filter mode",
            Choices(&["HP/LP ser", "LP/LP st", "HP/LP st"]),
        ),
        "cutoff" => ("Filter cutoff", Consort(Cutoff)),
        "reso" => ("Filter resonance", TENTHS),
        "spacing" => ("Filter spacing", Consort(Signed(3., "oct", 1))),
        "fenvamt" => ("Filter envelope amount", Consort(Signed(10., "", 1))),
        "kbdtrk" => ("Keytrack", Choices(&["0", "½", "1"])),
        "basscomp" => ("Bass comp", SWITCH),
        "fattack" => ("Filter attack", ATTACK),
        "fdecay" => ("Filter decay", DECAY),
        "fsustain" => ("Filter sustain", PERCENT),
        "frelease" => ("Filter release", DECAY),
        "aattack" => ("Amp attack", ATTACK),
        "adecay" => ("Amp decay", DECAY),
        "asustain" => ("Amp sustain", PERCENT),
        "arelease" => ("Amp release", DECAY),
        "fdcurve" => ("Filter decay curve", CURVE),
        "frcurve" => ("Filter release curve", CURVE),
        "fenvexp" => ("Filter envelope shape", SHAPE),
        "adcurve" => ("Amp decay curve", CURVE),
        "arcurve" => ("Amp release curve", CURVE),
        "aenvexp" => ("Amp envelope shape", SHAPE),
        "lfowave" => (
            "LFO wave",
            Choices(&[
                "Sine",
                "Ramp up",
                "Ramp down",
                "Square",
                "S&H",
                "Smooth random",
            ]),
        ),
        "lforate" if *values.get(56)? > 0.5 => ("LFO rate", Choices(&SYNC)),
        "lforate" => ("LFO rate", Consort(LfoRate)),
        "lfosync" => ("LFO sync", SWITCH),
        "lfopitch" => ("LFO pitch", Consort(LfoPitch)),
        "lfocut" => ("LFO cutoff", PERCENT),
        "lfopwm" => ("LFO PWM", PERCENT),
        "lfodest" => ("LFO destination", Choices(&["All osc", "2 + 4"])),
        "dlytime" => ("Delay time", Log(20., 1500., "ms", 0)),
        "dlyspacing" => ("Delay spacing", Consort(Signed(500., "ms", 0))),
        "dlyfb" => ("Delay feedback", PERCENT),
        "dlymix" => ("Delay mix", PERCENT),
        "dlyping" => ("Delay routing", Choices(&["Stereo", "Ping"])),
        "dlydigital" => ("Digital delay", SWITCH),
        _ => return None,
    })
}
