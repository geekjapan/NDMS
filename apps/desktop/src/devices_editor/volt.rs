// SPDX-License-Identifier: AGPL-3.0-only
// Volt editor behavior follows VoltInstrumentCard.cs at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Ui};
use ndms_session::Command;

use super::{
    Card, Chain, envelope,
    fields::{
        BIPOLAR, Fields, PERCENT, Unit, Wave,
        parts::{Routes, lfo_target, mix, step},
        row, tabs, tabs_with,
    },
    filter_graph,
    parameters::Parameter,
};
use crate::theme;

#[cfg(test)]
mod tests;
pub(crate) mod wheel;

pub(super) const KIND: i32 = 6;

const WHEELS: f32 = 134.0;
const RAIL: f32 = 170.0;
const DESTS: [&str; 6] = ["Pitch", "Osc 2", "Cutoff", "Reso", "Level", "Pan"];
const ROUTES: Routes = Routes {
    sources: &[
        "Amp Env", "Flt Env", "LFO 1", "LFO 2", "Velocity", "Key", "Mod Whl",
    ],
    modulators: 4,
    destinations: &DESTS,
};
// Each macro target, and the word a player reads for a macro that moves it.
const MACROS: [(&str, &str); 12] = [
    ("Pitch", "pitch"),
    ("Osc 1 level", "body"),
    ("Osc 2 pitch", "interval"),
    ("Osc 2 level", "drive"),
    ("Cutoff", "bright"),
    ("Noise level", "air"),
    ("Filter 2", "tone 2"),
    ("Reso", "edge"),
    ("LFO 1 rate", "motion"),
    ("Level", "swell"),
    ("LFO 2 rate", "drift"),
    ("Pan", "width"),
];
const SYNC: [&str; 8] = ["free", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const WAVES: [(f64, Wave); 4] = [
    (0.0, Wave::Saw),
    (1.0 / 3.0, Wave::Square),
    (2.0 / 3.0, Wave::Triangle),
    (1.0, Wave::Sine),
];
const WAVE_NAMES: [&str; 4] = ["saw", "square", "triangle", "sine"];
const NOISES: [&str; 3] = ["dark", "pink", "white"];
const FILTERS: [&str; 4] = ["LP", "HP", "BP", "Notch"];
const CUTOFF: Unit = Unit::Hertz(20.0, 18_000.0);
const RESO: Unit = Unit::Range(0.0, 1.0, "", 2);
const ATTACK: Unit = Unit::Seconds(0.001, 2.0);
const RELEASE: Unit = Unit::Seconds(0.002, 5.0);

pub(super) struct Live<'a> {
    pub scope: &'a [f32],
    pub spectrum: Option<(f64, &'a [f32])>,
    pub pitch_wheel: Option<wheel::Route<'a>>,
}

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Live<'_>,
    view: Option<(usize, bool)>,
) {
    let Some(mut fields) = Fields::new(card, chain, params, commands) else {
        return;
    };
    let generation = chain.session.stamp().generation;
    ui.push_id(("volt", card.id, generation), |ui| {
        ui.spacing_mut().interact_size = egui::vec2(0.0, 18.0);
        if view.is_some_and(|(_, small)| small) {
            ui.set_width(ui.available_width().min(260.0));
            compact(ui, &mut fields, &live);
            return;
        }
        let width = ui.available_width().min(700.0);
        ui.set_width(width);
        if width >= 600.0 {
            let gap = ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(WHEELS);
                    wheels(ui, &mut fields, &live);
                });
                ui.vertical(|ui| {
                    ui.set_width(width - WHEELS - RAIL - 2.0 * gap);
                    sound(ui, &mut fields, &live);
                });
                ui.vertical(|ui| {
                    ui.set_width(RAIL);
                    rail(ui, &mut fields);
                });
            });
        } else {
            wheels(ui, &mut fields, &live);
            sound(ui, &mut fields, &live);
            ui.separator();
            rail(ui, &mut fields);
        }
    });
}

pub(super) fn cell<R>(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        content,
    )
    .inner
}

fn compact(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>) {
    ui.label("Filter 1");
    filter(ui, fields, live, (0, 164.0));
    row(ui, |ui| {
        fields.number(ui, "fil1freq", "Cutoff", CUTOFF);
        fields.number(ui, "fil1reso", "Reso", RESO);
        fields.number(ui, "attack", "Attack", ATTACK);
        fields.number(ui, "release", "Release", RELEASE);
    });
}

