// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Vector and React behavior follows Nota at ea4778c2.

use std::time::Duration;

use eframe::egui::{ComboBox, Ui};
use ndms_session::{
    Command, DeviceKind,
    preset::{PresetTag, PresetTarget, factory_catalog},
};

use super::{Card, Chain, parameters::Parameter};
use crate::theme;

mod react;
mod vector;

#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 11;
const TARGETS: &[&str] = &["Filter", "Pitch", "Space", "Vector"];
const RATES: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16"];

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<&[f32]>,
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let parameter = |id| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((
            index,
            params.get(index)?.value(),
            f64::from(registration.parameters[index].default),
        ))
    };
    let (Some(x), Some(y)) = (parameter("vecx"), parameter("vecy")) else {
        return;
    };
    presets(ui, card, chain, params, commands);

    let live = live.and_then(react::Snapshot::read);
    if live.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    let mut edit = |index, value| {
        commands.push(Command::SetDeviceParameter {
            device: card.id,
            index,
            value,
        })
    };
    let origin = [x.1, y.1];
    let defaults = [x.2, y.2];
    let next = vector::show(
        ui,
        card,
        chain,
        [x.0, y.0],
        origin,
        defaults,
        live.map(|snapshot| snapshot.vector),
    );
    for ((index, before), after) in [(x.0, x.1), (y.0, y.1)].into_iter().zip(next) {
        if before as f32 != after as f32 {
            edit(index, after);
        }
    }

    react::show(ui, card, chain, live);

    let number = |ui: &mut Ui, id, label, edit: &mut dyn FnMut(usize, f64)| {
        if let Some((index, original, _)) = parameter(id) {
            ui.horizontal_wrapped(|ui| {
                if let Some(value) =
                    super::parameters::instrument_number(ui, card, chain, index, original, label)
                {
                    edit(index, value);
                }
                ui.label(theme::secondary(label));
            });
        }
    };
    let choice = |ui: &mut Ui, id, label, options: &[&str], edit: &mut dyn FnMut(usize, f64)| {
        if let Some((index, value, _)) = parameter(id) {
            let last = (options.len() - 1) as f64;
            let current = (value * last).round() as usize;
            let mut selected = current;
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(theme::secondary(label));
                ComboBox::from_id_salt(id)
                    .width(ui.available_width().min(96.0))
                    .truncate()
                    .show_index(ui, &mut selected, options.len(), |i| options[i])
                    .labelled_by(label.id);
            });
            if selected != current {
                edit(index, selected as f64 / last);
            }
        }
    };
    number(ui, "listen", "Listen", &mut edit);
    choice(ui, "target", "React target", TARGETS, &mut edit);
    ui.strong("Macros");
    number(ui, "age", "Age", &mut edit);
    number(ui, "motion", "Motion", &mut edit);
    choice(ui, "motrate", "Motion rate", RATES, &mut edit);
    for (id, label) in [
        ("filter", "Filter"),
        ("env", "Env"),
        ("space", "Space"),
        ("glide", "Glide"),
        ("tune", "Tune"),
        ("gain", "Volume"),
    ] {
        number(ui, id, label, &mut edit);
    }
}

fn presets(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
) {
    let tag = PresetTag::capture(card.value, params.len())
        .map(|tag| {
            tag.state(
                DeviceKind::Instrument,
                KIND,
                params.iter().map(|p| p.value() as f32),
            )
        })
        .unwrap_or_default()
        .sanitized();
    let caption = if tag.name.is_empty() {
        "Presets".into()
    } else if tag.modified {
        format!("{} *", tag.name)
    } else {
        tag.name
    };
    ComboBox::from_id_salt("flux-preset")
        .width(ui.available_width().min(158.0))
        .truncate()
        .selected_text(caption)
        .show_ui(ui, |ui| {
            for preset in factory_catalog().iter().filter(|preset| {
                preset.kind == DeviceKind::Instrument && preset.builtin_kind == KIND
            }) {
                if ui
                    .selectable_label(tag.id == preset.id, preset.name())
                    .clicked()
                    && let Some(patch) = preset.patch(true)
                {
                    commands.push(Command::ApplyDevicePreset {
                        target: PresetTarget::InPlace {
                            track: chain.track,
                            index: card.slot,
                        },
                        patch,
                        tag: Some((preset.id.clone(), preset.name().into())),
                    });
                    ui.close();
                }
            }
        });
}
