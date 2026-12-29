// SPDX-License-Identifier: AGPL-3.0-only
// Units and names follow PentadInstrumentCard.cs and Pentad.cpp at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::devices_editor::parameters::units::Quantity;
use crate::mixer;
use eframe::egui::{self, Response, Ui};

#[derive(Clone, Copy)]
pub(in crate::devices_editor) enum Format {
    Number(Quantity),
    Switch,
    NamedSwitch(&'static [&'static str; 2]),
    Semitones,
    Choice(&'static [&'static str]),
    Glide,
    Volume,
    Seed,
}

const DIVISIONS: &[&str] = &[
    "8 bar", "4 bar", "2 bar", "1 bar", "1/2", "1/4.", "1/4", "1/8.", "1/4T", "1/8", "1/8T",
    "1/16", "1/16T", "1/32",
];
const PERCENT: Format = Format::Number(Quantity::Linear(0., 100., "%", 0));
const GLIDE: Quantity = Quantity::Log(5., 10000., "ms", 1);
pub(super) const MAX_SEED: u32 = 0xff_ffff;

pub(in crate::devices_editor) fn definition(
    id: &'static str,
    sync: bool,
) -> (&'static str, Format) {
    use Format::*;
    use Quantity::{Linear, Log};
    match id {
        "tune" => ("Master Tune", Number(Linear(-100., 100., "c", 0))),
        "bend" => ("Pitch Bend", Number(Linear(-100., 100., "%", 0))),
        "modwheel" => ("Mod Wheel", PERCENT),
        "aftertouch" => ("Aftertouch Amount", PERCENT),
        "bendrange" => (
            "Bend Range",
            Choice(&[
                "1 st", "2 st", "3 st", "4 st", "5 st", "6 st", "7 st", "8 st", "9 st", "10 st",
                "11 st", "12 st",
            ]),
        ),
        "glide" => ("Glide Time", Glide),
        "glidemode" => ("Glide Mode", Choice(&["Off", "On", "Legato"])),
        "voicemode" => ("Voice Mode", Choice(&["Poly", "Uni", "Mono"])),
        "polyphony" => ("Voice Count", Choice(&["5", "10", "16"])),
        "alloc" => ("Voice Allocation", Choice(&["Rotate", "Oldest"])),
        "unison" => ("Unison Stack", Choice(&["Off", "×2", "×5"])),
        "unidetune" => ("Unison Detune", Number(Linear(0., 50., "c", 0))),
        "releaseon" => ("Release Switch", Switch),
        "drift" => ("Vintage Drift", PERCENT),
        "seed" => ("Vintage Seed", Seed),
        "volume" => ("Output Volume", Volume),
        "spread" => ("Output Spread", PERCENT),
        "velamp" => ("Velocity Amp", PERCENT),
        "velfilt" => ("Velocity Filter", PERCENT),
        "atcutoff" => ("Aftertouch Cutoff", PERCENT),
        "atlfo" => ("Aftertouch LFO", PERCENT),
        "noisefloor" => ("Analog Noise-Floor", Switch),
        "lowcomp" => ("Filter Bass-Comp", Switch),
        "oversample" => ("Quality Oversampling", NamedSwitch(&["×2", "×4"])),
        "oaoct" => ("Osc A Octave", Choice(&["32′", "16′", "8′", "4′"])),
        "oasemi" => ("Osc A Semitone", Semitones),
        "oafine" => ("Osc A Fine", Number(Linear(-50., 50., "c", 0))),
        "oasaw" => ("Osc A Saw", Switch),
        "oapulse" => ("Osc A Pulse", Switch),
        "oapw" => ("Osc A Pulse-Width", PERCENT),
        "oasync" => ("Osc A Sync", Switch),
        "oboct" => ("Osc B Octave", Choice(&["32′", "16′", "8′", "4′"])),
        "obsemi" => ("Osc B Semitone", Semitones),
        "obfine" => ("Osc B Fine", Number(Linear(-50., 50., "c", 0))),
        "obsaw" => ("Osc B Saw", Switch),
        "obtri" => ("Osc B Triangle", Switch),
        "obpulse" => ("Osc B Pulse", Switch),
        "obpw" => ("Osc B Pulse-Width", PERCENT),
        "oblofreq" => ("Osc B Lo-Freq", Switch),
        "obkbd" => ("Osc B Keyboard", Switch),
        "mixa" => ("Mixer Osc-A Level", Number(Linear(0., 10., "", 1))),
        "mixaon" => ("Mixer Osc-A On", Switch),
        "mixb" => ("Mixer Osc-B Level", Number(Linear(0., 10., "", 1))),
        "mixbon" => ("Mixer Osc-B On", Switch),
        "mixnoise" => ("Mixer Noise Level", Number(Linear(0., 10., "", 1))),
        "mixnoiseon" => ("Mixer Noise On", Switch),
        "noisecolor" => ("Mixer Noise Color", NamedSwitch(&["White", "Pink"])),
        "cutoff" => ("Filter Cutoff", Number(Log(20., 20000., "Hz", 0))),
        "reso" => ("Filter Resonance", Number(Linear(0., 10., "", 1))),
        "fenvamt" => ("Filter Env-Amount", Number(Linear(0., 10., "", 1))),
        "keytrk" => ("Filter Key-Track", PERCENT),
        "fattack" => ("Filter-Env Attack", Number(Log(0.5, 10000., "ms", 1))),
        "fdecay" => ("Filter-Env Decay", Number(Log(2., 15000., "ms", 1))),
        "fsustain" => ("Filter-Env Sustain", PERCENT),
        "frelease" => ("Filter-Env Release", Number(Log(2., 15000., "ms", 1))),
        "aattack" => ("Amp-Env Attack", Number(Log(0.5, 10000., "ms", 1))),
        "adecay" => ("Amp-Env Decay", Number(Log(2., 15000., "ms", 1))),
        "asustain" => ("Amp-Env Sustain", PERCENT),
        "arelease" => ("Amp-Env Release", Number(Log(2., 15000., "ms", 1))),
        "lforate" if sync => ("LFO Rate", Choice(DIVISIONS)),
        "lforate" => ("LFO Rate", Number(Log(0.05, 20., "Hz", 2))),
        "lfosaw" => ("LFO Saw", Switch),
        "lfotri" => ("LFO Triangle", Switch),
        "lfosquare" => ("LFO Square", Switch),
        "lfoamt" => ("LFO Initial-Amount", PERCENT),
        "lfosync" => ("LFO Tempo-Sync", NamedSwitch(&["Free", "Sync"])),
        "wmmix" => ("Wheel-Mod Source-Mix", PERCENT),
        "wmfreqa" => ("Wheel-Mod Freq-A", Switch),
        "wmfreqb" => ("Wheel-Mod Freq-B", Switch),
        "wmpwa" => ("Wheel-Mod PW-A", Switch),
        "wmpwb" => ("Wheel-Mod PW-B", Switch),
        "wmfilter" => ("Wheel-Mod Filter", Switch),
        "pmenv" => ("Poly-Mod Filter-Env", Number(Linear(0., 10., "", 1))),
        "pmoscb" => ("Poly-Mod Osc-B", Number(Linear(0., 10., "", 1))),
        "pmfreqa" => ("Poly-Mod Freq-A", Switch),
        "pmpwa" => ("Poly-Mod PW-A", Switch),
        "pmfilter" => ("Poly-Mod Filter", Switch),
        "fdcurve" => (
            "Filter-Env Decay Curve",
            Number(Linear(-100., 100., "%", 0)),
        ),
        "frcurve" => (
            "Filter-Env Release Curve",
            Number(Linear(-100., 100., "%", 0)),
        ),
        "fenvexp" => ("Filter-Env Exp", Choice(&["Lin", "Exp"])),
        "adcurve" => ("Amp-Env Decay Curve", Number(Linear(-100., 100., "%", 0))),
        "arcurve" => ("Amp-Env Release Curve", Number(Linear(-100., 100., "%", 0))),
        "aenvexp" => ("Amp-Env Exp", Choice(&["Lin", "Exp"])),
        _ => (id, PERCENT),
    }
}

