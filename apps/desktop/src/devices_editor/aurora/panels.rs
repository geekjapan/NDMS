// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Sense, Stroke, Ui, Vec2, pos2};

use super::{Chain, PERCENT, Unit, row, theme, wheel};
use crate::devices_editor::fields::{
    BIPOLAR, Fields,
    parts::{Routes, lfo_target, step},
};

const SHAPES: &[&str] = &["Sine", "Triangle", "Square", "Sample & hold"];
const SYNC: &[&str] = &["Free", "1 bar", "1/2", "1/4", "1/8", "1/16", "1/32", "1/64"];
const MOTION: &[&str] = &[
    "Pitch", "Osc 2", "Position", "Cutoff", "Reso", "Level", "Pan",
];
pub(super) const ROUTES: Routes = Routes {
    sources: &[
        "Env 1", "Env 2", "LFO 1", "LFO 2", "Velocity", "Key", "Mod Whl", "Random",
    ],
    modulators: 4,
    destinations: MOTION,
};
const MACRO_TARGETS: [(&str, &str); 12] = [
    ("Pitch", "pitch"),
    ("Warp", "shape"),
    ("Osc 2 pitch", "interval"),
    ("Osc 2 level", "layer"),
    ("Position", "shimmer"),
    ("Sub level", "weight"),
    ("Cutoff", "air"),
    ("Resonance", "edge"),
    ("Unison", "width"),
    ("Level", "swell"),
    ("Drive", "grit"),
    ("Pan", "place"),
];

fn cycle(response: &egui::Response, current: usize, count: usize) -> usize {
    if response.clicked() {
        (current + 1) % count
    } else if response.secondary_clicked() {
        (current + count - 1) % count
    } else {
        current
    }
}

pub(super) fn sub_and_unison(ui: &mut Ui, controls: &mut Fields<'_>) {
    ui.separator();
    row(ui, |ui| {
        controls.menu(ui, "subwave", "Sub wave", &["Sine", "Square", "Triangle"]);
        controls.number(ui, "sublevel", "Sub level", PERCENT);
        controls.number(ui, "suboct", "Sub oct", Unit::Steps(-3.0, 1.0, ""));
        controls.number(ui, "unison", "Voices", Unit::Steps(1.0, 7.0, ""));
        controls.number(ui, "unidetune", "Detune", Unit::Range(0.0, 50.0, "c", 0));
        controls.number(ui, "unispread", "Spread", PERCENT);
    });
}

pub(super) fn filters(ui: &mut Ui, controls: &mut Fields<'_>) {
    for (prefix, title, freq, reso) in [
        ("fil1", "Filter 1", "cutoff", "resonance"),
        ("fil2", "Filter 2", "fil2freq", "fil2reso"),
    ] {
        row(ui, |ui| {
            ui.label(theme::strong(title, 12.0));
            controls.menu(
                ui,
                &format!("{prefix}type"),
                "Type",
                &["LP", "HP", "BP", "Notch", "Morph"],
            );
            controls.menu(ui, &format!("{prefix}slope"), "Slope", &["12 dB", "24 dB"]);
            controls.number(ui, freq, "Cutoff", Unit::Hertz(20.0, 18_000.0));
            controls.number(ui, reso, "Reso", PERCENT);
            controls.number(ui, &format!("{prefix}env"), "Env", BIPOLAR);
            controls.number(ui, &format!("{prefix}lfo"), "LFO", BIPOLAR);
            controls.number(ui, &format!("{prefix}key"), "Key", PERCENT);
        });
    }
    row(ui, |ui| {
        for (id, title) in [
            ("routeosc1", "Oscillator 1"),
            ("routeosc2", "Oscillator 2"),
            ("routesub", "Sub"),
        ] {
            controls.menu(ui, id, title, &["Filter 1", "Filter 2", "Both", "Dry"]);
        }
        controls.menu(ui, "filseries", "Routing", &["Parallel", "Series"]);
    });
}

