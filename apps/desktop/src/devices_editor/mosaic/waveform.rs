// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Waveform marker editing follows MosaicWaveSection.cs at ea4778c2.

use crate::settings::loc;
use std::{
    ops::RangeInclusive,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use eframe::egui::{self, CursorIcon, Event, Key, PointerButton, Rect, Sense, Stroke, pos2, vec2};
use ndms_instruments::{MosaicWaveformSource, MosaicZoneSample};
use ndms_session::{MosaicLoop, MosaicSampleMarker as Marker};

use super::{Command, MosaicEdit, MosaicZoneEdit, ProjectSession, Stamp, Target, Ui, mixer, theme};
use crate::song::Waveform;

type Selection = (Stamp, Target, usize);
type Loaded = Result<Option<Sample>, String>;

#[derive(Default)]
pub(super) struct Editor {
    /// Where the selected zone sounds in its sample, from 0 to 1.
    pub(super) playhead: Option<f32>,
    ready: Option<(Selection, Loaded)>,
    pending: Option<Pending>,
}

struct Pending {
    selection: Selection,
    result: mpsc::Receiver<Loaded>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct Sample {
    waveform: Waveform,
    markers: [f64; 4],
    loop_mode: u8,
    /// Loop crossfade in frames.
    crossfade: f64,
    edges: Option<Edges>,
}

/// The markers after "Snap to zero" and "Trim silence". A marker without a frame stays.
#[derive(Clone, Copy)]
struct Edges {
    snapped: [Option<u32>; 4],
    trimmed: Option<[Option<u32>; 4]>,
}

impl Edges {
    // MosaicWaveSection.cs 77-119. A marker at its default stays there, except for the start.
    fn read(
        len: usize,
        markers: [f64; 4],
        mut read: impl FnMut(&mut dyn FnMut(&[[f32; 2]])) -> Result<(), String>,
    ) -> Result<Option<Self>, String> {
        if len < 2 {
            return Ok(None);
        }
        let position = |marker: f64, default| {
            if marker < 0.0 {
                default
            } else {
                (marker / len as f64).clamp(0.0, 1.0)
            }
        };
        let frame = |position: f64| Some((position * len as f64).round_ties_even() as u32);
        let start = position(markers[0], 0.0);
        let end = position(markers[1], 1.0);
        let window = [
            start,
            end,
            position(markers[2], start),
            position(markers[3], end),
        ];
        let snapped = ndms_instruments::snap_to_zero_with(len, window, &mut read)?;
        let trimmed = ndms_instruments::trim_silence_with(len, read)?;
        Ok(Some(Self {
            snapped: std::array::from_fn(|i| {
                frame(snapped[i]).filter(|&at| i == 0 || markers[i] >= 0.0 && (i == 2 || at > 0))
            }),
            trimmed: trimmed.map(|(start, end)| [frame(start), frame(end), None, None]),
        }))
    }
}

impl Editor {
    /// The zone's loop crossfade, and the buttons that find better places for its markers.
    pub(super) fn tools(
        &self,
        ui: &mut Ui,
        selection: Selection,
        crossfade: f32,
        commands: &mut Vec<Command>,
    ) {
        let (_, target, index) = selection;
        let edges = match &self.ready {
            Some((key, Ok(Some(sample)))) if *key == selection => sample.edges,
            _ => None,
        };
        ui.horizontal(|ui| {
            const NAME: &str = "Loop crossfade (ms)";
            let ms = f64::from(crossfade) * 1000.0;
            // Short fades need the finer steps.
            let speed = 0.25 + 5.0 * (ms / 500.0).min(1.0).sqrt();
            if let Some(ms) = mixer::number(ui, ms, 0.0..=500.0, speed, 1, NAME) {
                commands.push(target.command(MosaicEdit::Zone {
                    index,
                    changes: Some(MosaicZoneEdit {
                        crossfade: Some(ms / 1000.0),
                        ..Default::default()
                    }),
                }));
            }
            ui.add(egui::Label::new(NAME).truncate())
                .on_hover_text(loc("Blends the loop's end into its start (forward loops)"));
        });
        ui.horizontal_wrapped(|ui| {
            for (name, help, frames) in [
                (
                    loc("Snap to zero"),
                    loc("Move Start, End and the loop to the nearest zero crossing"),
                    edges.map(|edges| edges.snapped),
                ),
                (
                    loc("Trim silence"),
                    loc("Move Start and End to where the sound begins and fades out (−48\u{2009}dB)"),
                    edges.and_then(|edges| edges.trimmed),
                ),
            ] {
                if ui
                    .add_enabled(frames.is_some(), egui::Button::new(name))
                    .on_hover_text(help)
                    .clicked()
                    && let Some(frames) = frames
                {
                    commands.push(target.command(MosaicEdit::ZoneSampleMarkers { index, frames }));
                }
            }
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selection: Selection,
        loop_mode: u8,
        commands: &mut Vec<Command>,
    ) {
        if let Some(pending) = &self.pending {
            if pending.selection != selection {
                pending.cancelled.store(true, Ordering::Relaxed);
            }
            let result = match pending.result.try_recv() {
                Ok(sample) => Some(sample),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Waveform worker stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                if !pending.cancelled.load(Ordering::Relaxed) {
                    self.ready = Some((pending.selection, result));
                }
                self.pending = None;
            }
        }
        if let Some((key, result)) = &self.ready
            && *key == selection
        {
            match result {
                Ok(Some(sample)) => {
                    ui.push_id(selection.0.revision, |ui| {
                        sample.show(ui, selection, self.playhead, commands)
                    });
                }
                Ok(None) => {
                    empty(ui, loop_mode, "Sample unavailable");
                }
                Err(error) => {
                    empty(ui, loop_mode, "Waveform unavailable").on_hover_text(error);
                }
            }
            return;
        }

        self.ready = None;
        if self.pending.is_none() {
            let (sender, receiver) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let worker_cancelled = Arc::clone(&cancelled);
            let snapshot = session.command_snapshot();
            let ctx = ui.ctx().clone();
            let (_, target, zone) = selection;
            let started = std::thread::Builder::new()
                .name("ndms-mosaic-waveform".into())
                .spawn(move || {
                    let result = match target {
                        Target::Track { track, .. } => snapshot.mosaic_zone_sample(track, zone),
                        Target::Rack {
                            rack,
                            outer_chain,
                            chain,
                        } => snapshot.rack_mosaic_zone_sample_at(rack, outer_chain, chain, zone),
                    };
                    let result = result
                        .map_err(|error| error.to_string())
                        .and_then(|sample| {
                            sample
                                .map(|sample| Sample::load(sample, &worker_cancelled))
                                .transpose()
                        });
                    let _ = sender.send(result);
                    ctx.request_repaint();
                });
            match started {
                Ok(_) => {
                    self.pending = Some(Pending {
                        selection,
                        result: receiver,
                        cancelled,
                    })
                }
                Err(error) => {
                    self.ready = Some((selection, Err(error.to_string())));
                    ui.ctx().request_repaint();
                }
            }
        }
        empty(ui, loop_mode, "Loading waveform…");
    }
}

/// The section without a waveform. It keeps its size, so that what follows it stays in place
/// when the waveform arrives. MosaicWaveSection.cs 73 and 74.
fn empty(ui: &mut Ui, loop_mode: u8, text: &str) -> egui::Response {
    ui.add_enabled_ui(false, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label("Loop");
            for (mode, label) in MODES {
                let _ = ui.selectable_label(loop_mode == mode as u8, label);
            }
        });
        let size = vec2(ui.available_width(), HEIGHT);
        let (bounds, response) = ui.allocate_exact_size(size, Sense::hover());
        let line = Stroke::new(1.0, theme::color(theme::WELL));
        let painter = ui.painter();
        painter.rect_stroke(bounds, 3.0, line, egui::StrokeKind::Inside);
        painter.text(
            bounds.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::TextStyle::Body.resolve(ui.style()),
            theme::color(theme::MUTED),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, false, text));
        for (_, name) in shown_markers(loop_mode) {
            ui.horizontal(|ui| {
                ui.label("–");
                ui.add(egui::Label::new(*name).truncate());
            });
        }
        response
    })
    .inner
}

