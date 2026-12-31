// SPDX-License-Identifier: AGPL-3.0-only

// Compact strip dimensions and pan law footer adapted from Nota.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use std::collections::HashSet;
use std::ops::RangeInclusive;

use eframe::egui::{
    self, Align, Align2, Id, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2,
};
use ndms_engine::MixerLevel;
use ndms_session::{Command, ControllerTarget, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::arrangement::{accent_key, state_button};
use crate::browser::device_drop;
use crate::midi_monitor::target_menu;
use crate::song::{Song, Track, array};
use crate::theme::*;
use crate::workspace_ui::project_focus;

pub(crate) mod compact;
mod cue;
mod devices;
mod folds;
pub(crate) use folds::fold_button_response;
pub(crate) mod group_link;
mod levels;
mod midi_input;
mod midi_routes;
mod mini_fader;
pub(crate) use mini_fader::master_fader;
mod numeric;
pub(crate) use numeric::{NOTES, Scale};
mod sections;
pub(crate) use numeric::{parse_gain, parse_pan, parse_parameter_quantity, select_all};
mod stereo_map;
mod track_faders;

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum MixerView {
    #[default]
    Strips,
    StereoMap,
}

const VIEW: &str = "mixer-view";

pub(crate) fn routes_id() -> Id {
    Id::new("mixer-midi-routes-visible")
}

pub(crate) fn map_selected(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| data.get_persisted::<MixerView>(Id::new(VIEW)))
        == Some(MixerView::StereoMap)
}

pub(crate) use cue::{Output as CueOutput, track_key as cue_key};
pub(crate) use midi_input::show as midi_source_picker;
pub(crate) use midi_routes::channels as midi_channels;
pub(crate) use stereo_map::cancel_gesture as cancel_map_gesture;

pub(crate) fn map_mix_previews(
    ctx: &egui::Context,
    stamp: Stamp,
) -> impl Iterator<Item = (ndms_remote::Fader, f64)> {
    stereo_map::mix_previews(ctx, stamp).chain(track_faders::take_touch(ctx, stamp))
}

/// Let the output and an armed automation pass follow a master fader while it is held, as
/// `CreateMasterFader` in Nota does for the bar and the menu.
pub(crate) fn touch_master_volume(
    ui: &Ui,
    stamp: Stamp,
    response: &egui::Response,
    volume: f64,
    original: f64,
) {
    if let Some((volume, released)) = pointer_touch(ui, response, volume, original) {
        write_master_volume(ui, stamp, volume, released);
    }
}

fn write_master_volume(ui: &Ui, stamp: Stamp, volume: f64, released: bool) {
    if !released {
        track_faders::preview_touch(ui, stamp, ndms_remote::Fader::MasterVolume, volume);
    }
    let command = Command::SetMasterVolume { volume };
    crate::record::parameters::touch(ui.ctx(), stamp, command, released);
}

pub(crate) fn view_selector(ui: &mut Ui) {
    let map_selected = map_selected(ui.ctx());
    for (view, label) in [
        (MixerView::Strips, "Strips"),
        (MixerView::StereoMap, "Stereo Map"),
    ] {
        let selected = map_selected == (view == MixerView::StereoMap);
        let response = ui.selectable_label(selected, label);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
        });
        if project_focus(ui, response).clicked() {
            ui.data_mut(|data| data.insert_persisted(Id::new(VIEW), view));
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum StripLayout {
    #[default]
    Full,
    Compact,
}

impl StripLayout {
    fn devices_height(self) -> f32 {
        match self {
            Self::Full => 289.,
            Self::Compact => 195.,
        }
    }

    fn content_width(self) -> f32 {
        match self {
            Self::Full => 158.0,
            Self::Compact => 62.0,
        }
    }

    fn output_room(self) -> f32 {
        match self {
            Self::Full => 126.0,
            Self::Compact => 100.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MixerSelection {
    Track(TrackId),
    Master,
}

#[derive(Default)]
pub struct MixerInput {
    pub(crate) toggle_group: Option<TrackId>,
    pub(crate) selection: Option<MixerSelection>,
    pub(crate) device: Option<(TrackId, Option<ndms_session::DeviceId>)>,
    pub commands: Vec<Command>,
    strips: StripHeights,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct StripHeights {
    bands: f32,
    core: f32,
    full: f32,
    footer: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Heights {
    pub minimum: f32,
    pub natural: f32,
}

impl StripHeights {
    fn footer_space(self, spacing: &egui::style::Spacing) -> f32 {
        self.footer.max(spacing.interact_size.y) + spacing.item_spacing.y
    }
}

const MAP_MARGIN: f32 = 8.;
const STRIP_MIN: f32 = 180.;

fn height_id(host: egui::ViewportId) -> Id {
    Id::new(("mixer-content-height", host))
}

const STRIPS_WIDTH: &str = "mixer-strips-width";
const ROUTES_WIDTH: f32 = 280.;

/// The least width of the separate window (MixerWindow.cs, MinWidth).
pub(crate) const MIN_WINDOW_WIDTH: f32 = 560.;

pub(crate) fn window_width(ctx: &egui::Context, host: egui::ViewportId) -> f32 {
    let (width, routes) = ctx.data_mut(|data| {
        (
            data.get_temp::<f32>(Id::new(STRIPS_WIDTH)).unwrap_or(720.),
            data.get_persisted::<bool>(routes_id()).unwrap_or_default(),
        )
    });
    let limit = ctx.input(|input| {
        input
            .raw
            .viewports
            .get(&host)
            .and_then(|info| info.monitor_size)
            .or(input.viewport().monitor_size)
            .map_or(f32::INFINITY, |size| size.x.max(MIN_WINDOW_WIDTH))
    });
    let extra = if routes {
        ROUTES_WIDTH + ctx.style().spacing.item_spacing.x
    } else {
        0.
    };
    (width.max(MIN_WINDOW_WIDTH) + extra).ceil().min(limit)
}

pub(crate) fn heights(ctx: &egui::Context, host: egui::ViewportId) -> Heights {
    let (measured, layout) = ctx.data_mut(|data| {
        (
            data.get_temp::<StripHeights>(height_id(host))
                .unwrap_or_default(),
            data.get_persisted::<StripLayout>(Id::new("mixer-strip-layout"))
                .unwrap_or_default(),
        )
    });
    let footer = measured.footer_space(&ctx.style().spacing);
    let padding = if map_selected(ctx) {
        2. * MAP_MARGIN
    } else {
        0.
    };
    let core = measured.core.max(STRIP_MIN);
    let mut natural = measured.full.max(core) + footer;
    if sections::Sections::read(ctx).wants_devices() {
        natural = natural.max(layout.devices_height() + measured.bands);
    }
    Heights {
        minimum: core + footer + padding,
        natural: natural + padding,
    }
}

pub fn show(
    ui: &mut Ui,
    song: &Song,
    session: &ProjectSession,
    selected: Option<TrackId>,
    meters: (&[Option<MixerLevel>], Option<MixerLevel>),
    playing: bool,
) -> MixerInput {
    show_with_stereo(
        ui,
        song,
        session,
        selected.map(MixerSelection::Track),
        meters,
        playing,
        None,
        None,
        CueOutput::Disabled,
    )
}

pub(crate) struct Readback<'a> {
    pub folded_groups: &'a HashSet<TrackId>,
    pub beat: f64,
    pub master: Option<[f32; 2]>,
    pub cue: crate::playback::CueMonitor,
    pub main: crate::playback::MainOutput,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn show_with_stereo(
    ui: &mut Ui,
    song: &Song,
    session: &ProjectSession,
    selected: Option<MixerSelection>,
    meters: (&[Option<MixerLevel>], Option<MixerLevel>),
    playing: bool,
    stereo: Option<&ndms_engine::StereoReadback>,
    readback: Option<Readback<'_>>,
    cue_output: CueOutput,
) -> MixerInput {
    let mut input = MixerInput::default();
    let manifest = session.document().manifest();
    let routing = array(&manifest["tracks"]);
    let stereo_pan = manifest["mixer"]["panLaw"].as_str() == Some("stereo");
    let beat = readback.as_ref().map_or(0.0, |readback| readback.beat);
    let master_position = readback
        .as_ref()
        .and_then(|readback| readback.master)
        .map(|[pan, volume]| [f64::from(pan), f64::from(volume)])
        .unwrap_or_else(|| {
            [
                manifest["master"]["pan"].as_f64().unwrap_or(0.0),
                manifest["transport"]["masterVolume"]
                    .as_f64()
                    .unwrap_or(1.0),
            ]
        });
    let layout_id = Id::new("mixer-strip-layout");
    let layout = ui.data_mut(|data| {
        data.get_persisted::<StripLayout>(layout_id)
            .unwrap_or_default()
    });
    let returns: [Option<&Track>; 4] = std::array::from_fn(|bus| {
        routing
            .iter()
            .position(|track| {
                track["type"].as_i64() == Some(2)
                    && track["returnIndex"].as_u64() == Some(bus as u64)
            })
            .and_then(|index| session.track_id(index))
            .and_then(|id| song.track(id))
    });
    let stamp = session.stamp();
    numeric::begin(ui, stamp);
    let empty = HashSet::new();
    let cue_monitor = readback
        .as_ref()
        .map(|readback| readback.cue)
        .unwrap_or_default();
    let main_output = readback
        .as_ref()
        .map(|readback| readback.main)
        .unwrap_or_default();
    let folded = readback.map_or(&empty, |readback| readback.folded_groups);
    let mut outline = crate::arrangement::Outline::new(session, song);
    let (groups, bands_height) = folds::groups(
        ui,
        &outline,
        song,
        folded,
        routing,
        meters.0,
        stamp.generation,
    );
    input.strips.bands = bands_height;
    outline.apply_folds(song, folded);
    let selected_strip = match selected {
        Some(MixerSelection::Track(id)) => song
            .track(id)
            .map(|track| song.tracks[outline.rows[outline.position(track)]].id),
        _ => None,
    };
    let group_links = group_link::GroupLinks::read(session);
    let cue_sources: Vec<_> = song
        .tracks
        .iter()
        .filter(|track| {
            session
                .track_index(track.id)
                .is_some_and(|index| routing.get(index).is_some_and(|route| route["cue"] == true))
        })
        .map(|track| track.title.as_str())
        .collect();
    let show_cue = cue_output.show_track_keys(routing);
    let map = map_selected(ui.ctx());
    let min_track_width = if show_cue { 72.0 } else { 100.0 };
    let min_map_width = if show_cue { 110.0 } else { 170.0 };
    let full_map_width = min_map_width
        + min_track_width
        + 2.0 * StripLayout::Full.output_room()
        + ui.spacing().item_spacing.x;
    let output_layout = if map && show_cue && ui.available_width() < full_map_width {
        StripLayout::Compact
    } else {
        layout
    };
    let output_room = output_layout.output_room() * if show_cue { 2.0 } else { 1.0 };
    let sections = sections::Sections::read(ui.ctx());
    let height_id = height_id(ui.ctx().viewport_id());
    let previous = ui
        .data(|data| data.get_temp::<StripHeights>(height_id))
        .unwrap_or_default();
    let footer = previous.footer_space(ui.spacing());
    let margin = if map { 2. * MAP_MARGIN } else { 0. };
    let strip_height = ui
        .available_height()
        .min(ui.clip_rect().bottom() - ui.cursor().top())
        - margin;
    let room = ui.available_height() - footer;
    let track_height = (room - margin).max(previous.core.max(STRIP_MIN));
    let shown = sections.fit(layout, strip_height - bands_height);
    // The master fader is as tall as a track's whole strip, so its extra row needs its own room.
    let main_output =
        (shown.io && track_height >= previous.core + sections::OUTPUT_ROW).then_some(main_output);
    let curves = track_faders::curves(ui, session);
    let track_values = |track: &Track, index: usize| {
        curves.get(index).map_or_else(
            || track_faders::Values::base(track),
            |curves| curves.at(beat, track, session.track_mix_overrides(track.id)),
        )
    };
    let show_strips = |ui: &mut Ui, input: &mut MixerInput| {
        // Limit the vertical separators to the strip row, leaving the footer in view.
        ui.set_max_height(track_height);
        let track_width = (ui.available_width() - output_room).max(min_track_width);
        ui.allocate_ui_with_layout(
            vec2(track_width, track_height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(track_width);
                if song.tracks.is_empty() {
                    ui.label(secondary(loc("Add a track to open its mixer controls.")));
                }
                let offset_id = Id::new("mixer-track-scroll-offset");
                let previous = ui.data(|data| data.get_temp::<(u64, Id, f32)>(offset_id));
                let follow_id = Id::new("mixer-follow-selection");
                let target = (
                    stamp.generation,
                    selected,
                    selected_strip,
                    layout,
                    track_width,
                );
                let reveal = ui.data_mut(|data| {
                    let previous = data.get_temp(follow_id);
                    data.insert_temp(follow_id, target);
                    previous != Some(target)
                });
                let mut scroll = egui::ScrollArea::both()
                    .animated(false)
                    .id_salt("mixer-tracks")
                    .max_height(track_height)
                    .auto_shrink([false, true]);
                if let Some((generation, owner, offset)) = previous
                    && generation == stamp.generation
                    && owner != ui.id()
                {
                    scroll = scroll.horizontal_scroll_offset(offset);
                }
                let result = scroll.show(ui, |ui| {
                    let top = ui.cursor().top();
                    let mut strips = Vec::with_capacity(outline.rows.len());
                    let tint = ui.painter().add(egui::Shape::Noop);
                    ui.add_space(bands_height);
                    ui.horizontal_top(|ui| {
                        for &index in &outline.rows {
                            let track = &song.tracks[index];
                            let route = &routing[index];
                            let id = ("mixer-strip", ui.layer_id(), track.id);
                            let card = ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
                                strip(
                                    ui,
                                    layout,
                                    track,
                                    route,
                                    session,
                                    song,
                                    &returns,
                                    meters.0.get(index).copied().flatten(),
                                    stamp,
                                    track_values(track, index),
                                    &group_links,
                                    groups[index],
                                    playing,
                                    selected_strip == Some(track.id),
                                    stereo_pan,
                                    shown,
                                    input,
                                );
                            });
                            let rect = card.response.rect;
                            if reveal && selected_strip == Some(track.id) {
                                ui.scroll_to_rect(rect, None);
                            }
                            strips.push(rect);
                        }
                    });
                    if !map {
                        let span = strips
                            .first()
                            .zip(strips.last())
                            .map_or(0., |(first, last)| last.right() - first.left());
                        let width = span + output_room + 26.;
                        let key = Id::new(STRIPS_WIDTH);
                        let changed = ui.data_mut(|data| {
                            let old = data.get_temp::<f32>(key);
                            data.insert_temp(key, width);
                            old != Some(width)
                        });
                        if changed {
                            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                        }
                    }
                    folds::bands(ui, &outline, song, &groups, &strips, top, tint);
                    input.strips.core += bands_height;
                    input.strips.full += bands_height;
                });
                ui.data_mut(|data| {
                    data.insert_temp(
                        offset_id,
                        (stamp.generation, ui.id(), result.state.offset.x),
                    )
                });
            },
        );
        // A plain separator takes all remaining height and pushes the footer out of view.
        let divider = |ui: &mut Ui| {
            ui.add_sized([6.0, track_height], egui::Separator::default().vertical());
        };
        divider(ui);
        master(
            ui,
            output_layout,
            session,
            master_position,
            main_output,
            meters.1,
            playing,
            input,
        );
        if show_cue {
            divider(ui);
            cue::strip(
                ui,
                output_layout,
                session,
                &cue_output,
                &cue_sources,
                cue_monitor,
                input,
            );
        }
    };
    let show_content = |ui: &mut Ui, input: &mut MixerInput| {
        if map {
            let width = ui.available_width();
            let min_strip_width = if show_cue {
                min_track_width + output_room
            } else {
                230.0
            };
            let strip_width = (width * 0.40).clamp(min_strip_width, 440.0);
            let map_width = (width - strip_width - ui.spacing().item_spacing.x).max(min_map_width);
            ui.add_space(MAP_MARGIN);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(map_width, track_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stereo_map::show(
                            ui,
                            song,
                            session,
                            selected,
                            stereo,
                            meters.0,
                            playing,
                            master_position,
                            track_values,
                            input,
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(strip_width, track_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.horizontal_top(|ui| show_strips(ui, input));
                    },
                );
            });
            ui.add_space(MAP_MARGIN);
        } else {
            stereo_map::cancel_gesture(ui.ctx());
            ui.horizontal_top(|ui| show_strips(ui, input));
        }
    };
    let routes_id = routes_id();
    let mut show_routes =
        ui.data_mut(|data| data.get_persisted::<bool>(routes_id).unwrap_or_default());
    let content = |ui: &mut Ui, input: &mut MixerInput| {
        if show_routes && ui.available_width() >= if map || show_cue { 920.0 } else { 620.0 } {
            let routes_width = ROUTES_WIDTH;
            let strips_width = ui.available_width() - routes_width - ui.spacing().item_spacing.x;
            let height = track_height + margin;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    vec2(strips_width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(strips_width);
                        show_content(ui, input);
                    },
                );
                ui.allocate_ui_with_layout(
                    vec2(routes_width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_max_width(routes_width);
                        midi_routes::show(ui, song, session, selected, input);
                    },
                );
            });
        } else if show_routes {
            stereo_map::cancel_gesture(ui.ctx());
            ui.allocate_ui(vec2(ui.available_width(), track_height), |ui| {
                midi_routes::show(ui, song, session, selected, input);
            });
        } else {
            show_content(ui, input);
        }
    };
    if room < track_height + margin {
        // Nota scrolls short strips and keeps the footer in place (MixerView.cs:81-82).
        egui::ScrollArea::vertical()
            .id_salt("mixer-short")
            .max_height(room)
            .min_scrolled_height(0.)
            .show(ui, |ui| {
                ui.set_max_height(track_height + margin);
                content(ui, &mut input);
            });
    } else {
        content(ui, &mut input);
    }
    let footer = ui.horizontal_wrapped(|ui| {
        let mut compact = layout == StripLayout::Compact;
        let toggle = ui
            .toggle_value(&mut compact, "Compact")
            .on_hover_text(loc("Show 72 px mixer strips"));
        toggle.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, compact, "Compact")
        });
        if project_focus(ui, toggle).changed() {
            ui.data_mut(|data| {
                data.insert_persisted(
                    layout_id,
                    if compact {
                        StripLayout::Compact
                    } else {
                        StripLayout::Full
                    },
                );
            });
            ui.ctx().request_repaint();
        }
        ui.separator();
        pan_law(ui, &manifest["mixer"], &mut input);
        ui.separator();
        sections.toggles(ui, shown);
        let routes = ui.toggle_value(&mut show_routes, loc("MIDI routes"));
        if project_focus(ui, routes).changed() {
            ui.data_mut(|data| data.insert_persisted(routes_id, show_routes));
            ui.ctx().request_repaint();
        }
    });
    input.strips.footer = footer.response.rect.height().ceil();
    if input.strips != previous {
        ui.data_mut(|data| data.insert_temp(height_id, input.strips));
        ui.ctx().request_repaint();
    }
    input
}

