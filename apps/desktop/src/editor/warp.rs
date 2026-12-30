// SPDX-License-Identifier: AGPL-3.0-only
// Warp marker gestures follow Nota AudioClipEditorView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::ops::Range;

use eframe::egui::{
    self, Key, PointerButton, Rect, RichText, Stroke, Ui, UiBuilder, WidgetInfo, WidgetType, pos2,
    vec2,
};
use ndms_session::{ClipAdsr, ClipId, ClipWarp, ClipWarpMode, Command, Stamp, WarpMarker};

use super::{
    SelectedClip,
    audio_tools::{self, AudioTools},
    audio_view, edit_waveform_adsr, number, paint_audio_ruler,
    tools::Tool,
};
use crate::edit_grid::{EditGrid, GridScale, GridSettings, PhraseBars, project_bar};
use crate::song::{ClipContent, Waveform, array};
use crate::theme::{
    AMBER, GRID, MUTED, PANEL, SUBTLE, WELL, WaveformStyle, color as themed, role_color, secondary,
    track_color,
};
use serde_json::Value;

mod detect;
pub(super) use detect::Detector;
use detect::Goal;

const MIN_BPM: f64 = 20.0;
const MAX_BPM: f64 = 999.0;
const BPM_STEP: f64 = 0.5;
const BPM_TOLERANCE: f64 = 0.005;
const SEGMENT_CHIP_MIN_WIDTH: f32 = 72.0;

#[derive(Clone)]
pub(super) struct Timing {
    warp: ClipWarp,
    play_window: [f64; 2],
}

impl Timing {
    pub(super) fn read(
        target: SelectedClip<'_>,
        source: Range<f64>,
        enabled: bool,
        material_beats: f64,
    ) -> Option<Self> {
        let warp = read_mapping(target.data, source, material_beats, enabled)?;
        let [start, end] = play_window(target.data, warp.beats);
        let play_window = if number(&target.data["warpPlayEnd"], 0.0) > 0.0 {
            [start, end]
        } else {
            [start, 0.0]
        };
        Some(Self { warp, play_window })
    }

    fn window(&self) -> [f64; 2] {
        let [start, end] = self.play_window;
        let window = ndms_session::warp_play_window(start, end, self.warp.beats);
        [window.start, window.end]
    }

    pub(super) fn length(&self) -> f64 {
        let [start, end] = self.window();
        end - start
    }

    fn bpm(&self, rate: f64) -> Option<f64> {
        let [start, end] = self.window();
        let source = |beat| {
            let markers = &self.warp.markers;
            let next = markers
                .partition_point(|marker| marker.beat <= beat)
                .clamp(1, markers.len() - 1);
            interpolate_source(markers[next - 1], markers[next], beat)
        };
        let frames = source(end) - source(start);
        let bpm = (end - start) * rate * 60.0 / frames;
        (bpm.is_finite() && bpm > 0.0).then_some(bpm)
    }

    fn scale(&self, from: f64, to: f64) -> Option<Self> {
        if (from - to).abs() < BPM_TOLERANCE {
            return None;
        }
        let factor = to / from;
        let mut next = self.clone();
        for mark in &mut next.warp.markers {
            mark.beat *= factor;
        }
        next.warp.beats *= factor;
        next.play_window = next.play_window.map(|beat| beat * factor);
        next.valid().then_some(next)
    }

    fn with_segment_bpm(&self, index: usize, bpm: f64, rate: f64) -> Option<Self> {
        let pair = &self.warp.markers[index..=index + 1];
        if !bpm.is_finite() || bpm <= 0.0 || (segment_bpm(pair, rate) - bpm).abs() < BPM_TOLERANCE {
            return None;
        }
        let frames = pair[1].source_frame - pair[0].source_frame;
        let beats = (bpm * frames / (60.0 * rate)).max(0.05);
        let delta = beats - (pair[1].beat - pair[0].beat);
        if delta == 0.0 {
            return None;
        }
        let mut next = self.clone();
        for mark in &mut next.warp.markers[index + 1..] {
            mark.beat += delta;
        }
        next.warp.beats = next.warp.markers.last()?.beat;
        let [start, end] = next.play_window;
        let start = if start >= next.warp.beats { 0.0 } else { start };
        let end = if end > next.warp.beats || end <= start {
            0.0
        } else {
            end
        };
        next.play_window = [start, end];
        next.valid().then_some(next)
    }

    fn valid(&self) -> bool {
        let [start, end] = self.window();
        self.warp.beats.is_finite()
            && start < end
            && self
                .warp
                .markers
                .windows(2)
                .all(|pair| pair[0].beat < pair[1].beat)
    }

    fn command(self, clip: ClipId) -> Command {
        Command::SetAudioClipWarpWindow {
            clip,
            warp: self.warp,
            play_window: self.play_window,
        }
    }
}

fn segment_bpm(pair: &[WarpMarker], rate: f64) -> f64 {
    (pair[1].beat - pair[0].beat) * rate * 60.0 / (pair[1].source_frame - pair[0].source_frame)
}

const MODE_LABELS: [&str; 6] = [
    "Beats",
    "Tones",
    "Texture",
    "Complex",
    "Complex Pro",
    "Re-Pitch",
];

pub(super) struct MarkerDrag {
    clip: ClipId,
    stamp: Stamp,
    edit: MarkerEdit,
}

enum MarkerEdit {
    Move(usize),
    Tempo {
        index: usize,
        start_y: f32,
        moved: bool,
    },
    Erase {
        last: f32,
        indices: std::collections::BTreeSet<usize>,
    },
}