fn filter(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>, target: (usize, f32)) {
    filter_graph::show_volt(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        live.spectrum,
        target,
    );
}

/// The controller moves the Mod Wheel control itself (VoltSynth.h), so the wheel follows it.
fn wheels(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>) {
    let [bend, amount] = match live.scope.get(4..6) {
        Some(&[bend, amount]) => {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
            [bend, amount].map(f64::from)
        }
        _ => [fields.value("bend"), fields.value("modwheel")],
    };
    let modulates = "Mod wheel · a source in the matrix, and what vibrato rides by wheel";
    let bend = wheel::Pitch::Added(bend);
    fields.wheels(ui, live.pitch_wheel, bend, amount, modulates);
}

fn sound(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>) {
    let filter_key = ui.id().with("volt-filter");
    let mut second = ui.data(|data| data.get_temp::<bool>(filter_key).unwrap_or_default());
    let mut clear = false;
    let titles = ["Osc", "Filter", "Env", "LFO", "Mod", "Macro"];
    let tab = tabs_with(ui, &titles, |ui, tab| {
        ui.label(theme::secondary(summary(fields, tab, second)));
        clear = tab == 4
            && ui
                .button("Clear all")
                .on_hover_text("Zero every route in the matrix")
                .clicked();
    });
    if clear {
        ROUTES.clear(fields);
    }
    ui.separator();
    match tab {
        0 => oscillators(ui, fields),
        1 => {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut second, false, "Filter 1");
                ui.selectable_value(&mut second, true, "Filter 2");
            });
            ui.data_mut(|data| data.insert_temp(filter_key, second));
            filters(ui, fields, live, second);
        }
        2 => envelopes(ui, fields, live.scope),
        3 => lfos(ui, fields),
        4 => {
            ROUTES.show(ui, fields);
            ui.label(theme::secondary(
                "Drag a cell: up adds, down takes away · Double-click clears it",
            ));
        }
        _ => macros(ui, fields),
    }
}

/// What the open tab holds, in a few words.
fn summary(fields: &Fields<'_>, tab: usize, second: bool) -> String {
    let named = |id: &str, names: &[&'static str]| names[step(fields.value(id), names.len())];
    match tab {
        0 => format!(
            "{} · {} · {}",
            named("osc1wave", &WAVE_NAMES),
            named("osc2wave", &WAVE_NAMES),
            named("noisecolor", &NOISES)
        ),
        1 => {
            let [kind, slope] = if second {
                ["fil2type", "fil2slope"]
            } else {
                ["fil1type", "fil1slope"]
            };
            let slope = if fields.on(slope) { 24 } else { 12 };
            format!("{} {slope} dB/oct", named(kind, &FILTERS))
        }
        2 => "amp · filter".into(),
        3 => format!(
            "{} · {} · vibrato {}",
            named("lfo1sync", &SYNC),
            named("lfo2sync", &SYNC),
            if fields.value("vibamt") <= 1e-3 {
                "off"
            } else {
                "on"
            }
        ),
        4 => match ROUTES.count(fields) {
            1 => "1 route".into(),
            count => format!("{count} routes"),
        },
        _ => {
            let used = (0..8).filter(|&i| assigned(fields, i)).count();
            format!("8 slots, {used} assigned")
        }
    }
}

fn oscillators(ui: &mut Ui, fields: &mut Fields<'_>) {
    for (prefix, title) in [("osc1", "Osc 1"), ("osc2", "Osc 2")] {
        let id = |suffix: &str| format!("{prefix}{suffix}");
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(title, 12.0));
            let wave = step(fields.value(&id("wave")), WAVES.len());
            fields.waves(ui, &id("wave"), title, &WAVES, wave);
            ui.label(theme::secondary("Route"));
            fields.chips(ui, &id("route"), title, &["F1", "F2"]);
        });
        row(ui, |ui| {
            for (suffix, caption, unit) in [
                ("octave", "Oct", Unit::Range(-3.0, 3.0, "", 0)),
                ("semi", "Semi", Unit::Range(-12.0, 12.0, "", 0)),
                ("detune", "Fine", Unit::Range(-50.0, 50.0, "c", 0)),
                ("shape", "Shape", Unit::Amount),
                ("pw", "PW", Unit::Range(5.0, 95.0, "%", 0)),
                ("phase", "Phase", Unit::Phase),
                ("level", "Level", PERCENT),
            ] {
                fields.number(ui, &id(suffix), caption, unit);
            }
        });
        ui.separator();
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Noise", 12.0));
        fields.chips(ui, "noisecolor", "Noise", &NOISES);
        ui.label(theme::secondary("Route"));
        fields.chips(ui, "noiseroute", "Noise", &["F1", "F2"]);
    });
    row(ui, |ui| {
        fields.number(ui, "noise", "Level", PERCENT);
        mix(
            ui,
            &["osc1level", "osc2level", "noise"].map(|id| fields.value(id)),
        );
    });
}

