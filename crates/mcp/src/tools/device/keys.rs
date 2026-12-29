// SPDX-License-Identifier: AGPL-3.0-only
// KeysModel and InstrumentTools adapted from Nota ea4778c2d0b1048340542d955fdaec28642636e7.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::keys_authoring::{
    CABINETS, DIVISIONS, MODELS, POSITIONS, Pickup, VOICE_COUNTS,
};

use super::{DeviceKind, Resolved, Value, json, raw};

pub(super) const SLUG: &str = "nota-keys";

pub(super) fn supports(target: &Resolved<'_>) -> bool {
    target.address.rack.is_none()
        && target.address.chain == DeviceKind::Instrument
        && target.kind == 16
}

const READ_GUIDE: &str = concat!(
    "Read a Nota Keys track (built-in instrument kind 16 — a modelled electric piano: Tine, Suitcase, Reed or Clav; a hammer ",
    "strikes a tine / reed / string whose motion passes a PICKUP transfer curve, then preamp → tremolo → phaser → chorus → ",
    "cabinet). Returns a one-line summary, a guide to every 0..1 parameter (ids for set_device_params raw id, or use ",
    "set_device_params), the voices sounding / the voice limit, how many are held by keys and by the sustain pedal, whether the pedal ",
    "is down (the Pedal param or a keyboard's CC64), the last note struck, the output peak (dBFS, -120 = silence), the bark ",
    "(2nd harmonic against the fundamental, dB) and the curve's harmonics H1..H8 in dB relative to H1 for a full-velocity ",
    "note — what the PICKUP graph shows.",
);
const SET_GUIDE: &str = concat!(
    "Shape a Nota Keys track (kind 16) in musical terms; every argument is optional and only the given ones change. ",
    "model Tine | Suitcase | Reed | Clav (also resets the pickup and cabinet that model is voiced with unless you pass them); ",
    "hardnessPercent / velocityHardnessPercent 0..100; decayPercent 25..400 (100 = the model's natural ring); ",
    "brightPercent / bodyPercent 0..100 (50 = natural); symmetryPercent -100..100 (0 = centred; off-centre adds even ",
    "harmonics, the bark); distancePercent 0..100 (0 = pickup close: growl, 100 = far: clean); pickup Upper | Both | Lower ",
    "(Clav); damperPercent 0..100 (how fast a released key stops); pedal down/up; voices 8 | 16 | 32 | 64; ",
    "tuneCents -50..50; agePercent 0..100; drivePercent 0..100 (turns the preamp on); tremolo off | mono | stereo; ",
    "tremoloRate \"4.5\" (Hz, free) or a division 1/1, 1/2, 1/4, 1/8, 1/8T, 1/16, 1/16T, 1/32 (tempo); tremoloDepthPercent; ",
    "phaser on/off with phaserRateHz 0.05..5; chorusMixPercent (0 = chorus off); cabinet Off | Suitcase | Combo | DI; ",
    "volumeDb -40..6. Returns the new summary, or an error line naming what it could not use.",
);
const GUIDE: &str = concat!(
    "All values are normalized 0..1 (set_device_params raw id, or set_device_params in musical terms). ",
    "model: 0 Tine, 1/3 Suitcase, 2/3 Reed, 1 Clav. ",
    "hammer — hard: contact time 6.5 ms (0, soft, dark) .. 0.35 ms (1, hard, bright); velhard: how much velocity hardens the hammer; ",
    "noise: hammer thump, 0 off else -60..-12 dB (sqrt taper). ",
    "resonator — decay: ring time 25 %..400 % of the model's natural (0.5 = 100 %); body: tone-bar / fundamental weight (0.5 = natural); ",
    "bright: the bell partials (6.27x, 17.55x for tine/reed, the string's upper harmonics for clav), 0.5 = natural; ",
    "keybright: bipolar, 0.5 = flat, >0.5 brighter up the keyboard. ",
    "pickup — sym: bipolar offset of the tine against the pickup (0.5 = centred; off-centre = even harmonics, the bark); ",
    "dist: 0 = pickup close (strong saturation, growl) .. 1 = far (clean, linear); pupos (clav only): 0 Upper, 0.5 Both, 1 Lower. ",
    "damper — damper: how fast a released key dies, 0 = rings ~3 s .. 1 = stops in ~25 ms; relnoise: damper felt thump (as noise); ",
    "pedal: >= 0.5 holds released notes (OR'd with a keyboard's CC64). ",
    "play — tune: +-50 cents (0.5 = 0); age: per-key detune / decay / level spread; stretch: octave stretch (0..30 cents at the ends); ",
    "voices: 0 = 8, 1/3 = 16, 2/3 = 32, 1 = 64. ",
    "preamp — preon on/off, drive 1x..14x into a soft clipper, bass / treble: shelves +-12 dB (0.5 = flat). ",
    "tremolo — tremon, tremmode 0 mono amplitude / 1 stereo auto-pan, tremsync 0 free (tremrate 0.5..15 Hz) / 1 tempo (tremrate picks 1/1,1/2,1/4,1/8,1/8T,1/16,1/16T,1/32), tremdepth 0..1. ",
    "phaser — phaseron, phaserrate 0.05..5 Hz, phaserdepth. chorus — choruson, chorusmix. ",
    "cab: 0 Off, 1/3 Suitcase, 2/3 Combo, 1 DI. volume: 0.8 = 0 dB, 1 = +6 dB; pan: 0.5 = centre. ",
    "MPE: bend retunes, pressure drives the tine harder into the pickup, slide shifts the pickup symmetry.",
);