pub(super) fn controls(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    wave: &Waveform,
    source: Range<f64>,
    material_beats: f64,
    detector: &mut Detector,
    out: &mut Vec<Command>,
) -> Option<Timing> {
    let clip = target.id;
    let enabled = target.data["warpEnabled"].as_i64().unwrap_or(0) != 0;
    let mut timing = Timing::read(target, source.clone(), enabled, material_beats);
    let split = !target.data["warpSourceWindow"].is_null();
    let editable = timing
        .as_ref()
        .is_some_and(|t| ClipWarp::edit_bounds(target.data, t.warp.beats).is_some());
    let mut warp_toggled = false;
    let mode = ClipWarpMode::from_clip(target.data).ok();
    let detecting = detector.running();
    let detectable = editable && !split && mode.is_some() && detecting.is_none();
    ui.horizontal_wrapped(|ui| {
        let mut warp = enabled || detecting == Some(Goal::Enable);
        if ui
            .add_enabled(detectable, egui::Checkbox::new(&mut warp, "Warp"))
            .changed()
        {
            warp_toggled = true;
            if warp && !ndms_session::warp_markers_fit(target.data) {
                detector.start(ui.ctx(), target, wave, source.clone(), Goal::Enable);
            } else {
                out.push(Command::SetAudioClipWarp {
                    clip,
                    warp: timing
                        .as_ref()
                        .filter(|_| warp)
                        .map(|timing| timing.warp.clone()),
                });
            }
        }
        let mut selected = mode;
        ui.add_enabled_ui(editable, |ui| {
            let label = ui.label(secondary("Warp mode"));
            egui::ComboBox::from_id_salt("warp-mode")
                .selected_text(mode.map_or("Unknown mode", |mode| MODE_LABELS[mode as usize]))
                .show_ui(ui, |ui| {
                    for mode in ClipWarpMode::ALL {
                        ui.selectable_value(&mut selected, Some(mode), MODE_LABELS[mode as usize]);
                    }
                })
                .response
                .labelled_by(label.id);
        });
        if let Some(next) = selected.filter(|next| Some(*next) != mode) {
            out.push(Command::SetAudioClipWarpMode { clip, mode: next });
        }
    });
    let rate = f64::from(wave.sample_rate);
    let current = timing
        .as_ref()
        .filter(|_| enabled)
        .and_then(|timing| timing.bpm(rate));
    ui.add_enabled_ui(
        editable
            && !split
            && !warp_toggled
            && mode.is_some()
            && rate > 0.0
            && (!enabled || current.is_some()),
        |ui| {
            ui.horizontal_wrapped(|ui| {
                let authored = current.unwrap_or(0.0);
                let stamp = target.session.stamp();
                let label = ui.label(secondary("Tempo"));
                let field = ui
                    .push_id(
                        ("source-bpm", target.id, stamp.generation, stamp.revision),
                        |ui| source_bpm_field(ui, authored, label.id),
                    )
                    .inner;
                let mut commit = field.0;
                for (text, label, multiplier) in [
                    ("÷2", "Halve recorded tempo", 0.5),
                    ("×2", "Double recorded tempo", 2.0),
                ] {
                    let next = current
                        .map(|bpm| bpm * multiplier)
                        .filter(|bpm| (MIN_BPM..=MAX_BPM).contains(bpm));
                    let button = ui
                        .add_enabled(next.is_some(), egui::Button::new(text))
                        .on_hover_text(label);
                    ui.ctx()
                        .accesskit_node_builder(button.id, |node| node.set_label(label));
                    if button.clicked() {
                        commit = next;
                    }
                }
                if let Some(bpm) = commit {
                    let edit = if let Some(current) = current {
                        timing
                            .as_ref()
                            .and_then(|timing| timing.scale(current, bpm))
                    } else {
                        detector.found = Some((clip, bpm));
                        Timing::seeded(source.clone(), wave.sample_rate, bpm, &[])
                    };
                    if let Some(edit) = edit {
                        out.push(edit.command(clip));
                    }
                } else if let Some((bpm, current)) = field.1.zip(current)
                    && let Some(preview) = timing
                        .as_ref()
                        .and_then(|timing| timing.scale(current, bpm))
                {
                    timing = Some(preview);
                }
            });
        },
    );
    ui.add_enabled_ui(detectable && !warp_toggled && rate > 0.0, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (label, hint, goal) in [
                (
                    "Detect tempo",
                    "Detect the file's tempo and fit the clip to whole beats.",
                    Goal::Tempo,
                ),
                (
                    "To transients",
                    "Pin a marker on every hit, on the nearest quarter beat, and warp in Beats.",
                    Goal::Transients,
                ),
            ] {
                if ui.button(label).on_hover_text(hint).clicked() {
                    detector.start(ui.ctx(), target, wave, source.clone(), goal);
                }
            }
        });
    });
    ui.horizontal(|ui| {
        let label = ui.label(secondary("Detected"));
        let found = detector.found.filter(|(_, bpm)| *bpm > 0.0);
        let value = match (detecting, found) {
            (Some(Goal::Tempo | Goal::Transients), _) => secondary("Detecting…"),
            (_, Some((_, bpm))) => RichText::new(format!("{bpm:.2} BPM")),
            _ => RichText::new("—").color(themed(SUBTLE)),
        };
        ui.label(value).labelled_by(label.id);
    });
    if enabled { timing } else { None }
}

fn source_bpm_field(ui: &mut Ui, authored: f64, label: egui::Id) -> (Option<f64>, Option<f64>) {
    let id = ui.make_persistent_id("source-bpm-drag");
    let draft: Option<(f64, egui::Pos2)> = ui.data(|data| data.get_temp(id));
    let mut value = draft.map_or(authored, |(value, _)| value);
    let response = ui
        .add(
            egui::DragValue::new(&mut value)
                .speed(BPM_STEP)
                .range(MIN_BPM..=MAX_BPM)
                .clamp_existing_to_range(false)
                .suffix(" BPM")
                .custom_formatter(|bpm, _| {
                    if bpm == 0.0 {
                        "—".into()
                    } else {
                        format!("{bpm:.2}")
                    }
                })
                .custom_parser(parse_bpm)
                .update_while_editing(false),
        )
        .labelled_by(label)
        .on_hover_text("Recorded tempo. Drag to adjust or click to enter BPM.");
    let (canceled, keyboard_commit) = ui.input(|input| {
        (
            !input.focused || input.key_pressed(Key::Escape),
            input.key_pressed(Key::Enter) || input.key_pressed(Key::Tab),
        )
    });
    if canceled {
        if response.dragged() {
            ui.ctx().stop_dragging();
        }
        ui.data_mut(|data| data.remove::<(f64, egui::Pos2)>(id));
        return (None, None);
    }
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        ui.data_mut(|data| data.insert_temp(id, (value, pointer)));
        return (None, Some(value));
    }
    ui.data_mut(|data| data.remove::<(f64, egui::Pos2)>(id));
    if response.drag_stopped_by(PointerButton::Primary)
        && let Some((previous, pointer)) = draft
        && let Some((released, modifiers)) = audio_view::primary_release(&response)
    {
        let delta = released - pointer;
        let speed = if modifiers.shift_only() {
            BPM_STEP / 10.0
        } else {
            BPM_STEP
        };
        value = (previous + f64::from(delta.x - delta.y) * speed).clamp(MIN_BPM, MAX_BPM);
    }
    let commit = response.drag_stopped_by(PointerButton::Primary)
        || response.changed() && (!response.lost_focus() || keyboard_commit);
    (
        commit
            .then_some(value)
            .filter(|bpm| (MIN_BPM..=MAX_BPM).contains(bpm) && *bpm != authored),
        None,
    )
}

fn parse_bpm(text: &str) -> Option<f64> {
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|bpm| bpm.is_finite() && *bpm > 0.0)
}