#[allow(clippy::too_many_arguments)]
fn strip(
    ui: &mut Ui,
    layout: StripLayout,
    track: &Track,
    routing: &Value,
    session: &ProjectSession,
    song: &Song,
    returns: &[Option<&Track>; 4],
    meter: Option<MixerLevel>,
    stamp: Stamp,
    values: track_faders::Values,
    group_links: &group_link::GroupLinks,
    group: folds::Group,
    playing: bool,
    selected: bool,
    stereo_pan: bool,
    shown: sections::Shown,
    input: &mut MixerInput,
) {
    let compact = layout == StripLayout::Compact;
    let has_track_control = matches!(track.kind, "Audio" | "MIDI" | "Group");
    let track_control = |ui: &mut Ui, size, input: &mut MixerInput| {
        group_links.arm_button_sized(
            ui,
            stamp,
            track.id,
            &format!("Arm {}", track.title),
            size,
            &mut input.commands,
        );
        if track.kind == "Group" {
            input.commands.extend(group_link::link_button_sized(
                ui,
                stamp,
                track.id,
                &track.title,
                routing["editLink"] == true,
                size,
            ));
        }
    };
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    let banked = crate::midi_monitor::marks::banked(ui.ctx(), track.id);
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let banked = false;
    let border = match (selected, banked) {
        (true, _) => color(SUBTLE),
        (false, true) => role_color("AccentEdge", color(AMBER)),
        (false, false) => color(LINE),
    };
    let frame = egui::Frame::new()
        .fill(color(if selected { SELECTED } else { PANEL }))
        .stroke(Stroke::new(1.0, border))
        .corner_radius(radius(RadiusStep::Group, 5))
        .inner_margin(if compact {
            egui::Margin::symmetric(4, 4)
        } else {
            egui::Margin::symmetric(9, 7)
        });
    let mut optional = 0.;
    let mut fold_hovered = false;
    let strip = frame.show(ui, |ui| {
        ui.vertical(|ui| {
            ui.set_width(layout.content_width());
            ui.spacing_mut().item_spacing.y = if compact { 1.0 } else { 2.0 };
            ui.spacing_mut().interact_size.y = if compact { 18.0 } else { 21.0 };
            if compact {
                ui.spacing_mut().button_padding = vec2(2.0, 2.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (dot, _) = ui.allocate_exact_size(vec2(5.0, 16.0), Sense::hover());
                ui.painter().rect_filled(
                    dot,
                    radius(RadiusStep::Fine, 1),
                    track_color(track.color),
                );
                let mut title_width = if compact { 53.0 } else { 80.0 };
                if track.kind == "Group" {
                    let start = ui.cursor().left_top();
                    title_width -= group.button(ui, track, input);
                    fold_hovered = ui.rect_contains_pointer(Rect::from_min_max(
                        start,
                        ui.cursor().left_bottom(),
                    ));
                }
                if group_links.linked(track.id) {
                    group_link::linked_mark(ui, &track.title);
                    title_width -= 18.0;
                }
                let title = ui
                    .add_sized(
                        [title_width, if compact { 18.0 } else { 22.0 }],
                        egui::Button::new(strong(&track.title, 12.0))
                            .frame(false)
                            .truncate(),
                    )
                    .on_hover_text(&track.title);
                title.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        title.enabled(),
                        format!("Mixer · {}", track.title),
                    )
                });
                if project_focus(ui, title).clicked() {
                    input.selection = Some(MixerSelection::Track(track.id));
                }
                if !compact && shown.sends {
                    sends(ui, track, routing, returns, stamp, input, [63.0, 22.0]);
                }
            });
            if compact {
                ui.horizontal(|ui| {
                    let group = track.kind == "Group";
                    ui.spacing_mut().item_spacing.x = if group { 2.0 } else { 3.0 };
                    let width = match (has_track_control, group) {
                        (true, true) => 22.0,
                        (true, false) => 37.0,
                        (false, _) => layout.content_width(),
                    };
                    if shown.sends {
                        sends(ui, track, routing, returns, stamp, input, [width, 18.0]);
                    }
                    if has_track_control {
                        track_control(ui, [if group { 18.0 } else { 22.0 }, 18.0], input);
                    }
                });
            }
            let section_top = ui.cursor().top();
            if shown.io {
                if track.kind == "MIDI" {
                    midi_source_picker(ui, track, routing, session, song, &mut input.commands);
                } else {
                    sections::io_row(ui, track, routing, song);
                }
            }
            if shown.sends && returns[..2].iter().any(Option::is_some) {
                sections::send_bars(ui, track, routing, returns, stamp, input);
            }
            optional += ui.cursor().top() - section_top;
            if !compact && !shown.devices {
                track_faders::slider(
                    ui,
                    layout,
                    track,
                    stamp,
                    track_faders::Target::Gain,
                    values.gain,
                    session,
                    input,
                );
            }
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 12.;
                ui.horizontal(|ui| {
                    ui.label(if compact {
                        secondary(loc("Pan"))
                    } else {
                        secondary(loc("Pan · L / R"))
                    });
                    if stereo_pan && track.kind == "Group" {
                        ui.label(secondary(loc("BAL")))
                            .on_hover_text(loc("Groups keep balance with unity gain at center."));
                    }
                });
            });
            track_faders::slider(
                ui,
                layout,
                track,
                stamp,
                track_faders::Target::Pan,
                values.pan,
                session,
                input,
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = if compact { 2.0 } else { 5.0 };
                let size = if compact { [19.0, 18.0] } else { [25.0, 21.0] };
                let mute = ui
                    .add_sized(
                        size,
                        state_button("M", track.mute, crate::theme::role("Mute")),
                    )
                    .on_hover_text(loc("Mute"));
                mute.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.mute,
                        format!("Mute {}", track.title),
                    )
                });
                crate::midi_monitor::marks::mute(ui, &mute, track.id, false);
                let mute = project_focus(ui, mute);
                target_menu(&mute, ControllerTarget::Mute(track.id));
                if mute.clicked() {
                    input.commands.push(Command::SetMute {
                        track: track.id,
                        value: !track.mute,
                    });
                }
                let solo = ui
                    .add_sized(
                        size,
                        state_button("S", track.solo, crate::theme::role("Solo")),
                    )
                    .on_hover_text(loc("Solo"));
                solo.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Checkbox,
                        true,
                        track.solo,
                        format!("Solo {}", track.title),
                    )
                });
                crate::midi_monitor::marks::mute(ui, &solo, track.id, true);
                let solo = project_focus(ui, solo);
                target_menu(&solo, ControllerTarget::Solo(track.id));
                if solo.clicked() {
                    input.commands.push(Command::SetSolo {
                        track: track.id,
                        value: !track.solo,
                    });
                }
                cue_key(
                    ui,
                    size,
                    track.id,
                    &track.title,
                    routing["cue"] == true,
                    &mut input.commands,
                );
                if !compact {
                    if has_track_control {
                        track_control(ui, [22.0, 21.0], input);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        gain_db(ui, values.gain);
                    });
                }
            });
            if shown.devices {
                let devices =
                    ui.scope(|ui| devices::show(ui, layout, track, routing, session, input));
                optional += devices.response.rect.height() + ui.spacing().item_spacing.y;
            }
            if compact {
                track_faders::compact_gain(
                    ui,
                    track,
                    stamp,
                    values.gain,
                    meter,
                    30. - shown.shorten,
                    playing,
                    session,
                    input,
                );
            } else {
                if shown.devices {
                    track_faders::slider(
                        ui,
                        layout,
                        track,
                        stamp,
                        track_faders::Target::Gain,
                        values.gain,
                        session,
                        input,
                    );
                }
                horizontal_meter(
                    ui,
                    (stamp.generation, levels::Bus::Track(track.id)),
                    &track.title,
                    meter,
                    playing,
                    14. - shown.shorten * 0.5,
                );
            }
        });
    });
    let rect = strip.response.rect;
    if !selected
        && ui.is_enabled()
        && ui.rect_contains_pointer(rect)
        && ui.input(|i| i.pointer.primary_pressed())
        && !fold_hovered
    {
        input.selection = Some(MixerSelection::Track(track.id));
    }
    let height = rect.height();
    input.strips.core = input.strips.core.max((height - optional).ceil());
    input.strips.full = input.strips.full.max(height.ceil());
    device_drop::drop_on(
        ui,
        strip.response.rect,
        session,
        device_drop::Target::track(track.id),
        None,
        None,
    );
}

