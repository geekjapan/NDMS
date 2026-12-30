// SPDX-License-Identifier: AGPL-3.0-only
// The matrix, the mix bar and the captions follow VoltMatrix.cs, MixBar.cs and the
// instrument cards at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use eframe::egui::{self, Label, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

use ndms_instruments::detect_root;
use ndms_session::{Command, SampleInstrumentKind};

use super::{BIPOLAR, Fields, scrolled};
use crate::{editor::note_name, mixer, theme};

/// A route this close to the middle does nothing (VoltMatrix.cs).
const IDLE: f64 = 0.005;

/// Which of evenly spread choices a value stands for.
pub(in crate::devices_editor) fn step(value: f64, choices: usize) -> usize {
    (value * (choices - 1) as f64).round() as usize
}

/// Whether a signed amount stored around one half is in use.
pub(in crate::devices_editor) fn routed(amount: f64) -> bool {
    (amount - 0.5).abs() > IDLE
}

/// The signed routes from each source, stored as `mtx{source}_{destination}`.
pub(in crate::devices_editor) struct Routes {
    pub(in crate::devices_editor) sources: &'static [&'static str],
    /// How many leading sources are modulators. The rest come from playing.
    pub(in crate::devices_editor) modulators: usize,
    pub(in crate::devices_editor) destinations: &'static [&'static str],
}

impl Routes {
    fn ids(&self) -> impl Iterator<Item = String> + use<'_> {
        (0..self.sources.len()).flat_map(|source| {
            (0..self.destinations.len()).map(move |target| format!("mtx{source}_{target}"))
        })
    }

    pub(in crate::devices_editor) fn count(&self, fields: &Fields<'_>) -> usize {
        self.ids()
            .filter(|id| (fields.value(id) - 0.5).abs() > 0.01)
            .count()
    }

    pub(in crate::devices_editor) fn clear(&self, fields: &mut Fields<'_>) {
        for id in self.ids() {
            fields.set(&id, 0.5);
        }
    }

    /// A used route is washed by its amount. Every other cell stays a dark well, so the
    /// routes of the patch are all that shows.
    pub(in crate::devices_editor) fn show(&self, ui: &mut Ui, fields: &mut Fields<'_>) {
        const SOURCE: f32 = 56.;
        let columns = self.destinations.len() as f32;
        let cell = vec2(((ui.available_width() - SOURCE) / columns).max(36.), 19.);
        ScrollArea::horizontal().id_salt("routes").show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0., 1.);
            ui.horizontal(|ui| {
                ui.allocate_space(vec2(SOURCE, 14.));
                for name in self.destinations {
                    let title = Label::new(theme::secondary(*name)).truncate();
                    ui.add_sized(vec2(cell.x, 14.), title);
                }
            });
            for (source, name) in self.sources.iter().enumerate() {
                ui.horizontal(|ui| {
                    let ink = if source < self.modulators {
                        theme::MUTED
                    } else {
                        theme::INK
                    };
                    let title = egui::RichText::new(*name)
                        .size(11.)
                        .color(theme::color(ink));
                    ui.allocate_ui_with_layout(
                        vec2(SOURCE, cell.y),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(SOURCE);
                            ui.add(Label::new(title).truncate());
                        },
                    );
                    for target in 0..self.destinations.len() {
                        self.route(ui, fields, &format!("mtx{source}_{target}"), cell);
                    }
                });
            }
        });
    }

    fn route(&self, ui: &mut Ui, fields: &mut Fields<'_>, id: &str, size: egui::Vec2) {
        let amount = fields.value(id);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let rect = rect.shrink2(vec2(1., 0.));
        let mut cell = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(rect));
        let ui = &mut cell;
        ui.spacing_mut().interact_size = rect.size();
        ui.spacing_mut().button_padding = vec2(1., 0.);
        ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
        let well = theme::color(theme::WELL);
        let line = theme::color(theme::GRID);
        if routed(amount) {
            let depth = 0.09 + 0.25 * (2. * (amount - 0.5).abs()).min(1.) as f32;
            let wash = theme::color(theme::INK).gamma_multiply(depth);
            ui.painter().rect_filled(rect, 2., well);
            let widgets = &mut ui.style_mut().visuals.widgets;
            for visuals in [
                &mut widgets.inactive,
                &mut widgets.hovered,
                &mut widgets.active,
            ] {
                visuals.weak_bg_fill = wash;
                visuals.bg_stroke = Stroke::new(1., line);
                visuals.expansion = 0.;
            }
        }
        let held = fields.field(ui, id, BIPOLAR, amount);
        if !routed(amount) && !held {
            let edge = if ui.rect_contains_pointer(rect) {
                theme::color(theme::MUTED)
            } else {
                line
            };
            ui.painter()
                .rect(rect, 2., well, Stroke::new(1., edge), StrokeKind::Inside);
        }
    }
}

