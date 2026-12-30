// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Zone map interaction follows MosaicViews.cs and MosaicInstrumentCard.cs at ea4778c2.

use crate::settings::loc;
use std::sync::Arc;

use eframe::egui::{self, Align2, FontId, PointerButton, Rect, Sense, Ui, pos2, vec2};
use ndms_instruments::{
    MosaicActivity, MosaicAddress, MosaicLayout, MosaicProgress, MosaicReadback, MosaicZoneLayout,
};
use ndms_session::{
    Command, DeviceId, DeviceKind, MosaicEdit, MosaicZoneEdit, ProjectSession, RackEdit, Stamp,
    TrackId,
};

use super::{parameters::Parameter, window::rack_command};
use crate::browser::mosaic_packs::PackPreset;
use crate::{editor::note_name, mixer, settings::Language, theme};

mod groups;
mod import;
pub(crate) use import::{FileImport, open};
mod map;
pub(crate) use map::show_mapping;
mod rail;
mod sounds;
#[cfg(test)]
mod tests;
mod waveform;

pub(super) const KIND: i32 = 17;

/// What the player reports for one Mosaic.
#[derive(Default)]
pub(super) struct Live<'a> {
    pub scope: &'a [f32],
    pub loaded: Option<&'a MosaicReadback>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Target {
    Track {
        track: TrackId,
        device: DeviceId,
    },
    Rack {
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
    },
}

impl Target {
    fn layout(self, session: &ProjectSession) -> Result<MosaicLayout, String> {
        match self {
            Self::Track { track, .. } => session.mosaic_layout(track),
            Self::Rack {
                rack,
                outer_chain,
                chain,
            } => session.rack_mosaic_layout_at(rack, outer_chain, chain),
        }
        .map_err(|error| error.to_string())
    }

    pub(super) fn command(self, edit: MosaicEdit) -> Command {
        match self {
            Self::Track { track, .. } => Command::EditMosaic { track, edit },
            Self::Rack {
                rack,
                outer_chain,
                chain,
            } => rack_command(rack, outer_chain, RackEdit::EditMosaic { chain, edit }),
        }
    }

    /// Report a control while the pointer holds it.
    fn touch(self, ui: &Ui, stamp: Stamp, index: usize, (value, released): (f64, bool)) {
        let device = match self {
            Self::Track { device, .. } => device,
            Self::Rack { .. } => super::window::rack_child_device(),
        };
        let command = Command::SetDeviceParameter {
            device,
            index,
            value,
        };
        crate::record::parameters::touch(ui.ctx(), stamp, command, released);
    }

    fn parameter(self, index: usize, value: f64) -> Command {
        match self {
            Self::Track { device, .. } => Command::SetDeviceParameter {
                device,
                index,
                value,
            },
            Self::Rack {
                rack,
                outer_chain,
                chain,
            } => rack_command(
                rack,
                outer_chain,
                RackEdit::SetDeviceParameters {
                    chain,
                    kind: DeviceKind::Instrument,
                    slot: 0,
                    values: vec![(index, value as f32)],
                },
            ),
        }
    }
}

pub(super) fn init_button(ui: &mut Ui, language: Language) -> bool {
    let help = super::window::controls::localized(
        language,
        "Reset Mosaic parameters and clear its program",
        "Mosaic のパラメーターを初期化してプログラムを解除",
    );
    ui.button(loc("Init")).on_hover_text(help).clicked()
}

type ZoneCache = ((Stamp, Target), Result<Arc<MosaicLayout>, String>);

#[derive(Default)]
pub(super) struct Editor {
    cached: Option<ZoneCache>,
    loading: Option<((Stamp, Target), MosaicProgress)>,
    import: Option<import::Import>,
    waveform: waveform::Editor,
    packs: sounds::Packs,
}

impl super::DeviceEditor {
    /// Whether the last frame had a list of sounds, which the packs belong to.
    pub(crate) fn lists_mosaic_sounds(&mut self) -> bool {
        let shown = std::mem::take(&mut self.mosaic.packs.shown);
        self.mosaic.packs.asked &= shown;
        shown
    }