const HEIGHT: f32 = 96.0;
const MODES: [(MosaicLoop, &str); 3] = [
    (MosaicLoop::Off, "Off"),
    (MosaicLoop::Forward, "Forward"),
    (MosaicLoop::PingPong, "Ping-pong"),
];
const MARKERS: [(Marker, &str); 4] = [
    (Marker::Start, "Sample start"),
    (Marker::End, "Sample end"),
    (Marker::LoopStart, "Loop start"),
    (Marker::LoopEnd, "Loop end"),
];

/// The loop has markers only while it is on.
fn shown_markers(loop_mode: u8) -> &'static [(Marker, &'static str)] {
    &MARKERS[..if loop_mode == 0 { 2 } else { 4 }]
}

#[derive(Clone, Copy)]
struct Drag {
    marker: Marker,
    origin: f32,
    frame: u64,
}

impl Sample {
    fn load(sample: MosaicZoneSample, cancelled: &AtomicBool) -> Result<Self, String> {
        let markers = sample.markers;
        let (waveform, edges) = match sample.source {
            MosaicWaveformSource::Audio(audio) => (
                Waveform::from_frames(audio.sample_rate, &audio.frames),
                Edges::read(audio.frames.len(), markers, |feed| {
                    feed(&audio.frames);
                    Ok(())
                })?,
            ),
            MosaicWaveformSource::Wav(path) => {
                let waveform = Waveform::from_wav(&path, cancelled)?;
                let edges = Edges::read(waveform.frames, markers, |feed| {
                    Waveform::read_wav(&path, cancelled, feed)
                })?;
                (waveform, edges)
            }
        };
        Ok(Self {
            crossfade: f64::from(sample.crossfade) * f64::from(waveform.sample_rate),
            waveform,
            markers,
            loop_mode: sample.loop_mode,
            edges,
        })
    }