pub(crate) fn read_mapping(
    data: &Value,
    source: Range<f64>,
    default_beats: f64,
    enabled: bool,
) -> Option<ClipWarp> {
    let mut markers = array(&data["warpMarkers"])
        .iter()
        .map(|point| {
            Some(WarpMarker {
                beat: point["beat"].as_f64()?,
                source_frame: point["src"].as_f64()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let mut beats = number(&data["warpBeats"], 0.0);
    let waiting = markers.len() >= 2 && !ndms_session::warp_markers_fit(data);
    if !enabled && (waiting || markers.is_empty() && beats <= 0.0) {
        // The markers of a region that a trim has left wait for that region.
        markers.clear();
        beats = default_beats;
    }
    if markers.len() < 2 {
        if !beats.is_finite() || beats <= 0.0 || source.is_empty() {
            return None;
        }
        markers = vec![
            WarpMarker {
                beat: 0.0,
                source_frame: source.start,
            },
            WarpMarker {
                beat: beats,
                source_frame: source.end,
            },
        ];
    } else {
        markers.sort_by(|a, b| a.source_frame.total_cmp(&b.source_frame));
        beats = markers.last()?.beat;
        if markers[0].beat < 0.0
            || markers[0].source_frame < 0.0
            || !markers.windows(2).all(|pair| {
                pair[0].beat < pair[1].beat && pair[0].source_frame < pair[1].source_frame
            })
        {
            return None;
        }
    }
    Some(ClipWarp { beats, markers })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Warp edits use the shared clip grid and retain the active marker gesture"
)]
pub(super) fn waveform(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    wave: &std::sync::Arc<Waveform>,
    (mut timing, retained): (Timing, Option<&audio_tools::RetainedTime>),
    (position, seek): (f64, &mut Option<f64>),
    playing_bpm: f64,
    settings: &mut GridSettings,
    (show_time, split): (bool, bool),
    drag: &mut Option<MarkerDrag>,
    tools: &mut AudioTools,
    adsr: (&mut Option<audio_view::AdsrDrag>, bool, Option<ClipAdsr>),
    out: &mut Vec<Command>,
) -> Option<GridScale> {
    let meter = audio_tools::local_meter(target);
    let bar = f64::from(project_bar(target.session));
    let ClipContent::Audio { reverse, gain, .. } = target.clip.content else {
        return None;
    };
    let (adsr_drag, adsr_handles, value_preview) = adsr;
    let [begin, end] = timing.window();
    let response = tools.view.show(
        ui,
        audio_tools::Window {
            start: begin,
            end,
            total: timing.warp.beats,
            reversed: reverse,
        },
        wave.frames,
        tools.envelope() || adsr_handles,
        |ui, pixels| {
            settings.control(
                ui,
                GridScale {
                    zoom: pixels / timing.warp.beats,
                    bar,
                },
                true,
            );
        },
    );
    let rect = response.rect;
    let response = response.on_hover_text("Drag a marker to change its beat. Double-click to add or remove a marker. Hold Alt to turn off snap.");
    let tool = tools.tool(ui, &response);
    let envelope = tools.envelope();
    response.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            true,
            if envelope {
                "Audio clip envelope"
            } else {
                "Warp waveform"
            },
        )
    });
    let stamp = target.session.stamp();
    let editable = ClipWarp::edit_bounds(target.data, timing.warp.beats)
        .is_some_and(|[first, last]| first <= begin && end <= last)
        && ClipWarpMode::from_clip(target.data).is_ok();
    let tempo_editable = editable && target.data["warpSourceWindow"].is_null();
    let (focused, escape, down, pressed, alt) = ui.input(|input| {
        (
            input.focused,
            input.key_pressed(Key::Escape),
            input.pointer.primary_down(),
            input.pointer.primary_pressed(),
            input.modifiers.alt,
        )
    });
    let release = audio_view::primary_release(&response);
    let canceled = !focused
        || escape
        || envelope
        || drag
            .as_ref()
            .is_some_and(|active| active.clip != target.id || active.stamp != stamp);
    if canceled
        || !editable
        || adsr_handles
            && drag
                .as_ref()
                .is_some_and(|active| matches!(active.edit, MarkerEdit::Tempo { .. }))
    {
        *drag = None;
    }
    let rate = f64::from(wave.sample_rate);
    let segment_owns_pointer = if let Some(MarkerDrag {
        edit:
            MarkerEdit::Tempo {
                index,
                start_y,
                moved,
            },
        ..
    }) = drag
    {
        let pointer = release.map(|(pos, _)| pos).or_else(|| {
            let pointer = ui.input(|input| input.pointer.interact_pos())?;
            Some(
                ui.ctx()
                    .layer_transform_from_global(response.layer_id)
                    .map_or(pointer, |transform| transform * pointer),
            )
        });
        if let Some(pointer) = pointer {
            let dy = *start_y - pointer.y;
            *moved |= dy.abs() >= 2.0;
            if *moved {
                let bpm = segment_bpm(&timing.warp.markers[*index..=*index + 1], rate);
                let bpm = (bpm + f64::from(dy) * BPM_STEP).clamp(MIN_BPM, MAX_BPM);
                if let Some(next) = timing.with_segment_bpm(*index, bpm, rate) {
                    if release.is_some() {
                        out.push(next.clone().command(target.id));
                    }
                    timing = next;
                }
            }
        }
        if !down || release.is_some() {
            *drag = None;
        }
        true
    } else {
        false
    };
    let [begin, end] = timing.window();
    let total = timing.warp.beats;
    let axis = tools.view.axis(rect, total);
    let grid = EditGrid {
        meter: &meter,
        settings: *settings,
        zoom: axis.pixels_per_unit,
        bar,
    };
    let mut window = audio_tools::Window {
        start: begin,
        end,
        total,
        reversed: reverse,
    };
    let brackets = editable && !adsr_handles && !envelope;
    let trimming = tools.trim(
        &response,
        target,
        &mut window,
        axis,
        Some(grid),
        brackets && !segment_owns_pointer,
    );
    if trimming && release.is_some() && [window.start, window.end] != [begin, end] {
        timing.play_window[0] = window.start;
        if window.end != end {
            timing.play_window[1] = if window.end == total { 0.0 } else { window.end };
        }
        out.push(timing.clone().command(target.id));
    }
    let mapping = &mut timing.warp;
    let mirror = |beat| window.mirror(beat);
    let screen_x = |played| axis.x(played);
    let x = |content| screen_x(mirror(content));
    let played_start = window.played_start();
    let length = window.end - window.start;
    let material = audio_tools::Material::new(target, length, retained);
    let frame = audio_view::AdsrFrame {
        rect: Rect::from_min_max(
            pos2(
                screen_x(played_start) + 5.0,
                rect.top() + super::WAVE_TOP + 5.0,
            ),
            pos2(screen_x(played_start + length) - 5.0, rect.bottom() - 5.0),
        ),
        length: material.shape_length,
    };
    let edit = edit_waveform_adsr(
        &response,
        adsr_drag,
        target,
        frame,
        (adsr_handles, value_preview),
        out,
    );
    let mut commit = false;
    let played_at = |px| axis.at(px);
    let snap = |beat| {
        if alt { beat } else { grid.snap(beat) }
    };
    let nearest = |markers: &[WarpMarker], px: f32| {
        markers
            .iter()
            .map(|mark| (x(mark.beat) - px).abs())
            .enumerate()
            .filter(|(_, distance)| *distance <= 7.0)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(index, _)| index)
    };
    let hit = |px: f32| {
        nearest(&mapping.markers, px).filter(|i| (1..mapping.markers.len() - 1).contains(i))
    };
    let song_at = |at| material.song_beat(at - played_start);
    let envelope_rect = Rect::from_min_max(
        pos2(screen_x(played_start), frame.rect.top()),
        pos2(screen_x(played_start + length), frame.rect.bottom()),
    );
    let edit_frame = audio_tools::Frame {
        rect: envelope_rect,
        visible: envelope_rect,
        grid_start: 0.0,
        material,
        grid,
        clock: None,
    };
    *seek = tools.scrub_waveform(
        &response,
        target,
        edit_frame,
        position,
        |pos, alt| {
            if adsr_handles {
                frame.over_handle(pos, edit.preview, alt)
            } else {
                trimming || editable && hit(pos.x).is_some()
            }
        },
        |px, free| {
            let beat = mirror(played_at(px).clamp(0.0, total));
            let snapped = if free { beat } else { grid.snap(beat) };
            song_at(mirror(snapped))
        },
    );
    let position = seek.unwrap_or(position);
    if edit.owns_pointer || canceled || tools.scrubbing() || adsr_handles || trimming {
        *drag = None;
    } else if !segment_owns_pointer
        && tool == Tool::Split
        && response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
        && pointer.y >= rect.top() + super::TIME_HEADER
    {
        response.request_focus();
        let at = mirror(snap(mirror(played_at(pointer.x))));
        audio_tools::split(target, song_at(at), out);
    } else if editable && !segment_owns_pointer {
        if response.clicked_by(PointerButton::Primary) {
            response.request_focus();
        }
        if pressed
            && response.is_pointer_button_down_on()
            && tool == Tool::Erase
            && let Some(pointer) = response.interact_pointer_pos()
            && pointer.y >= rect.top() + super::TIME_HEADER
        {
            response.request_focus();
            tools.marker = None;
            *drag = Some(MarkerDrag {
                clip: target.id,
                stamp,
                edit: MarkerEdit::Erase {
                    last: pointer.x,
                    indices: Default::default(),
                },
            });
        }
        // AudioClipEditorView.cs:1397. A press picks a marker, either end included, or drops the pick.
        if pressed
            && response.is_pointer_button_down_on()
            && let Some(pointer) = response.interact_pointer_pos()
            && pointer.y >= rect.top() + super::TIME_HEADER
            && (tool == Tool::Select || tool == Tool::Draw && hit(pointer.x).is_some())
        {
            tools.marker = nearest(&mapping.markers, pointer.x).map(|index| (target.id, index));
        }
        let clicked = if tool == Tool::Select {
            response.double_clicked()
        } else {
            response.clicked()
        };
        if clicked
            && matches!(tool, Tool::Select | Tool::Draw)
            && let Some(pointer) = response.interact_pointer_pos()
        {
            if let Some(index) = hit(pointer.x) {
                if tool == Tool::Select {
                    mapping.markers.remove(index);
                    commit = true;
                }
            } else {
                let beat = snap(mirror(played_at(pointer.x).clamp(0.0, total)));
                let index = mapping.markers.partition_point(|mark| mark.beat < beat);
                if index > 0 && index < mapping.markers.len() && beat < mapping.markers[index].beat
                {
                    let source_frame = source_at(&mapping.markers, beat);
                    mapping
                        .markers
                        .insert(index, WarpMarker { beat, source_frame });
                    commit = true;
                }
            }
        } else if response.drag_started_by(PointerButton::Primary)
            && matches!(tool, Tool::Select | Tool::Draw)
            && let Some(index) = ui
                .input(|input| input.pointer.press_origin())
                .and_then(|pos| hit(pos.x))
        {
            response.request_focus();
            *drag = Some(MarkerDrag {
                clip: target.id,
                stamp,
                edit: MarkerEdit::Move(index),
            });
        }
        if let Some(active) = drag.as_mut()
            && let Some(pointer) = release
                .map(|(pointer, _)| pointer)
                .or_else(|| down.then(|| response.interact_pointer_pos()).flatten())
        {
            match &mut active.edit {
                MarkerEdit::Move(index) => {
                    let lo = mapping.markers[*index - 1].beat;
                    let hi = mapping.markers[*index + 1].beat;
                    let gap = ((hi - lo) / 4.0).min(1e-3);
                    let beat = snap(mirror(played_at(pointer.x).clamp(0.0, total)))
                        .clamp(lo + gap, hi - gap);
                    if beat > lo && beat < hi && beat != mapping.markers[*index].beat {
                        mapping.markers[*index].beat = beat;
                        commit = release.is_some();
                    }
                }
                MarkerEdit::Tempo { .. } => unreachable!("tempo gesture handled above"),
                MarkerEdit::Erase { last, indices } => {
                    let low = last.min(pointer.x) - 7.0;
                    let high = last.max(pointer.x) + 7.0;
                    let end = mapping.markers.len() - 1;
                    indices.extend(mapping.markers.iter().enumerate().filter_map(|(i, mark)| {
                        (i > 0 && i < end && (low..=high).contains(&x(mark.beat))).then_some(i)
                    }));
                    *last = pointer.x;
                    let mut i = 0;
                    mapping.markers.retain(|_| {
                        let keep = !indices.contains(&i);
                        i += 1;
                        keep
                    });
                    commit = release.is_some() && !indices.is_empty();
                }
            }
        }
        if !down || release.is_some() {
            *drag = None;
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 4.0, themed(WELL));
    let left = played_at(rect.left());
    let right = played_at(rect.right());
    if envelope {
        edit_frame.paint_grid(&painter);
    } else {
        let lines = grid.lines(
            mirror(left).min(mirror(right)),
            mirror(left).max(mirror(right)),
            PhraseBars::Off,
        );
        for beat in lines
            .subdivisions
            .into_iter()
            .chain(lines.bars.into_iter().map(|(_, beat)| beat))
        {
            painter.vline(x(beat), rect.y_range(), Stroke::new(1.0, themed(GRID)));
        }
    }
    let wave_area = super::wave_area(&painter, rect);
    let strip = rect.top() + super::TIME_HEADER;
    let shown = tools.envelopes(&response, target, edit_frame, position, out);
    let source = |x| source_at(&mapping.markers, mirror(played_at(x)));
    let (detail, base) = tools
        .detail
        .visible(target, wave, &painter, wave_area, source);
    audio_view::waveform_with_envelope(
        &painter,
        wave_area,
        detail,
        audio_view::WaveLook {
            style: WaveformStyle::Smooth,
            ink: track_color(target.track.color),
            shaped: edit.preview != ClipAdsr::default() || !shown.volume.is_empty(),
            split,
        },
        |x| source(x) - base,
        |x| {
            let played = played_at(x) - played_start;
            let level = if (0.0..=length).contains(&played) {
                material.gain(edit.preview, played, adsr_handles)
                    * audio_tools::volume_at(&shown.volume, played)
            } else {
                1.0
            };
            gain as f32 * level
        },
    );
    material.paint_adsr(&painter, frame, &edit, adsr_handles, playing_bpm);
    paint_audio_ruler(
        &painter,
        rect,
        target.song,
        show_time,
        [song_at(left), song_at(right)],
        |beat| screen_x(played_start + material.local_beat(beat)),
    );
    if let Some(local) = material.position(position) {
        painter.vline(
            screen_x(played_start + local),
            rect.y_range(),
            Stroke::new(1.0, themed(AMBER)),
        );
    }
    let hovered = response
        .hover_pos()
        .filter(|_| editable && !envelope && !adsr_handles && !trimming)
        .map(|pointer| pointer.x);
    let picked = tools
        .marker
        .filter(|(clip, _)| *clip == target.id)
        .map(|(_, index)| index);
    for (index, mark) in mapping.markers.iter().enumerate() {
        if !rect.expand(6.).x_range().contains(x(mark.beat)) {
            continue;
        }
        // AudioClipEditorView.cs:1893-1912: a marker is a triangle that stays inside the view.
        // It is neutral until the hand is on it, and the picked one has a line through the wave.
        let at = x(mark.beat).clamp(
            rect.left() + 5.0,
            (rect.right() - 5.0).max(rect.left() + 5.0),
        );
        let picked = picked == Some(index);
        if picked {
            painter.vline(
                at,
                wave_area.y_range(),
                Stroke::new(1.0, role_color("AccentDim", themed(AMBER))),
            );
        }
        let hot = picked || hovered.is_some_and(|px| (x(mark.beat) - px).abs() <= 7.0);
        let top = strip + 6.0;
        painter.add(egui::Shape::convex_polygon(
            vec![
                pos2(at - 5.0, top),
                pos2(at + 5.0, top),
                pos2(at, top + 8.0),
            ],
            themed(if hot { AMBER } else { MUTED }),
            Stroke::NONE,
        ));
    }
    if brackets {
        window.paint(&painter, wave_area, axis);
    }
    if !envelope && !adsr_handles && rate > 0.0 {
        let stamp = target.session.stamp();
        let mapping = &timing.warp;
        let segments = mapping.markers.len() - 1;
        for screen_index in 0..segments {
            let index = if reverse {
                segments - 1 - screen_index
            } else {
                screen_index
            };
            let pair = &mapping.markers[index..=index + 1];
            let (a, b) = (x(pair[0].beat), x(pair[1].beat));
            if (b - a).abs() < SEGMENT_CHIP_MIN_WIDTH || !rect.x_range().contains(a.midpoint(b)) {
                continue;
            }
            let bpm = segment_bpm(pair, rate);
            if !bpm.is_finite() {
                continue;
            }
            let size = vec2(68.0, ui.spacing().interact_size.y);
            let bounds =
                Rect::from_center_size(pos2((a + b) / 2.0, strip + 2.0 + size.y / 2.0), size);
            let builder = UiBuilder::new()
                .id_salt((
                    "segment-bpm",
                    target.id,
                    stamp.generation,
                    stamp.revision,
                    index,
                ))
                .max_rect(bounds);
            let mut chip = ui.new_child(if tempo_editable {
                builder
            } else {
                builder.disabled()
            });
            chip.set_clip_rect(bounds.intersect(ui.clip_rect()).intersect(rect));
            chip.spacing_mut().interact_size.x = size.x;
            let mut value = bpm;
            let response = chip
                .add(
                    egui::DragValue::new(&mut value)
                        .speed(0.0)
                        .fixed_decimals(2)
                        .custom_parser(parse_bpm)
                        .update_while_editing(false),
                )
                .on_hover_cursor(egui::CursorIcon::ResizeVertical)
                .on_hover_text("Segment BPM. Drag up or down to adjust, or click to enter BPM.");
            let label = format!("Warp segment {} BPM", index + 1);
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_label(label));
            if canceled || !tempo_editable || edit.owns_pointer || commit {
                continue;
            }
            if pressed
                && response.is_pointer_button_down_on()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                *drag = Some(MarkerDrag {
                    clip: target.id,
                    stamp,
                    edit: MarkerEdit::Tempo {
                        index,
                        start_y: pointer.y,
                        moved: false,
                    },
                });
            }
            if !segment_owns_pointer
                && !response.dragged()
                && !response.drag_stopped()
                && response.changed()
                && (!response.lost_focus()
                    || chip.input(|input| {
                        input.key_pressed(Key::Enter) || input.key_pressed(Key::Tab)
                    }))
                && let Some(next) = timing.with_segment_bpm(index, value, rate)
            {
                out.push(next.command(target.id));
            }
        }
    }
    if !envelope
        && !adsr_handles
        && let Some(mark) = picked.and_then(|index| timing.warp.markers.get(index))
        && rect.expand(6.).x_range().contains(x(mark.beat))
    {
        let beat = song_at(mirror(mark.beat)).max(0.0);
        let at = pos2(x(mark.beat), strip + 3.0);
        paint_marker_position(&painter, rect.right(), at, &target.song.bars, beat);
    }
    tools.paint(&response, edit_frame, &shown);
    if commit {
        out.push(Command::SetAudioClipWarp {
            clip: target.id,
            warp: Some(timing.warp),
        });
    }
    (!adsr_handles).then(|| grid.scale())
}