    pub(crate) fn set_mosaic_packs(&mut self, presets: &[Arc<PackPreset>]) {
        self.mosaic.packs.presets = presets.to_vec();
    }

    pub(crate) fn set_mosaic_progress(
        &mut self,
        session: &ProjectSession,
        update: Option<(MosaicAddress, MosaicProgress)>,
    ) {
        self.mosaic.loading = update.and_then(|(address, progress)| {
            let index = match address {
                MosaicAddress::Track(track) | MosaicAddress::Rack { track, .. } => track,
            };
            let device = session.device_id_at_track_index(index, DeviceKind::Instrument, 0)?;
            let target = match address {
                MosaicAddress::Track(_) => Target::Track {
                    track: session.track_id(index)?,
                    device,
                },
                MosaicAddress::Rack { drum, chain, .. } => Target::Rack {
                    rack: device,
                    outer_chain: drum,
                    chain,
                },
            };
            Some(((session.stamp(), target), progress))
        });
    }
}

fn show_loading(ui: &mut Ui, progress: MosaicProgress) {
    let fraction = progress.fraction() as f32;
    ui.add(egui::ProgressBar::new(fraction).text(format!("Loading {:.0}%", fraction * 100.0)));
    let estimated = progress.estimated_pcm_bytes();
    let (unit, divisor) = match estimated {
        0..1024 => ("B", 1.0),
        1024..1048576 => ("KiB", 1024.0),
        _ => ("MiB", 1048576.0),
    };
    ui.label(theme::secondary(format!(
        "{} / {} files · {:.1} / {:.1} {unit}",
        progress.files_done,
        progress.files_total,
        progress.pcm_bytes as f64 / divisor,
        estimated as f64 / divisor
    )))
    .on_hover_text("Decoded audio / estimated total in memory");
}

#[derive(Clone, Default)]
struct Selection {
    group: usize,
    groups: bool,
    release: bool,
    zone: Option<usize>,
}