fn gain_db(ui: &mut Ui, gain: f64) {
    let db = if gain <= 0.0 {
        "−∞ dB".to_owned()
    } else {
        format!("{:+.1} dB", 20.0 * gain.log10()).replace('-', "−")
    };
    ui.add(egui::Label::new(digits(&db, 10.0).color(color(MUTED))).truncate())
        .on_hover_text(db);
}

fn pan_law(ui: &mut Ui, mixer: &Value, input: &mut MixerInput) {
    let stereo = mixer["panLaw"].as_str() == Some("stereo");
    ui.label(secondary(loc("Pan law")));
    for (choice, label, hint) in [
        (true, "Stereo", "Pan moves the whole stereo image."),
        (false, "Balance", "Pan attenuates the opposite channel."),
    ] {
        let button = ui
            .selectable_label(stereo == choice, label)
            .on_hover_text(hint);
        button.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, stereo == choice, label)
        });
        if project_focus(ui, button).clicked() && stereo != choice {
            input.commands.push(Command::SetPanLaw { stereo: choice });
        }
    }
    if !stereo && mixer["panLawLegacy"].as_bool() == Some(true) {
        ui.label(secondary(loc("Older project"))).on_hover_text(loc(
            "This project was saved before stereo pan was available.",
        ));
    }
}

fn horizontal_meter(
    ui: &mut Ui,
    identity: (u64, levels::Bus),
    title: &str,
    reading: Option<MixerLevel>,
    playing: bool,
    height: f32,
) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let rails = std::array::from_fn(|index| {
        let y = area.top() + 1.0 + index as f32 * height * 0.5;
        if height >= 13. {
            ui.painter().text(
                pos2(area.left(), y + height * 0.25 - 1.),
                Align2::LEFT_CENTER,
                ["L", "R"][index],
                numeric(8.0),
                color(MUTED),
            );
        }
        Rect::from_min_max(
            pos2(area.left() + 10.0, y),
            pos2(area.right(), y + height * 0.5 - 2.),
        )
    });
    levels::meter(ui, area, rails, identity, title, reading, playing);
}

fn sends(
    ui: &mut Ui,
    track: &Track,
    routing: &Value,
    returns: &[Option<&Track>; 4],
    stamp: Stamp,
    input: &mut MixerInput,
    size: [f32; 2],
) {
    let has_return = returns.iter().flatten().any(|target| target.id != track.id);
    let gain = |bus| routing["sends"][bus].as_f64().unwrap_or(0.0);
    let count = returns
        .iter()
        .enumerate()
        .filter(|(bus, target)| {
            target.is_some_and(|target| target.id != track.id) && gain(*bus) != 0.0
        })
        .count();
    let caption = if count == 0 {
        "Sends".to_owned()
    } else {
        format!("Sends {count}")
    };
    let response = ui
        .add_enabled_ui(has_return, |ui| {
            ui.add_sized(size, egui::Button::new(secondary(caption)).truncate())
        })
        .inner
        .on_hover_text(format!("{} return send levels", track.title))
        .on_disabled_hover_text(loc("Add another Return track to route sends."));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            has_return,
            format!("Sends for {}", track.title),
        )
    });
    let response = project_focus(ui, response);
    let actions_key = response.id.with("send-actions");
    let active = ui
        .data_mut(|data| data.remove_temp::<Option<(u64, Id)>>(actions_key))
        .flatten()
        .filter(|(generation, _)| *generation == stamp.generation && !response.clicked())
        .map(|(_, field)| field);
    // Keep the actions in the Sends popup because egui has one memory-backed popup.
    let popup = egui::Popup::menu(&response)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            let mut next_active = None;
            for (bus, target) in returns.iter().enumerate() {
                let Some(target) = target.filter(|target| target.id != track.id) else {
                    continue;
                };
                ui.push_id(target.id, |ui| {
                    let (changed, field) = ui
                        .horizontal(|ui| {
                            ui.label(secondary(&target.title));
                            let original = gain(bus);
                            let (changed, field, _) = mixer_number(
                                ui,
                                original,
                                0.0..=2.0,
                                numeric::Scale::Send,
                                &format!("{} to {} send gain", track.title, target.title),
                                stamp,
                            );
                            #[cfg(any(
                                target_os = "macos",
                                target_os = "linux",
                                target_os = "windows"
                            ))]
                            crate::midi_monitor::marks::send(ui, &field, track.id, bus);
                            let mut tap = routing["sendPre"][bus].as_bool().unwrap_or(false);
                            if ui
                                .checkbox(&mut tap, crate::settings::loc("Pre-fader"))
                                .changed()
                            {
                                input.commands.push(Command::SetSendPre {
                                    track: track.id,
                                    bus: bus as u8,
                                    value: tap,
                                });
                            }
                            (changed, field)
                        })
                        .inner;
                    let mut changed = changed;
                    let open_actions = field.secondary_clicked();
                    if open_actions || active == Some(field.id) {
                        let actions = ui.horizontal(|ui| {
                            if ui.button(loc("Type value…")).clicked() {
                                field.request_focus();
                                return true;
                            }
                            if ui.button(loc("Reset to default")).clicked() {
                                changed = (gain(bus) != 0.0).then_some(0.0);
                                return true;
                            }
                            false
                        });
                        if !actions.inner && (open_actions || !actions.response.clicked_elsewhere())
                        {
                            next_active = Some(field.id);
                        }
                    }
                    if let Some(value) = changed {
                        input.commands.push(Command::SetSend {
                            track: track.id,
                            bus: bus as u8,
                            value,
                        });
                    }
                });
            }
            next_active
        });
    if let Some(popup) = popup
        && !popup.response.should_close()
        && let Some(field) = popup.inner
    {
        ui.data_mut(|data| data.insert_temp(actions_key, Some((stamp.generation, field))));
    }
}

fn slider_widget(
    ui: &mut Ui,
    layout: StripLayout,
    value: &mut f64,
    range: RangeInclusive<f64>,
    scale: numeric::Scale,
    name: &str,
    stamp: Stamp,
) -> (egui::Response, egui::Response) {
    ui.horizontal(|ui| {
        if layout == StripLayout::Compact {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().slider_width = if matches!(scale, numeric::Scale::Gain) {
                16.0
            } else {
                24.0
            };
            ui.spacing_mut().interact_size.x = 36.0;
            ui.spacing_mut().button_padding.x = 2.0;
            number_fields(ui.style_mut(), 11.0);
        } else {
            ui.spacing_mut().slider_width = (ui.available_width() - 50.0).clamp(24.0, 86.0);
        }
        ui.spacing_mut().slider_rail_height = 3.0;
        let before = *value;
        let slider = egui::Slider::new(value, range.clone())
            .clamping(egui::SliderClamping::Edits)
            .trailing_fill(true)
            .fixed_decimals(2)
            .show_value(false);
        let slider = ui.add(if layout == StripLayout::Compact {
            slider.step_by(0.01)
        } else {
            slider
        });
        // Wait for movement before previewing, so the first click of a reset stays silent.
        let slider = ui
            .interact(slider.rect, slider.id, Sense::click_and_drag())
            .union(slider);
        if ui.input(|input| input.modifiers.alt) && slider.interact_pointer_pos().is_some() {
            *value = before;
        }
        let field = numeric::field(ui, value, range, scale, &format!("{name} value"), stamp);
        slider.widget_info(|| egui::WidgetInfo::slider(true, *value, name));
        (slider, field)
    })
    .inner
}

pub fn number(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
) -> Option<f64> {
    number_response(ui, original, range, speed, decimals, name).0
}

pub(crate) fn number_response(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
) -> (Option<f64>, egui::Response) {
    let (commit, response, _) =
        number_response_with_touch(ui, original, range, speed, decimals, name);
    (commit, response)
}

pub(crate) fn number_response_with_touch(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    number_response_with_unit(ui, original, range, speed, decimals, name, None)
}

pub(crate) fn number_response_with_unit(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
    unit: Option<&str>,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    let reading = unit.map(Reading::Unit);
    number_response_as(ui, original, range, speed, decimals, name, reading)
}

/// A number that is written and typed on a scale of its own, such as a linear gain in dB.
pub(crate) fn scaled_response_with_touch(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    scale: Scale,
    name: &str,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    let reading = Some(Reading::Scale(scale));
    let (speed, decimals) = scale.step();
    number_response_as(ui, original, range, speed, decimals, name, reading)
}

#[derive(Clone, Copy)]
enum Reading<'a> {
    Unit(&'a str),
    Scale(Scale),
}