/// A chip beside the picked marker says where it plays, as bar, beat and quarter of a beat
/// (AudioClipEditorView.cs:1943 and 2131, WaveChip.cs).
fn paint_marker_position(
    painter: &egui::Painter,
    right: f32,
    at: egui::Pos2,
    meters: &ndms_transport::MeterMap,
    beat: f64,
) {
    let bar = meters.bar_at_beat(beat);
    let quarters = ((beat - meters.beat_at_bar(bar)) * 4.0).round() as u32;
    let text = painter.layout_no_wrap(
        format!("{}.{}.{}", bar + 1, quarters / 4 + 1, quarters % 4 + 1),
        crate::theme::numeric(9.0),
        role_color("AccentBright", themed(AMBER)),
    );
    let width = text.size().x + 12.0;
    let left = if at.x + 9.0 + width > right {
        at.x - 9.0 - width
    } else {
        at.x + 9.0
    };
    let chip = Rect::from_min_size(pos2(left, at.y), vec2(width, 16.0));
    let accent = themed(AMBER);
    painter.rect(
        chip.shrink(0.5),
        crate::theme::radius(crate::theme::RadiusStep::Switch, 3),
        role_color("AccentSubtle", themed(PANEL).lerp_to_gamma(accent, 0.16)),
        Stroke::new(
            1.0,
            role_color("BorderBrass", themed(PANEL).lerp_to_gamma(accent, 0.7)),
        ),
        egui::StrokeKind::Middle,
    );
    painter.galley(
        pos2(chip.left() + 6.0, chip.center().y - text.size().y / 2.0),
        text,
        accent,
    );
}