fn filters(ui: &mut Ui, fields: &mut Fields<'_>, live: &Live<'_>, second: bool) {
    filter(ui, fields, live, (usize::from(second), 104.0));
    let prefix = if second { "fil2" } else { "fil1" };
    ui.horizontal_wrapped(|ui| {
        fields.chips(ui, &format!("{prefix}type"), "", &FILTERS);
        fields.chips(ui, &format!("{prefix}slope"), "", &["12 dB", "24 dB"]);
    });
    row(ui, |ui| {
        for (suffix, caption, unit) in [
            ("freq", "Cutoff", CUTOFF),
            ("reso", "Reso", RESO),
            ("env", "Env", BIPOLAR),
            ("key", "Key", PERCENT),
            ("lfo", "LFO", BIPOLAR),
        ] {
            fields.number(ui, &format!("{prefix}{suffix}"), caption, unit);
        }
        if !second {
            fields.number(ui, "fil1tof2", "To F2", PERCENT);
        }
        fields.number(ui, "fildrive", "Drive", PERCENT);
        fields.number(ui, "wheellfo", "Wheel", PERCENT);
    });
}

fn envelopes(ui: &mut Ui, fields: &mut Fields<'_>, scope: &[f32]) {
    envelope::show(
        ui,
        fields.card,
        fields.chain,
        fields.params,
        fields.commands,
        scope,
    );
    for (prefix, title) in [("", "Amp"), ("f", "Filter")] {
        row(ui, |ui| {
            ui.label(theme::strong(title, 12.0));
            for (stage, caption, unit) in [
                ("attack", "A", ATTACK),
                ("decay", "D", Unit::Seconds(0.002, 4.0)),
                ("sustain", "S", PERCENT),
                ("release", "R", RELEASE),
                ("dcurve", "D curve", BIPOLAR),
                ("rcurve", "R curve", BIPOLAR),
            ] {
                fields.number(ui, &format!("{prefix}{stage}"), caption, unit);
            }
        });
    }
}

fn lfos(ui: &mut Ui, fields: &mut Fields<'_>) {
    for (lfo, title) in ["LFO 1", "LFO 2"].into_iter().enumerate() {
        let id = |suffix: &str| format!("lfo{}{suffix}", lfo + 1);
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong(title, 12.0));
            fields.chips(ui, &id("shape"), title, &["sin", "tri", "sqr", "S&H"]);
            ui.label(theme::secondary(lfo_target(fields, lfo, &DESTS)));
        });
        row(ui, |ui| {
            let rate = match step(fields.value(&id("sync")), SYNC.len()) {
                0 => Unit::Hertz(0.05, 20.0),
                division => Unit::Synced(SYNC[division], 0.05, 20.0),
            };
            fields.number(ui, &id("rate"), "Rate", rate);
            fields.number(ui, &id("depth"), "Depth", PERCENT);
            fields.menu(ui, &id("sync"), "Sync", &SYNC);
            fields.number(ui, &id("fade"), "Fade", Unit::Glide(0.01, 5.0));
        });
        ui.separator();
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::strong("Vibrato", 12.0));
        fields.toggle(ui, "vibwheel", "By wheel");
        ui.label(theme::secondary("→ Pitch"))
            .on_hover_text("Vibrato always rides the pitch");
    });
    row(ui, |ui| {
        fields.number(ui, "vibrate", "Rate", Unit::Hertz(0.1, 12.0));
        fields.number(ui, "vibamt", "Depth", Unit::Range(0.0, 50.0, "c", 0));
    });
}

fn assigned(fields: &Fields<'_>, slot: usize) -> bool {
    (fields.value(&format!("mac{slot}amt")) - 0.5).abs() > 0.01
}

fn macros(ui: &mut Ui, fields: &mut Fields<'_>) {
    let columns = if ui.available_width() >= 420.0 { 4 } else { 2 };
    for first in (0..8).step_by(columns) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for slot in first..first + columns {
                macro_slot(ui, fields, slot);
            }
        });
    }
}