fn number_response_as(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    speed: f64,
    decimals: usize,
    name: &str,
    reading: Option<Reading<'_>>,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    ui.push_id(name, |ui| {
        let key = ui.id().with("number-value");
        let mut value = ui
            .data(|data| data.get_temp::<f64>(key))
            .unwrap_or(original);
        let id = ui.next_auto_id();
        let entering = reading.is_some()
            || ui.memory(|memory| memory.has_focus(id) || memory.had_focus_last_frame(id));
        let entry = entering.then(|| match reading {
            Some(Reading::Scale(scale)) => scale.format(value),
            _ => ui
                .style()
                .number_formatter
                .format(value, decimals..=decimals),
        });
        let mut field = egui::DragValue::new(&mut value)
            .range(range.clone())
            .clamp_existing_to_range(false)
            .speed(speed)
            .fixed_decimals(decimals)
            .update_while_editing(false);
        if let Some(Reading::Scale(scale)) = reading {
            field = field.custom_formatter(move |value, _| scale.format(value));
        }
        if let Some(initial) = entry.as_ref() {
            // DragValue parses its rounded label on blur, even when Tab was the only input.
            let typed = numeric::typed_text(ui, id);
            let formatter = ui.style().number_formatter.clone();
            // A field can read "off" or "−∞" at an end of its range. Typing that word sets the end.
            let top = *range.end();
            let named_end = move |text: &str| {
                [*range.start(), *range.end()].into_iter().find(|&end| {
                    formatter
                        .format(end, decimals..=decimals)
                        .eq_ignore_ascii_case(text.trim())
                })
            };
            field = field.custom_parser(move |text| {
                if !typed && text == initial {
                    return None;
                }
                match reading {
                    Some(Reading::Unit(unit)) => {
                        numeric::parse_parameter_quantity(text, unit).or_else(|| named_end(text))
                    }
                    Some(Reading::Scale(scale)) => scale.parse(text, top),
                    None => text
                        .replace(char::is_whitespace, "")
                        .replace('−', "-")
                        .parse::<f64>()
                        .ok()
                        .filter(|value| value.is_finite()),
                }
            });
        }
        let response = ui.add(field).on_hover_text(format!("Edit {name}"));
        crate::control_automation::typed_in(ui, response.id, response.id);
        // A menu can give the field focus after DragValue has already drawn.
        if let Some(initial) = entry {
            let id = response.id;
            let selected = id.with("unit-entry-selected");
            let starting = ui.data(|data| data.get_temp::<bool>(selected)).is_none();
            if response.has_focus() {
                if starting && numeric::select_all(ui, id, &initial) {
                    ui.data_mut(|data| data.insert_temp(selected, true));
                }
            } else {
                ui.data_mut(|data| data.remove::<bool>(selected));
            }
        }
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::drag_value(true, value);
            info.label = Some(name.into());
            info
        });
        let touch = pointer_touch(ui, &response, value, original);
        (
            finish_gesture(ui, key, original, value, &response),
            response,
            touch,
        )
    })
    .inner
}

/// Draws the sends of a device row. Tab goes round their amounts alone.
pub(crate) fn send_amounts<R>(ui: &mut Ui, stamp: Stamp, add: impl FnOnce(&mut Ui) -> R) -> R {
    numeric::apart(ui, stamp, add)
}

/// The amount of a send as the mixer types and shows it.
pub(crate) fn send_amount(
    ui: &mut Ui,
    value: f64,
    name: &str,
    stamp: Stamp,
) -> (Option<f64>, egui::Response) {
    let scale = numeric::Scale::Send;
    let (edit, field, _) = mixer_number(ui, value, 0.0..=2.0, scale, name, stamp);
    (edit, field)
}

fn mixer_number(
    ui: &mut Ui,
    original: f64,
    range: RangeInclusive<f64>,
    scale: numeric::Scale,
    name: &str,
    stamp: Stamp,
) -> (Option<f64>, egui::Response, Option<(f64, bool)>) {
    ui.push_id(name, |ui| {
        let key = ui.id().with("mixer-number-gesture");
        let preview = track_faders::take_preview(ui, key, stamp);
        let mut value = preview.map_or(original, |drag| drag.value);
        let start = preview.map_or(original, |drag| drag.start);
        let response = numeric::field(ui, &mut value, range, scale, name, stamp);
        let touch = pointer_touch(ui, &response, value, start);
        let commit = track_faders::edited(
            ui, key, stamp, start, preview, &response, value, false, false,
        );
        (commit, response, touch)
    })
    .inner
}

pub(crate) fn pointer_touch(
    ui: &Ui,
    response: &egui::Response,
    value: f64,
    original: f64,
) -> Option<(f64, bool)> {
    if !response.enabled() || !value.is_finite() {
        return None;
    }
    let key = response.id.with("automation-touch-active");
    if response.drag_stopped() {
        ui.data_mut(|data| data.remove::<bool>(key));
        return (response.drag_stopped_by(egui::PointerButton::Primary)
            && ui.input(|input| input.pointer.primary_released()))
        .then_some((value, true));
    }
    if !response.dragged_by(egui::PointerButton::Primary) {
        return None;
    }
    let active = ui.data_mut(|data| {
        let was_active = !response.drag_started() && data.get_temp::<bool>(key).unwrap_or(false);
        let active = was_active || value != original;
        data.insert_temp(key, active);
        active
    });
    active.then_some((value, false))
}

pub(crate) fn finish_gesture(
    ui: &Ui,
    key: Id,
    original: f64,
    value: f64,
    response: &egui::Response,
) -> Option<f64> {
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(key, value));
        return None;
    }
    ui.data_mut(|data| data.remove::<f64>(key));
    ((response.changed() || response.drag_stopped()) && value != original && value.is_finite())
        .then_some(value)
}

const MASTER_PAN_PREVIEW: &str = "master-pan-preview";

pub(crate) fn take_master_pan_preview(ctx: &egui::Context, stamp: Stamp) -> Option<f32> {
    ctx.data_mut(|data| {
        let key = Id::new(MASTER_PAN_PREVIEW);
        let preview = data.get_temp::<(Stamp, f32)>(key);
        data.remove::<(Stamp, f32)>(key);
        preview
            .filter(|(owner, _)| *owner == stamp)
            .map(|(_, pan)| pan)
    })
}

#[derive(Clone, Copy)]
struct MasterPanDrag {
    stamp: Stamp,
    from: f64,
    pan: f64,
}

fn master_pan(ui: &mut Ui, layout: StripLayout, session: &ProjectSession, pan: f64) -> Option<f64> {
    use crate::control_automation::Control;
    use ndms_session::{AutomationLaneKey, AutomationTarget};

    let stamp = session.stamp();
    let key = ui.label(secondary("Pan")).id.with("master-pan-drag");
    let mut previous = ui.data_mut(|data| {
        let drag = data.get_temp::<MasterPanDrag>(key);
        data.remove::<MasterPanDrag>(key);
        drag.filter(|drag| drag.stamp == stamp)
    });
    let mut value = previous.map_or(pan, |drag| drag.pan);
    let (rail, field) = slider_widget(
        ui,
        layout,
        &mut value,
        -1.0..=1.0,
        numeric::Scale::Pan,
        "Master pan, left to right",
        stamp,
    );
    for response in [&rail, &field] {
        Control {
            session,
            track: None,
            key: AutomationLaneKey(1, -1, -1),
            target: AutomationTarget::MasterPan,
            reset: Command::SetMasterPan { pan: 0.0 },
        }
        .show_with_entry(ui, response, field.id);
    }
    let opening = numeric::open_on_alt(ui, &rail, &field);
    let reset = !opening && numeric::double_click_reset(ui, &rail, stamp);
    let rail_click = numeric::rail_clicked(ui, &rail);
    let pending_press = rail.is_pointer_button_down_on() && !rail.dragged();
    if track_faders::pressed(ui, &rail) {
        previous = Some(MasterPanDrag {
            stamp,
            from: pan,
            pan,
        });
    }
    if let Some(drag) = previous.filter(|drag| drag.pan == drag.from)
        && track_faders::resting(ui, &rail)
    {
        value = drag.from;
    }
    let response = project_focus(ui, rail.union(field));
    if ui.input(|input| {
        !input.focused
            || input.key_pressed(egui::Key::Escape)
            || input.pointer.button_down(egui::PointerButton::Secondary)
            || input.pointer.secondary_clicked()
    }) {
        return None;
    }
    if reset {
        return (pan != 0.0).then_some(0.0);
    }
    if opening || (rail_click || pending_press) && previous.is_none() {
        return None;
    }
    let held = response.dragged() || pending_press;
    let released = response.drag_stopped() || rail_click;
    if previous.is_some() && (held || released) {
        let command = Command::SetMasterPan { pan: value };
        crate::record::parameters::touch(ui.ctx(), stamp, command, released);
    }
    let automated = || track_faders::automated(session, None, AutomationLaneKey(1, -1, -1));
    if held {
        let drag = previous.or_else(|| {
            response.drag_started().then_some(MasterPanDrag {
                stamp,
                from: pan,
                pan,
            })
        })?;
        ui.data_mut(|data| {
            data.insert_temp(key, MasterPanDrag { pan: value, ..drag });
            if response.dragged() || automated() {
                data.insert_temp(Id::new(MASTER_PAN_PREVIEW), (stamp, value as f32));
            }
        });
        return None;
    }
    if released {
        return previous
            .filter(|drag| drag.from != value || automated())
            .filter(|_| ui.input(|input| input.pointer.primary_released()))
            .map(|drag| {
                let command = Command::SetMasterPan { pan: drag.from };
                crate::record::parameters::caught(ui.ctx(), stamp, command);
                value
            });
    }
    (response.changed() && value != pan && value.is_finite()).then_some(value)
}

#[allow(clippy::too_many_arguments)]
fn master(
    ui: &mut Ui,
    layout: StripLayout,
    session: &ProjectSession,
    [pan, volume]: [f64; 2],
    output: Option<crate::playback::MainOutput>,
    reading: Option<MixerLevel>,
    playing: bool,
    input: &mut MixerInput,
) {
    use crate::control_automation::Control;
    use ndms_session::{AutomationLaneKey, AutomationTarget};

    let stamp = session.stamp();
    let mut optional = 0.;
    let strip = ui.vertical(|ui| {
        let (width, meter_left, rail_width, rail_stride) = match layout {
            StripLayout::Full => (98.0, 20.0, 15.0, 20.0),
            StripLayout::Compact => (72.0, 8.0, 13.0, 17.0),
        };
        ui.set_width(width);
        ui.label(strong(loc("Master"), 13.0));
        let top = ui.cursor().top();
        if let Some(output) = output {
            sections::output_row(ui, output);
        }
        optional = ui.cursor().top() - top;
        if let Some(pan) = master_pan(ui, layout, session, pan) {
            input.commands.push(Command::SetMasterPan { pan });
        }
        ui.horizontal(|ui| {
            ui.label(secondary(loc("Gain")));
            let (changed, response, touch) = mixer_number(
                ui,
                volume,
                0.0..=ndms_engine::MAX_MASTER_VOLUME,
                numeric::Scale::Gain,
                "Master gain",
                stamp,
            );
            if let Some((volume, released)) = touch {
                write_master_volume(ui, stamp, volume, released);
            }
            Control {
                session,
                track: None,
                key: AutomationLaneKey(0, -1, -1),
                target: AutomationTarget::MasterVolume,
                reset: Command::SetMasterVolume { volume: 1.0 },
            }
            .show_with_entry(ui, &response, response.id);
            if let Some(volume) = changed {
                input.commands.push(Command::SetMasterVolume { volume });
            }
        });
        let (rect, _) = ui.allocate_exact_size(vec2(width - 4.0, 70.0), Sense::hover());
        let meter = Rect::from_min_size(
            rect.left_top() + vec2(meter_left, 3.0),
            vec2(rail_stride + rail_width + 3.0, rect.height() - 8.0),
        );
        let rails = std::array::from_fn(|i| {
            let x = meter.left() + i as f32 * rail_stride;
            Rect::from_min_size(pos2(x, meter.top()), vec2(rail_width, meter.height()))
        });
        levels::meter(
            ui,
            meter,
            rails,
            (stamp.generation, levels::Bus::Master),
            "Master",
            reading,
            playing,
        );
        let painter = ui.painter();
        for (rail, letter) in rails.into_iter().zip(["L", "R"]) {
            painter.text(
                pos2(rail.center().x, rail.bottom() + 1.0),
                Align2::CENTER_TOP,
                letter,
                numeric(8.0),
                color(MUTED),
            );
        }
        for ordinate in [6, 0, -12, -24, -48, -60] {
            let y = meter.bottom() - levels::db_fraction(ordinate as f32) * meter.height();
            // The label for +6 would cover 0 at this height, so only its tick shows.
            if ordinate != 6 {
                painter.text(
                    pos2(meter.right() + 3.0, y),
                    Align2::LEFT_CENTER,
                    ordinate.to_string().replace('-', "−"),
                    numeric(9.0),
                    color(MUTED),
                );
            }
            painter.line_segment(
                [pos2(meter.left() - 5.0, y), pos2(meter.left() - 1.0, y)],
                Stroke::new(1.0, color(SUBTLE)),
            );
        }
        let state = if playing {
            "Peak / RMS / TP"
        } else {
            "Stopped"
        };
        ui.label(
            RichText::new(state)
                .size(10.0)
                .color(color(if playing { GREEN } else { MUTED })),
        );
    });
    let height = strip.response.rect.height();
    input.strips.core = input.strips.core.max((height - optional).ceil());
    input.strips.full = input.strips.full.max(height.ceil());
    device_drop::drop_on(
        ui,
        strip.response.rect,
        session,
        device_drop::Target::Master,
        None,
        None,
    );
}

