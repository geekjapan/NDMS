// SPDX-License-Identifier: AGPL-3.0-only
// Chain summaries and effect status follow Nota RackCard.Chains.cs and RackCard.RightPanel.cs.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Align, Button, Label, Layout, Response, Sense, Ui, vec2};
use ndms_racks::{Chain, RackKind, RackReadback, RackState};
use ndms_session::RackEdit;

use super::{ChainDetails, RackControls, RackEditor, zones::note_name};
use crate::theme;

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

pub(super) fn summary(rack: &RackState, chain: &Chain) -> String {
    let [lo, hi] = chain.velocity;
    match rack.kind {
        RackKind::Audio if rack.mode == 2 => {
            crate::settings::loc_format("Sel {0}–{1}", &[&lo.to_string(), &hi.to_string()])
        }
        RackKind::Audio => count(chain.effects.len(), "device"),
        RackKind::Drum => String::new(),
        _ => {
            let [low, high] = chain.key.map(note_name);
            if lo == 0 && hi == 127 {
                format!("{low}–{high}")
            } else {
                format!("{low}–{high} · v{lo}–{hi}")
            }
        }
    }
}

pub(super) fn effect_status(rack: &RackState) -> Option<String> {
    let output = match rack.kind {
        RackKind::Audio => format!("Dry/Wet {:.0}%", rack.dry_wet * 100.),
        RackKind::Midi => "Merged MIDI".into(),
        _ => return None,
    };
    let mut mapped = [false; 8];
    for mapping in &rack.mappings {
        if let Some(slot) = mapped.get_mut(mapping.macro_index as usize) {
            *slot = true;
        }
    }
    let chains = count(rack.chains.len(), "chain");
    let knobs = count(mapped.into_iter().filter(|&used| used).count(), "macro");
    Some(format!("{chains} · {output} · {knobs} mapped"))
}

impl RackControls {
    pub(in super::super) fn show_status(&self, ui: &mut Ui, readback: Option<&RackReadback>) {
        let Some(status) = &self.status else { return };
        let mode = match self.mode {
            1 => "Serial".into(),
            2 if self.kind == RackKind::Audio => {
                let position = readback.map_or(self.selector, RackReadback::selector);
                let value = (position * 127.).round_ties_even() as u8;
                let follow = if self.selector_follow {
                    " (follows input)"
                } else {
                    ""
                };
                format!("Select {value}{follow}")
            }
            2 => "Select".into(),
            _ => "Parallel".into(),
        };
        ui.label(theme::secondary(format!("{mode} · {status}")));
    }
}

impl ChainDetails {
    pub(in super::super) fn row(
        &self,
        ui: &mut Ui,
        chain: usize,
        level: f32,
        edit: &mut RackEditor<'_>,
    ) -> Response {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(4., 2.);
            let name = ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for (solo, label, hint, active) in [
                        (true, "S", "Solo chain", self.controls.solo),
                        (false, "M", "Mute chain", self.controls.mute),
                    ] {
                        #[cfg(any(
                            target_os = "macos",
                            target_os = "linux",
                            target_os = "windows"
                        ))]
                        if crate::midi_monitor::rack_learn::select(
                            ui,
                            label,
                            edit.stamp,
                            crate::midi_monitor::rack_learn::Target {
                                rack: edit.rack,
                                chain,
                                solo,
                            },
                        ) {
                            continue;
                        }
                        let button = ui
                            .add(Button::selectable(active, label).min_size(vec2(21., 18.)))
                            .on_hover_text(hint);
                        edit.switch_menu(&button, chain, solo);
                        if button.clicked() {
                            edit.apply(RackEdit::SetChainMix {
                                chain,
                                volume: None,
                                pan: None,
                                mute: (!solo).then_some(!active),
                                solo: solo.then_some(!active),
                                transpose: None,
                            });
                        }
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Button::new(self.title()).truncate().frame(false))
                            .on_hover_text(&self.name)
                    })
                    .inner
                })
                .inner;
            let details = ui
                .horizontal(|ui| {
                    let text = egui::WidgetText::from(theme::secondary(&self.controls.summary))
                        .into_galley(
                            ui,
                            Some(egui::TextWrapMode::Truncate),
                            (ui.available_width() - 24.).max(0.),
                            egui::TextStyle::Small,
                        );
                    let summary = ui.add(Label::new(text).sense(Sense::click()));
                    let (bar, response) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 3.), Sense::click());
                    ui.painter().rect_filled(bar, 1., theme::color(theme::LINE));
                    if level > 0. {
                        let fill = egui::Rect::from_x_y_ranges(
                            bar.left()..=bar.left() + bar.width() * level.min(1.),
                            bar.y_range(),
                        );
                        ui.painter()
                            .rect_filled(fill, 1., theme::color(theme::GREEN));
                    }
                    summary | response
                })
                .inner;
            name | details
        })
        .inner
    }
}
