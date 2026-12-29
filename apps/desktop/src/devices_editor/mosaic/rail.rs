// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Selected zone readouts follow MosaicInstrumentCard at ea4778c2.

use super::*;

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
        egui::Label::new(egui::RichText::new(&chip).color(theme::color(theme::AMBER))).truncate(),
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
        ui.small_button("Open in Sample").clicked()
    })
    .inner
}