#[derive(Clone, Copy)]
enum Control {
    Percent(&'static str),
    Switch(&'static str),
    Model,
    Decay,
    Symmetry,
    Pickup,
    Voices,
    Tune,
    Tremolo,
    TremoloRate,
    PhaserRate,
    Cabinet,
    Volume,
}

const VALUES: [(&str, Control); 23] = [
    ("model", Control::Model),
    ("hardnessPercent", Control::Percent("hard")),
    ("velocityHardnessPercent", Control::Percent("velhard")),
    ("decayPercent", Control::Decay),
    ("brightPercent", Control::Percent("bright")),
    ("bodyPercent", Control::Percent("body")),
    ("symmetryPercent", Control::Symmetry),
    ("distancePercent", Control::Percent("dist")),
    ("pickup", Control::Pickup),
    ("damperPercent", Control::Percent("damper")),
    ("pedal", Control::Switch("pedal")),
    ("voices", Control::Voices),
    ("tuneCents", Control::Tune),
    ("agePercent", Control::Percent("age")),
    ("drivePercent", Control::Percent("drive")),
    ("tremolo", Control::Tremolo),
    ("tremoloRate", Control::TremoloRate),
    ("tremoloDepthPercent", Control::Percent("tremdepth")),
    ("phaser", Control::Switch("phaseron")),
    ("phaserRateHz", Control::PhaserRate),
    ("chorusMixPercent", Control::Percent("chorusmix")),
    ("cabinet", Control::Cabinet),
    ("volumeDb", Control::Volume),
];

pub(super) fn profile() -> Value {
    let values = VALUES.map(|(name, control)| {
        let kind = match control {
            Control::Switch(_) => "boolean",
            Control::Voices => "integer",
            Control::Model
            | Control::Pickup
            | Control::Tremolo
            | Control::TremoloRate
            | Control::Cabinet => "string",
            _ => "number",
        };
        json!({"name":name,"type":kind,"description":null,"required":false})
    });
    let readouts = [
        ("summary", "string"),
        ("guide", "string"),
        ("model", "string"),
        ("activeVoices", "integer"),
        ("voiceLimit", "integer"),
        ("heldNotes", "integer"),
        ("pedalHeld", "integer"),
        ("pedalDown", "boolean"),
        ("lastNote", "string"),
        ("outputPeakDb", "number"),
        ("barkDb", "number"),
        ("harmonicsDb", "number[]"),
    ]
    .map(|(name, kind)| json!({"name":name,"type":kind}));
    json!({"slug":SLUG,"version":1,"guide":READ_GUIDE,"setGuide":SET_GUIDE,
        "values":values,"parts":[],"readouts":readouts,"readOptions":[],"actions":[]})
}

fn index(parameters: &[Value], id: &str) -> usize {
    parameters
        .iter()
        .position(|p| p["id"] == id)
        .expect("Keys profile control is registered")
}

fn choice(input: &str, names: &[&str]) -> Option<usize> {
    names
        .iter()
        .position(|name| name.eq_ignore_ascii_case(input.trim()))
}

impl Control {
    fn apply(
        self,
        value: &Value,
        values: &Value,
        mut set: impl FnMut(&str, f64),
    ) -> Result<(), &'static str> {
        let number = || {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse().ok())
                .filter(|n| n.is_finite())
                .ok_or("expected a finite number")
        };
        let label = || value.as_str().map(str::trim).ok_or("expected a string");
        match self {
            Self::Model => {
                let m = choice(label()?, &MODELS.map(|model| model.name))
                    .ok_or("expected Tine, Suitcase, Reed or Clav")?;
                set("model", m as f64 / 3.);
                let model = &MODELS[m];
                if values["symmetryPercent"].is_null() {
                    set("sym", model.symmetry);
                }
                if values["distancePercent"].is_null() {
                    set("dist", model.distance);
                }
                if values["cabinet"].is_null() {
                    set("cab", model.cabinet);
                }
            }
            Self::Percent(id) => {
                let percent = number()?;
                set(id, percent.clamp(0., 100.) / 100.);
                match id {
                    "drive" => set("preon", 1.),
                    "chorusmix" => set("choruson", f64::from(percent > 0.)),
                    _ => {}
                }
            }
            Self::Switch(id) => set(id, f64::from(value.as_bool().ok_or("expected a boolean")?)),
            Self::Decay => set(
                "decay",
                (number()?.clamp(25., 400.) / 25.).ln() / 16_f64.ln(),
            ),
            Self::Symmetry => set("sym", (number()?.clamp(-100., 100.) / 100. + 1.) / 2.),
            Self::Pickup => {
                let p = choice(label()?, &POSITIONS).ok_or("expected Upper, Both or Lower")?;
                set("pupos", p as f64 / 2.);
            }
            Self::Voices => {
                let count = value.as_u64().or_else(|| value.as_str()?.parse().ok());
                let v = VOICE_COUNTS
                    .iter()
                    .position(|&v| Some(v as u64) == count)
                    .ok_or("expected 8, 16, 32 or 64")?;
                set("voices", v as f64 / 3.);
            }
            Self::Tune => set("tune", 0.5 + number()?.clamp(-50., 50.) / 100.),
            Self::Tremolo => match label()?.to_ascii_lowercase().as_str() {
                "off" => set("tremon", 0.),
                mode @ ("mono" | "stereo") => {
                    set("tremon", 1.);
                    set("tremmode", f64::from(mode == "stereo"));
                }
                _ => return Err("expected off, mono or stereo"),
            },
            Self::TremoloRate => {
                let rate = label()?;
                if let Some(d) = choice(rate, &DIVISIONS) {
                    set("tremsync", 1.);
                    set("tremrate", d as f64 / 7.);
                } else {
                    let hz = rate
                        .to_ascii_lowercase()
                        .replace("hz", "")
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|hz| hz.is_finite() && *hz > 0.)
                        .ok_or("expected a positive frequency in Hz or a beat division")?;
                    set("tremsync", 0.);
                    set("tremrate", (hz.clamp(0.5, 15.) / 0.5).ln() / 30_f64.ln());
                }
            }
            Self::PhaserRate => {
                set(
                    "phaserrate",
                    (number()?.clamp(0.05, 5.) / 0.05).ln() / 100_f64.ln(),
                );
                if values["phaser"].is_null() {
                    set("phaseron", 1.);
                }
            }
            Self::Cabinet => {
                let cab =
                    choice(label()?, &CABINETS).ok_or("expected Off, Suitcase, Combo or DI")?;
                set("cab", cab as f64 / 3.);
            }
            Self::Volume => {
                let db = number()?.clamp(-40., 6.);
                set(
                    "volume",
                    if db >= 0. {
                        0.8 + db / 30.
                    } else {
                        0.8 * 10_f64.powf(db / 60.)
                    },
                );
            }
        }
        Ok(())
    }
}

