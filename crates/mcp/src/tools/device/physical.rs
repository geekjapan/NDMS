// SPDX-License-Identifier: AGPL-3.0-only
// PhysicalModel and InstrumentTools adapted from Nota at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::units::{
    physical::{
        BANK_TYPES, CONTACT, DECAY, NOISE_HZ, NOTE_OFF, TUNE_SEMITONES, VOICES, scope_bank,
    },
    selection,
};

use super::{
    Value,
    instrument::{Profile, rounded, seconds, value},
    json,
};

const READ_GUIDE: &str = concat!(
    "Read a Nota Physical track (built-in instrument kind 2 — modal percussion: a mallet and/or filtered noise burst ",
    "strikes one or two tuned resonator banks). Returns a one-line summary of the patch, a guide to what each 0..1 ",
    "parameter value means (ids for set_device_params raw id), the sounding voices (8 in Poly, 1 in Mono), the last ",
    "struck fundamental (Hz, 0 = none yet), the output peak (dBFS, ~300 ms hold; -120 = silence) and both resonators' ",
    "16 partials exactly as the engine tunes them: ratio to the note, Hz at the last note (or middle C before the ",
    "first), struck amplitude, ring time in seconds, and whether it sounds (below Nyquist, >= 2 % of the loudest). Res ",
    "2 only sounds when Res2On; Structure 1>2 feeds res 1 into res 2, 1+2 strikes both; resmix balances res 1 against ",
    "res 2 in either.",
);
const GUIDE: &str = concat!(
    "All params are normalized 0..1 (set_device_params raw id).\n",
    "malletvol / malletnoise / malletcolor: level, strike noise, dark (0) … raw bright (1). malletstiff: soft 10 ms ",
    "contact (0) … hard 0.4 ms (1), exp.\n",
    "noisevol: noise-burst exciter level (0 = off). noisetype: LP 0 / BP 0.5 / HP 1. noisefreq: 60 Hz … 12 kHz, exp. ",
    "noisereso: 0 … high Q. noiseenv: envelope → filter, 0.5 = none, ±3 oct at the ends. noisea 1 ms … 2 s, noised 2 ms ",
    "… 4 s, noiser 2 ms … 5 s (exp), noises sustain level.\n",
    "r1type / r2type: Beam 0 / Marimba 0.2 / String 0.4 / Membrane 0.6 / Plate 0.8 / Pipe 1 — the partial series. ",
    "r*decay: fundamental ring 40 ms … 18 s, exp. r*material: how much faster high partials die (0 metal = all ring, 1 ",
    "wood = highs damped). r*bright: high-partial level tilt. r*inharm: stretches the series (bell-like). r*ratio: ",
    "partial-spacing exponent 0.5 + v (0.5 = natural). r*hit: strike position along the body (comb over the partials). ",
    "r*tune: ±24 st, 0.5 = 0.\n",
    "r2on: second resonator off (<0.5) / on. structure: 1→2 serial (<0.5, res 1 feeds res 2) / 1+2 parallel. resmix: ",
    "balance of res 1 against res 2, 0 = res 1 only, 0.5 = both full, 1 = res 2 only (in 1→2: res 1's own sound against ",
    "the body it rings, res 2 +12 dB).\n",
    "tune: ±24 st (0.5 = 0). fine: ±100 cents. noteoff: 0 = released notes ring on (4 s), 1 = damped at once (6 ms). ",
    "pan: 0 L … 0.5 C … 1 R. volume: output level. mono: 0 poly (8 voices) / 1 mono (a new strike chokes the sounding ",
    "note).",
);

const READOUTS: &[(&str, &str)] = &[
    ("summary", "string"),
    ("guide", "string"),
    ("activeVoices", "integer"),
    ("maxVoices", "integer"),
    ("mono", "boolean"),
    ("lastNoteHz", "number"),
    ("outputPeakDb", "number"),
    ("res1Type", "string"),
    ("res2Type", "string"),
    ("res2On", "boolean"),
    ("structure", "string"),
    ("res1Audible", "integer"),
    ("res2Audible", "integer"),
    ("res1", "object[]"),
    ("res2", "object[]"),
];

pub(super) fn profile() -> Value {
    Profile::Physical.info(READ_GUIDE, None, json!([]), READOUTS, json!([]))
}

