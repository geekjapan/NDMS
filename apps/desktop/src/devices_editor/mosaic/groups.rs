// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic group and layer controls follow MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use ndms_session::{MosaicGroupEdit, MosaicRoundRobin};

fn choose(ui: &mut Ui, layout: &MosaicLayout, selected: &mut usize) {
    let label = |index: usize| format!("{} · {}", index + 1, layout.groups[index].name);
    egui::ComboBox::from_id_salt("mosaic-group")
        .width(ui.available_width().min(126.0))
        .selected_text(label(*selected))
        .truncate()
        .show_ui(ui, |ui| {
            for i in 0..layout.groups.len() {
                ui.selectable_value(selected, i, label(i));
            }
        });
}

pub(super) fn layer(
    ui: &mut Ui,
    layout: &MosaicLayout,
    selected: usize,
    changes: &mut MosaicZoneEdit,
) {
    let zone = layout.zones[selected];
    let mut group = zone.group;
    ui.horizontal_wrapped(|ui| {
        ui.label("Layer");
        choose(ui, layout, &mut group);
        if group != zone.group {
            changes.group = Some(group);
        }
        let mut release = zone.release;
        if ui.checkbox(&mut release, "Release trigger").changed() {
            changes.release = Some(release);
        }
    });
    let steps = layout.groups[group].steps;
    if steps > 1 {
        changes.step =
            number(ui, "RR step", zone.step as f64, 1.0..=steps as f64, 0).map(|n| n as u32);
    }
}

fn number(
    ui: &mut Ui,
    name: &str,
    value: f64,
    range: std::ops::RangeInclusive<f64>,
    decimals: usize,
) -> Option<f64> {
    ui.horizontal(|ui| {
        let changed = mixer::number(ui, value, range, 0.2, decimals, name);
        ui.add(egui::Label::new(name).truncate());
        changed
    })
    .inner
}

pub(super) fn show(
    ui: &mut Ui,
    layout: &MosaicLayout,
    selected: &mut usize,
    target: Target,
    commands: &mut Vec<Command>,
) {
    if *selected >= layout.groups.len() {
        *selected = 0;
    }
    ui.horizontal_wrapped(|ui| {
        if !layout.groups.is_empty() {
            choose(ui, layout, selected);
        }
        if ui.button("+ Group").clicked() {
            commands.push(target.command(MosaicEdit::Group {
                index: None,
                changes: MosaicGroupEdit::default(),
            }));
            *selected = layout.groups.len();
        }
    });
    let index = *selected;
    let Some(group) = layout.groups.get(index) else {
        return;
    };
    let mut members = layout.zones.iter().filter(|z| z.group == index);
    let count = members.clone().count();
    let releases = members.clone().filter(|z| z.release).count();
    ui.label(theme::secondary(format!(
        "{count} zones · {releases} release"
    )));
    ui.push_id(index, |ui| {
        let mut changes = MosaicGroupEdit {
            gain_db: number(ui, "Group gain (dB)", group.gain_db.into(), -24.0..=12.0, 1),
            tune_cents: number(
                ui,
                "Group tune (cents)",
                group.tune_cents.into(),
                -100.0..=100.0,
                0,
            ),
            round_robin: number(ui, "Seq len", group.steps as f64, 1.0..=16.0, 0).map(|v| v as u8),
            ..Default::default()
        };
        ui.horizontal_wrapped(|ui| {
            for (label, mode) in [
                ("Sequential", MosaicRoundRobin::Sequential),
                ("Random", MosaicRoundRobin::Random),
                ("No repeat", MosaicRoundRobin::NoRepeat),
            ] {
                if ui
                    .selectable_label(group.round_robin == mode as usize, label)
                    .clicked()
                    && group.round_robin != mode as usize
                {
                    changes.mode = Some(mode);
                }
            }
        });
        if changes != MosaicGroupEdit::default() {
            commands.push(target.command(MosaicEdit::Group {
                index: Some(index),
                changes,
            }));
        }
        let Some(first) = members.next() else {
            ui.label("Select a zone and change its layer to add it here.");
            return;
        };
        ui.label(theme::secondary(
            "Applies to all zones in this group · 0 clears",
        ));
        let mut exclusive = number(
            ui,
            "Exclusive group",
            first.exclusive_group.into(),
            0.0..=64.0,
            0,
        )
        .map(|v| v as u8);
        let mut off_by = number(ui, "Off by", first.off_by.into(), 0.0..=64.0, 0).map(|v| v as u8);
        let mixed =
            members.any(|z| z.exclusive_group != first.exclusive_group || z.off_by != first.off_by);
        if mixed {
            ui.label(theme::secondary("Mixed values · showing the first zone"));
        }
        if ui
            .add_enabled(
                mixed || first.exclusive_group != 0 || first.off_by != 0,
                egui::Button::new("Clear exclusions"),
            )
            .clicked()
        {
            exclusive = Some(0);
            off_by = Some(0);
        }
        if exclusive.is_some() || off_by.is_some() {
            commands.push(target.command(MosaicEdit::GroupExclusive {
                index,
                exclusive,
                off_by,
            }));
        }
    });
}