pub(super) fn envelopes(ui: &mut Ui, controls: &mut Fields<'_>) {
    for (prefix, title) in [("", "Envelope 1"), ("env2", "Envelope 2")] {
        row(ui, |ui| {
            ui.label(theme::strong(title, 12.0));
            for (id, caption, unit) in [
                ("attack", "A", Unit::Seconds(0.001, 2.0)),
                ("decay", "D", Unit::Seconds(0.002, 3.0)),
                ("sustain", "S", PERCENT),
                ("release", "R", Unit::Seconds(0.002, 4.0)),
                ("dcurve", "D curve", BIPOLAR),
                ("rcurve", "R curve", BIPOLAR),
            ] {
                controls.number(ui, &format!("{prefix}{id}"), caption, unit);
            }
        });
    }
}

pub(super) fn lfos(ui: &mut Ui, chain: Chain<'_>, controls: &mut Fields<'_>) {
    for lfo in 0..2 {
        ui.push_id(lfo, |ui| lfo_controls(ui, chain, lfo, controls));
    }
}

fn lfo_controls(ui: &mut Ui, chain: Chain<'_>, lfo: usize, controls: &mut Fields<'_>) {
    ui.horizontal(|ui| {
        ui.label(theme::strong(["LFO 1", "LFO 2"][lfo], 12.0));
        ui.label(theme::secondary(lfo_target(controls, lfo, MOTION)));
    });
    let mut samples = [0.0; 128];
    let document = chain.session.document();
    let params: Vec<_> = controls
        .params
        .iter()
        .flat_map(|parameter| (parameter.value() as f32).to_le_bytes())
        .collect();
    let count = ndms_instruments::instrument_lfo_preview(
        document,
        controls.card.value,
        Some(&params),
        [0, 0, lfo],
        None,
        &mut samples,
    )
    .map_or(0, |(count, _)| count);
    if count > 1 {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, 3.0, theme::color(theme::WELL));
        let points = samples[..count]
            .iter()
            .enumerate()
            .map(|(index, sample)| {
                pos2(
                    rect.left() + rect.width() * index as f32 / (count - 1) as f32,
                    rect.center().y - rect.height() * 0.4 * sample,
                )
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            Stroke::new(1.5, theme::color(theme::INK)),
        ));
    }
    row(ui, |ui| {
        let prefix = ["lfo1", "lfo2"][lfo];
        let sync = format!("{prefix}sync");
        controls.menu(ui, &format!("{prefix}shape"), "Shape", SHAPES);
        controls.menu(ui, &sync, "Sync", SYNC);
        let rate = match (controls.value(&sync) * (SYNC.len() - 1) as f64).round() as usize {
            0 => Unit::Hertz(0.05, 20.0),
            division => Unit::Synced(SYNC[division], 0.05, 20.0),
        };
        controls.number(ui, &format!("{prefix}rate"), "Rate", rate);
        controls.number(ui, &format!("{prefix}depth"), "Depth", PERCENT);
    });
}

/// What steers both table positions: the strongest route into Position.
pub(super) fn position_source(controls: &Fields<'_>) -> Option<String> {
    let mut strongest = (0.02, None);
    for (source, name) in ROUTES.sources.iter().enumerate() {
        let amount = 2.0 * (controls.value(&format!("mtx{source}_2")) - 0.5).abs();
        if amount > strongest.0 {
            strongest = (amount, Some(*name));
        }
    }
    let name = strongest.1?.to_lowercase();
    Some(format!("{name} → pos"))
}

/// Where the second envelope lands (AuroraModulation.cs). The first one always shapes the amp.
pub(in crate::devices_editor) fn envelope_target(value: impl Fn(&str) -> f64) -> String {
    let used = |id: &str| 2.0 * (value(id) - 0.5).abs() > 0.02;
    let mut hits: Vec<_> = MOTION
        .iter()
        .enumerate()
        .filter(|(index, _)| used(&format!("mtx1_{index}")))
        .map(|(_, name)| *name)
        .collect();
    if !hits.contains(&"Cutoff") && (used("fil1env") || used("fil2env")) {
        hits.push("Cutoff");
    }
    if hits.is_empty() {
        "unrouted".into()
    } else {
        format!("→ {}", hits.join(" · "))
    }
}

