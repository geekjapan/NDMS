// SPDX-License-Identifier: AGPL-3.0-only
// Readouts of the Synth, Pendulum and Twin cards at Nota ea4778c2 (SynthInstrumentCard.cs:69-82,
// PendulumModel.cs:38-53, TwinInstrumentCard.cs:102-137), for each saved 0–1 value.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use ndms_instruments::twin_authoring::{TWIN_ROUTE_DESTINATIONS, TWIN_ROUTE_SOURCES};
use ndms_instruments::units::pendulum;

use super::Parameter;
use super::units::Quantity::{self, Card, Choices};
use crate::devices_editor::fields::{BIPOLAR, PERCENT, Unit};

#[cfg(test)]
mod tests;

const SWITCH: Quantity = Choices(&["Off", "On"]);
const DIVISIONS: Quantity = Choices(&[
    "8 bars", "4 bars", "2 bars", "1 bar", "1/2", "1/4.", "1/4", "1/8.", "1/4T", "1/8", "1/8T",
    "1/16", "1/16T", "1/32",
]);
const RATES: Quantity = Choices(&["1/4", "1/8", "1/8T", "1/16", "1/16T", "1/32"]);
const SHAPE: Quantity = Choices(&["Lin", "Exp"]);

/// How many voices play, out of how many (the VoiceLabel of each card).
pub(in crate::devices_editor) fn voices(
    kind: i32,
    parameters: &[Parameter],
    active: u32,
) -> Option<String> {
    let value = |id: &str| {
        let all = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)?;
        let index = all.parameters.iter().position(|p| p.id == id)?;
        Some(parameters.get(index)?.value().clamp(0., 1.))
    };
    let mode = || Some((value("voicemode")? * 2.).round());
    Some(match kind {
        0 if mode()? == 0. => format!("{active}/16"),
        0 => format!("{}/1", active.min(1)),
        15 if value("truepoly")? > 0.5 => format!("Poly {active}/16"),
        15 => match mode()? {
            0. => "Mono".into(),
            1. => format!("Duo {active}/2"),
            _ => format!("Para {active}/4"),
        },
        18 => format!("{active}/{:.0}", 4. + (value("voices")? * 8.).round()),
        _ => return None,
    })
}

/// The unit a control reads in, with the names of its choices.
pub(super) fn quantity(kind: i32, id: &str, values: &[f32]) -> Option<Quantity> {
    match kind {
        0 => synth(id),
        8 => pendulum(id),
        18 => twin(id, values),
        _ => None,
    }
}

fn synth(id: &str) -> Option<Quantity> {
    Some(match id {
        "wave" => Choices(&["Saw", "Square", "Triangle", "Sine"]),
        "attack" => Card(Unit::Seconds(0.001, 2.)),
        "decay" => Card(Unit::Seconds(0.002, 2.)),
        "release" => Card(Unit::Seconds(0.002, 3.)),
        "sustain" | "gain" => Card(Unit::Gain),
        "cutoff" => Card(Unit::Hertz(20., 18_000.)),
        "resonance" => Card(Unit::Range(0., 1., "", 2)),
        "filtype" => Choices(&["Off", "LP", "HP", "BP"]),
        "filenv" => Card(BIPOLAR),
        "pulsewidth" => Card(Unit::Range(5., 95., "%", 0)),
        "detune" => Card(Unit::Range(-50., 50., "c", 0)),
        "octave" => Card(Unit::Steps(-2., 2., "")),
        "unison" => Choices(&["1", "2", "4", "7"]),
        "glide" => Card(Unit::Span(2., true)),
        "spread" | "velamp" => Card(PERCENT),
        "pan" => Card(Unit::Pan),
        "voicemode" => Choices(&["Poly 16", "Mono", "Legato"]),
        _ => return None,
    })
}