pub(super) fn seed(raw: f64) -> u32 {
    (raw as f32 * MAX_SEED as f32).round() as u32
}

fn semitones(raw: f64) -> f64 {
    f64::from(((raw as f32 - 0.5) * 24.).round() as i32)
}

impl Format {
    pub(in crate::devices_editor) fn levels(self) -> u16 {
        match self {
            Self::Switch | Self::NamedSwitch(_) => 2,
            Self::Choice(names) => names.len() as u16,
            Self::Semitones => 25,
            _ => 0,
        }
    }

    pub(super) fn selection(self, raw: f64) -> Option<(&'static [&'static str], usize)> {
        match self {
            Self::NamedSwitch(labels) => Some((labels, usize::from(raw > 0.5))),
            Self::Choice(labels) => Some((
                labels,
                (raw as f32 * (labels.len() - 1) as f32).round() as usize,
            )),
            _ => None,
        }
    }

    fn snap(self, raw: f64) -> f64 {
        match self {
            Self::Semitones => (semitones(raw) + 12.) / 24.,
            _ => raw,
        }
    }

    pub(super) fn text(self, raw: f64) -> String {
        match self {
            Self::Semitones => format!("{} st", semitones(raw)),
            Self::Number(q) => q.format(raw).trim_end().to_owned(),
            Self::Glide if raw < 0.002 => "Off".into(),
            Self::Glide if raw >= 200_f64.ln() / 2000_f64.ln() => {
                format!("{:.1} s", 0.005 * 2000_f64.powf(raw))
            }
            Self::Glide => GLIDE.format(raw),
            Self::Volume if 2. * raw * raw <= 1e-4 => "−∞ dB".into(),
            Self::Volume => format!("{:.1} dB", 20. * (2. * raw * raw).log10()),
            Self::Seed => format!("#{:06X}", seed(raw)),
            Self::Switch => if raw > 0.5 { "On" } else { "Off" }.into(),
            Self::Choice(_) | Self::NamedSwitch(_) => {
                let (names, index) = self.selection(raw).unwrap();
                names[index].into()
            }
        }
    }

    fn parse(self, text: &str) -> Option<f64> {
        let text = text.trim();
        let raw = match self {
            Self::Number(q) => q.parse(text)?,
            Self::Semitones => Quantity::Linear(-12., 12., "st", 0).parse(text)?,
            Self::Glide if text.eq_ignore_ascii_case("off") => 0.,
            Self::Glide => GLIDE.parse(text)?,
            Self::Volume
                if matches!(
                    text.to_lowercase().trim_end_matches("db").trim(),
                    "−∞" | "-∞" | "-inf"
                ) =>
            {
                0.
            }
            Self::Volume => {
                (10_f64.powf(mixer::parse_parameter_quantity(text, "db")? / 20.) * 0.5).sqrt()
            }
            Self::Seed => {
                let hex = text.strip_prefix('#').unwrap_or(text);
                if hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                f64::from(u32::from_str_radix(hex, 16).ok()?) / f64::from(MAX_SEED)
            }
            Self::Switch | Self::Choice(_) | Self::NamedSwitch(_) => return None,
        };
        raw.is_finite().then(|| raw.clamp(0., 1.))
    }

    pub(in crate::devices_editor) fn edit(
        self,
        ui: &mut Ui,
        name: &str,
        original: f64,
        default: f64,
    ) -> (Option<f64>, Response, Option<(f64, bool)>) {
        if let Some((names, selected)) = self.selection(original) {
            let last = (names.len() - 1) as f64;
            let mut next = selected;
            let response = egui::ComboBox::from_id_salt("choice")
                .width(65.)
                .show_index(ui, &mut next, names.len(), |i| names[i]);
            return (
                (selected != next).then_some(next as f64 / last),
                response.on_hover_text(name),
                None,
            );
        }
        if let Self::Switch = self {
            let mut on = original > 0.5;
            let response = ui.checkbox(&mut on, "");
            return (
                response.changed().then_some(f64::from(on)),
                response.on_hover_text(name),
                None,
            );
        }
        let field = ui.next_auto_id();
        let was_editing = ui.memory(|m| m.has_focus(field));
        let preview = field.with("preview");
        let mut raw = ui.data(|d| d.get_temp::<f64>(preview)).unwrap_or(original);
        let response = ui
            .add(
                egui::DragValue::new(&mut raw)
                    .range(0.0..=1.0)
                    .speed(1.0 / 150.0)
                    .max_decimals(8)
                    .update_while_editing(false)
                    .custom_formatter(|v, _| self.text(v))
                    .custom_parser(|text| {
                        (text != self.text(original))
                            .then(|| self.parse(text))
                            .flatten()
                    }),
            )
            .on_hover_text(format!("{name} · Double-click to reset"));
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(response.enabled(), raw);
            info.label = Some(name.into());
            info.current_text_value = Some(self.text(raw));
            info
        });
        if ui.input(|i| !i.focused || i.key_pressed(egui::Key::Escape)) {
            if response.dragged() {
                ui.ctx().stop_dragging();
            }
            ui.data_mut(|d| d.remove::<f64>(preview));
            response.surrender_focus();
            return (None, response, None);
        }
        let mut next = mixer::finish_gesture(ui, preview, original, raw, &response);
        if was_editing && response.double_clicked() {
            response.surrender_focus();
            next = Some(default);
        }
        let touch = mixer::pointer_touch(ui, &response, self.snap(raw), original);
        (
            next.map(|v| self.snap(v))
                .filter(|v| *v as f32 != original as f32),
            response,
            touch,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midpoints_follow_pentad_audio_switches_and_signed_semitone_rounding() {
        for (id, at, above) in [
            ("oversample", "×2", "×4"),
            ("noisecolor", "White", "Pink"),
            ("lfosync", "Free", "Sync"),
            ("oasaw", "Off", "On"),
            ("alloc", "Oldest", "Oldest"),
        ] {
            let (_, format) = definition(id, false);
            assert_eq!(format.text(0.5), at);
            assert_eq!(format.text(0.501), above);
        }
        let semi = definition("oasemi", false).1;
        for (raw, label, step) in [
            (0.4375, "-2 st", 10.),
            (0.5625, "2 st", 14.),
            (0.499, "0 st", 12.),
        ] {
            assert_eq!(semi.text(raw), label);
            assert_eq!(semi.snap(raw), step / 24.);
        }
    }

    #[test]
    fn known_pentad_settings_display_and_parse_in_musical_units() {
        for (id, input, display, raw) in [
            ("tune", "-25 c", "-25 c", 0.375),
            ("oasemi", "7 st", "7 st", 19. / 24.),
            ("cutoff", "2 kHz", "2000 Hz", 2. / 3.),
            ("volume", "-inf dB", "−∞ dB", 0.),
            ("volume", "0 dB", "0.0 dB", 0.5_f64.sqrt()),
            ("obpw", "25%", "25%", 0.25),
            ("glide", "off", "Off", 0.),
            ("glide", "10 s", "10.0 s", 1.),
            ("lforate", "0.05 Hz", "0.05 Hz", 0.),
            ("pmenv", "7.5", "7.5", 0.75),
            ("seed", "#c0ffee", "#C0FFEE", 0xc0ffee as f64 / 16777215.),
        ] {
            let (_, format) = definition(id, false);
            assert_eq!(format.text(raw), display, "{id}");
            assert!((format.parse(input).unwrap() - raw).abs() < 1e-7, "{id}");
            for invalid in ["NaN", "infinity", "3 apples", "1/0", "#1000000"] {
                assert_eq!(format.parse(invalid), None, "{id} {invalid}");
            }
        }
        assert_eq!(definition("lforate", true).1.text(8. / 13.), "1/4T");
        assert_eq!(definition("seed", false).1.text(0.5), "#800000");
    }
}
