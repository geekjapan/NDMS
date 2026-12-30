// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors.
// TwinParts.LoadIntoPart and TwinInstrumentCard at ea4778c2.
use crate::settings::loc;
use eframe::egui::{self, ComboBox, Context, Id, Sense, Stroke, Ui, pos2, vec2};
use ndms_instruments::twin_authoring::{TwinPart as Part, part_parameter_range};
use ndms_session::{
    Command, DeviceKind,
    preset::{PresetPatch, PresetTarget, factory_catalog},
    twin::{TwinCopy, TwinEdit, TwinPart, TwinSide},
};
use std::sync::Arc;

use super::{Controls, Gesture, KIND};
use crate::devices_editor::fields::{Unit, dimmed};
use crate::theme;

type Sounds = Arc<Vec<(String, PresetPatch)>>;

fn menu() -> Id {
    Id::new("twin-user-sounds")
}

// Keep a snapshot only for the lifetime of the open menu. Avoid constructing
// thousands of parameter entries on every frame of the main workspace.
pub(super) fn prepare(ctx: &Context, presets: impl FnOnce() -> Vec<(String, PresetPatch)>) {
    ctx.data_mut(|d| {
        if d.remove_temp::<bool>(menu().with("open")).unwrap_or(false) {
            if d.get_temp::<Sounds>(menu()).is_none() {
                d.insert_temp(menu(), Arc::new(presets()));
            }
        } else {
            d.remove::<Sounds>(menu());
        }
    });
}

fn copies(ui: &mut Ui, labels: [&str; 3], mut apply: impl FnMut(TwinCopy)) {
    use TwinCopy::*;
    for (label, operation) in labels.into_iter().zip([FirstToSecond, SecondToFirst, Swap]) {
        if ui.button(label).clicked() {
            apply(operation);
        }
    }
}

pub(super) fn sides(ui: &mut Ui, controls: &mut Controls<'_>, part: TwinPart) {
    copies(ui, ["A → B", "B → A", "Swap sides"], |operation| {
        controls.edit(TwinEdit::CopySide { part, operation })
    });
}

// Only the donor's complete Lower part is used, including both sides and
// matrix. A fresh patch deliberately excludes its patterns and global settings.
fn load(controls: &mut Controls<'_>, upper: bool, source: &PresetPatch) {
    let mut patch = PresetPatch::factory(DeviceKind::Instrument, KIND, &Default::default(), false)
        .expect("Twin controls");
    let dest = part_parameter_range(if upper { Part::Upper } else { Part::Lower });
    patch.values[dest].copy_from_slice(&source.values[part_parameter_range(Part::Lower)]);
    let (mode, layout) = controls.parameter("mode");
    if upper && layout < 0.25 {
        patch.values[mode] = Some(0.5);
    }
    controls.commands.push(Command::ApplyDevicePreset {
        target: PresetTarget::InPlace {
            track: controls.chain.track,
            index: 0,
        },
        patch,
        tag: None,
    });
}