fn pendulum(id: &str) -> Option<Quantity> {
    let seconds = |range: ndms_instruments::units::Exponential| Unit::Seconds(range.0, range.1);
    Some(match id {
        "balls" => Card(Unit::Steps(2., 6., "")),
        "rate" => Card(BIPOLAR),
        "sync" => Choices(&["Free", "Sync"]),
        "division" => Choices(pendulum::DIVISIONS),
        "freerate" => Card(seconds(pendulum::FREE_SECONDS)),
        "motion" => Choices(pendulum::MOTIONS),
        "quantize" => Choices(pendulum::QUANTIZATIONS),
        "chordsort" => Choices(&["Up", "Down"]),
        "notelen" => Card(seconds(pendulum::NOTE_SECONDS)),
        "tone" => Card(Unit::Hertz(pendulum::TONE_HZ.0, pendulum::TONE_HZ.1)),
        "attack" => Card(seconds(pendulum::ATTACK)),
        "decay" => Card(seconds(pendulum::DECAY)),
        "release" => Card(seconds(pendulum::RELEASE)),
        "detune" => Card(Unit::Range(0., pendulum::DETUNE_CENTS, "c", 0)),
        "wave" => Choices(pendulum::WAVES),
        "spread" | "volume" | "bright" | "fm" | "panspread" | "humanize" => Card(PERCENT),
        "hold" | "firstnote" | "reset" => SWITCH,
        "root" => Choices(&[
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ]),
        "scalemode" => Choices(&[
            "Off",
            "Major",
            "Minor",
            "Dorian",
            "Mixolydian",
            "Minor penta",
        ]),
        _ => return None,
    })
}

fn twin(id: &str, values: &[f32]) -> Option<Quantity> {
    let patch = match id {
        "mode" => Choices(&["Single", "Layer", "Split"]),
        "splitkey" => Card(Unit::Key),
        "share" => {
            let voices = ndms_instruments::twin_authoring::twin_parameter_index("voices")?;
            let voices = 4 + (values.get(voices)?.clamp(0., 1.) * 8.).round() as usize;
            Card(Unit::Voices(voices))
        }
        "voices" => Card(Unit::Steps(4., 12., "")),
        "padx" | "pady" => Card(BIPOLAR),
        "padz" | "seq.swing" | "arp.gate" => Card(PERCENT),
        "bendrange" => Choices(&["±2", "±5", "±12", "±24"]),
        "seq.on" | "seq.latch" | "seq.transpose" | "arp.hold" => SWITCH,
        "seq.kind" => Choices(&["Seq", "Arp"]),
        "seq.pattern" => Choices(&["1", "2", "3", "4", "5", "6", "7", "8"]),
        "seq.rate" => RATES,
        "seq.target" => Choices(&["Lower", "Upper", "Both"]),
        "arp.mode" => Choices(&["Up", "Down", "Up/down", "Random", "As played", "Chord"]),
        "arp.oct" => Choices(&["1", "2", "3", "4"]),
        _ => return id.split_once('.').and_then(|(_, id)| twin_part(id)),
    };
    Some(patch)
}

fn twin_part(id: &str) -> Option<Quantity> {
    if let Some(id) = id.strip_prefix("a.").or_else(|| id.strip_prefix("b.")) {
        return twin_side(id);
    }
    Some(match id {
        "voicemode" => Choices(&["Poly", "Mono", "Legato", "Unison"]),
        "glide" => Card(Unit::Late(0.005, 5.)),
        "glidelegato" | "fxon" => SWITCH,
        "octave" => Card(Unit::Steps(-2., 2., "oct")),
        "pan" => Card(Unit::Pan),
        _ if id.ends_with(".src") => Card(Unit::Entry(TWIN_ROUTE_SOURCES, 63.)),
        _ if id.ends_with(".dst") => Card(Unit::Entry(TWIN_ROUTE_DESTINATIONS, 255.)),
        _ => Card(PERCENT),
    })
}

