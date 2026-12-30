// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Zone map interaction follows MosaicViews.cs and MosaicInstrumentCard.cs at ea4778c2.

use crate::settings::{Translation, loc};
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
        let loading = update.and_then(|(address, progress)| {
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
        for surface in self.windows.surfaces() {
            surface.mosaic.loading = loading;
        }
        self.mosaic.loading = loading;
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
    .on_hover_text(loc("Decoded audio / estimated total in memory"));
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Zones,
    Pitch,
    Groups,
}

#[derive(Clone, Default)]
struct Selection {
    group: usize,
    tab: Tab,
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
                .on_hover_text(loc(
                    "These samples could not be read, so their zones are silent.",
                ));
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
                    ui.spacing_mut().button_padding.x = 3.0;
                    ui.selectable_value(&mut selection.tab, Tab::Zones, loc("Zones"));
                    ui.selectable_value(&mut selection.tab, Tab::Pitch, loc("Pitch"));
                    ui.selectable_value(&mut selection.tab, Tab::Groups, loc("Groups"));
                    if selection.tab != Tab::Groups {
                        for (release, label) in [(false, "Attack"), (true, "Release")] {
                            ui.add_enabled_ui(zones.iter().any(|z| z.release == release), |ui| {
                                ui.selectable_value(&mut selection.release, release, label);
                            });
                        }
                    }
                });
                if selection.tab == Tab::Groups {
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
            let all_missing = !zones.is_empty()
                && self.loading.filter(|(t, _)| *t == key).is_none()
                && loaded.is_some_and(|l| l.file_count() > 0 && l.missing == l.file_count());
            let mut missing_action = None;
            let mut zone_editor = |ui: &mut Ui, commands: &mut Vec<Command>| {
                let mut gesture = None;
                if !mini && all_missing {
                    missing_action = show_missing(ui, layout);
                } else {
                    let (bounds, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), if mini { 56.0 } else { 134.0 }),
                        if mini {
                            Sense::hover()
                        } else {
                            Sense::click_and_drag()
                        },
                    );
                    let map = map::Map::new(bounds, zones, mini);
                    if !mini {
                        gesture = map.interact(ui, zones, &response, &mut selection, key, commands);
                    }
                    map.draw(ui, zones, &selection, gesture.as_ref(), activity);
                }
                if mini {
                    show_mini_footer(
                        ui,
                        zones,
                        layout,
                        self.loading.filter(|(t, _)| *t == key).map(|(_, p)| p),
                        loaded,
                        all_missing,
                    );
                }
                if !mini && let Some(index) = selection.zone {
                    let selected = rail::choose(ui, zones, index);
                    selection.zone = Some(selected);
                    let zone = zones[selected];
                    selection.group = zone.group;
                    let preview = gesture
                        .filter(|gesture| gesture.index == selected)
                        .map_or(zone, |gesture| gesture.preview);
                    if selection.tab == Tab::Pitch {
                        // Pitch tab: MosaicInstrumentCard.cs 633-645.
                        ui.push_id(("pitch-tab", selected, stamp.revision), |ui| {
                            ui.add_enabled_ui(gesture.is_none(), |ui| {
                                let playing = activity.and_then(MosaicActivity::note);
                                if let Some(root) = super::sampler::keyboard::show(
                                    ui, zone.root, None, playing, None,
                                ) && root != zone.root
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
                                    .on_hover_text(loc(
                                        "Make the note in the zone's file name its root",
                                    ))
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
                                let mut number = |name, value, range, speed, decimals| {
                                    ui.horizontal(|ui| {
                                        let changed =
                                            mixer::number(ui, value, range, speed, decimals, name);
                                        ui.add(egui::Label::new(name).truncate());
                                        changed
                                    })
                                    .inner
                                };
                                let changes = MosaicZoneEdit {
                                    root: number(
                                        "Zone root",
                                        zone.root.into(),
                                        0.0..=127.0,
                                        0.25,
                                        0,
                                    )
                                    .map(|value| value.round() as u8),
                                    tune_cents: number(
                                        "Zone tune (cents)",
                                        zone.tune_cents.into(),
                                        -100.0..=100.0,
                                        0.25,
                                        0,
                                    ),
                                    ..Default::default()
                                };
                                if changes != MosaicZoneEdit::default() {
                                    commands.push(target.command(MosaicEdit::Zone {
                                        index: selected,
                                        changes: Some(changes),
                                    }));
                                }
                            });
                        });
                    } else {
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
                                    key_lo: midi_number(
                                        "Key low",
                                        preview.keys[0],
                                        0,
                                        preview.keys[1],
                                    ),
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
            if let Some(action) = missing_action {
                match action {
                    MissingAction::InstallPack => {
                        request_pack_install(ui.ctx(), &layout.pack_id);
                    }
                    MissingAction::LocateSoundFont => {
                        self.import = Some(import::Import::relink_soundfont(key, layout.clone()));
                        ui.ctx().request_repaint();
                    }
                    MissingAction::LocateFolder => {
                        self.import = Some(import::Import::relink_folder(key, layout.clone()));
                        ui.ctx().request_repaint();
                    }
                }
            }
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
    if held.frame != ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT)
        || held.stamp != session.stamp()
    {
        return None;
    }
    match held.target {
        Target::Track { track, device } => (session.device_id(track, DeviceKind::Instrument, 0)
            == Some(device))
        .then(|| session.track_index(track))
        .flatten()
        .map(|index| (index, held.pitch)),
        Target::Rack { rack, .. } => (0..)
            .map_while(|index| Some((index, session.track_id(index)?)))
            .find(|(_, track)| session.device_id(*track, DeviceKind::Instrument, 0) == Some(rack))
            .map(|(index, _)| (index, held.pitch)),
    }
}

