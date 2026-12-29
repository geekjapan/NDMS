// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota StripSection.cs and MixerView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Visibility {
    #[default]
    Auto,
    Hidden,
    Pinned,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Sections {
    devices: Visibility,
    io: Visibility,
    sends: Visibility,
}

#[derive(Clone, Copy)]
pub(super) struct Shown {
    pub devices: bool,
    pub io: bool,
    pub sends: bool,
    pub shorten: f32,
}

impl Sections {
    pub fn read(ctx: &egui::Context) -> Self {
        ctx.data(|data| data.get_temp(Id::new("mixer-sections")).unwrap_or_default())
    }

    pub fn wants_devices(self) -> bool {
        self.devices != Visibility::Hidden
    }

    pub fn fit(self, layout: StripLayout, height: f32) -> Shown {
        let [devices, io, sends] = match layout {
            StripLayout::Full => [84., 20., 18.],
            StripLayout::Compact => [18., 18., 16.],
        };
        let mut deficit = layout.devices_height() - height;
        for (mode, size) in [(self.devices, devices), (self.io, io), (self.sends, sends)] {
            if mode == Visibility::Hidden {
                deficit -= size;
            }
        }
        let mut show = |mode: Visibility, size: f32| {
            if mode == Visibility::Auto && deficit > 0. {
                deficit -= size;
                false
            } else {
                mode != Visibility::Hidden
            }
        };
        Shown {
            devices: show(self.devices, devices),
            io: show(self.io, io),
            sends: show(self.sends, sends),
            shorten: deficit.clamp(0., 14.),
        }
    }

    pub fn toggles(mut self, ui: &mut Ui, shown: Shown) {
        let mut changed = false;
        for (name, mode, visible) in [
            ("Sends", &mut self.sends, shown.sends),
            ("I/O", &mut self.io, shown.io),
            ("Devices", &mut self.devices, shown.devices),
        ] {
            let pin = !visible && *mode == Visibility::Auto;
            let mut toggle = ui.selectable_label(visible, name);
            if pin {
                toggle = toggle.on_hover_text(format!("Show {name} even when the Mixer is short"));
                ui.painter().rect_stroke(
                    toggle.rect,
                    3.,
                    Stroke::new(1., AMBER),
                    egui::StrokeKind::Inside,
                );
            }
            toggle.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    true,
                    visible,
                    format!("Mixer {name}"),
                )
            });
            if project_focus(ui, toggle).clicked() {
                *mode = if visible {
                    Visibility::Hidden
                } else if pin {
                    Visibility::Pinned
                } else {
                    Visibility::Auto
                };
                changed = true;
            }
        }
        if changed {
            ui.data_mut(|data| data.insert_temp(Id::new("mixer-sections"), self));
            ui.ctx().request_repaint();
        }
    }
}

pub(super) fn io_row(ui: &mut Ui, track: &Track, routing: &Value, song: &Song) {
    let destination = match routing["mainOutput"].as_i64() {
        Some(-1) => "Disconnected",
        Some(-2) => "Master",
        Some(index) => usize::try_from(index)
            .ok()
            .and_then(|i| song.tracks.get(i))
            .map_or("Missing destination", |target| target.title.as_str()),
        None => routing["groupId"]
            .as_u64()
            .and_then(|i| song.tracks.get(usize::try_from(i).ok()?))
            .filter(|parent| parent.kind == "Group" && track.kind != "Return")
            .map_or("Master", |parent| parent.title.as_str()),
    };
    let text = format!("{} in → {destination}", track.kind);
    ui.add(egui::Label::new(secondary(&text)).truncate())
        .on_hover_text(text);
}

pub(super) fn send_bars(
    ui: &mut Ui,
    track: &Track,
    routing: &Value,
    returns: &[Option<&Track>; 4],
    stamp: Stamp,
    input: &mut MixerInput,
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size.y = 12.;
        ui.spacing_mut().item_spacing.x = 2.;
        ui.spacing_mut().slider_width = (ui.available_width() - 24.) / 2.;
        for (bus, letter) in ["A", "B"].into_iter().enumerate() {
            ui.label(digits(letter, 9.));
            let Some(target) = returns[bus].filter(|target| target.id != track.id) else {
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.spacing().slider_width, 12.), Sense::hover());
                ui.painter()
                    .hline(rect.x_range(), rect.center().y, Stroke::new(2., LINE));
                continue;
            };
            let key = ui.id().with(("send-bar", target.id));
            let preview = track_faders::take_preview(ui, key, stamp);
            let gain = routing["sends"][bus].as_f64().unwrap_or(0.);
            let start = preview.map_or(gain, |drag| drag.start);
            let mut value = preview.map_or(gain, |drag| drag.value);
            let name = format!("{} send {letter} to {}", track.title, target.title);
            let rail = ui.add(
                egui::Slider::new(&mut value, 0.0..=1.0)
                    .clamping(egui::SliderClamping::Edits)
                    .trailing_fill(true)
                    .show_value(false),
            );
            rail.widget_info(|| egui::WidgetInfo::slider(rail.enabled(), value, &name));
            let rail =
                project_focus(ui, rail).on_hover_text(format!("{name} · {:.0}%", value * 100.));
            if let Some(value) =
                track_faders::edited(ui, key, stamp, start, preview, &rail, value, false, false)
            {
                input.commands.push(Command::SetSend {
                    track: track.id,
                    bus: bus as u8,
                    value,
                });
            }
        }
    });
}
