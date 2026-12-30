// SPDX-License-Identifier: AGPL-3.0-only
// Rack range and probe interactions follow Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Color32, Sense, Stroke, Ui, vec2};
use ndms_engine::RackControl;
use ndms_racks::RackKind;
use ndms_session::{RackEdit, Stamp};

use super::{ChainDetails, RackControls, RackEditor};
use crate::devices_editor::range_bar::{Bar, Scale, at, bar, x};
use crate::theme;

const MAX: f32 = 127.0;
const PROBE_VELOCITY: i32 = 100;

impl RackControls {
    pub(super) fn show_zones(
        &self,
        ui: &mut Ui,
        chains: &[ChainDetails],
        edit: &mut RackEditor<'_>,
    ) {
        let has_notes = self.kind != RackKind::Audio;
        let has_selector = self.kind != RackKind::Instrument;
        let select_mode = self.mode == 2;
        let follow_input = self.kind == RackKind::Audio && self.selector_follow;
        let selector = if has_selector {
            if follow_input {
                ui.label(theme::secondary("Selector follows input level"));
                self.selector
            } else {
                let label = ui.label(theme::secondary(crate::settings::loc("Selector")));
                // RackBars.cs:132
                let ink = theme::role("VizInk");
                let bar = bar(
                    ui,
                    edit.stamp,
                    "selector",
                    Bar::Point(self.selector),
                    1.0 / MAX,
                    [ink, ink, theme::role("TextPrimary")],
                    Scale::SELECTOR,
                );
                bar.hold(edit.held(RackControl::Selector), 0);
                bar.response.labelled_by(label.id).context_menu(|ui| {
                    self.macros.map_selector(ui, edit);
                });
                if let Some(value) = bar.committed {
                    edit.apply(RackEdit::SetSelector {
                        selector: f64::from(value[0]),
                    });
                }
                bar.values[0]
            }
        } else {
            self.selector
        };

        let probe = has_notes.then(|| keyboard(ui)).flatten();
        let mut hits = Vec::new();
        for (index, chain) in chains.iter().enumerate() {
            let controls = &chain.controls;
            ui.push_id(index, |ui| {
                ui.add(egui::Label::new(chain.title()).truncate())
                    .on_hover_text(&chain.name);
                // RackCardView.cs:80
                let hue = theme::color(theme::TRACKS[index % 8]);
                let color = (hue, !chain.audible);
                let (key, velocity, key_edit, velocity_edit) = if has_notes {
                    let (key, key_edit) = zone(ui, edit.stamp, "Key", controls.key, color, probe);
                    let (velocity, velocity_edit) =
                        zone(ui, edit.stamp, "Velocity", controls.velocity, color, None);
                    (key, velocity, key_edit, velocity_edit)
                } else {
                    (controls.key, controls.velocity, [None; 2], [None; 2])
                };
                let bounds = if has_notes {
                    controls.select
                } else {
                    controls.velocity
                };
                let (select, select_edit) = if has_selector {
                    zone(
                        ui,
                        edit.stamp,
                        "Select",
                        bounds,
                        (hue, !select_mode || !chain.audible),
                        None,
                    )
                } else {
                    (bounds, [None; 2])
                };
                if [key_edit, velocity_edit, select_edit]
                    .iter()
                    .flatten()
                    .any(Option::is_some)
                {
                    edit.apply(RackEdit::SetChainZone {
                        chain: index,
                        key: key_edit,
                        velocity: velocity_edit,
                        select: select_edit,
                    });
                }
                let selected = if !select_mode || !has_selector {
                    true
                } else if has_notes {
                    within(select, (selector * MAX).round() as i32)
                } else {
                    (select[0] as f32 / MAX..=select[1] as f32 / MAX).contains(&selector)
                };
                if chain.audible
                    && selected
                    && (!has_notes
                        || probe.is_some_and(|note| {
                            within(key, note) && within(velocity, PROBE_VELOCITY)
                        }))
                {
                    hits.push(chain.name.as_str());
                }
            });
        }

        let names = if hits.is_empty() {
            "No chains".to_owned()
        } else {
            hits.join(", ")
        };
        if let Some(note) = probe {
            ui.label(format!(
                "{} · velocity {PROBE_VELOCITY} · {names}",
                note_name(note)
            ));
        } else if has_notes {
            ui.label(theme::secondary(crate::settings::loc(
                "Hover the keyboard to probe at velocity 100.",
            )));
        } else if !select_mode {
            ui.label(theme::secondary(crate::settings::loc(
                "Ranges apply in Select mode.",
            )));
        } else if !follow_input {
            ui.label(format!(
                "Selector {} · {names}",
                (selector * MAX).round() as i32
            ));
        }
    }
}

fn within([low, high]: [i32; 2], value: i32) -> bool {
    (low..=high).contains(&value)
}

pub(super) fn note_name(note: i32) -> String {
    let names = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", names[note as usize % 12], note / 12 - 1)
}

fn keyboard(ui: &mut Ui) -> Option<i32> {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
    let axis = rect.shrink2(vec2(4.0, 0.0));
    if axis.width() <= 0.0 {
        return None;
    }
    let note = response
        .hover_pos()
        .map(|p| (at(axis, p.x) * MAX).round() as i32);
    for pitch in 0..=127 {
        let x = axis.left() + pitch as f32 / MAX * axis.width();
        let color = if note == Some(pitch) {
            theme::AMBER
        } else if matches!(pitch % 12, 1 | 3 | 6 | 8 | 10) {
            theme::LINE
        } else {
            theme::SUBTLE
        };
        ui.painter()
            .vline(x, rect.y_range(), Stroke::new(1.0, theme::color(color)));
    }
    note
}

fn zone(
    ui: &mut Ui,
    stamp: Stamp,
    name: &str,
    original: [i32; 2],
    (hue, dim): (Color32, bool),
    probe: Option<i32>,
) -> ([i32; 2], [Option<u8>; 2]) {
    let label = ui.label(theme::secondary(name));
    // RackBars.cs:140-147
    let inks = if dim {
        let off = theme::role("TextDisabled");
        [hue.gamma_multiply_u8(0x22), off, off]
    } else {
        [hue.gamma_multiply_u8(0x4C), hue, theme::role("TextPrimary")]
    };
    let graph = bar(
        ui,
        stamp,
        name,
        Bar::Ordered(original.map(|v| v as f32 / MAX)),
        1.0 / MAX,
        inks,
        Scale::SELECTOR,
    );
    graph.response.labelled_by(label.id);
    let bounds = graph.values.map(|v| (v * MAX).round() as i32);
    if let Some(note) = probe {
        ui.painter().vline(
            x(graph.axis, note as f32 / MAX),
            graph.axis.y_range(),
            Stroke::new(1.0, theme::role("Teal")),
        );
    }
    let committed = std::array::from_fn(|i| {
        (graph.committed.is_some() && bounds[i] != original[i]).then_some(bounds[i] as u8)
    });
    (bounds, committed)
}