pub(super) fn voice(
    ui: &mut Ui,
    controls: &mut Controls<'_>,
    key: Id,
    prefix: &str,
    bank: &str,
    scope: &[f32],
) {
    let layout = controls.parameter("mode").1;
    ui.horizontal_wrapped(|ui| {
        if layout >= 0.25 {
            copies(
                ui,
                ["Lower → Upper", "Upper → Lower", "Swap parts"],
                |operation| controls.edit(TwinEdit::CopyPart { operation }),
            );
        }
        for (label, part) in [
            ("Load Lower", TwinPart::Lower),
            ("Load Upper", TwinPart::Upper),
        ] {
            if ui.available_size_before_wrap().x < 120. {
                ui.end_row();
            }
            let selected = ComboBox::from_id_salt(label)
                .selected_text(label)
                .width(110.)
                .show_ui(ui, |ui| {
                    let saved = ui.data_mut(|d| {
                        d.insert_temp(menu().with("open"), true);
                        d.get_temp::<Sounds>(menu())
                    });
                    if let Some(saved) = saved {
                        if !saved.is_empty() {
                            ui.weak(loc("User presets"));
                            for (name, patch) in saved.iter() {
                                if ui.selectable_label(false, name).clicked() {
                                    ui.close();
                                    return Some(patch.clone());
                                }
                            }
                            ui.separator();
                            ui.weak("Factory");
                        }
                    } else {
                        ui.ctx().request_repaint();
                    }
                    for row in factory_catalog()
                        .iter()
                        .filter(|p| p.kind == DeviceKind::Instrument && p.builtin_kind == KIND)
                    {
                        if ui.selectable_label(false, row.name()).clicked() {
                            ui.close();
                            return row.patch(true);
                        }
                    }
                    None
                })
                .inner
                .flatten();
            if let Some(source) = selected {
                load(controls, part == TwinPart::Upper, &source);
                ui.data_mut(|d| d.insert_temp(key.with("part"), part));
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        controls.choice(
            ui,
            &format!("{prefix}.voicemode"),
            &["Poly", "Mono", "Legato", "Unison"],
        );
        controls.number(ui, "voices", "Voices");
        controls.number(ui, &format!("{prefix}.glide"), "Glide");
        controls.toggle(ui, &format!("{prefix}.glidelegato"), "Glide only legato");
        let mode = controls.parameter(&format!("{prefix}.voicemode")).1;
        let alone = (mode * 3.).round() < 3.;
        dimmed(ui, alone, |ui| {
            controls.number(ui, &format!("{prefix}.{bank}.unidetune"), "Detune");
            if alone {
                ui.weak("Detune works in Unison");
            }
        });
        for (id, label) in [("spread", "Spread"), ("drift", "Drift")] {
            controls.number(ui, &format!("{prefix}.{bank}.{id}"), label);
        }
        ui.label("Spread by");
        controls.choice(
            ui,
            &format!("{prefix}.{bank}.spreadmode"),
            &["Voice", "Key", "Unison"],
        );
    });
    ui.horizontal_wrapped(|ui| {
        for (id, label) in [("vol", "Volume"), ("pan", "Pan")] {
            controls.number(ui, &format!("{prefix}.{id}"), label);
        }
        if layout >= 0.25 {
            ui.label(loc("Octave"));
            controls.choice(
                ui,
                &format!("{prefix}.octave"),
                &["−2", "−1", "0", "+1", "+2"],
            );
            controls.number(ui, "share", "Share");
        }
        ui.label(loc("Bend range"));
        controls.choice(ui, "bendrange", &["±2", "±5", "±12", "±24"]);
    });
    if layout >= 0.75 {
        ui.horizontal_wrapped(|ui| split(ui, controls, scope));
    }
}

/// The part's morph as it sounds and a dot for each of its voices, from A to B
/// (TwinInstrumentCard.cs:1097-1105, TwinViews.cs:352-376).
pub(super) fn morph_strip(
    ui: &mut Ui,
    controls: &Controls<'_>,
    (part, side): (TwinPart, TwinSide),
    scope: &[f32],
) {
    // The end the card edits stands out (TwinInstrumentCard.cs:1087-1092).
    let end = |ui: &mut Ui, name: &str, edited: bool| {
        let color = if edited { theme::AMBER } else { theme::MUTED };
        ui.label(egui::RichText::new(name).small().color(theme::color(color)));
    };
    let live = |slot: usize| {
        let value = scope.get(slot).copied()?;
        (value.is_finite() && value >= 0.0).then(|| value.min(1.0))
    };
    end(ui, "A", side == TwinSide::A);
    let (rect, response) = ui.allocate_exact_size(vec2(72.0, 10.0), Sense::hover());
    end(ui, "B", side == TwinSide::B);
    let painter = ui.painter();
    let groove = rect.shrink2(vec2(3.0, 0.0));
    painter.hline(
        groove.x_range(),
        rect.center().y,
        Stroke::new(3.0, theme::color(theme::WELL)),
    );
    // The lower part takes the first voices in Layer and Split.
    let cap = 4 + (controls.parameter("voices").1 * 8.0).round() as usize;
    let lower = if controls.parameter("mode").1 < 0.25 {
        cap
    } else {
        Unit::lower_voices(controls.parameter("share").1, cap)
    };
    let voices = match part {
        TwinPart::Lower => 0..lower,
        TwinPart::Upper => lower..cap,
    };
    let voices: Vec<_> = voices.filter_map(|voice| live(8 + voice)).collect();
    let x = |morph: f32| egui::lerp(groove.x_range(), morph);
    for &morph in &voices {
        painter.circle_filled(
            pos2(x(morph), rect.center().y),
            2.0,
            theme::color(theme::INK),
        );
    }
    let sounding = live(6 + part as usize);
    if let Some(sounding) = sounding {
        painter.vline(
            x(sounding),
            rect.y_range(),
            Stroke::new(2.0, theme::color(theme::AMBER)),
        );
    }
    let name = match sounding {
        Some(part) => format!(
            "Morph as it sounds, {:.0}%, voices {}",
            part * 100.0,
            voices.len()
        ),
        None => "Morph as it sounds, not playing".into(),
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, &name));
    response.on_hover_text(name);
}

fn split(ui: &mut Ui, controls: &mut Controls<'_>, scope: &[f32]) {
    let (index, _) = controls.parameter("splitkey");
    let before = controls.commands.len();
    controls.number(ui, "splitkey", "Split key");
    let typed = controls.commands.len() != before;
    let id = ui.id().with("learn");
    let stamp = controls.chain.session.stamp();
    let mut learning = Gesture::<Option<i32>>::take(ui, id, stamp);
    if ui
        .selectable_label(learning.is_some(), loc("Learn"))
        .clicked()
    {
        learning = if learning.is_none() { Some(None) } else { None };
    }
    if let Some(previous) = learning.filter(|_| !typed) {
        let current = scope
            .get(25)
            .filter(|v| v.is_finite() && **v >= -1. && **v <= 127.)
            .map(|v| *v as i32);
        if let (Some(last), Some(k)) = (previous, current)
            && k >= 0
            && k != last
        {
            controls.set(index, f64::from(k) / 127.);
        } else {
            Gesture::store(ui, id, stamp, current.or(previous));
            ui.label("Play a key");
            ui.ctx().request_repaint();
        }
    }
}