impl Editor {
    fn layout(
        &mut self,
        session: &ProjectSession,
        key: (Stamp, Target),
    ) -> Result<Arc<MosaicLayout>, String> {
        match &self.cached {
            Some((cached, layout)) if *cached == key => layout.clone(),
            _ => {
                let layout = key.1.layout(session).map(Arc::new);
                self.cached = Some((key, layout.clone()));
                layout
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        target: Target,
        params: &[Parameter],
        commands: &mut Vec<Command>,
        Live { scope, loaded }: Live<'_>,
    ) {
        let stamp = session.stamp();
        let key = (stamp, target);
        let layout = &match self.layout(session, key) {
            Ok(layout) => layout,
            Err(error) => {
                ui.colored_label(theme::color(theme::WARNING), error);
                return;
            }
        };
        let zones = &layout.zones;
        let mini = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|registration| registration.kind == KIND)
            .and_then(|registration| {
                params
                    .iter()
                    .find(|param| registration.parameters[param.index].id == "view")
            })
            .is_some_and(|param| param.value() >= 0.5);

        let card = ui.push_id(("mosaic-zones", target, stamp.generation), |ui| {
            let id = ui.id();
            let mut selection = ui
                .data(|data| data.get_temp::<Selection>(id))
                .unwrap_or_default();
            import::show(ui, &mut self.import, key, layout, commands);
            if let Some((_, progress)) = self.loading.filter(|(target, _)| *target == key) {
                show_loading(ui, progress);
            } else if let Some(loaded) = loaded.filter(|loaded| loaded.missing > 0) {
                ui.colored_label(
                    theme::color(theme::WARNING),
                    format!(
                        "Missing · {} / {} files",
                        loaded.missing,
                        loaded.file_count()
                    ),
                )
                .on_hover_text("These samples could not be read, so their zones are silent.");
            }
            // A trigger edit or history step can move the selected zone to the other view.
            if let Some(zone) = selection.zone.and_then(|index| zones.get(index)) {
                selection.release = zone.release;
            } else if !zones.iter().any(|zone| zone.release == selection.release) {
                selection.release = zones.first().is_some_and(|zone| zone.release);
            }
            if !mini {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.selectable_value(&mut selection.groups, false, loc("Zones"));
                    ui.selectable_value(&mut selection.groups, true, "Groups");
                    if !selection.groups {
                        for (release, label) in [(false, "Attack"), (true, "Release")] {
                            ui.add_enabled_ui(zones.iter().any(|z| z.release == release), |ui| {
                                ui.selectable_value(&mut selection.release, release, label);
                            });
                        }
                    }
                });
                if selection.groups {
                    ui.push_id(stamp.revision, |ui| {
                        groups::show(ui, layout, &mut selection.group, target, commands);
                        groups::performance(ui, params, target, stamp, commands);
                    });
                    ui.data_mut(|data| data.insert_temp(id, selection));
                    return;
                }
            }
            if !selection.zone.is_some_and(|index| {
                zones
                    .get(index)
                    .is_some_and(|zone| zone.release == selection.release)
            }) {
                selection.zone = zones
                    .iter()
                    .enumerate()
                    .filter(|(_, zone)| zone.release == selection.release)
                    .min_by_key(|(_, zone)| {
                        u16::from(zone.root.abs_diff(60)) * 2
                            + u16::from(127 - zone.velocities[1]) / 16
                    })
                    .map(|(index, _)| index);
            }

            let activity = MosaicActivity::read(scope);
            if activity.is_some() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(33));
            }
            let mut zone_editor = |ui: &mut Ui, commands: &mut Vec<Command>| {
                let (bounds, response) = ui.allocate_exact_size(
                    vec2(ui.available_width(), if mini { 56.0 } else { 134.0 }),
                    if mini {
                        Sense::hover()
                    } else {
                        Sense::click_and_drag()
                    },
                );
                let map = map::Map::new(bounds, zones, mini);
                let mut gesture = None;
                if !mini {
                    gesture = map.interact(ui, zones, &response, &mut selection, key, commands);
                }
                map.draw(ui, zones, &selection, gesture.as_ref(), activity);
                if !mini && let Some(index) = selection.zone {
                    let selected = rail::choose(ui, zones, index);
                    selection.zone = Some(selected);
                    let zone = zones[selected];
                    selection.group = zone.group;
                    let preview = gesture
                        .filter(|gesture| gesture.index == selected)
                        .map_or(zone, |gesture| gesture.preview);
                    let open_sample = rail::summary(ui, layout, preview);
                    ui.push_id((selected, stamp.revision), |ui| {
                        ui.add_enabled_ui(gesture.is_none(), |ui| {
                            let mut number = |name, value, range, speed, decimals| {
                                ui.horizontal(|ui| {
                                    let changed =
                                        mixer::number(ui, value, range, speed, decimals, name);
                                    ui.add(egui::Label::new(name).truncate());
                                    changed
                                })
                                .inner
                            };
                            let mut midi_number = |name, value: u8, lo: u8, hi: u8| {
                                number(name, value.into(), lo.into()..=hi.into(), 0.25, 0)
                                    .map(|value| value.round() as u8)
                            };
                            let mut changes = MosaicZoneEdit {
                                key_lo: midi_number("Key low", preview.keys[0], 0, preview.keys[1]),
                                key_hi: midi_number(
                                    "Key high",
                                    preview.keys[1],
                                    preview.keys[0],
                                    127,
                                ),
                                velocity_lo: midi_number(
                                    "Velocity low",
                                    preview.velocities[0],
                                    0,
                                    preview.velocities[1],
                                ),
                                velocity_hi: midi_number(
                                    "Velocity high",
                                    preview.velocities[1],
                                    preview.velocities[0],
                                    127,
                                ),
                                root: midi_number("Zone root", zone.root, 0, 127),
                                tune_cents: number(
                                    "Zone tune (cents)",
                                    zone.tune_cents.into(),
                                    -100.0..=100.0,
                                    0.25,
                                    0,
                                ),
                                gain_db: number(
                                    "Zone gain (dB)",
                                    zone.gain_db.into(),
                                    -48.0..=24.0,
                                    0.1,
                                    1,
                                ),
                                pan: number("Zone pan", zone.pan.into(), -1.0..=1.0, 0.01, 2),
                                ..Default::default()
                            };
                            groups::layer(ui, layout, selected, &mut changes);
                            if let Some(release) = changes.release {
                                selection.release = release;
                            }
                            if changes != MosaicZoneEdit::default() {
                                commands.push(target.command(MosaicEdit::Zone {
                                    index: selected,
                                    changes: Some(changes),
                                }));
                            }
                            // Pitch tools: MosaicInstrumentCard.cs 633-641.
                            let playing = activity.and_then(MosaicActivity::note);
                            if let Some(root) =
                                super::sampler::keyboard::show(ui, zone.root, None, playing)
                                && root != zone.root
                            {
                                commands.push(target.command(MosaicEdit::Zone {
                                    index: selected,
                                    changes: Some(MosaicZoneEdit {
                                        root: Some(root),
                                        ..Default::default()
                                    }),
                                }));
                            }
                            let detected = zone.named_root;
                            let button = egui::Button::new(loc("Detect from file name"))
                                .selected(detected == Some(zone.root));
                            if ui
                                .add_enabled(detected.is_some(), button)
                                .on_hover_text(loc("Make the note in the zone's file name its root"))
                                .clicked()
                                && let Some(root) = detected
                            {
                                commands.push(target.command(MosaicEdit::Zone {
                                    index: selected,
                                    changes: Some(MosaicZoneEdit {
                                        root: Some(root),
                                        ..Default::default()
                                    }),
                                }));
                            }
                        });
                    });
                    self.waveform.playhead = activity.and_then(|now| now.position(selected));
                    let wave = ui.push_id(selected, |ui| {
                        let selection = (stamp, target, selected);
                        self.waveform
                            .show(ui, session, selection, zone.loop_mode, commands);
                    });
                    ui.push_id(("sample-tools", selected, stamp.revision), |ui| {
                        let key = (stamp, target, selected);
                        self.waveform.tools(ui, key, zone.crossfade, commands);
                    });
                    if open_sample {
                        wave.response.scroll_to_me(Some(egui::Align::Min));
                    }
                }
            };
            let voices = |ui: &mut Ui, commands: &mut Vec<Command>| {
                ui.push_id(stamp.revision, |ui| {
                    rail::voices(
                        ui,
                        target,
                        stamp,
                        params,
                        activity.map_or(&[][..], |_| scope),
                        commands,
                    );
                });
            };
            const RAIL_WIDTH: f32 = 186.0;
            let width = ui.available_width() - RAIL_WIDTH - ui.spacing().item_spacing.x;
            if mini {
                zone_editor(ui, commands);
            } else if width >= 260.0 {
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            zone_editor(ui, commands);
                        },
                    );
                    ui.vertical(|ui| {
                        ui.set_width(RAIL_WIDTH);
                        ui.label(theme::secondary(loc("Voices")));
                        voices(ui, commands);
                    });
                });
            } else {
                ui.collapsing(loc("Voices"), |ui| voices(ui, commands));
                zone_editor(ui, commands);
            }
            ui.data_mut(|data| data.insert_temp(id, selection));
        });
        if let Some(import) = import::drop_on(ui, card.response.rect, key) {
            self.import = Some(import);
            ui.ctx().request_repaint();
        }
    }
}

#[derive(Clone, Copy)]
struct HeldKey {
    frame: u64,
    target: Target,
    stamp: Stamp,
    pitch: u8,
}

fn audition_id() -> egui::Id {
    egui::Id::new("mosaic-held-key")
}

pub(crate) fn take_audition(ctx: &egui::Context, session: &ProjectSession) -> Option<(usize, u8)> {
    let held = ctx.data_mut(|data| {
        let held = data.get_temp::<HeldKey>(audition_id());
        data.remove::<HeldKey>(audition_id());
        held
    })?;
    let Target::Track { track, device } = held.target else {
        return None;
    };
    if held.frame != ctx.cumulative_frame_nr()
        || held.stamp != session.stamp()
        || session.device_id(track, DeviceKind::Instrument, 0) != Some(device)
    {
        return None;
    }
    Some((session.track_index(track)?, held.pitch))
}