pub(super) fn matrix(ui: &mut Ui, controls: &mut Fields<'_>) {
    ROUTES.show(ui, controls);
    ui.label(theme::secondary(
        "Drag a cell: up adds, down takes away · Double-click clears it",
    ));
}

/// What the open tab holds, in a few words. `tables` names what each oscillator plays.
pub(super) fn summary(controls: &Fields<'_>, tab: usize, tables: [&str; 2]) -> String {
    let named = |id: &str, names: &[&'static str]| names[step(controls.value(id), names.len())];
    let sync = |id| match named(id, SYNC) {
        "Free" => "free",
        division => division,
    };
    match tab {
        0 => {
            let sub = named("subwave", &["sin", "sqr", "tri"]);
            format!("{} · {} · sub {sub}", tables[0], tables[1])
        }
        1 => ["fil1", "fil2"]
            .map(|prefix| {
                let kind = named(
                    &format!("{prefix}type"),
                    &["LP", "HP", "BP", "Notch", "Morph"],
                );
                let slope = named(&format!("{prefix}slope"), &["12", "24"]);
                format!("{kind} {slope} dB/oct")
            })
            .join(" · "),
        2 => "amp · free".into(),
        3 => format!("{} · {}", sync("lfo1sync"), sync("lfo2sync")),
        4 => match ROUTES.count(controls) {
            1 => "1 route".into(),
            count => format!("{count} routes"),
        },
        _ => [
            ("fxdriveon", "fxdrive", "drive"),
            ("fxchoruson", "fxchorus", "chorus"),
            ("fxreverbon", "fxreverb", "reverb"),
        ]
        .map(|(on, amount, name)| {
            if controls.on(on) && controls.value(amount) > 1e-3 {
                name
            } else {
                "—"
            }
        })
        .join(" → "),
    }
}

/// One effect. Switched off, its box sinks into the card.
fn effect(
    ui: &mut Ui,
    controls: &mut Fields<'_>,
    on: &str,
    title: &str,
    add: impl FnOnce(&mut Ui, &mut Fields<'_>),
) {
    let fill = if controls.on(on) {
        theme::CONTROL
    } else {
        theme::WELL
    };
    egui::Frame::new()
        .fill(theme::color(fill))
        .stroke(Stroke::new(1.0, theme::color(theme::GRID)))
        .corner_radius(3.0)
        .inner_margin(4.0)
        .show(ui, |ui| {
            row(ui, |ui| {
                controls.toggle(ui, on, title);
                add(ui, controls);
            });
        });
}

pub(super) fn effects(ui: &mut Ui, controls: &mut Fields<'_>) {
    effect(ui, controls, "fxdriveon", "Drive", |ui, controls| {
        controls.menu(ui, "fxdrivemode", "Mode", &["Tube", "Tape", "Fold"]);
        controls.number(ui, "fxdrive", "Drive", PERCENT);
        controls.number(ui, "fxtone", "Tone", BIPOLAR);
    });
    effect(ui, controls, "fxchoruson", "Chorus", |ui, controls| {
        controls.menu(ui, "fxchorusvoices", "Voices", &["1×", "2×", "4×"]);
        controls.number(ui, "fxchorus", "Chorus", PERCENT);
        controls.number(ui, "fxchorusrate", "Rate", Unit::Hertz(0.1, 6.0));
    });
    effect(ui, controls, "fxreverbon", "Reverb", |ui, controls| {
        controls.menu(ui, "fxreverbmode", "Mode", &["Room", "Hall", "Plate"]);
        controls.number(ui, "fxreverb", "Reverb", PERCENT);
        controls.number(ui, "fxreverbsize", "Size", PERCENT);
    });
}

pub(super) fn global(
    ui: &mut Ui,
    show_macros: bool,
    pitch_wheel: Option<wheel::Route<'_>>,
    scope: &[f32],
    controls: &mut Fields<'_>,
) {
    ui.separator();
    // The controller moves the Mod Wheel control itself (WavetableParams.cpp:131).
    let [bend, amount] = match scope.get(10..12) {
        Some(&[bend, amount]) => {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(32));
            [bend, amount].map(f64::from)
        }
        _ => [controls.value("bend"), controls.value("modwheel")],
    };
    let pitch = wheel::Pitch::Added(bend);
    let modulates = "Mod wheel · a source in the matrix";
    controls.wheels(ui, pitch_wheel, pitch, amount, modulates);
    // The card opens on its Global page (AuroraInstrumentCard.cs:139).
    let page = egui::CollapsingHeader::new("Global").default_open(true);
    page.show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            controls.chips(ui, "mono", "", &["Poly", "Mono"]);
        });
        row(ui, |ui| {
            controls.number(ui, "bendrange", "Bend", Unit::Steps(1.0, 12.0, "st"));
            controls.number(ui, "gain", "Volume", PERCENT);
            controls.number(ui, "outpan", "Pan", Unit::Pan);
        });
    });
    egui::CollapsingHeader::new("Macros")
        .id_salt(show_macros)
        .default_open(show_macros)
        .show(ui, |ui| {
            let page_id = ui.id().with("macro-page");
            let mut page = ui.data(|data| data.get_temp::<usize>(page_id).unwrap_or_default());
            let active: [bool; 8] =
                std::array::from_fn(|m| (controls.value(&format!("mac{m}amt")) - 0.5).abs() > 0.01);
            let pages = ["1–3", "4–6", "7–8"];
            let used =
                |range: std::ops::Range<usize>| active[range].iter().filter(|&&on| on).count();
            ui.horizontal_wrapped(|ui| {
                for (index, label) in pages.into_iter().enumerate() {
                    ui.selectable_value(&mut page, index, label);
                }
                ui.label(theme::secondary(format!("{}/8 in use", used(0..8))));
            });
            let macros = |page: usize| page * 3..((page + 1) * 3).min(8);
            for index in macros(page) {
                let prefix = format!("mac{index}");
                let dest = format!("{prefix}dest");
                let limit = (MACRO_TARGETS.len() - 1) as f64;
                let current = (controls.value(&dest) * limit).round_ties_even() as usize;
                let (target, word) = MACRO_TARGETS[current];
                let mut label = format!("Macro {}", index + 1);
                let mut text = format!("→ {target}");
                if active[index] {
                    label.push_str(&format!(" · {word}"));
                } else {
                    text.push_str(" · off");
                }
                ui.label(label);
                row(ui, |ui| {
                    controls.number(ui, &format!("{prefix}val"), "Value", PERCENT);
                    controls.number(ui, &format!("{prefix}amt"), "Amount", BIPOLAR);
                    let button = ui
                        .button(text)
                        .on_hover_text("Click for next target, right-click for previous");
                    let mut next = cycle(&button, current, MACRO_TARGETS.len());
                    let menu = ui.menu_button("Target", |ui| {
                        for (i, (name, _)) in MACRO_TARGETS.iter().enumerate() {
                            if ui.selectable_value(&mut next, i, *name).clicked() {
                                ui.close();
                            }
                        }
                    });
                    controls.control(ui, &menu.response, &dest);
                    if next != current {
                        controls.set(&dest, next as f64 / limit);
                    }
                });
            }
            let next = (page + 1) % pages.len();
            let usage = match used(macros(next)) {
                0 => "free".to_owned(),
                n => format!("{n} in use"),
            };
            let pager = ui
                .button(format!("M{} · {usage}", pages[next]))
                .on_hover_text("Click for next page, right-click for previous");
            page = cycle(&pager, page, pages.len());
            ui.data_mut(|data| data.insert_temp(page_id, page));
        });
}