/// The strongest route of an LFO, the filter it is wired to, or that it goes nowhere.
/// `lfo` is its row in the matrix less the two envelopes above it.
pub(in crate::devices_editor) fn lfo_target(
    fields: &Fields<'_>,
    lfo: usize,
    destinations: &[&str],
) -> String {
    let amount = |id: String| 2. * (fields.value(&id) - 0.5).abs();
    let mut strongest = 0.02;
    let mut name = None;
    for (index, title) in destinations.iter().enumerate() {
        let amount = amount(format!("mtx{}_{index}", lfo + 2));
        if amount > strongest {
            strongest = amount;
            name = Some(*title);
        }
    }
    if amount(format!("fil{}lfo", lfo + 1)) > strongest {
        name = Some(["Filter 1", "Filter 2"][lfo]);
    }
    name.map_or("unrouted".into(), |name| format!("→ {name}"))
}

/// The levels that reach the filter, side by side, and what they add up to.
pub(in crate::devices_editor) fn mix(ui: &mut Ui, levels: &[f64]) {
    let sum: f64 = levels.iter().sum();
    ui.allocate_ui_with_layout(
        vec2(76., 0.),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.label(theme::secondary("Mix sum"));
            let (bar, _) = ui.allocate_exact_size(vec2(72., 6.), Sense::hover());
            let well = theme::color(theme::WELL);
            ui.painter().rect_filled(bar, 2., well);
            if sum > 1e-4 {
                let mut left = bar.left();
                for (level, strength) in levels.iter().zip([1., 0.55, 0.28]) {
                    let width = bar.width() * (level / sum) as f32;
                    if width > 0.5 {
                        let part =
                            Rect::from_min_size(pos2(left, bar.top()), vec2(width, bar.height()));
                        let ink = theme::color(theme::INK).gamma_multiply(strength);
                        ui.painter().rect_filled(part, 0., ink);
                    }
                    left += width;
                }
            }
            ui.label(theme::secondary(if sum <= 1e-3 {
                "silent".to_owned()
            } else {
                format!("{:.1} dB", 20. * sum.min(1.).log10()).replace('-', "−")
            }));
        },
    );
}

/// The sample's root key: a semitone at a time, by the scroll wheel, typed, or from the
/// note in the file's name.
pub(in crate::devices_editor) fn root_key(
    ui: &mut Ui,
    fields: &mut Fields<'_>,
    kind: SampleInstrumentKind,
    root: u8,
    name: &str,
) {
    let mut next = None;
    ui.vertical(|ui| {
        ui.label(theme::secondary("Root"));
        ui.horizontal(|ui| {
            for (sign, help, by) in [
                ("−", "Root a semitone down", -1),
                ("+", "Root a semitone up", 1),
            ] {
                if ui.small_button(sign).on_hover_text(help).clicked() {
                    next = Some(root.saturating_add_signed(by));
                }
            }
            let label = format!("Root · {}", note_name(root));
            let key = ui
                .add(egui::Label::new(note_name(root)).sense(Sense::click()))
                .on_hover_text(
                    "The root — the key that plays the sample as recorded. Scroll to step it · \
                     double-click takes it from the file name (C4 if none)",
                );
            let steps = scrolled(ui, &key);
            if steps != 0 {
                next = Some(root.saturating_add_signed(steps.clamp(-127, 127) as i8));
            }
            if key.double_clicked() {
                next = Some(detect_root(name).unwrap_or(60));
            }
            if let Some(note) = mixer::number(ui, root.into(), 0.0..=127.0, 0.25, 0, &label) {
                next = Some(note.round() as u8);
            }
        });
    });
    if let Some(next) = next.map(|note| note.min(127)).filter(|&note| note != root) {
        fields.commands.push(Command::SetSampleRoot {
            track: fields.chain.track,
            kind,
            root: next,
        });
    }
}