pub(super) fn changes(
    parameters: &[Value],
    values: &Value,
    raw: &Value,
) -> Result<Vec<(usize, f64)>, String> {
    let fields = values.as_object().ok_or("values: expected an object")?;
    let mut changes = Vec::new();
    let mut errors = Vec::new();
    for (name, value) in fields {
        let Some((_, control)) = VALUES.iter().find(|(key, _)| key == name) else {
            errors.push(format!("values.{name}: unknown field"));
            continue;
        };
        if !value.is_null()
            && let Err(error) = control.apply(value, values, |id, n| {
                changes.push((index(parameters, id), f64::from(n as f32)));
            })
        {
            errors.push(format!("values.{name}: {error}"));
        }
    }
    if !errors.is_empty() {
        return Err(format!("Nothing changed. {}", errors.join("; ")));
    }
    if !raw.is_null() {
        changes.extend(raw::parse(raw, parameters)?);
    }
    Ok(changes)
}

fn selection(value: f64, count: usize) -> usize {
    (value.clamp(0., 1.) as f32 * (count - 1) as f32).round_ties_even() as usize
}

fn summary(get: impl Fn(&str) -> f64, model: usize, voices: usize) -> String {
    let percent = |value: f64| format!("{} %", (value * 100.).round_ties_even());
    let mut parts = vec![MODELS[model].name.to_owned()];
    if model == 3 {
        parts.push(format!("{} pickup", POSITIONS[selection(get("pupos"), 3)]));
    }
    parts.push(format!("hard {}", percent(get("hard"))));
    let symmetry = 2. * get("sym") - 1.;
    let sign = if symmetry >= 0. { "+" } else { "−" };
    parts.push(format!(
        "pickup {} / {sign}{}",
        percent(get("dist")),
        percent(symmetry.abs())
    ));
    parts.push(format!("damper {}", percent(get("damper"))));
    parts.push(format!("{voices} voices"));
    if get("preon") >= 0.5 {
        parts.push(format!("drive {}", percent(get("drive"))));
    }
    if get("tremon") >= 0.5 {
        let mode = ["mono", "stereo"][selection(get("tremmode"), 2)];
        let rate = if get("tremsync") >= 0.5 {
            DIVISIONS[selection(get("tremrate"), DIVISIONS.len())].to_owned()
        } else {
            format!("{:.1} Hz", 0.5 * 30_f64.powf(get("tremrate")))
        };
        parts.push(format!("trem {mode} {rate} {}", percent(get("tremdepth"))));
    }
    if get("phaseron") >= 0.5 {
        parts.push(format!(
            "phaser {:.2} Hz",
            0.05 * 100_f64.powf(get("phaserrate"))
        ));
    }
    if get("choruson") >= 0.5 {
        parts.push(format!("chorus {}", percent(get("chorusmix"))));
    }
    parts.push(format!("cab {}", CABINETS[selection(get("cab"), 4)]));
    if get("pedal") >= 0.5 {
        parts.push("pedal down".into());
    }
    parts.join(" · ")
}