/// Formats byte counts like NotaNum.Bytes (NotaNum.cs 84-90).
fn format_bytes(bytes: u64) -> String {
    const K: f64 = 1024.0;
    const M: f64 = K * K;
    const G: f64 = M * K;
    let b = bytes as f64;
    if b < M {
        format!("{}\u{2009}KB", (b / K).round().max(1.0) as u64)
    } else if b < G {
        format!("{:.1}\u{2009}MB", b / M)
    } else {
        format!("{:.2}\u{2009}GB", b / G)
    }
}

/// Zone count and decoded RAM readout under the S-size mini map (MosaicInstrumentCard.cs 1320-1343).
fn show_mini_footer(
    ui: &mut Ui,
    zones: &[MosaicZoneLayout],
    layout: &MosaicLayout,
    loading: Option<MosaicProgress>,
    loaded: Option<&MosaicReadback>,
    all_missing: bool,
) {
    let tr = Translation::shared(ui.ctx());
    let (left, left_color, right) = if let Some(progress) = loading {
        let pct = format!("{:.0}%", progress.fraction() * 100.0);
        let left = tr.format("Loading {0}", &[&pct]);
        let right = format!(
            "{} / {}",
            format_bytes(progress.pcm_bytes),
            format_bytes(progress.estimated_pcm_bytes())
        );
        (left, theme::color(theme::AMBER), right)
    } else {
        let left = if zones.is_empty() {
            loc("Empty").to_owned()
        } else {
            let z = tr.count("{0} zones", "{0} zone", zones.len());
            let l = tr.count(
                "{0} layers",
                "{0} layer",
                layout.summary.velocity_layers.max(1),
            );
            tr.format("{0} · {1}", &[&z, &l])
        };
        let color = if all_missing {
            theme::color(theme::WARNING)
        } else {
            theme::color(theme::MUTED)
        };
        let right = loaded
            .map(|l| format_bytes(l.pcm_bytes))
            .unwrap_or_default();
        (left, color, right)
    };
    ui.horizontal(|ui| {
        ui.colored_label(left_color, egui::RichText::new(left).small());
        if !right.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.small(right);
            });
        }
    });
}

#[derive(Clone, Copy)]
enum MissingAction {
    InstallPack,
    LocateSoundFont,
    LocateFolder,
}

/// Replaces the zone map when none of the program's samples could be read
/// (MosaicInstrumentCard.cs 429-483).
fn show_missing(ui: &mut Ui, layout: &MosaicLayout) -> Option<MissingAction> {
    let tr = Translation::shared(ui.ctx());
    let has_pack = !layout.pack_id.is_empty();
    let title = if has_pack {
        let name = if layout.pack_name.is_empty() {
            &layout.pack_id
        } else {
            &layout.pack_name
        };
        tr.format("Pack “{0}” is not installed", &[name])
    } else {
        loc("The samples aren't where the program says").to_owned()
    };
    let file_count = layout.file_references.len().to_string();
    let body = if has_pack {
        tr.format(
            "This preset uses {0} samples from the pack. Zone settings are kept, no sound until installed.",
            &[&file_count],
        )
    } else {
        tr.format(
            "None of its {0} samples were found. Zone settings are kept — point Mosaic at the folder that holds them.",
            &[&file_count],
        )
    };
    let subtitle = if has_pack {
        tr.format(
            "{0} · {1} zones",
            &[&layout.pack_id, &layout.zones.len().to_string()],
        )
    } else {
        layout.first_file_name().unwrap_or_default().to_owned()
    };
    let mut action = None;
    egui::Frame::new()
        .fill(theme::color(theme::WELL))
        .stroke(egui::Stroke::new(1.0, theme::color(theme::LINE)))
        .corner_radius(3.0)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(title).strong());
                ui.label(theme::secondary(body));
                if !subtitle.is_empty() {
                    ui.small(subtitle);
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if has_pack
                        && ui
                            .button(loc("Install pack"))
                            .on_hover_text(loc("Settings → Downloads → Sample packs"))
                            .clicked()
                    {
                        action = Some(MissingAction::InstallPack);
                    }
                    if layout.soundfont_name().is_some() {
                        if ui.button("Locate SF2…").clicked() {
                            action = Some(MissingAction::LocateSoundFont);
                        }
                    } else if ui
                        .button(loc("Locate folder…"))
                        .on_hover_text(loc(
                            "Pick the folder that holds the samples — Mosaic finds each file in it by its path or its name",
                        ))
                        .clicked()
                    {
                        action = Some(MissingAction::LocateFolder);
                    }
                });
            });
        });
    action
}

fn pack_install_id() -> egui::Id {
    egui::Id::new("mosaic-install-pack")
}

fn request_pack_install(ctx: &egui::Context, pack_id: &str) {
    ctx.data_mut(|data| data.insert_temp(pack_install_id(), pack_id.to_owned()));
    ctx.request_repaint();
}

pub(crate) fn take_pack_install(ctx: &egui::Context) -> Option<String> {
    ctx.data_mut(|data| {
        let id = data.get_temp::<String>(pack_install_id());
        data.remove::<String>(pack_install_id());
        id
    })
}
