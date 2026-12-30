// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Vector and React behavior follows Nota at ea4778c2.

use crate::settings::loc;
use std::time::Duration;

use eframe::egui::{ComboBox, Ui};
use ndms_session::{
    Command, DeviceKind,
    preset::{PresetTag, PresetTarget, factory_catalog},
};

use super::{
    Card, Chain,
    fields::{self, Fields, PERCENT, Unit},
    parameters::Parameter,
};
use crate::theme;

mod react;
mod vector;

#[cfg(test)]
mod tests;

pub(super) const KIND: i32 = 11;
const TARGETS: &[&str] = &["Filter", "Pitch", "Space", "Vector"];
const RATES: &[&str] = &["1/1", "1/2", "1/4", "1/8", "1/8T", "1/16"];
const AGE: Unit = Unit::Regions(&[
    (0.119_999, "clean"),
    (0.449_999, "vintage"),
    (0.779_999, "worn"),
    (1., "broken"),
]);
const ENV: Unit = Unit::Regions(&[(0.399_999, "pad"), (0.599_999, "pad→pluck"), (1., "pluck")]);

pub(super) fn show(
    ui: &mut Ui,
    card: Card<'_>,
    chain: Chain<'_>,
    params: &[Parameter],
    commands: &mut Vec<Command>,
    live: Option<&[f32]>,
    (header, playhead): (bool, f64),
) {
    let Some(registration) = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.kind == KIND)
    else {
        return;
    };
    let parameter = |id| {
        let index = registration.parameters.iter().position(|p| p.id == id)?;
        Some((index, params.get(index)?.value()))
    };
    let (Some(x), Some(y)) = (parameter("vecx"), parameter("vecy")) else {
        return;
    };
    if header {
        presets(ui, card, chain, params, commands);
    }

    let live = live.and_then(react::Snapshot::read);
    if live.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(33));
    }
    let next = vector::show(
        ui,
        card,
        chain,
        registration.parameters,
        [x, y],
        live.map(|snapshot| snapshot.vector),
    );
    for ((index, _), change) in [x, y].into_iter().zip(next) {
        if let Some(value) = change {
            commands.push(Command::SetDeviceParameter {
                device: card.id,
                index,
                value,
            });
        }
    }
    let Some(mut fields) = Fields::new(card, chain, params, commands) else {
        return;
    };
    // FluxInstrumentCard.cs:183-199,327-333
    let assigned = card.value["sidechainSource"].as_u64().is_some();
    let target = (fields.value("target") * 3.0).round() as usize;
    let drifts = |snapshot: react::Snapshot| vector::drifts([x.1, y.1], snapshot.vector);
    ui.label(theme::secondary(if assigned && target == 3 {
        "dashed — where the reaction pulls"
    } else if live.is_some_and(drifts) {
        "dashed — where motion drifts"
    } else {
        "four timbres · drag the point"
    }));

    react::show(ui, card, chain, live, playhead);
    fields::dimmed(ui, !assigned, |ui| {
        fields::row(ui, |ui| {
            fields.number(ui, "listen", "Listen", PERCENT);
            fields.menu(ui, "target", "React target", TARGETS);
        });
        ui.label(theme::secondary("Target — what the reaction drives"));
        ui.label(theme::secondary(match target {
            _ if !assigned => "→ assign a source to turn the reaction on",
            0 => "→ the sidechain opens the filter",
            1 => "→ the sidechain bends the pitch up",
            2 => "→ the sidechain swells the space",
            _ => "→ the sidechain drags the vector in rhythm",
        }));
    });

    ui.strong(loc("Macros"));
    fields::row(ui, |ui| {
        fields.number(ui, "age", "Age", AGE);
        fields.number(ui, "motion", "Motion", PERCENT);
        fields.menu(ui, "motrate", "Motion rate", RATES);
        fields.number(ui, "filter", "Filter", cutoff(x.1, y.1));
        fields.number(ui, "env", "Env", ENV);
        fields.number(ui, "space", "Space", PERCENT);
    });
    fields::row(ui, |ui| {
        fields.number(ui, "glide", "Glide", Unit::Glide(0.005, 0.6));
        fields.number(ui, "tune", "Tune", Unit::Range(-50., 50., "ct", 0));
        fields.number(ui, "gain", "Volume", PERCENT);
    });
}

/// What the Filter macro opens to while the vector stands here. Each corner of the pad brings
/// its own cutoff and brightness (FluxInstrumentCard.cs:47-58).
fn cutoff(x: f64, y: f64) -> Unit {
    const WORLDS: [[f64; 2]; 4] = [[0.42, 0.20], [0.88, 0.95], [0.38, 0.10], [0.55, 0.55]];
    let weights = [(1. - x) * (1. - y), x * (1. - y), (1. - x) * y, x * y];
    let blend = |part: usize| -> f64 { (0..4).map(|i| WORLDS[i][part] * weights[i]).sum() };
    let middle = blend(0) * 0.55 + blend(1) * 0.18;
    let hz = |position: f64| 50. * 360_f64.powf(position);
    Unit::Kept([hz(middle - 0.45), hz(middle + 0.45)], [hz(0.02), hz(0.99)])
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