pub(super) fn readouts(parameters: &[Value], scope: Option<&[f32; 9]>) -> Value {
    let get = |id: &str| {
        parameters[index(parameters, id)]["value"]
            .as_f64()
            .unwrap_or_default()
    };
    let model = selection(get("model"), MODELS.len());
    let voices = VOICE_COUNTS[selection(get("voices"), VOICE_COUNTS.len())];
    let mags = Pickup::new(model, [get("sym"), get("dist")]).harmonics();
    let db = |amplitude: f64| (200. * amplitude.log10()).round_ties_even() / 10.;
    let fundamental = mags[0].max(1e-9);
    let harmonics = mags.map(|m| db(m / fundamental + 1e-9));
    let bark = db(mags[1] / fundamental + 1e-6);

    // Scope is a live reading. The saved pedal control only affects the patch summary.
    let [active, _, held, sustained, pedal, _, left, right, last] = scope
        .copied()
        .unwrap_or([0., 0., 0., 0., 0., 0., 0., 0., -1.]);
    let peak = f64::from(left.max(right));
    let last_note = match last.round_ties_even() as i32 {
        note @ 0..=127 => {
            let name = [
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ][note as usize % 12];
            format!("{name}{}", note / 12 - 1)
        }
        _ => String::new(),
    };
    json!({
        "summary":summary(get, model, voices), "guide":GUIDE, "model":MODELS[model].name,
        "activeVoices":active as i32, "voiceLimit":voices, "heldNotes":held as i32,
        "pedalHeld":sustained as i32, "pedalDown":pedal > 0.5, "lastNote":last_note,
        "outputPeakDb":if peak > 1e-6 { db(peak) } else { -120. },
        "barkDb":bark, "harmonicsDb":harmonics
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1264_scope_reports_sounding_notes_and_louder_peak_but_uses_saved_limit() {
        let params = super::super::instrument_raw(16, &[]).unwrap();
        let scope = [3., 8., 1., 2., 1., 0.32, 0.125, 0.5, 61.];
        let r = readouts(&params, Some(&scope));
        assert_eq!(r["activeVoices"], 3);
        assert_eq!(r["voiceLimit"], 32);
        assert_eq!(r["heldNotes"], 1);
        assert_eq!(r["pedalHeld"], 2);
        assert_eq!(r["pedalDown"], true);
        assert_eq!(r["lastNote"], "C#4");
        assert_eq!(r["outputPeakDb"], -6.0);
        assert!(!r["summary"].as_str().unwrap().contains("pedal down"));
        let idle = readouts(&params, Some(&[0., 32., 0., 0., 0., 0., 0., 0., -1.]));
        assert_eq!(idle, readouts(&params, None));
    }
}