pub(crate) fn play_window(clip: &Value, total: f64) -> [f64; 2] {
    let authored_end = &clip["warpPlayEnd"];
    let end = if authored_end.is_null() {
        0.0
    } else {
        number(authored_end, -1.0)
    };
    let window = ndms_session::warp_play_window(number(&clip["warpPlayStart"], 0.0), end, total);
    [window.start, window.end]
}

/// Where each moment of a Session clip lies in its source file.
pub(crate) struct SlotSource {
    frames: Range<f64>,
    reverse: bool,
    warp: Option<(Vec<WarpMarker>, [f64; 2])>,
}

impl SlotSource {
    /// `None` when the clip has no audible part of a source with this many frames.
    pub(crate) fn read(slot: &Value, length: f64, frames: usize) -> Option<Self> {
        let audio = &slot["audio"];
        let start = number(&audio["sourceOffsetFrames"], 0.).max(0.);
        let end = audio["lengthFrames"]
            .as_u64()
            .filter(|&count| count > 0)
            .map_or(frames as f64, |count| {
                (start + count as f64).min(frames as f64)
            });
        if end <= start {
            return None;
        }
        let warp = (audio["warpEnabled"].as_i64().unwrap_or(0) != 0)
            .then(|| read_mapping(audio, start..end, length, true))
            .flatten()
            .map(|mapping| {
                let window = play_window(audio, mapping.beats);
                (mapping.markers, window)
            });
        Some(Self {
            frames: start..end,
            reverse: audio["reversed"].as_bool().unwrap_or(false),
            warp,
        })
    }

