// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota StripSection.cs, MixerView.cs and Controls/ValueDrag.cs at ea4778c2.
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
                    Stroke::new(1., color(AMBER)),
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

/// The height of [`output_row`] and the space below it.
pub(super) const OUTPUT_ROW: f32 = 20.;

/// Where Main plays, on the master strip.
pub(super) fn output_row(ui: &mut Ui, output: crate::playback::MainOutput) {
    use crate::playback::MainOutput;

    let label = output.label();
    let text = match output {
        MainOutput::FellBack(_) => secondary(&label).color(color(WARNING)),
        _ => secondary(&label),
    };
    let translation = crate::settings::Translation::shared(ui.ctx());
    let hint = match output {
        MainOutput::FellBack(_) => translation.format(
            "Output {0} on this device. Main plays on its first pair.",
            &[&label],
        ),
        _ => translation.format("Sum bus {0}", &[&label]),
    };
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(hint);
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
                ui.painter().hline(
                    rect.x_range(),
                    rect.center().y,
                    Stroke::new(2., color(LINE)),
                );
                continue;
            };
            let gain = routing["sends"][bus].as_f64().unwrap_or(0.);
            let name = format!("{} send {letter} to {}", track.title, target.title);
            let key = ("send-bar", stamp.generation, bus, target.id);
            let (value, _rail) = ui.push_id(key, |ui| send_bar(ui, &name, gain)).inner;
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            crate::midi_monitor::marks::send(ui, &_rail, track.id, bus);
            if value != gain && value.is_finite() {
                input.commands.push(Command::SetSend {
                    track: track.id,
                    bus: bus as u8,
                    value,
                });
            }
        }
    });
}

// Keep the slider's keyboard and accessibility support. Pointer edits are relative,
// so pressing the middle of a quiet send must not raise its level.
fn send_bar(ui: &mut Ui, name: &str, gain: f64) -> (f64, egui::Response) {
    let (pointer, fine, cancel) = ui.input(|i| {
        (
            i.pointer.primary_down() || i.pointer.primary_released(),
            i.modifiers.shift || i.modifiers.command || i.modifiers.ctrl,
            !i.focused || i.key_pressed(egui::Key::Escape),
        )
    });
    let mut value = gain;
    let rail = ui.add(
        egui::Slider::from_get_set(0.0..=1.0, |edit| {
            if !pointer && let Some(edit) = edit {
                value = edit;
            }
            value
        })
        .clamping(egui::SliderClamping::Edits)
        .trailing_fill(true)
        .show_value(false),
    );
    if rail.dragged_by(egui::PointerButton::Primary) {
        let delta = if rail.drag_started() {
            rail.total_drag_delta().unwrap_or_default()
        } else {
            rail.drag_delta()
        };
        let step = delta.x / rail.rect.width().max(1.) - delta.y / 140.;
        if step != 0. {
            value = (gain + f64::from(step) / if fine { 10. } else { 1. }).clamp(0., 1.);
        }
    }
    rail.widget_info(|| egui::WidgetInfo::slider(rail.enabled(), value, name));
    let rail = project_focus(ui, rail).on_hover_text(format!("{name} · {:.0}%", value * 100.));
    (if cancel { gain } else { value }, rail)
}