#[cfg(test)]
mod tests {
    use eframe::egui::accesskit::{self, Action, ActionData};
    use ndms_project::ProjectDocument;
    use ndms_transport::{MeterMap, TempoMap};
    use serde_json::json;

    use super::*;

    mod fold_device_tests;
    mod group_link_tests;
    mod numeric_tests;
    mod parity_tests;
    mod routing_tests;
    mod state_colour_tests;
    mod takeover_tests;

    #[test]
    fn automatic_device_rows_appear_at_the_strip_height_boundary_in_each_layout() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":0,"name":"Source"}]
            }))
            .unwrap();
        let session = ProjectSession::new(doc);
        let song = Song::read(&session, &crate::song::Assets::empty(false));
        for (layout, boundary) in [(StripLayout::Full, 289.), (StripLayout::Compact, 195.)] {
            let ctx = egui::Context::default();
            install_offscreen(&ctx, false);
            ctx.enable_accesskit();
            ctx.data_mut(|data| data.insert_persisted(Id::new("mixer-strip-layout"), layout));
            for height in [boundary - 1., boundary, boundary + 1., boundary - 1.] {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(800., height),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                show(ui, &song, &session, None, (&[], None), false);
                            });
                    },
                );
                let has_add = output
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some("Add device to Source"));
                assert_eq!(
                    has_add,
                    height >= boundary,
                    "height {height}, threshold {boundary}"
                );
            }
        }
    }

    #[test]
    fn send_and_cue_controls_edit_shared_routing_at_both_window_sizes() {
        for (size, compact) in [vec2(940.0, 620.0), vec2(1600.0, 900.0)]
            .into_iter()
            .flat_map(|size| [(size, false), (size, true)])
        {
            let project = ProjectDocument::new();
            let mut manifest = project.manifest().clone();
            manifest["tracks"] = json!([
                {"name":"Bass", "type":1, "sends":[0.25,0,0,0]},
                {"name":"Room", "type":2, "returnIndex":0}
            ]);
            let mut session = ProjectSession::new(project.with_manifest(manifest).unwrap());
            let track = session.track_id(0).unwrap();
            let song = Song {
                tracks: ["Bass", "Room"]
                    .into_iter()
                    .enumerate()
                    .map(|(index, title)| Track {
                        id: session.track_id(index).unwrap(),
                        number: index + 1,
                        color: 0,
                        kind: if index == 0 { "MIDI" } else { "Return" },
                        title: title.into(),
                        volume: 1.0,
                        pan: 0.0,
                        mute: false,
                        solo: false,
                        clips: vec![],
                    })
                    .collect(),
                tempo: TempoMap::constant(120.0).unwrap(),
                meter: MeterMap::default(),
                bars: MeterMap::default(),
                base_bpm: 120.0,
                automated_tempo: false,
                end_beat: 0.0,
                warnings: vec![],
            };
            let ctx = egui::Context::default();
            install(&ctx);
            ctx.enable_accesskit();
            let frame = |session: &ProjectSession, events| {
                let mut input = MixerInput::default();
                let output = &ctx
                    .run(
                        egui::RawInput {
                            events,
                            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                input = show(ui, &song, session, Some(track), (&[], None), false);
                            });
                        },
                    )
                    .platform_output;
                (input, output.accesskit_update.clone().unwrap())
            };

            let (_, mut tree) = frame(&session, vec![]);
            if compact {
                let (toggle, _) = node(&tree, "Compact");
                frame(&session, vec![action(toggle, Action::Click, None)]);
                (_, tree) = frame(&session, vec![]);
            }
            let (sends, send_button) = node(&tree, "Sends for Bass");
            let (_, pan) = node(&tree, "Bass pan, left to right");
            let (cue, cue_button) = node(&tree, "Cue Bass");
            let sends_bounds = send_button.bounds().unwrap();
            let pan_bounds = pan.bounds().unwrap();
            let cue_bounds = cue_button.bounds().unwrap();
            assert!(sends_bounds.y1 < pan_bounds.y0 && pan_bounds.y1 < cue_bounds.y0);
            assert!(
                cue_bounds.x1 < f64::from(size.x) && cue_bounds.y1 < 163.0,
                "{cue_bounds:?} is outside the mixer after the central panel's 8 px margin"
            );

            let (input, _) = frame(&session, vec![action(cue, Action::Click, None)]);
            assert_eq!(input.commands, [Command::SetCue { track, value: true }]);
            session.apply(session.stamp(), &input.commands).unwrap();
            let (_, menu) = frame(&session, vec![action(sends, Action::Click, None)]);
            let (send_gain, _) = node(&menu, "Bass to Room send gain");
            let (input, tree) = frame(
                &session,
                vec![action(
                    send_gain,
                    Action::SetValue,
                    Some(ActionData::NumericValue(0.5)),
                )],
            );
            assert_eq!(
                input.commands,
                [Command::SetSend {
                    track,
                    bus: 0,
                    value: 0.5
                }]
            );
            assert_eq!(
                node(&tree, "Cue Bass").1.toggled(),
                Some(accesskit::Toggled::True)
            );
            session.apply(session.stamp(), &input.commands).unwrap();
            assert_eq!(session.document().manifest()["tracks"][0]["sends"][0], 0.5);
        }
    }

    #[test]
    fn strip_and_master_meters_report_stereo_levels_and_reset_their_own_holds() {
        let project = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion": 39,
                "tracks": [{"type": 0, "name": "Bass"}]
            }))
            .unwrap();
        let session = ProjectSession::new(project);
        let song = Song::read(&session, &crate::song::Assets::empty(false));
        let ctx = egui::Context::default();
        install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let loud = MixerLevel {
            peak: [0.5, 0.25],
            rms: [0.25, 0.125],
            true_peak: [0.625, 0.3],
        };
        let quiet = MixerLevel {
            peak: [0.125, 0.0625],
            rms: [0.0625, 0.03125],
            true_peak: [0.125, 0.0625],
        };
        let frame = |reading, playing, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 300.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let input = show(ui, &song, &session, None, (&[reading], reading), playing);
                        assert!(input.commands.is_empty());
                    });
                },
            )
        };
        let bass = "Reset Bass meter peak hold";
        let master = "Reset Master meter peak hold";
        let first = frame(Some(loud), true, vec![]);
        assert_eq!(
            control(&first, bass).1.value(),
            Some(
                "Peak L -6.0 / R -12.0 dBFS\nRMS L -12.0 / R -18.1 dBFS\nTrue peak L -4.1 / R -10.5 dBTP\nHold L -6.0 / R -12.0 dBFS"
            )
        );
        assert_eq!(
            control(&first, master).1.value(),
            control(&first, bass).1.value()
        );
        let quieter = frame(Some(quiet), true, vec![]);
        let (id, node) = control(&quieter, bass);
        assert!(
            node.value()
                .unwrap()
                .ends_with("Hold L -6.0 / R -12.0 dBFS")
        );
        let reset = frame(Some(quiet), true, vec![action(id, Action::Click, None)]);
        assert!(
            control(&reset, bass)
                .1
                .value()
                .unwrap()
                .ends_with("Hold L -18.1 / R -24.1 dBFS")
        );
        assert!(
            control(&reset, master)
                .1
                .value()
                .unwrap()
                .ends_with("Hold L -6.0 / R -12.0 dBFS")
        );
        let stopped = frame(None, false, vec![]);
        assert_eq!(
            control(&stopped, master).1.value(),
            Some("Waiting for audio\nHold L −∞ / R −∞ dBFS")
        );
    }

    struct Dock {
        ctx: egui::Context,
        app: crate::Desktop,
        screen: Rect,
    }

    impl Dock {
        fn new(document: ProjectDocument, size: egui::Vec2) -> Self {
            let ctx = egui::Context::default();
            install_offscreen(&ctx, false);
            ctx.enable_accesskit();
            let mut app = crate::Desktop::empty(None, vec![]);
            app.workspace = Some(crate::Workspace::new(document, &ctx, false));
            Self {
                ctx,
                app,
                screen: Rect::from_min_size(egui::Pos2::ZERO, size),
            }
        }

        fn session(&self) -> &ProjectSession {
            &self.app.workspace.as_ref().unwrap().session
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.frame_with_modifiers(events, egui::Modifiers::NONE)
        }

        fn frame_with_modifiers(
            &mut self,
            events: Vec<egui::Event>,
            modifiers: egui::Modifiers,
        ) -> egui::FullOutput {
            let mut actions = Vec::new();
            let output = self.ctx.run(
                egui::RawInput {
                    events,
                    modifiers,
                    screen_rect: Some(self.screen),
                    ..Default::default()
                },
                |ctx| {
                    actions.clear();
                    self.app.shortcuts(ctx, &mut actions);
                    self.app.draw(ctx, &mut actions);
                    self.app.record_parameter_drags(ctx);
                },
            );
            for action in actions {
                assert!(matches!(
                    action,
                    crate::Action::PanelCommands(..)
                        | crate::Action::SelectTrack(_)
                        | crate::Action::ShowSelectionDetail(_)
                        | crate::Action::SelectMixerMaster(_)
                        | crate::Action::OpenMixerDevices(..)
                        | crate::Action::ReenableAutomation
                        | crate::Action::ControlAutomation(..)
                        | crate::Action::Seek(_)
                        | crate::Action::Undo
                        | crate::Action::Redo
                ));
                self.app.dispatch(action, &self.ctx);
            }
            self.app.finish_parameter_pointer(&self.ctx);
            self.app.follow_arm_selection(&self.ctx);
            output
        }
    }

    fn control<'a>(
        output: &'a egui::FullOutput,
        name: &str,
    ) -> (accesskit::NodeId, &'a accesskit::Node) {
        node(
            output.platform_output.accesskit_update.as_ref().unwrap(),
            name,
        )
    }

    fn click(output: &egui::FullOutput, name: &str) -> egui::Event {
        action(control(output, name).0, Action::Click, None)
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn track_card(output: &egui::FullOutput) -> Rect {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(card)
                    if card.fill == color(SELECTED)
                        && card.corner_radius.nw == 5
                        && shape.clip_rect.contains_rect(card.rect) =>
                {
                    Some(card.rect)
                }
                _ => None,
            })
            .expect("the selected mixer strip is visible")
    }

    #[test]
    fn compact_drop_in_preserves_controls_track_identity_and_undo() {
        for size in [vec2(940.0, 620.0), vec2(1600.0, 900.0)] {
            let project = ProjectDocument::new();
            let mut manifest = project.manifest().clone();
            manifest["tracks"] = json!([
                {"type": 1, "name": "Lead"},
                {"type": 1, "name": "Second"},
                {"type": 2, "name": "Room", "returnIndex": 0}
            ]);
            let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), size);
            let stamp = dock.session().stamp();
            let frame = dock.frame(vec![]);
            let selected = dock.frame(vec![click(&frame, "Mixer · Second")]);
            let full = track_card(&selected);
            assert!((full.width() - 178.0).abs() <= 0.5, "{full:?}");

            let focused = dock.frame(vec![action(
                control(&selected, "Compact").0,
                Action::Focus,
                None,
            )]);
            assert_eq!(
                focused.platform_output.accesskit_update.unwrap().focus,
                control(&selected, "Compact").0
            );
            dock.frame(vec![key(egui::Key::Space)]);
            let compact = dock.frame(vec![]);
            assert_eq!(dock.session().stamp(), stamp);
            assert_eq!(
                control(&compact, "Compact").1.toggled(),
                Some(accesskit::Toggled::True)
            );
            let card = track_card(&compact);
            assert!((card.width() - 72.0).abs() <= 0.5, "{card:?}");
            for label in [
                "Mixer · Second",
                "Sends for Second",
                "Second gain, linear multiplier",
                "Second gain, linear multiplier value",
                "Second pan, left to right",
                "Second pan, left to right value",
                "Mute Second",
                "Solo Second",
                "Cue Second",
            ] {
                let bounds = control(&compact, label).1.bounds().unwrap();
                assert!(
                    bounds.x0 >= f64::from(card.left())
                        && bounds.x1 <= f64::from(card.right())
                        && bounds.y0 >= f64::from(card.top())
                        && bounds.y1 <= f64::from(card.bottom()),
                    "{label} is clipped: {bounds:?} outside {card:?}"
                );
            }

            let gain = control(&compact, "Second gain, linear multiplier value").0;
            dock.frame(vec![action(
                gain,
                Action::SetValue,
                Some(ActionData::NumericValue(0.5)),
            )]);
            assert_eq!(
                dock.session().document().manifest()["tracks"][1]["volume"],
                0.5
            );
            assert!(dock.session().document().manifest()["tracks"][0]["volume"].is_null());

            let compact = dock.frame(vec![]);
            let slider = control(&compact, "Second gain, linear multiplier").0;
            dock.frame(vec![action(slider, Action::Focus, None)]);
            let keyboard_edit = dock.frame(vec![key(egui::Key::ArrowRight)]);
            assert_eq!(
                dock.session().document().manifest()["tracks"][1]["volume"],
                0.51
            );
            let undo = dock.frame(vec![click(&keyboard_edit, "Undo")]);
            assert_eq!(
                dock.session().document().manifest()["tracks"][1]["volume"],
                0.5
            );

            let undo = dock.frame(vec![click(&undo, "Undo")]);
            assert!(dock.session().document().manifest()["tracks"][1]["volume"].is_null());
            assert_eq!(
                dock.app.workspace.as_ref().unwrap().selected_track(),
                dock.session().track_id(1)
            );
            dock.frame(vec![click(&undo, "Compact")]);
            let restored = dock.frame(vec![]);
            assert_eq!(track_card(&restored).width(), full.width());
            assert_eq!(
                control(&restored, "Second gain, linear multiplier value")
                    .1
                    .numeric_value(),
                Some(1.0)
            );
        }
    }

    #[test]
    fn f1022_mixer_master_pan_records_until_mouse_release_and_undoes_once() {
        use crate::Action;
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["master"]["automation"] = json!([
            {"target":1,"points":[
                {"beat":0,"value":0,"curve":0.5},
                {"beat":3,"value":0.2},
                {"beat":8,"value":0.4}
            ]}
        ]);
        let mut dock = Dock::new(
            doc.with_manifest(manifest.clone()).unwrap(),
            vec2(940.0, 620.0),
        );
        let initial = dock.frame(vec![]);
        let bounds = control(&initial, "Master pan, left to right")
            .1
            .bounds()
            .unwrap();
        let y = ((bounds.y0 + bounds.y1) * 0.5) as f32;
        let left = pos2(bounds.x0 as f32 + 2.0, y);
        let right = pos2(bounds.x1 as f32 - 2.0, y);
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        dock.app.dispatch(Action::ToggleTempoRecording, &dock.ctx);
        dock.app.playback.playing = true;
        dock.app.playback.beat = 2.0;
        dock.frame(vec![egui::Event::PointerMoved(left), pointer(left, true)]);
        dock.frame(vec![egui::Event::PointerMoved(right)]);
        dock.frame(vec![key(egui::Key::Escape)]);
        dock.frame(vec![pointer(right, false)]);
        assert_eq!(dock.session().document().manifest(), &manifest);
        assert!(!dock.session().can_undo());

        dock.frame(vec![egui::Event::PointerMoved(right), pointer(right, true)]);
        dock.frame(vec![egui::Event::PointerMoved(left)]);
        dock.app.playback.beat = 2.5;
        dock.frame(vec![egui::Event::PointerMoved(left.lerp(right, 0.5))]);
        dock.app.playback.beat = 3.0;
        dock.frame(vec![egui::Event::PointerMoved(left)]);
        assert_eq!(dock.session().document().manifest(), &manifest);
        dock.app.playback.beat = 4.0;
        dock.frame(vec![pointer(left, false)]);
        dock.app.playback.beat = 6.0;
        dock.frame(vec![]);
        let saved = dock.session().document().manifest();
        let points = saved["master"]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(
            points
                .iter()
                .map(|point| point["beat"].as_f64().unwrap())
                .collect::<Vec<_>>(),
            [0.0, 2.0, 2.0, 2.5, 3.0, 4.0, 8.0]
        );
        assert!(points[2]["value"].as_f64().unwrap() < -0.5);
        assert_eq!(points[3]["value"], 0.0);
        assert_eq!(points[4]["value"], points[2]["value"]);
        assert_eq!(points[5]["value"], points[4]["value"]);
        assert_eq!(points[6], manifest["master"]["automation"][0]["points"][2]);
        assert_eq!(saved["master"]["pan"], points[5]["value"]);
        dock.app.dispatch(Action::Undo, &dock.ctx);
        assert_eq!(dock.session().document().manifest(), &manifest);
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn f1022_mixer_master_gain_records_threefold_pcm_and_a_return_to_unity() {
        let doc = ProjectDocument::open(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reference/source.nota"),
        )
        .unwrap();
        let mut dock = Dock::new(doc.clone(), vec2(940.0, 620.0));
        let frame = dock.frame(vec![]);
        let start = parity_tests::point(&frame, "Master gain");
        let louder = start + vec2(200.0, 0.0);
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let gain = |dock: &Dock| {
            let mut previews = Vec::new();
            dock.app
                .parameter_recording
                .mix_previews(dock.session().stamp(), &mut previews);
            previews.into_iter().find_map(|(fader, value)| {
                (fader == ndms_remote::Fader::MasterVolume).then_some(value)
            })
        };

        dock.app
            .dispatch(crate::Action::ToggleTempoRecording, &dock.ctx);
        dock.app.playback.playing = true;
        dock.app.playback.beat = 0.005;
        dock.frame(vec![egui::Event::PointerMoved(start), pointer(start, true)]);
        dock.frame(vec![egui::Event::PointerMoved(louder)]);
        assert_eq!(gain(&dock), Some(3.0));
        dock.app.playback.beat = 0.011;
        dock.frame(vec![]);
        dock.app.playback.beat = 0.015;
        dock.frame(vec![egui::Event::PointerMoved(start)]);
        assert_eq!(gain(&dock), Some(1.0));
        dock.app.playback.beat = 0.022;
        dock.frame(vec![]);
        assert_eq!(dock.session().document().manifest(), doc.manifest());
        dock.app.playback.beat = 0.026;
        dock.frame(vec![egui::Event::PointerMoved(louder)]);
        dock.app.playback.beat = 0.030;
        dock.frame(vec![pointer(louder, false)]);

        let saved = dock.session().document();
        let points = saved.manifest()["masterVolumeAutomation"]
            .as_array()
            .unwrap();
        assert!(
            points
                .iter()
                .any(|point| point["beat"] == 0.015 && point["value"] == 1.0)
        );
        assert!(
            points
                .iter()
                .any(|point| point["beat"] == 0.022 && point["value"] == 1.0)
        );
        assert_eq!(saved.manifest()["transport"]["masterVolume"], 3.0);
        let render = |document| {
            ndms_engine::Renderer::prepare(document, 48_000)
                .unwrap()
                .render(576, 64)
                .unwrap()
                .frames
        };
        let original = render(&doc);
        let recorded = render(saved);
        assert!(original[257][0] > 0.0 && original[513][1] < 0.0);
        assert!((recorded[257][0] - 3.0 * original[257][0]).abs() < 1e-6);
        assert!((recorded[513][1] - original[513][1]).abs() < 1e-6);

        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(dock.session().document().manifest(), doc.manifest());
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn master_pan_drag_previews_then_commits_once_or_cancels() {
        let mut dock = Dock::new(ProjectDocument::new(), vec2(940.0, 620.0));
        let (left, right) = {
            let frame = dock.frame(vec![]);
            let bounds = control(&frame, "Master pan, left to right")
                .1
                .bounds()
                .unwrap();
            let y = ((bounds.y0 + bounds.y1) * 0.5) as f32;
            (
                pos2(bounds.x0 as f32 + 2.0, y),
                pos2(bounds.x1 as f32 - 2.0, y),
            )
        };
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let stamp = dock.session().stamp();
        dock.frame(vec![egui::Event::PointerMoved(left), pointer(left, true)]);
        dock.frame(vec![egui::Event::PointerMoved(right)]);
        assert!(take_master_pan_preview(&dock.ctx, stamp).unwrap() > 0.5);
        assert!(!dock.session().can_undo());
        dock.frame(vec![key(egui::Key::Escape)]);
        assert_eq!(take_master_pan_preview(&dock.ctx, stamp), None);
        dock.frame(vec![pointer(right, false)]);
        assert_eq!(dock.session().stamp(), stamp);

        dock.frame(vec![egui::Event::PointerMoved(right), pointer(right, true)]);
        dock.frame(vec![egui::Event::PointerMoved(left)]);
        let preview = take_master_pan_preview(&dock.ctx, stamp).unwrap();
        assert!(preview < -0.5);
        assert_eq!(dock.session().stamp(), stamp);
        dock.frame(vec![pointer(left, false)]);
        let edited = dock.frame(vec![]);
        let pan = dock.session().document().manifest()["master"]["pan"]
            .as_f64()
            .unwrap();
        assert!((pan - f64::from(preview)).abs() < 1e-6);
        dock.frame(vec![click(&edited, "Undo")]);
        assert!(!dock.session().can_undo());
        assert!(dock.session().document().manifest()["master"]["pan"].is_null());
    }

    /// `MixerView` in Nota sets the master volume on every change of its fader.
    #[test]
    fn f1952_master_gain_is_heard_while_it_is_dragged_and_saved_once() {
        let mut dock = Dock::new(ProjectDocument::new(), vec2(940.0, 620.0));
        let output = dock.frame(vec![]);
        let at = parity_tests::point(&output, "Master gain");
        let to = at + vec2(-20., 0.);
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let stamp = dock.session().stamp();
        dock.frame(vec![egui::Event::PointerMoved(at), pointer(at, true)]);
        dock.frame(vec![egui::Event::PointerMoved(to)]);
        let held: Vec<_> = map_mix_previews(&dock.ctx, stamp).collect();
        let [(ndms_remote::Fader::MasterVolume, volume)] = held[..] else {
            panic!("{held:?}");
        };
        assert!(volume < 1.);
        assert_eq!(dock.session().stamp(), stamp);
        dock.frame(vec![pointer(to, false)]);
        let saved = &dock.session().document().manifest()["transport"]["masterVolume"];
        assert_eq!(saved.as_f64(), Some(volume));
        assert_eq!(dock.session().stamp().revision, stamp.revision + 1);
    }

    fn automation_menu(dock: &mut Dock, name: &str) -> egui::FullOutput {
        let output = dock.frame(vec![]);
        let pos = parity_tests::point(&output, name);
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        dock.frame(vec![egui::Event::PointerMoved(pos), pointer(true)]);
        dock.frame(vec![pointer(false)]);
        dock.frame(vec![])
    }

    fn automation_ramp() -> ProjectDocument {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{
            "type": 0,
            "name": "Keys",
            "volume": 0.5,
            "pan": -0.25,
            "automation": [
                {"target": 0, "points": [{"beat": 0, "value": 0.25}, {"beat": 4, "value": 1.25}]},
                {"target": 1, "points": [{"beat": 0, "value": -0.5}, {"beat": 4, "value": 0.5}]}
            ]
        }]);
        project.with_manifest(manifest).unwrap()
    }

    #[test]
    fn f1033_mixer_follows_playback_and_scrubbing_after_automation_takeover() {
        for layout in [StripLayout::Full, StripLayout::Compact] {
            let project = automation_ramp();
            let mut dock = Dock::new(project.clone(), vec2(1020.0, 780.0));
            dock.ctx
                .data_mut(|data| data.insert_persisted(Id::new("mixer-strip-layout"), layout));
            let check = |frame: &egui::FullOutput, gain, pan| {
                for (label, expected) in [
                    ("Keys gain, linear multiplier", gain),
                    ("Keys gain, linear multiplier value", gain),
                    ("Keys pan, left to right", pan),
                    ("Keys pan, left to right value", pan),
                ] {
                    assert_eq!(
                        control(frame, label).1.numeric_value(),
                        Some(expected),
                        "{label}"
                    );
                }
            };
            let original = dock.session().stamp();
            check(&dock.frame(vec![]), 0.25, -0.5);
            dock.app.playback.playing = true;
            dock.app.playback.beat = 2.0;
            check(&dock.frame(vec![]), 0.75, 0.0);
            dock.app.playback.playing = false;
            dock.app.dispatch(crate::Action::Seek(3.0), &dock.ctx);
            check(&dock.frame(vec![]), 1.0, 0.25);
            assert_eq!(dock.session().stamp(), original);
            assert!(!dock.session().can_undo());

            let track = dock.session().track_id(0).unwrap();
            for _ in 0..2 {
                dock.app.dispatch(
                    crate::Action::PanelCommands(
                        dock.session().stamp(),
                        vec![Command::SetPan {
                            track,
                            value: -0.25,
                        }],
                    ),
                    &dock.ctx,
                );
                assert!(dock.session().has_automation_overrides());
                check(&dock.frame(vec![]), 1.0, -0.25);
                dock.app.playback.seek(4.0);
                check(&dock.frame(vec![]), 1.25, -0.25);
                dock.app
                    .dispatch(crate::Action::ReenableAutomation, &dock.ctx);
                assert!(!dock.session().has_automation_overrides());
                check(&dock.frame(vec![]), 1.25, 0.5);
                dock.app.playback.seek(3.0);
            }
            assert_eq!(dock.session().document().manifest(), project.manifest());
            assert!(!dock.session().can_undo());
        }
    }

    #[test]
    fn f1033_muted_track_controls_follow_the_software_playback_clock() {
        use std::time::{Duration, Instant};

        let project = automation_ramp();
        let mut manifest = project.manifest().clone();
        manifest["tracks"][0]["mute"] = json!(true);
        let project = project.with_manifest(manifest).unwrap();
        let mut dock = Dock::new(project.clone(), vec2(1020.0, 780.0));

        let workspace = dock.app.workspace.as_ref().unwrap();
        let stamp = workspace.session.stamp();
        dock.app
            .playback
            .connect_recording_test_clock(&workspace.session);
        dock.app.playback.seek(2.0);
        dock.app.playback.play_recording_test_clock();
        let deadline = Instant::now() + Duration::from_secs(3);
        while dock.app.playback.beat <= 2.0 {
            let workspace = dock.app.workspace.as_mut().unwrap();
            dock.app.playback.tick(
                &dock.ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                4.0,
                Default::default(),
                |_| {},
            );
            assert_eq!(dock.app.playback.error, None);
            assert!(
                Instant::now() < deadline,
                "software playback clock did not advance"
            );
            if dock.app.playback.beat <= 2.0 {
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        let check = |frame: &egui::FullOutput, gain: f64, pan: f64| {
            assert_eq!(
                control(frame, "Mute Keys").1.toggled(),
                Some(accesskit::Toggled::True)
            );
            for (label, expected) in [
                ("Keys gain, linear multiplier", gain),
                ("Keys pan, left to right", pan),
            ] {
                let actual = control(frame, label).1.numeric_value().unwrap();
                assert!(
                    (actual - expected).abs() < 0.000_001,
                    "{label}: {actual} != {expected}"
                );
            }
        };
        let beat = dock.app.playback.beat;
        assert!(dock.app.playback.playing && beat < 4.0);
        check(&dock.frame(vec![]), 0.25 + beat * 0.25, -0.5 + beat * 0.25);
        dock.app.dispatch(crate::Action::PlayPause, &dock.ctx);
        assert!(!dock.app.playback.playing);
        dock.app.dispatch(crate::Action::Seek(1.0), &dock.ctx);
        check(&dock.frame(vec![]), 0.5, -0.25);
        assert_eq!(dock.session().stamp(), stamp);
        assert_eq!(dock.session().document().manifest(), project.manifest());
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn f1028_returning_to_the_automated_gain_takes_over_without_editing_the_curve() {
        use ndms_remote::Fader;
        let project = automation_ramp();
        for cancel in [false, true] {
            let mut dock = Dock::new(project.clone(), vec2(1020.0, 780.0));
            dock.ctx.data_mut(|data| {
                data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
            });
            let name = "Keys gain, linear multiplier";
            let frame = dock.frame(vec![]);
            let start = parity_tests::point(&frame, name);
            let away = start + vec2(0., 30.);
            let pointer = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let stamp = dock.session().stamp();
            let track = dock.session().track_id(0).unwrap();
            dock.frame(vec![egui::Event::PointerMoved(start), pointer(start, true)]);
            dock.frame(vec![egui::Event::PointerMoved(away)]);
            assert_eq!(
                map_mix_previews(&dock.ctx, stamp).collect::<Vec<_>>(),
                [(Fader::Volume(track), 0.)]
            );
            dock.app.playback.seek(4.);
            dock.frame(vec![egui::Event::PointerMoved(start)]);
            assert_eq!(
                map_mix_previews(&dock.ctx, stamp).collect::<Vec<_>>(),
                [(Fader::Volume(track), 0.25)]
            );
            assert_eq!(dock.session().stamp(), stamp);
            if cancel {
                dock.frame(vec![key(egui::Key::Escape)]);
                dock.frame(vec![egui::Event::PointerMoved(away)]);
                assert!(map_mix_previews(&dock.ctx, stamp).next().is_none());
            }
            dock.frame(vec![pointer(start, false)]);
            assert!(map_mix_previews(&dock.ctx, stamp).next().is_none());
            assert_eq!(dock.session().track_mix_overrides(track), [!cancel, false]);
            if !cancel {
                assert_eq!(
                    dock.session().document().manifest()["tracks"][0]["volume"],
                    0.25
                );
                assert_eq!(
                    dock.session().document().manifest()["tracks"][0]["automation"],
                    project.manifest()["tracks"][0]["automation"]
                );
                // Returning to the value heard at the press adds no undo step
                // (Nota EngineHistory.cpp:424-439, EngineAutomation.cpp:108-152).
                let session = &mut dock.app.workspace.as_mut().unwrap().session;
                assert!(!session.can_undo());
                assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.25);
                dock.app
                    .dispatch(crate::Action::ReenableAutomation, &dock.ctx);
            } else {
                assert_eq!(dock.session().stamp(), stamp);
                assert!(!dock.session().can_undo());
            }
            assert_eq!(
                control(&dock.frame(vec![]), name).1.numeric_value(),
                Some(1.25)
            );
        }
    }

    #[test]
    fn f1028_same_saved_pan_only_takes_over_an_existing_lane() {
        for automated in [false, true] {
            let project = automation_ramp();
            let mut manifest = project.manifest().clone();
            let track = &mut manifest["tracks"][0];
            track["pan"] = json!(0.);
            track["automation"][1]["points"] = if automated {
                json!([{"beat":0,"value":0.},{"beat":4,"value":1.}])
            } else {
                json!([])
            };
            let project = project.with_manifest(manifest).unwrap();
            let mut dock = Dock::new(project.clone(), vec2(1020., 780.));
            let track = dock.session().track_id(0).unwrap();
            let frame = dock.frame(vec![]);
            let start = parity_tests::point(&frame, "Keys pan, left to right");
            let pointer = |pressed| egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            dock.frame(vec![egui::Event::PointerMoved(start), pointer(true)]);
            dock.frame(vec![egui::Event::PointerMoved(start + vec2(20., 0.))]);
            dock.frame(vec![egui::Event::PointerMoved(start)]);
            dock.frame(vec![pointer(false)]);
            assert_eq!(
                dock.session().track_mix_overrides(track),
                [false, automated]
            );
            assert!(!dock.session().can_undo());
            assert_eq!(dock.session().document().manifest(), project.manifest());
        }
    }

    #[test]
    fn f1033_compact_fader_keeps_drag_value_as_automation_moves() {
        let project = automation_ramp();
        let mut dock = Dock::new(project.clone(), vec2(1020.0, 780.0));
        dock.ctx.data_mut(|data| {
            data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
        });
        let name = "Keys gain, linear multiplier";
        let frame = dock.frame(vec![]);
        let bounds = control(&frame, name).1.bounds().unwrap();
        let at = pos2(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            bounds.y0 as f32 + 6.0,
        );
        let end = at + vec2(0.0, 12.0);
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let start = dock.session().stamp();
        dock.frame(vec![egui::Event::PointerMoved(at), pointer(at, true)]);
        let frame = dock.frame(vec![egui::Event::PointerMoved(end)]);
        let value = control(&frame, name).1.numeric_value().unwrap();
        assert!((0.0..0.25).contains(&value));

        dock.app.playback.seek(4.0);
        let frame = dock.frame(vec![]);
        assert_eq!(control(&frame, name).1.numeric_value(), Some(value));
        assert_eq!(
            control(&frame, "Keys gain, linear multiplier value")
                .1
                .numeric_value(),
            Some(value)
        );
        assert_eq!(dock.session().stamp(), start);
        dock.frame(vec![pointer(end, false)]);
        let frame = dock.frame(vec![]);
        assert_eq!(control(&frame, name).1.numeric_value(), Some(value));
        assert!(dock.session().has_automation_overrides());

        dock.app
            .dispatch(crate::Action::ReenableAutomation, &dock.ctx);
        let frame = dock.frame(vec![]);
        assert_eq!(control(&frame, name).1.numeric_value(), Some(1.25));
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(dock.session().document().manifest(), project.manifest());
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn f1033_stereo_map_tracks_pan_and_gain_during_scrubbing() {
        let mut dock = Dock::new(automation_ramp(), vec2(1020.0, 780.0));
        let frame = dock.frame(vec![]);
        dock.frame(vec![click(&frame, "Stereo Map")]);
        let name = "Stereo Map · Keys";
        let frame = dock.frame(vec![]);
        let start = control(&frame, name).1.bounds().unwrap();
        let stamp = dock.session().stamp();
        dock.app.dispatch(crate::Action::Seek(4.0), &dock.ctx);
        let frame = dock.frame(vec![]);
        let end = control(&frame, name).1.bounds().unwrap();
        assert!(
            end.x0 > start.x1 && end.y1 < start.y0,
            "{start:?} to {end:?}"
        );
        assert_eq!(dock.session().stamp(), stamp);
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn f1009_master_pan_menu_resets_in_one_undo() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["master"]["pan"] = json!(0.65);
        let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 620.0));
        let menu = automation_menu(&mut dock, "Master pan, left to right");
        let edited = dock.frame(vec![click(&menu, "Reset to default")]);
        assert_eq!(dock.session().document().manifest()["master"]["pan"], 0.0);
        dock.frame(vec![click(&edited, "Undo")]);
        assert_eq!(dock.session().document().manifest()["master"]["pan"], 0.65);
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn f1009_mixer_automation_menu_reveals_resumes_and_deletes_the_addressed_lane() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        let gain = json!({"target": 0, "points": [{"beat": 1, "value": 0.8}]});
        let pan = json!({"target": 1, "points": [{"beat": 1, "value": -0.75}]});
        manifest["tracks"] = json!([
            {"type": 0, "name": "Other"},
            {"type": 0, "name": "Keys", "automation": [gain.clone(), pan.clone()]}
        ]);
        let mut dock = Dock::new(
            project.with_manifest(manifest).unwrap(),
            vec2(1020.0, 780.0),
        );
        dock.app.view = crate::View::Session;
        let name = "Keys pan, left to right";
        let menu = automation_menu(&mut dock, name);
        assert_eq!(control(&menu, name).1.description(), Some("Automated"));
        let stamp = dock.session().stamp();
        dock.frame(vec![click(&menu, "Show automation")]);
        let frame = dock.frame(vec![]);
        control(&frame, "Keys automation · Pan");
        assert_eq!(dock.session().stamp(), stamp);
        let track = dock.session().track_id(1).unwrap();
        assert_eq!(
            dock.app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );

        let pan_value = control(&frame, "Keys pan, left to right value").0;
        dock.frame(vec![action(
            pan_value,
            Action::SetValue,
            Some(ActionData::NumericValue(0.6)),
        )]);
        let menu = automation_menu(&mut dock, name);
        assert_eq!(
            control(&menu, name).1.description(),
            Some("Automation overridden")
        );
        assert_eq!(
            dock.session()
                .overridden_automation(Some(track))
                .collect::<Vec<_>>(),
            [1]
        );
        dock.frame(vec![click(&menu, "Re-enable automation")]);
        assert!(!dock.session().has_automation_overrides());
        let menu = automation_menu(&mut dock, name);
        assert_eq!(control(&menu, name).1.description(), Some("Automated"));
        let edited = dock.frame(vec![click(&menu, "Delete automation")]);
        assert_eq!(
            dock.session().document().manifest()["tracks"][1]["automation"],
            json!([gain.clone()]),
        );
        dock.frame(vec![click(&edited, "Undo")]);
        assert_eq!(
            dock.session().document().manifest()["tracks"][1]["automation"],
            json!([gain, pan]),
        );
    }

    #[test]
    fn f1016_twin_morph_menu_reveals_touches_and_resets_a_named_lane() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{
            "type": 1, "name": "Twin", "instrument": {"kind": 18},
            "automation": [{"target": 3, "deviceIndex": -1, "slot": -1,
                "pluginParamId": "lo.morph", "points": [{"beat": 1, "value": 0.7}]}],
        }]);
        let mut dock = Dock::new(
            project.with_manifest(manifest).unwrap(),
            vec2(1200.0, 850.0),
        );
        let track = dock.session().track_id(0).unwrap();
        let stamp = dock.session().stamp();
        let device = dock
            .session()
            .device_id(track, ndms_session::DeviceKind::Instrument, 0)
            .unwrap();
        let index = ndms_instruments::twin_authoring::twin_parameter_index("lo.morph").unwrap();
        let initial = dock.session().twin_parameters(track).unwrap()[index];
        dock.app.dispatch(
            crate::Action::OpenMixerDevices(stamp.generation, track, Some(device)),
            &dock.ctx,
        );
        let keyboard_menu = |dock: &mut Dock| {
            let frame = dock.frame(vec![]);
            dock.frame(vec![action(
                control(&frame, "Morph").0,
                Action::Focus,
                None,
            )]);
            dock.frame_with_modifiers(
                vec![egui::Event::Key {
                    key: egui::Key::F10,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                egui::Modifiers::SHIFT,
            );
            dock.frame(vec![egui::Event::Key {
                key: egui::Key::F10,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }])
        };
        let menu = keyboard_menu(&mut dock);
        assert_eq!(control(&menu, "Morph").1.description(), Some("Automated"));
        dock.frame(vec![click(&menu, "Show automation")]);
        let frame = dock.frame(vec![]);
        // TwinParams.cpp:267 pluginParamName.
        control(&frame, "Twin automation · Lower · Morph");
        assert_eq!(dock.session().stamp(), stamp);

        let pan = control(&frame, "Twin pan, left to right value").0;
        dock.frame(vec![action(pan, Action::Focus, None)]);
        let frame = dock.frame(vec![]);
        control(&frame, "Twin automation · Pan");
        let morph = control(&frame, "Morph").0;
        dock.frame(vec![action(morph, Action::Focus, None)]);
        control(&dock.frame(vec![]), "Twin automation · Lower · Morph");
        assert_eq!(dock.session().stamp(), stamp);

        let frame = dock.frame(vec![]);
        dock.frame(vec![action(
            control(&frame, "Morph").0,
            Action::SetValue,
            Some(ActionData::NumericValue(0.73)),
        )]);
        assert!((dock.session().twin_parameters(track).unwrap()[index] - 0.73).abs() < 1e-6);
        let menu = keyboard_menu(&mut dock);
        assert_eq!(
            control(&menu, "Morph").1.description(),
            Some("Automation overridden")
        );
        dock.frame(vec![click(&menu, "Re-enable automation")]);
        assert!(!dock.session().has_automation_overrides());
        let menu = keyboard_menu(&mut dock);
        dock.frame(vec![click(&menu, "Reset to default")]);
        assert_eq!(
            dock.session().twin_parameters(track).unwrap()[index],
            initial
        );
        assert!(dock.session().can_undo());
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        let restored = dock.session().twin_parameters(track).unwrap()[index];
        assert!((restored - 0.73).abs() < 1e-6, "Undo restored {restored}");
    }

    #[test]
    fn f1009_master_gain_menu_deletes_the_dedicated_curve_and_can_undo() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        let curve = json!([{"beat": 1, "value": 0.8}, {"beat": 4, "value": 0.3}]);
        manifest["masterVolumeAutomation"] = curve.clone();
        let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(950.0, 700.0));
        let menu = automation_menu(&mut dock, "Master gain");
        assert_eq!(
            control(&menu, "Master gain").1.description(),
            Some("Typed numbers are in dB by default. Add × to enter a multiplier. · Automated")
        );
        let edited = dock.frame(vec![click(&menu, "Delete automation")]);
        assert_eq!(
            dock.session().document().manifest()["masterVolumeAutomation"],
            json!([])
        );
        dock.frame(vec![click(&edited, "Undo")]);
        assert_eq!(
            dock.session().document().manifest()["masterVolumeAutomation"],
            curve
        );
        assert!(!dock.session().can_undo());
    }

    #[test]
    fn master_pan_is_editable_in_both_strip_layouts_and_takes_over_automation() {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{ "type": 0, "name": "Clip" }, { "type": 3, "name": "Group" }]);
        manifest["master"] = json!({
            "pan": 0.25,
            "automation": [{"target": 1, "points": [{"beat": 0, "value": 1}]}],
        });
        manifest["mixer"] = json!({ "panLaw": "stereo" });
        let source = ndms_project::PreparedAudio::stage(
            std::sync::Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.1, 0.1]; 512],
            }),
            2,
        )
        .unwrap();
        let (document, _) = project
            .with_manifest(manifest)
            .unwrap()
            .with_prepared_audio_clip(0, source, 0.0)
            .unwrap();
        let mut dock = Dock::new(document, vec2(940.0, 620.0));
        let pcm = |dock: &Dock| {
            let document = dock.session().playback_document().unwrap();
            ndms_engine::Renderer::prepare(&document, 48_000)
                .unwrap()
                .render(256, 64)
                .unwrap()
                .frames[192]
        };
        let has_bal_badge = |output: &egui::FullOutput| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.job.text == "BAL")
            })
        };
        let frame = dock.frame(vec![]);
        assert!(has_bal_badge(&frame));
        dock.frame(vec![click(&frame, "Balance")]);
        let balance = dock.frame(vec![]);
        assert!(!has_bal_badge(&balance));
        dock.frame(vec![click(&balance, "Undo")]);
        let right = pcm(&dock);
        assert!(right[0].abs() < 1e-7 && right[1] > 0.05);

        for compact in [false, true] {
            let mut frame = dock.frame(vec![]);
            if compact {
                dock.frame(vec![click(&frame, "Compact")]);
                frame = dock.frame(vec![]);
            }
            assert!(has_bal_badge(&frame));
            let (field, value) = control(&frame, "Master pan, left to right value");
            assert_eq!(value.numeric_value(), Some(0.25));
            let bounds = value.bounds().unwrap();
            assert!(bounds.x1 <= 940.0 && bounds.y1 <= 620.0);
            dock.frame(vec![action(
                field,
                Action::SetValue,
                Some(ActionData::NumericValue(-1.0)),
            )]);
            let edited = dock.frame(vec![]);
            let master = &dock.session().document().manifest()["master"];
            assert_eq!(master["pan"], -1.0);
            assert_eq!(master["automation"][0]["points"][0]["value"], 1.0);
            assert_eq!(
                control(&edited, "Master pan, left to right value")
                    .1
                    .numeric_value(),
                Some(-1.0)
            );
            let left = pcm(&dock);
            assert!((left[0] - right[1]).abs() < 1e-7 && left[1].abs() < 1e-7);
            if compact {
                let dir = tempfile::tempdir().unwrap();
                let bundle = dir.path().join("Master.nota");
                ndms_storage::save_as(dock.session().document(), &bundle).unwrap();
                let mut reopened =
                    Dock::new(ProjectDocument::open(&bundle).unwrap(), vec2(940.0, 620.0));
                let frame = reopened.frame(vec![]);
                assert_eq!(
                    control(&frame, "Master pan, left to right value")
                        .1
                        .numeric_value(),
                    Some(-1.0)
                );
                assert_eq!(
                    reopened.session().document().manifest()["master"]["automation"][0]["target"],
                    1
                );
            }

            dock.frame(vec![click(&edited, "Undo")]);
            let undone = dock.frame(vec![]);
            assert_eq!(dock.session().document().manifest()["master"]["pan"], 0.25);
            assert!(!dock.session().can_undo());
            dock.frame(vec![click(&undone, "Re-enable automation (1)")]);
            assert_eq!(pcm(&dock), right);
        }
    }

    #[test]
    fn pan_law_footer_changes_rendered_stereo_and_undo_restores_balance() {
        use std::sync::Arc;

        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["tracks"] = json!([{ "type": 0, "name": "Stereo clip", "pan": -1.0 }]);
        manifest["mixer"] = json!({ "panLaw": "balance", "panLawLegacy": true, "cueVolume": 0.5 });
        let source = ndms_project::PreparedAudio::stage(
            Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.0, 0.5]; 512],
            }),
            2,
        )
        .unwrap();
        let (document, _) = project
            .with_manifest(manifest)
            .unwrap()
            .with_prepared_audio_clip(0, source, 0.0)
            .unwrap();
        let mut dock = Dock::new(document, vec2(940.0, 620.0));
        let render = |dock: &Dock| {
            ndms_engine::Renderer::prepare(dock.session().document(), 48_000)
                .unwrap()
                .render(256, 64)
                .unwrap()
                .frames
        };
        let frame = dock.frame(vec![]);
        assert_eq!(
            control(&frame, "Balance").1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert!(render(&dock).iter().all(|frame| *frame == [0.0, 0.0]));

        let stamp = dock.session().stamp();
        let frame = dock.frame(vec![click(&frame, "Balance")]);
        assert_eq!(dock.session().stamp(), stamp);
        dock.frame(vec![click(&frame, "Compact")]);
        let frame = dock.frame(vec![]);
        let routing = crate::playback::RoutingEdit::before(dock.session());
        dock.frame(vec![click(&frame, "Stereo")]);
        assert!(
            crate::Desktop::classify_edit(Some(routing), dock.session())
                == crate::GraphChange::Edit
        );
        let stereo = dock.frame(vec![]);
        assert_eq!(
            control(&stereo, "Stereo").1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert_eq!(
            dock.session().document().manifest()["mixer"]["cueVolume"],
            0.5
        );
        let pcm = render(&dock);
        assert!((pcm[192][0] - 0.25).abs() < 0.0001, "{:?}", pcm[192]);
        assert_eq!(pcm[192][1], 0.0);

        dock.frame(vec![click(&stereo, "Undo")]);
        let balance = dock.frame(vec![]);
        assert_eq!(
            control(&balance, "Balance").1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert_eq!(
            control(&balance, "Compact").1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert!(render(&dock).iter().all(|frame| *frame == [0.0, 0.0]));
        assert!(!dock.session().can_undo());
    }

    fn action(target: accesskit::NodeId, action: Action, data: Option<ActionData>) -> egui::Event {
        egui::Event::AccessKitActionRequest(accesskit::ActionRequest {
            action,
            target,
            data,
        })
    }

    fn node<'a>(
        tree: &'a accesskit::TreeUpdate,
        name: &str,
    ) -> (accesskit::NodeId, &'a accesskit::Node) {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name))
            .map(|(id, node)| (*id, node))
            .unwrap_or_else(|| panic!("Missing control {name}"))
    }
}