fn macro_slot(ui: &mut Ui, fields: &mut Fields<'_>, slot: usize) {
    let used = assigned(fields, slot);
    let dest = format!("mac{slot}dest");
    let current = step(fields.value(&dest), MACROS.len());
    let (target, word) = MACROS[current];
    let title = format!("Macro {}", slot + 1);
    let fill = if used { theme::CONTROL } else { theme::WELL };
    egui::Frame::new()
        .fill(theme::color(fill))
        .stroke(egui::Stroke::new(1.0, theme::color(theme::GRID)))
        .corner_radius(3.0)
        .inner_margin(3.0)
        .show(ui, |ui| {
            cell(ui, 94.0, |ui| {
                ui.set_width(94.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let unit = PERCENT;
                    fields.number_in(ui, &format!("mac{slot}val"), unit, 45.0);
                    fields.number_in(ui, &format!("mac{slot}amt"), BIPOLAR, 45.0);
                });
                let ink = if used { theme::INK } else { theme::SUBTLE };
                let faint = |text: String, ink| {
                    egui::RichText::new(text)
                        .size(11.0)
                        .color(theme::color(ink))
                };
                ui.label(faint(
                    if used {
                        format!("{title} · {word}")
                    } else {
                        title.clone()
                    },
                    ink,
                ));
                let mut next = current;
                let text = if used {
                    faint(format!("→ {target}"), theme::MUTED)
                } else {
                    faint("unassigned".into(), theme::SUBTLE)
                };
                let menu = egui::ComboBox::from_id_salt(&dest)
                    .width(ui.available_width())
                    .selected_text(text)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, (name, _)) in MACROS.iter().enumerate() {
                            ui.selectable_value(&mut next, index, *name);
                        }
                    })
                    .response;
                menu.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::ComboBox,
                        true,
                        format!("{title} target"),
                    )
                });
                fields.control(ui, &menu, &dest);
                if next != current {
                    fields.set(&dest, next as f64 / (MACROS.len() - 1) as f64);
                }
            });
        });
}

fn rail(ui: &mut Ui, fields: &mut Fields<'_>) {
    ui.push_id("rail", |ui| {
        if tabs(ui, &["Global", "Voice"]) == 0 {
            global(ui, fields);
        } else {
            voice(ui, fields);
        }
    });
}

fn global(ui: &mut Ui, fields: &mut Fields<'_>) {
    // Two switches make three modes: Legato only acts in Mono.
    let mode = usize::from(fields.on("mono")) * (1 + usize::from(fields.on("legato")));
    ui.horizontal_wrapped(|ui| {
        for (index, label) in ["Poly", "Mono", "Legato"].into_iter().enumerate() {
            let response = ui.selectable_label(index == mode, label);
            fields.control(ui, &response, if index == 2 { "legato" } else { "mono" });
            if response.clicked() && index != mode {
                fields.set("mono", f64::from(index != 0));
                if index != 0 {
                    fields.set("legato", f64::from(index == 2));
                }
            }
        }
    });
    row(ui, |ui| {
        fields.number(ui, "fil1freq", "Cutoff", CUTOFF);
        fields.number(ui, "fil1reso", "Reso", RESO);
        fields.number(ui, "glide", "Glide", Unit::Glide(0.005, 0.6));
    });
    ui.separator();
    row(ui, |ui| {
        fields.number(ui, "volume", "Volume", PERCENT);
        fields.number(ui, "drive", "Drive", PERCENT);
        fields.number(ui, "outpan", "Pan", Unit::Pan);
    });
}

fn voice(ui: &mut Ui, fields: &mut Fields<'_>) {
    for amp in 1..=2 {
        row(ui, |ui| {
            ui.label(theme::strong(format!("Amp {amp}"), 12.0));
            fields.number(ui, &format!("amp{amp}level"), "Level", PERCENT);
            fields.number(ui, &format!("amp{amp}pan"), "Pan", Unit::Pan);
        });
    }
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.label(theme::secondary("Unison"));
        fields.chips(ui, "univoices", "Unison", &["1", "2", "4", "7"]);
    });
    row(ui, |ui| {
        fields.number(ui, "unison", "Detune", PERCENT);
        fields.number(ui, "unispread", "Spread", PERCENT);
        fields.number(ui, "velamp", "Vel Amp", PERCENT);
        fields.number(ui, "velfilter", "Vel Fil", PERCENT);
    });
}
