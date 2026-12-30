// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Selected zone readouts follow MosaicInstrumentCard at ea4778c2.

use super::*;
use crate::settings::loc;

pub(super) fn choose(ui: &mut Ui, zones: &[MosaicZoneLayout], index: usize) -> usize {
    let label = |i: usize| format!("{} · {}", i + 1, note_name(zones[i].root));
    let visible = |i: &usize| zones[*i].release == zones[index].release;
    let mut selected = index;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let title = ui.label("Zone");
        egui::ComboBox::from_id_salt("zone-selection")
            .selected_text(label(index))
            .width(ui.available_width().min(78.0))
            .truncate()
            .show_ui(ui, |ui| {
                for i in (0..zones.len()).filter(visible) {
                    ui.selectable_value(&mut selected, i, label(i));
                }
            })
            .response
            .labelled_by(title.id);
        let prev = (0..index).rev().find(visible);
        let next = (index + 1..zones.len()).find(visible);
        for (name, neighbor) in [("Prev", prev), ("Next", next)] {
            if ui
                .add_enabled(neighbor.is_some(), egui::Button::new(name).small())
                .clicked()
                && let Some(i) = neighbor
            {
                selected = i;
            }
        }
    });
    selected
}

pub(super) fn summary(ui: &mut Ui, layout: &MosaicLayout, zone: MosaicZoneLayout) -> bool {
    let group = &layout.groups[zone.group];
    let layer = group.name.rsplit('·').next().unwrap_or_default().trim();
    let root = note_name(zone.root);
    let chip = if zone.release {
        format!("{root} · release")
    } else if group.steps > 1 {
        format!("{root} · {layer} · rr {}/{}", zone.step, group.steps)
    } else {
        format!("{root} · {layer}")
    };
    ui.add(
        egui::Label::new(egui::RichText::new(&chip).color(theme::role("AccentBright"))).truncate(),
    )
    .on_hover_text(chip);
    let [lo, hi] = zone.keys;
    let keys = if lo == hi {
        note_name(lo)
    } else {
        format!("{}–{}", note_name(lo), note_name(hi))
    };
    let [low, high] = zone.velocities;
    ui.small(format!("Keys {keys} · Vel {low}–{high}"));
    ui.horizontal_wrapped(|ui| {
        if zone.velocity_fade_in > 0 {
            ui.small(format!("Xf vel {}", zone.velocity_fade_in));
        }
        ui.small_button(loc("Open in Sample")).clicked()
    })
    .inner
}

pub(super) fn voices(
    ui: &mut Ui,
    target: Target,
    stamp: Stamp,
    params: &[Parameter],
    scope: &[f32],
    commands: &mut Vec<Command>,
) {
    let Some(reg) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let get = |id: &str| params.iter().find(|p| reg.parameters[p.index].id == id);
    let [
        Some(mode),
        Some(poly),
        Some(per_key),
        Some(fade),
        Some(pedal),
        Some(level),
        Some(pan),
        Some(glide),
        Some(volume),
        Some(velocity),
    ] = [
        "voicemode",
        "polyphony",
        "perkey",
        "oldfade",
        "pedal",
        "volume",
        "pan",
        "glide",
        "output",
        "velamount",
    ]
    .map(get)
    else {
        return;
    };
    let mut set = |param: &Parameter, value: f64| {
        if (param.value() - value).abs() > 1e-7 {
            commands.push(target.parameter(param.index, value.clamp(0.0, 1.0)));
        }
    };
    let current = (mode.value() * 2.0).round() as usize;
    let counts = [16, 32, 64, 128];
    let limit = (poly.value().clamp(0.0, 1.0) * 3.0).round() as usize;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let label = format!("Poly {}", counts[limit]);
        if current == 0 {
            ui.menu_button(label, |ui| {
                ui.set_width(184.0);
                ui.label(loc("Polyphony"));
                ui.horizontal_wrapped(|ui| {
                    for (i, count) in counts.into_iter().enumerate() {
                        if ui.selectable_label(limit == i, count.to_string()).clicked() {
                            set(poly, i as f64 / 3.0);
                            ui.close();
                        }
                    }
                });
                if let [active, max, held, sustained, release, ..] = scope {
                    ui.add(egui::ProgressBar::new(active / max.max(1.0)));
                    ui.small(format!(
                        "Held {held:.0} · Pedal {sustained:.0} · Release {release:.0}"
                    ));
                }
                ui.small(loc("Steal released, quietest, then oldest"));
                if let Some(value) = groups::knob(
                    ui,
                    "Per key",
                    1.0 + (per_key.value() * 3.0).round(),
                    1.0..=4.0,
                    0,
                    (target, stamp, per_key),
                    |count| (count.round() - 1.0) / 3.0,
                ) {
                    set(per_key, value);
                }
                if let Some(value) = groups::knob(
                    ui,
                    "Old fade (ms)",
                    200.0_f64.powf(fade.value()),
                    1.0..=200.0,
                    0,
                    (target, stamp, fade),
                    |ms| ms.log(200.0),
                ) {
                    set(fade, value);
                }
            });
        } else if ui.button(label).clicked() {
            set(mode, 0.0);
        }
        for (i, label) in [(1, "Mono"), (2, "Choke")] {
            if ui.selectable_label(current == i, label).clicked() {
                set(mode, i as f64 / 2.0);
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        let mut enabled = pedal.value() >= 0.5;
        if ui.checkbox(&mut enabled, "CC64").changed() {
            set(pedal, f64::from(enabled));
        }
        if let [active, limit, _, _, _, down, ..] = scope {
            if enabled && *down > 0.5 {
                ui.colored_label(theme::color(theme::GREEN), loc("Down"));
            }
            ui.small(crate::settings::loc_format(
                "{0} / {1} voices",
                &[&format!("{active:.0}"), &format!("{limit:.0}")],
            ));
        }
    });
    for (p, label, min) in [
        (level, "Level %", 0.0),
        (pan, "Pan %", -100.0),
        (volume, "Volume %", 0.0),
        (velocity, "Vel → Vol %", 0.0),
    ] {
        let range = 100.0 - min;
        let shown = min + range * p.value();
        let owner = (target, stamp, p);
        if let Some(value) = groups::knob(ui, label, shown, min..=100.0, 0, owner, |percent| {
            (percent - min) / range
        }) {
            set(p, value);
        }
    }
    let ms = if glide.value() <= 0.001 {
        0.0
    } else {
        2000.0_f64.powf(glide.value())
    };
    let owner = (target, stamp, glide);
    if let Some(value) = groups::knob(ui, "Glide (ms)", ms, 0.0..=2000.0, 0, owner, |ms| {
        ms.max(1.0).log(2000.0)
    }) {
        set(glide, value);
    }
}