    fn show(
        &self,
        ui: &mut Ui,
        (_, target, index): Selection,
        playhead: Option<f32>,
        commands: &mut Vec<Command>,
    ) {
        let mut edit = None;
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Loop"));
            for (mode, label) in MODES {
                if ui
                    .selectable_label(self.loop_mode == mode as u8, label)
                    .clicked()
                    && self.loop_mode != mode as u8
                {
                    edit = Some(MosaicEdit::Zone {
                        index,
                        changes: Some(MosaicZoneEdit {
                            loop_mode: Some(mode),
                            ..Default::default()
                        }),
                    });
                }
            }
        });

        let frame_count = self.waveform.frames as f64;
        if frame_count <= 1.0 {
            ui.label(loc("Sample is too short for range editing"));
            commands.extend(edit.map(|edit| target.command(edit)));
            return;
        }
        let looping = self.loop_mode != 0;
        let markers = shown_markers(self.loop_mode);
        let initial = effective_markers(self.markers, frame_count);
        let (bounds, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click_and_drag());
        let plot = bounds.shrink(7.0);
        if plot.is_positive() {
            let x = |frame| egui::lerp(plot.x_range(), (frame / frame_count) as f32);
            let id = response.id.with("marker-drag");
            let frame = ui.ctx().cumulative_frame_nr();
            let hit = |point: egui::Pos2| {
                let lane = if looping && point.y > plot.center().y {
                    2..4
                } else {
                    0..2
                };
                lane.map(|i| (MARKERS[i].0, (point.x - x(initial[i])).abs()))
                    .filter(|(_, distance)| *distance <= 7.0)
                    .min_by(|(_, a), (_, b)| a.total_cmp(b))
                    .map(|(marker, _)| marker)
            };
            let cancel = !response.enabled()
                || !ui.is_rect_visible(bounds)
                || ui.input(|input| {
                    !input.focused
                        || input.events.contains(&Event::PointerGone)
                        || input.events.contains(&Event::WindowFocused(false))
                        || input.key_pressed(Key::Escape)
                });
            let mut preview = self.markers;
            let mut active = false;
            let previous = ui.data_mut(|data| {
                let drag = data.get_temp::<Drag>(id);
                data.remove::<Drag>(id);
                drag.filter(|drag| frame.saturating_sub(drag.frame) <= 1)
            });
            if !cancel {
                let pointer = response.interact_pointer_pos();
                if response.double_clicked_by(PointerButton::Primary)
                    || response.clicked_by(PointerButton::Primary) && ui.input(|i| i.modifiers.alt)
                {
                    if let Some(marker) = pointer.and_then(hit)
                        && self.markers[marker as usize]
                            != if marker == Marker::Start { 0.0 } else { -1.0 }
                    {
                        edit = Some(MosaicEdit::ZoneSampleMarker {
                            index,
                            marker,
                            frame: None,
                        });
                    }
                } else {
                    let mut drag = previous;
                    if response.drag_started_by(PointerButton::Primary)
                        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                        && let Some(marker) = hit(origin)
                    {
                        drag = Some(Drag {
                            marker,
                            origin: origin.x,
                            frame,
                        });
                    }
                    if let (Some(mut drag), Some(pointer)) = (drag, pointer) {
                        let marker = drag.marker;
                        let initial_value = initial[marker as usize];
                        let delta =
                            f64::from((pointer.x - drag.origin) / plot.width()) * frame_count;
                        let limits = marker_limits(marker, initial, frame_count);
                        if !limits.is_empty() && delta != 0.0 {
                            let value = (initial_value + delta)
                                .round()
                                .clamp(*limits.start(), *limits.end());
                            preview[marker as usize] = value;
                            if response.drag_stopped_by(PointerButton::Primary)
                                && value != initial_value
                            {
                                edit = Some(MosaicEdit::ZoneSampleMarker {
                                    index,
                                    marker,
                                    frame: Some(value as u32),
                                });
                            }
                        }
                        if response.dragged_by(PointerButton::Primary) {
                            active = true;
                            drag.frame = frame;
                            ui.data_mut(|data| data.insert_temp(id, drag));
                            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                        }
                    } else if response.hover_pos().and_then(hit).is_some() {
                        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    }
                }
            }
            let shown = effective_markers(preview, frame_count);
            self.draw(ui, bounds, plot, shown, looping);
            if let Some(at) = playhead {
                ui.painter().vline(
                    egui::lerp(plot.x_range(), at),
                    plot.y_range(),
                    Stroke::new(1.0, theme::color(theme::INK)),
                );
            }
            ui.push_id(id.with("marker-values"), |ui| {
                for &(marker, name) in markers {
                    let limits = marker_limits(marker, initial, frame_count);
                    ui.add_enabled_ui(!active && !limits.is_empty(), |ui| {
                        ui.horizontal(|ui| {
                            let value = shown[marker as usize];
                            if let Some(next) = mixer::number(ui, value, limits, 1.0, 0, name)
                                && next.round() != value
                            {
                                edit = Some(MosaicEdit::ZoneSampleMarker {
                                    index,
                                    marker,
                                    frame: Some(next.round() as u32),
                                });
                            }
                            ui.add(egui::Label::new(name).truncate());
                        });
                    });
                }
            });
        }
        commands.extend(edit.map(|edit| target.command(edit)));
    }

    fn draw(&self, ui: &Ui, bounds: Rect, plot: Rect, markers: [f64; 4], looping: bool) {
        let painter = ui.painter();
        let frames = self.waveform.frames;
        let x = |frame| egui::lerp(plot.x_range(), (frame / frames as f64) as f32);
        painter.rect_filled(bounds, 3.0, theme::color(theme::WELL));
        let [start, end, loop_start, loop_end] = markers.map(x);
        let shade = |left, right, color| {
            painter.rect_filled(
                Rect::from_min_max(pos2(left, plot.top()), pos2(right, plot.bottom())),
                0.0,
                color,
            );
        };
        // Nota shows the Sampler wave here (MosaicWaveSection.cs:28, SamplerViews.cs:513-603).
        let ink = theme::role("VizInk");
        shade(start, end, ink.gamma_multiply_u8(0x14));
        if looping {
            shade(
                loop_start,
                loop_end,
                theme::role("Accent").gamma_multiply_u8(0x1C),
            );
            // Only a forward loop has a crossfade, of at most half its length.
            let fade = self.crossfade.min((markers[3] - markers[2]) / 2.0);
            if self.loop_mode == 1 && fade > 0.0 {
                shade(
                    x(markers[3] - fade),
                    loop_end,
                    theme::color(theme::SOLO).gamma_multiply(0.3),
                );
            }
        }
        let columns = (plot.width().ceil() as usize).clamp(1, 1200);
        for i in 0..columns {
            let left = i * frames / columns;
            let right = ((i + 1) * frames).div_ceil(columns);
            let [low, high] = self.waveform.peaks(left, right);
            let at = egui::lerp(plot.x_range(), (i as f32 + 0.5) / columns as f32);
            let y = |v: f32| plot.center().y - v.clamp(-1.0, 1.0) * plot.height() * 0.5;
            painter.line_segment(
                [pos2(at, y(low)), pos2(at, y(high))],
                Stroke::new(
                    1.0,
                    if (start..=end).contains(&at) {
                        ink
                    } else {
                        ink.gamma_multiply_u8(0x40)
                    },
                ),
            );
        }
        let handle = |at, y, opposite, color| {
            painter.line_segment([pos2(at, y), pos2(at, opposite)], Stroke::new(1.5, color));
            painter.circle_filled(pos2(at, y), 3.0, color);
        };
        for at in [start, end] {
            handle(at, plot.top(), plot.bottom(), theme::role("TextSecondary"));
        }
        if looping {
            for at in [loop_start, loop_end] {
                let color = theme::role("AccentBright").gamma_multiply_u8(0xB0);
                handle(at, plot.bottom(), plot.top(), color);
            }
        }
    }
}

fn effective_markers([start, end, loop_start, loop_end]: [f64; 4], frames: f64) -> [f64; 4] {
    let start = start.clamp(0.0, frames - 1.0);
    let end = if end > 0.0 {
        end.clamp(start + 1.0, frames)
    } else {
        frames
    };
    let loop_start = loop_start.clamp(start, end - 1.0);
    let loop_end = if loop_end > 0.0 {
        loop_end.clamp(loop_start + 1.0, end)
    } else {
        end
    };
    [start, end, loop_start, loop_end]
}

fn marker_limits(
    marker: Marker,
    [start, end, loop_start, loop_end]: [f64; 4],
    frames: f64,
) -> RangeInclusive<f64> {
    match marker {
        Marker::Start => 0.0..=(end - 1.0).floor(),
        Marker::End => (start + 1.0).ceil()..=frames,
        Marker::LoopStart => start.ceil()..=(loop_end - 1.0).floor(),
        Marker::LoopEnd => (loop_start + 1.0).ceil()..=end.floor(),
    }
}