fn twin_side(id: &str) -> Option<Quantity> {
    const WAVE: Unit = Unit::Regions(&[
        (0.02, "tri"),
        (0.479_999, "tri–saw"),
        (0.52, "saw"),
        (0.979_999, "saw–sqr"),
        (1., "square"),
    ]);
    const BALANCE: Unit = Unit::Regions(&[(0.005, "multi"), (0.994_999, ""), (1., "ladder")]);
    const NOISE: Unit = Unit::Regions(&[(0.199_999, "white"), (0.599_999, "pink"), (1., "red")]);
    const MODE: Unit = Unit::Regions(&[
        (0.169_999, "LP"),
        (0.499_999, "BP"),
        (0.829_999, "HP"),
        (1., "notch"),
    ]);
    const ROUTE: Unit = Unit::Regions(&[(0.01, "series"), (0.989_999, ""), (1., "parallel")]);
    let control = id
        .strip_prefix("o1")
        .or_else(|| id.strip_prefix("o2"))
        .or_else(|| id.strip_prefix("lfo1"))
        .or_else(|| id.strip_prefix("lfo2"))
        .or_else(|| id.strip_prefix("lfo3"))
        .or_else(|| id.strip_prefix("fenv"))
        .or_else(|| id.strip_prefix("aenv"))
        .or_else(|| id.strip_prefix("menv"))
        .unwrap_or(id);
    let envelope = id.get(1..4) == Some("env");
    Some(match control {
        "wave" => Card(WAVE),
        "pw" => Card(Unit::Range(5., 95., "%", 0)),
        "coarse" => Card(Unit::Steps(-24., 24., "st")),
        "fine" => Card(Unit::Range(-50., 50., "c", 0)),
        "bal" | "noisebal" => Card(BALANCE),
        "sync" | "lo" | "loop" | "retrig" | "modfxon" | "dlyon" | "dlysync" | "dlypingpong"
        | "revon" => SWITCH,
        "noisecolor" => Card(NOISE),
        "mmcut" | "ldcut" => Card(Unit::Hertz(20., 20_000.)),
        "mmmode" => Card(MODE),
        "mmenv" | "ldenv" => Card(Unit::Range(-8., 8., "oct", 1)),
        "ldslope" => Choices(&["12 dB", "24 dB"]),
        "route" => Card(ROUTE),
        "a" if envelope => Card(Unit::Seconds(0.0005, 10.)),
        "d" | "r" if envelope => Card(Unit::Seconds(0.003, 15.)),
        "dly" if envelope => Card(Unit::Late(0.001, 5.)),
        "dcurve" | "rcurve" if envelope => Card(BIPOLAR),
        "exp" if envelope => SHAPE,
        "shape" => Choices(&["Sine", "Tri", "Saw", "Square", "S&H", "Smooth"]),
        "rate" => Card(Unit::Hertz(0.02, 40.)),
        "div" => DIVISIONS,
        "mode" => Choices(&["Voice", "Global"]),
        "fade" => Card(Unit::Late(0.01, 10.)),
        "curve" if !envelope => Card(BIPOLAR),
        "vibamt" => Card(Unit::Range(0., 1., "st", 2)),
        "unidetune" => Card(Unit::Within(50.)),
        "spreadmode" => Choices(&["Voice", "Key", "Unison"]),
        "modfxtype" => Choices(&["Chorus", "Flanger", "Phaser", "Ensemble"]),
        "dlytime" => Card(Unit::Span(2., false)),
        "dlydiv" => Choices(&["1/16", "1/8T", "1/8", "1/8.", "1/4T", "1/4", "1/4.", "1/2"]),
        _ if is_depth(id) => Card(BIPOLAR),
        _ => Card(PERCENT),
    })
}

/// The depth of a matrix route, "m12amt".
fn is_depth(id: &str) -> bool {
    let number = id.strip_prefix('m').and_then(|id| id.strip_suffix("amt"));
    number.is_some_and(|number| number.bytes().all(|digit| digit.is_ascii_digit()))
}