fn summary(get: impl Fn(&str) -> f64, names: [&str; 2]) -> String {
    let percent = |v: f64| format!("{} %", (v as f32 * 100.).round());
    let signed = |v: f64, precision| {
        let sign = if v > 0. { "+" } else { "" };
        format!("{sign}{v:.precision$}")
    };
    let tune = |v: f64| (v - 0.5) * (2. * TUNE_SEMITONES);
    let mode = if get("mono") >= 0.5 {
        "Mono".into()
    } else {
        format!("Poly {VOICES}")
    };
    let mut excitation = Vec::new();
    if get("malletvol") > f64::from(0.001_f32) {
        let stiff = get("malletstiff");
        excitation.push(format!(
            "mallet {} (stiff {}, contact {:.1} ms)",
            percent(get("malletvol")),
            percent(stiff),
            1000. * CONTACT.display(1. - stiff)
        ));
    }
    if get("noisevol") > f64::from(0.001_f32) {
        let kind = ["LP", "BP", "HP"][selection(get("noisetype") as f32, 3)];
        excitation.push(format!(
            "noise {} {kind} {} Hz",
            percent(get("noisevol")),
            NOISE_HZ.display(get("noisefreq")).round()
        ));
    }
    if excitation.is_empty() {
        excitation.push("no exciter (silent)".into());
    }
    let bank = |name: &str, decay, tuning| {
        let mut text = format!(
            "{} ring {}",
            name.to_ascii_lowercase(),
            seconds(DECAY.display(decay))
        );
        let semis = tune(tuning);
        if semis.abs() >= 0.05 {
            text.push_str(&format!(" {} st", signed(semis, 1)));
        }
        text
    };
    let mut patch = format!(
        "{} → res 1 {}",
        excitation.join(" + "),
        bank(names[0], get("r1decay"), get("r1tune"))
    );
    if get("r2on") >= 0.5 {
        let structure = if get("structure") < 0.5 { "→" } else { "+" };
        let mix = get("resmix");
        patch.push_str(&format!(
            " {structure} res 2 {} (mix {}/{})",
            bank(names[1], get("r2decay"), get("r2tune")),
            (200. * (1. - mix)).min(100.).round(),
            (200. * mix).min(100.).round()
        ));
    }
    format!(
        "{mode} · {patch} · tune {} st {} c · note off {} · vol {}",
        signed(tune(get("tune")), 0),
        signed((get("fine") - 0.5) * 200., 0),
        seconds(NOTE_OFF.display(1. - get("noteoff"))),
        percent(get("volume"))
    )
}

pub(super) fn readouts(parameters: &[Value], scope: &[f32], sample_rate: f64) -> Value {
    let get = |id: &str| value(parameters, id);
    let names =
        ["r1type", "r2type"].map(|id| BANK_TYPES[selection(get(id) as f32, BANK_TYPES.len())]);
    let reading = |i: usize| f64::from(scope.get(i).copied().unwrap_or_default());
    let last = reading(2);
    let f0 = if last > 0. { last } else { 261.63 };
    let cutoff = 0.49
        * if sample_rate > 0. {
            sample_rate
        } else {
            48000.
        };
    let bank = |index| -> (usize, Vec<Value>) {
        let Some(modes) = scope_bank(scope, index) else {
            return (0, vec![]);
        };
        let peak = modes.iter().map(|m| f64::from(m[1])).fold(1e-9, f64::max);
        let mut count = 0;
        let partials = modes
            .into_iter()
            .enumerate()
            .map(|(i, mode)| {
                let [ratio, amp, ring] = mode.map(f64::from);
                let hz = f0 * ratio;
                let audible = hz < cutoff && amp >= 0.02 * peak;
                count += usize::from(audible);
                json!({"index":i,"ratio":rounded(ratio,1e4),"hz":rounded(hz,10.),
                "amp":rounded(amp,1e3),"ringSeconds":rounded(ring,1e3),"audible":audible})
            })
            .collect();
        (count, partials)
    };
    let (n1, res1) = bank(0);
    let (n2, res2) = bank(1);
    let peak = reading(3);
    json!({
        "summary":summary(get,names), "guide":GUIDE, "activeVoices":reading(0) as usize,
        "maxVoices":VOICES, "mono":get("mono") >= 0.5, "lastNoteHz":rounded(last,100.),
        "outputPeakDb":if peak > 1e-6 {rounded(20. * peak.log10(),10.)} else {-120.},
        "res1Type":names[0],"res2Type":names[1],"res2On":get("r2on")>=0.5,
        "structure":if get("structure")<0.5 {"1>2 serial"} else {"1+2 parallel"},
        "res1Audible":n1,"res2Audible":n2,"res1":res1,"res2":res2
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f2204_physical_checks_pitch_and_level_before_rounding_in_each_complete_bank() {
        let params = super::super::instrument_raw(2, &[]).unwrap();
        let mut scope = [0.; 102];
        scope[..4].copy_from_slice(&[3., 8., 490., 0.5]);
        for i in 0..16 {
            scope[4 + i] = 1. + i as f32;
            scope[36 + i] = 0.123456;
            scope[52 + i] = 2.;
            scope[84 + i] = 1.;
        }
        scope[20..24].copy_from_slice(&[0.5, 0.00999, 0.01001, 0.0]);
        scope[68] = 0.25;
        let r = readouts(&params, &scope, 2000.);
        assert_eq!(r["activeVoices"], 3);
        assert_eq!(r["lastNoteHz"], 490.);
        assert_eq!(r["outputPeakDb"], -6.);
        assert_eq!(r["res1Audible"], 1);
        assert_eq!(r["res2Audible"], 0);
        assert_eq!(
            r["res1"][0],
            json!({"index":0,"ratio":1.,"hz":490.,"amp":0.5,"ringSeconds":0.123,"audible":true})
        );
        assert_eq!(r["res2"][0]["hz"], 980.);
        assert_eq!(r["res2"][0]["audible"], false);
        let first = readouts(&params, &scope[..99], 48000.);
        assert_eq!(first["res1Audible"], 2);
        assert_eq!(first["res1"][1]["amp"], 0.01);
        assert_eq!(first["res1"][1]["audible"], false);
        assert_eq!(first["res1"][2]["audible"], true);
        assert_eq!(first["res2"], json!([]));
        scope[2] = 0.;
        let r = readouts(&params, &scope[..100], 0.);
        assert_eq!(r["lastNoteHz"], 0.);
        assert_eq!(r["res2On"], false);
        assert_eq!(r["res2"][0]["hz"], 523.3);
        assert_eq!(r["res2Audible"], 1);
    }
}