    /// The source frame heard at `phase`, from 0 at the clip's start to 1 at its end.
    pub(crate) fn at(&self, phase: f64) -> f64 {
        let phase = phase.clamp(0., 1.);
        let phase = if self.reverse { 1. - phase } else { phase };
        match &self.warp {
            Some((markers, [from, to])) => source_at(markers, from + phase * (to - from)),
            None => self.frames.start + phase * (self.frames.end - self.frames.start),
        }
    }
}

pub(crate) fn source_at(markers: &[WarpMarker], beat: f64) -> f64 {
    let next = markers.partition_point(|marker| marker.beat <= beat);
    if next == 0 {
        return markers[0].source_frame;
    }
    let a = markers[next - 1];
    let Some(b) = markers.get(next) else {
        return a.source_frame;
    };
    interpolate_source(a, *b, beat)
}

fn interpolate_source(a: WarpMarker, b: WarpMarker, beat: f64) -> f64 {
    let progress = (beat - a.beat) / (b.beat - a.beat);
    a.source_frame + progress * (b.source_frame - a.source_frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2};
    use ndms_project::ProjectDocument;
    use ndms_session::{ClipKind, ProjectSession};
    use serde_json::json;

    use crate::arrangement::Selection;
    use crate::editor::Editor;
    use crate::song::{Assets, Song};

    #[test]
    fn recorded_and_segment_bpm_edit_the_reversed_waveform_and_undo() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Node, Role};

        const SAMPLE: &str = "samples/pulse.wav";
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("tempo.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut frames = vec![[0.0; 2]; 72_000];
        frames[18_000] = [0.6, 0.3];
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        };
        audio.write_wav(&bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"audioClips":[
            {"sample":SAMPLE,"startBeat":0,"lengthFrames":72000,"reversed":true,
                "warpEnabled":1,"warpMode":5,"warpBeats":4.5,"warpPlayStart":0.75,"warpPlayEnd":3.0,
                "warpMarkers":[{"src":0.0,"beat":0.0},{"src":36000.0,"beat":1.5},{"src":72000.0,"beat":4.5}]},
            {"sample":SAMPLE,"startBeat":8,"sourceOffsetFrames":12000,"lengthFrames":48000},
            {"sample":SAMPLE,"startBeat":16,"lengthFrames":72000,"warpEnabled":1,"warpMode":5,"warpBeats":4,
                "warpMarkers":[{"src":0,"beat":0},{"src":72000,"beat":4}],
                "adsr":{"attack":2.0,"decay":0.5,"sustain":0.5,"release":0.25}},
            {"sample":SAMPLE,"startBeat":24,"lengthFrames":48000,"warpEnabled":1,"warpMode":5,"warpBeats":1,
                "warpPlayStart":0.75,"warpPlayEnd":0.9,"warpMarkers":[{"src":0,"beat":0},{"src":48000,"beat":1}]}
        ]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(std::sync::Arc::new(Waveform::from_audio(audio))),
        );
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut editor = Editor::default();
        let mut frame = |session: &ProjectSession, clip, events| {
            let song = Song::read(session, &assets);
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 360.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = editor.show(
                            ui,
                            session,
                            &song,
                            &assets,
                            Some(Selection {
                                track,
                                clip: Some(clip),
                            }),
                            0.0,
                        );
                    });
                },
            );
            (
                output.platform_output.accesskit_update.unwrap().nodes,
                edits,
            )
        };
        let named = |nodes: &[(egui::accesskit::NodeId, Node)], label| {
            nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .cloned()
                .unwrap_or_else(|| panic!("Missing accessible control {label}"))
        };
        let source_field = |nodes: &[(egui::accesskit::NodeId, Node)]| {
            let label = nodes
                .iter()
                .find(|(_, node)| node.role() == Role::Label && node.value() == Some("Tempo"))
                .unwrap()
                .0;
            nodes
                .iter()
                .find(|(_, node)| node.labelled_by().contains(&label))
                .unwrap()
                .1
                .clone()
        };
        let center = |node: &Node| {
            let bounds = node.bounds().unwrap();
            pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            )
        };
        let click = |target| {
            Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        let (nodes, _) = frame(&session, 0, vec![]);
        let warp_panel = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("Warp") && node.supports_action(Action::Click))
            .unwrap()
            .0;
        assert!(frame(&session, 0, vec![click(warp_panel)]).1.is_empty());
        let (nodes, _) = frame(&session, 0, vec![]);
        let (_, first) = named(&nodes, "Warp segment 1 BPM");
        let (_, second) = named(&nodes, "Warp segment 2 BPM");
        assert_eq!(
            (first.numeric_value(), second.numeric_value()),
            (Some(120.0), Some(240.0))
        );
        assert_eq!(source_field(&nodes).numeric_value(), Some(180.0));
        assert!(center(&first).x > center(&second).x);

        let origin = center(&first);
        let destination = origin + vec2(12.0, -40.0);
        let initial = session.document().manifest().clone();
        assert!(
            frame(
                &session,
                0,
                vec![Event::PointerMoved(origin), button(origin, true)]
            )
            .1
            .is_empty()
        );
        let (preview, edits) = frame(&session, 0, vec![Event::PointerMoved(destination)]);
        assert!(edits.is_empty());
        assert_eq!(
            named(&preview, "Warp segment 1 BPM").1.numeric_value(),
            Some(140.0)
        );
        let (restored, edits) = frame(&session, 0, vec![key(Key::Escape)]);
        assert!(edits.is_empty());
        assert_eq!(
            named(&restored, "Warp segment 1 BPM").1.numeric_value(),
            Some(120.0)
        );
        assert!(
            frame(&session, 0, vec![button(destination, false)])
                .1
                .is_empty()
        );
        assert_eq!(session.document().manifest(), &initial);

        assert!(
            frame(
                &session,
                0,
                vec![Event::PointerMoved(origin), button(origin, true)]
            )
            .1
            .is_empty()
        );
        assert!(
            frame(&session, 0, vec![Event::PointerMoved(destination)])
                .1
                .is_empty()
        );
        let (_, edits) = frame(&session, 0, vec![button(destination, false)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(
            changed["warpMarkers"],
            json!([
                {"src":0.0,"beat":0.0},{"src":36000.0,"beat":1.75},{"src":72000.0,"beat":4.75}
            ])
        );
        assert_eq!(changed["warpPlayStart"], 0.75);
        assert_eq!(changed["warpPlayEnd"], 3.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 0, vec![]);
        let field = center(&source_field(&nodes));
        let recorded_destination = field + vec2(30.0, 0.0);
        assert!(
            frame(
                &session,
                0,
                vec![Event::PointerMoved(field), button(field, true)]
            )
            .1
            .is_empty()
        );
        let (preview, edits) = frame(&session, 0, vec![Event::PointerMoved(recorded_destination)]);
        assert!(edits.is_empty());
        assert!(
            named(&preview, "Warp segment 1 BPM")
                .1
                .numeric_value()
                .unwrap()
                > 120.0
        );
        assert!(frame(&session, 0, vec![key(Key::Escape)]).1.is_empty());
        assert!(
            frame(&session, 0, vec![button(recorded_destination, false)])
                .1
                .is_empty()
        );
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 0, vec![]);
        let halve = named(&nodes, "Halve recorded tempo").0;
        let (_, edits) = frame(&session, 0, vec![click(halve)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(
            changed["warpMarkers"],
            json!([
                {"src":0.0,"beat":0.0},{"src":36000.0,"beat":0.75},{"src":72000.0,"beat":2.25}
            ])
        );
        assert_eq!(changed["warpPlayStart"], 0.375);
        assert_eq!(changed["warpPlayEnd"], 1.5);
        let (nodes, _) = frame(&session, 0, vec![]);
        assert_eq!(source_field(&nodes).numeric_value(), Some(90.0));
        let double = named(&nodes, "Double recorded tempo").0;
        let (_, edits) = frame(&session, 0, vec![click(double)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        assert_eq!(session.document().manifest(), &initial);
        session.undo(session.stamp()).unwrap();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 0, vec![]);
        let segment = named(&nodes, "Warp segment 2 BPM").0;
        let set_bpm = |target, bpm| {
            Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::SetValue,
                data: Some(ActionData::NumericValue(bpm)),
            })
        };
        let (_, edits) = frame(&session, 0, vec![set_bpm(segment, 80.0)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(changed["warpBeats"], 2.5);
        assert_eq!(changed["warpPlayStart"], 0.75);
        assert_eq!(changed["warpPlayEnd"], 0.0);
        assert_eq!(
            ndms_session::warped_audio_length(changed, None).unwrap(),
            1.75
        );

        let (nodes, _) = frame(&session, 0, vec![]);
        let segment = named(&nodes, "Warp segment 2 BPM").0;
        let (_, edits) = frame(&session, 0, vec![set_bpm(segment, 240.0)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(changed["warpBeats"], 4.5);
        assert_eq!(changed["warpPlayStart"], 0.75);
        assert_eq!(changed["warpPlayEnd"], 0.0);
        assert_eq!(
            ndms_session::warped_audio_length(changed, None).unwrap(),
            3.75
        );

        let (nodes, _) = frame(&session, 0, vec![]);
        assert_eq!(source_field(&nodes).numeric_value(), Some(200.0));
        let halve = named(&nodes, "Halve recorded tempo").0;
        let (_, edits) = frame(&session, 0, vec![click(halve)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][0];
        assert_eq!(changed["warpBeats"], 2.25);
        assert_eq!(changed["warpPlayStart"], 0.375);
        assert_eq!(changed["warpPlayEnd"], 0.0);
        for _ in 0..3 {
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 1, vec![]);
        let field = center(&source_field(&nodes));
        assert!(named(&nodes, "Halve recorded tempo").1.is_disabled());
        assert!(
            frame(
                &session,
                1,
                vec![Event::PointerMoved(field), button(field, true)]
            )
            .1
            .is_empty()
        );
        assert!(frame(&session, 1, vec![button(field, false)]).1.is_empty());
        let (_, edits) = frame(&session, 1, vec![Event::Text("90".into()), key(Key::Enter)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][1];
        assert_eq!(changed["warpEnabled"], 1);
        assert_eq!(
            changed["warpMarkers"],
            json!([{"src":12000.0,"beat":0.0},{"src":60000.0,"beat":2.0}])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 3, vec![]);
        let segment = named(&nodes, "Warp segment 1 BPM").0;
        let (_, edits) = frame(&session, 3, vec![set_bpm(segment, 45.00006)]);
        assert_eq!(edits.len(), 1);
        session.apply(session.stamp(), &edits).unwrap();
        let changed = &session.document().manifest()["tracks"][0]["audioClips"][3];
        let total = changed["warpBeats"].as_f64().unwrap();
        assert!(total > 0.75 && total < 0.75001);
        assert_eq!(changed["warpPlayStart"], total - 1e-4);
        assert_eq!(changed["warpPlayEnd"], 0.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &initial);

        let (nodes, _) = frame(&session, 2, vec![]);
        let adsr_panel = nodes
            .iter()
            .find(|(_, node)| node.label() == Some("ADSR") && node.supports_action(Action::Click))
            .unwrap()
            .0;
        assert!(frame(&session, 2, vec![click(adsr_panel)]).1.is_empty());
        let (nodes, _) = frame(&session, 2, vec![]);
        let (_, waveform) = named(&nodes, "Warp waveform");
        let start = pos2(
            center(&waveform).x,
            waveform.bounds().unwrap().y0 as f32 + crate::editor::WAVE_TOP + 5.0,
        );
        let destination = start + vec2(40.0, -10.0);
        assert!(
            frame(
                &session,
                2,
                vec![Event::PointerMoved(start), button(start, true)]
            )
            .1
            .is_empty()
        );
        assert!(
            frame(&session, 2, vec![Event::PointerMoved(destination)])
                .1
                .is_empty()
        );
        let (_, edits) = frame(&session, 2, vec![button(destination, false)]);
        let [Command::SetAudioClipAdsr { clip, adsr }] = edits.as_slice() else {
            panic!("Expected only the attack edit, got {edits:?}");
        };
        assert_eq!(*clip, session.clip_id(track, ClipKind::Audio, 2).unwrap());
        assert!(adsr.attack > 2.0);
        session.apply(session.stamp(), &edits).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"][2]["warpMarkers"],
            initial["tracks"][0]["audioClips"][2]["warpMarkers"]
        );
    }

    #[test]
    fn moving_markers_keeps_source_frames_and_each_selected_warp_mode() {
        const SAMPLE: &str = "samples/pulse.wav";
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("warp.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut frames = vec![[0.0; 2]; 48_000];
        for (i, frame) in frames[22_000..26_000].iter_mut().enumerate() {
            frame[0] = 0.25 * (i as f32 * std::f32::consts::TAU / 96.0).sin();
        }
        frames[24_000][0] = 0.75;
        let input = ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        };
        input.write_wav(&bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"pan":-1,"audioClips":[{
            "sample":SAMPLE,"startBeat":0,"lengthFrames":48000,"warpEnabled":1,"warpMode":0,
            "warpBeats":2,"warpPlayStart":0.125,"warpPlayEnd":1.875,
            "warpMarkers":[{"src":0,"beat":0},{"src":24000,"beat":1},{"src":48000,"beat":2}]
        }]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(std::sync::Arc::new(Waveform::from_audio(input))),
        );
        let mut editor = Editor::default();
        let mut frame = |session: &ProjectSession, events| {
            let song = Song::read(session, &assets);
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 360.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = editor.show(
                            ui,
                            session,
                            &song,
                            &assets,
                            Some(Selection {
                                track,
                                clip: Some(0),
                            }),
                            0.0,
                        );
                    });
                },
            );
            (output, edits)
        };
        let center = |node: &egui::accesskit::Node| {
            let bounds = node.bounds().unwrap();
            pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            )
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let render = |document: &ProjectDocument| {
            ndms_engine::Renderer::prepare(document, 48_000)
                .unwrap()
                .render(48_000, 256)
                .unwrap()
                .frames
        };
        let (screen, _) = frame(&session, vec![]);
        let warp = screen
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.label() == Some("Warp") && node.supports_action(egui::accesskit::Action::Click)
            })
            .expect("Warp section")
            .0;
        let (_, edits) = frame(
            &session,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target: warp,
                    data: None,
                },
            )],
        );
        assert!(edits.is_empty());
        for (code, mode) in ClipWarpMode::ALL.into_iter().enumerate() {
            let name = MODE_LABELS[code];
            if code != 0 {
                let (screen, _) = frame(&session, vec![]);
                let tree = screen.platform_output.accesskit_update.unwrap();
                let label = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::accesskit::Role::Label
                            && node.value() == Some("Warp mode")
                    })
                    .unwrap()
                    .0;
                let chooser = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.labelled_by().contains(&label))
                    .map(|(_, node)| center(node))
                    .unwrap();
                let _ = frame(
                    &session,
                    vec![Event::PointerMoved(chooser), button(chooser, true)],
                );
                let (_, edits) = frame(&session, vec![button(chooser, false)]);
                assert!(edits.is_empty());
                let (screen, _) = frame(&session, vec![]);
                let tree = screen.platform_output.accesskit_update.unwrap();
                let item = tree
                    .nodes
                    .iter()
                    .find(|(_, node)| node.label() == Some(name))
                    .map(|(_, node)| center(node))
                    .unwrap_or_else(|| panic!("warp mode menu did not show {name}"));
                let _ = frame(
                    &session,
                    vec![Event::PointerMoved(item), button(item, true)],
                );
                let (_, edits) = frame(&session, vec![button(item, false)]);
                assert_eq!(edits, [Command::SetAudioClipWarpMode { clip, mode }]);
                session.apply(session.stamp(), &edits).unwrap();
            }
            let (screen, _) = frame(&session, vec![]);
            // The marker that the previous pass moved stays picked.
            let mut lines =
                crate::editor::audio_view_tests::warp_marks(&screen, &[MUTED, AMBER]).into_iter();
            let (left, middle, right) = (
                lines.next().unwrap(),
                lines.next().unwrap(),
                lines.next().unwrap(),
            );
            let destination = left.lerp(right, if code % 2 == 0 { 0.375 } else { 0.75 });
            let before = session.stamp();
            let (_, edits) = frame(
                &session,
                vec![Event::PointerMoved(middle), button(middle, true)],
            );
            assert!(edits.is_empty());
            let (_, edits) = frame(&session, vec![Event::PointerMoved(destination)]);
            assert!(edits.is_empty());
            let (_, edits) = frame(&session, vec![button(destination, false)]);
            let [
                Command::SetAudioClipWarp {
                    clip: edited,
                    warp: Some(mapping),
                },
            ] = edits.as_slice()
            else {
                panic!("expected one committed marker edit: {edits:?}");
            };
            let expected = if code % 2 == 0 { 0.75 } else { 1.5 };
            assert_eq!(*edited, clip);
            assert_eq!(
                mapping.markers[1],
                WarpMarker {
                    beat: expected,
                    source_frame: 24_000.0
                }
            );
            session.apply(before, &edits).unwrap();
            let data = session.document().manifest()["tracks"][0]["audioClips"][0].clone();
            assert_eq!(data["warpMode"], code);
            assert_eq!(data["warpPlayStart"], 0.125);
            assert_eq!(data["warpPlayEnd"], 1.875);
            assert_eq!(data["warpMarkers"][1]["beat"], expected);
            let pcm = render(session.document());
            assert!(pcm[..42_000].iter().any(|frame| frame[0] != 0.0));
            assert!(pcm[42_000..].iter().all(|frame| *frame == [0.0; 2]));
            if mode == ClipWarpMode::RePitch {
                assert_eq!(pcm[33_000], [0.75, 0.0]);
            }
            session.undo(session.stamp()).unwrap();
            let previous = &session.document().manifest()["tracks"][0]["audioClips"][0];
            assert_eq!(previous["warpMode"], code);
            assert_ne!(previous["warpMarkers"][1]["beat"], expected);
            session.redo(session.stamp()).unwrap();
        }

        let pcm = render(session.document());
        let destination = temp.path().join("saved.nota");
        ndms_storage::save_as(session.document(), &destination).unwrap();
        let saved = ProjectDocument::open(&destination).unwrap();
        assert_eq!(render(&saved), pcm);
    }
}
