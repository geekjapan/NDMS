// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic group and layer controls follow MosaicInstrumentCard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::devices_editor::parameters::{
    graph_entry::{self, Edit, Field},
    units::Quantity,
};
use crate::settings::loc;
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
        ui.label(loc("Layer"));
        choose(ui, layout, &mut group);
        if group != zone.group {
            changes.group = Some(group);
        }
        let mut release = zone.release;
        if ui.checkbox(&mut release, loc("Release trigger")).changed() {
            changes.release = Some(release);
        }
    });
    let steps = layout.groups[group].steps;
    if steps > 1 {
        changes.step =
            number(ui, "RR step", zone.step as f64, 1.0..=steps as f64, 0).map(|n| n as u32);
    }
}

pub(super) fn number(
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

/// A number over one of Mosaic's own parameters. It reports and returns normalized values.
pub(super) fn knob(
    ui: &mut Ui,
    name: &str,
    value: f64,
    range: std::ops::RangeInclusive<f64>,
    decimals: usize,
    (target, stamp, param): (Target, Stamp, &Parameter),
    normalize: impl Fn(f64) -> f64,
) -> Option<f64> {
    ui.horizontal(|ui| {
        let (changed, _, touch) =
            mixer::number_response_with_touch(ui, value, range, 0.2, decimals, name);
        if let Some((value, released)) = touch {
            target.touch(ui, stamp, param.index, (normalize(value), released));
        }
        ui.add(egui::Label::new(name).truncate());
        changed.map(&normalize)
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
        if ui.button(loc("+ Group")).clicked() {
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
            ui.label(loc("Select a zone and change its layer to add it here."));
            return;
        };
        ui.label(theme::secondary(loc(
            "Applies to all zones in this group · 0 clears",
        )));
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
            ui.label(theme::secondary(loc(
                "Mixed values · showing the first zone",
            )));
        }
        if ui
            .add_enabled(
                mixed || first.exclusive_group != 0 || first.off_by != 0,
                egui::Button::new(loc("Clear exclusions")),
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

// These shape all layers, including the release zones in other groups.
pub(super) fn performance(
    ui: &mut Ui,
    params: &[Parameter],
    target: Target,
    stamp: Stamp,
    commands: &mut Vec<Command>,
) {
    let Some(reg) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let param = |id: &str| params.iter().find(|p| reg.parameters[p.index].id == id);
    let [Some(on), Some(volume), Some(length), Some(velocity)] =
        ["relon", "relvol", "rellen", "velcurve"].map(param)
    else {
        return;
    };
    let mut set = |p: &Parameter, value: f64| {
        if (value - p.value()).abs() > 1e-7 {
            commands.push(target.parameter(p.index, value));
        }
    };
    ui.separator();
    ui.label(theme::secondary("All layers"));
    let mut enabled = on.value() >= 0.5;
    if ui.checkbox(&mut enabled, loc("Release samples")).changed() {
        set(on, f64::from(enabled));
    }
    if let Some(value) = knob(
        ui,
        "Release volume (dB)",
        volume.value() * 42.0 - 36.0,
        -36.0..=6.0,
        1,
        (target, stamp, volume),
        |db| (db + 36.0) / 42.0,
    ) {
        set(volume, value);
    }
    let owner = match target {
        Target::Track { device, .. } => Some((device, stamp)),
        Target::Rack { .. } => None,
    };
    let (hold, edit) = curve(
        ui,
        owner,
        length,
        "Release length",
        Quantity::Linear(0., -24., "dB", 1),
        reg.parameters[length.index].default,
        |x, v| 0.85 * 10_f64.powf(-24.0 * v * (2.0 * x).min(1.0) / 20.0),
    );
    let hold_curve = |ui: &Ui, param: &Parameter, (value, edit): (f64, bool)| {
        if owner.is_none() && !edit && value != param.value() {
            target.touch(ui, stamp, param.index, (value, false));
        }
    };
    hold_curve(ui, length, (hold, edit));
    let shown = -24.0 * hold;
    let source = (target, stamp, length);
    if let Some(value) = knob(ui, "dB after 2 s", shown, -24.0..=0., 1, source, |db| {
        -db / 24.
    }) {
        set(length, value);
    } else if edit {
        set(length, hold);
    }
    let (shape, edit) = curve(
        ui,
        owner,
        velocity,
        "Velocity curve",
        Quantity::VelocityCurve,
        reg.parameters[velocity.index].default,
        |x, v| x.powf(4_f64.powf((v - 0.5) * 2.0)),
    );
    hold_curve(ui, velocity, (shape, edit));
    if let Some(value) = knob(
        ui,
        "Velocity curve",
        (shape - 0.5) * 200.0,
        -100.0..=100.0,
        0,
        (target, stamp, velocity),
        |percent| percent / 200. + 0.5,
    ) {
        set(velocity, value);
    } else if edit {
        set(velocity, shape);
    }
}

fn curve(
    ui: &mut Ui,
    owner: Option<(DeviceId, Stamp)>,
    param: &Parameter,
    label: &'static str,
    quantity: Quantity,
    default: f32,
    sample: impl Fn(f64, f64) -> f64,
) -> (f64, bool) {
    let original = param.value();
    // MosaicViews.cs: upward drags soften both curves. Keep the preview local
    // until release, so one gesture makes one undo entry.
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::click_and_drag());
    let response = response
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(if owner.is_some() {
            "Drag vertically · Shift for fine steps · Option-click to type · Double-click to reset"
        } else {
            "Drag vertically · Shift for fine steps · Alt-click or double-click to reset"
        });
    let (cancel, fine, alt, origin, pointer) = ui.input(|i| {
        (
            !i.focused || i.key_pressed(egui::Key::Escape),
            i.modifiers.shift,
            i.modifiers.alt,
            i.pointer.press_origin(),
            i.pointer.interact_pos(),
        )
    });
    let key = response.id.with("curve");
    let mut drag = ui.data(|d| d.get_temp::<(f32, f64)>(key));
    if response.drag_started() {
        drag = origin.map(|p| (p.y, original));
    }
    let mut value = original;
    let mut commit = false;
    if !cancel && (response.double_clicked() || (owner.is_none() && alt && response.clicked())) {
        value = f64::from(default);
        commit = true;
    } else if !cancel && let Some((y, base)) = drag {
        if let Some(pos) = pointer {
            let delta = (pos.y - y) / (rect.height() * 2.);
            value = (base + f64::from(delta) * if fine { 0.2 } else { 1.0 }).clamp(0., 1.);
        }
        commit = response.drag_stopped();
        if let Some((device, stamp)) = owner
            && (response.dragged() || commit)
        {
            crate::record::parameters::touch(
                ui.ctx(),
                stamp,
                Command::SetDeviceParameter {
                    device,
                    index: param.index,
                    value,
                },
                commit,
            );
        }
    }
    ui.data_mut(|d| {
        if !cancel
            && response.dragged()
            && let Some(drag) = drag
        {
            d.insert_temp(key, drag);
        } else {
            d.remove::<(f32, f64)>(key);
        }
    });
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, theme::color(theme::WELL));
    let plot = rect.shrink(3.);
    let points = (0..=64)
        .map(|i| {
            let x = f64::from(i) / 64.;
            pos2(
                plot.left() + plot.width() * x as f32,
                plot.bottom() - plot.height() * sample(x, value) as f32,
            )
        })
        .collect();
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(1.5, theme::role("VizInk")), // MosaicViews.cs:411
    ));
    if let Some(owner) = owner {
        let initial = quantity.format(original);
        graph_entry::show(
            ui,
            &response,
            owner,
            rect,
            &[Field {
                label,
                center: rect.center(),
                initial,
            }],
            Some(0),
            |_, action| {
                let next = match action {
                    Edit::Reset => Some(f64::from(default)),
                    Edit::Type(text) => quantity.parse(text),
                };
                if let Some(next) = next
                    && (next - original).abs() > 1e-7
                {
                    value = next;
                    commit = true;
                    true
                } else {
                    false
                }
            },
        );
    }
    (value, commit)
}
