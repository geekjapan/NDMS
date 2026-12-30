// SPDX-License-Identifier: AGPL-3.0-only
// Take lanes follow Nota ArrangementView.Takes.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::HashSet;

use super::*;

const HEIGHT: f32 = 36.;
pub(super) const DISCLOSURE_WIDTH: f32 = 34.;

#[derive(Default)]
pub(super) struct Lanes {
    open: HashSet<TrackId>,
    swipe: Option<Swipe>,
}

#[derive(Clone, Copy)]
struct Swipe {
    track: TrackId,
    take: i32,
    start: f64,
    stamp: Stamp,
}

fn takes<'a>(session: &'a ProjectSession, track: &Track) -> &'a [Value] {
    if track.kind == "Audio" {
        crate::song::array(&session.document().manifest()["tracks"][track.number - 1]["takes"])
    } else {
        &[]
    }
}

impl Lanes {
    pub(super) fn finish_swipe(&mut self) {
        self.swipe = None;
    }

    pub(super) fn height(&self, session: &ProjectSession, track: &Track) -> f32 {
        if self.open.contains(&track.id) {
            takes(session, track).len() as f32 * HEIGHT
        } else {
            0.
        }
    }

    pub(super) fn sync(&mut self, session: &ProjectSession, ui: &Ui) {
        self.open.retain(|&track| {
            session.track_index(track).is_some_and(|index| {
                !crate::song::array(&session.document().manifest()["tracks"][index]["takes"])
                    .is_empty()
            })
        });
        if self
            .swipe
            .is_some_and(|swipe| swipe.stamp != session.stamp())
            || ui.input(|input| input.key_pressed(egui::Key::Escape))
        {
            self.swipe = None;
        }
    }

    pub(super) fn disclosure(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: &Track,
        header: Rect,
        y: f32,
    ) -> bool {
        let count = takes(session, track).len();
        if count == 0 || header.width() < DISCLOSURE_WIDTH {
            return false;
        }
        let open = self.open.contains(&track.id);
        let label = if open {
            format!("Hide takes for {}", track.title)
        } else {
            format!("Show {count} takes for {}", track.title)
        };
        let rect = Rect::from_min_size(
            pos2(header.right() - DISCLOSURE_WIDTH, y - 9.),
            vec2(DISCLOSURE_WIDTH - 2., 18.),
        );
        let response = ui
            .push_id(("disclose-takes", track.id), |ui| {
                ui.place(
                    rect,
                    Button::new(format!("{} {count}", if open { "▾" } else { "▸" })),
                )
            })
            .inner
            .on_hover_text(&label);
        response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, open, &label));
        if response.clicked() {
            if open {
                self.open.remove(&track.id);
            } else {
                self.open.insert(track.id);
            }
            ui.ctx().request_repaint();
        }
        true
    }
}

impl Arrangement {
    #[expect(
        clippy::too_many_arguments,
        reason = "Take lanes share the Arrangement row and clock"
    )]
    pub(super) fn take_lanes(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        track: &Track,
        assets: &Assets,
        columns: Columns,
        bounds: Rect,
        scale: Scale<'_>,
        commands: &mut Vec<Command>,
    ) {
        if !bounds.is_positive() || !ui.is_rect_visible(bounds) {
            return;
        }
        let row = &session.document().manifest()["tracks"][track.number - 1];
        let frozen = row["frozenState"]
            .as_str()
            .is_some_and(|state| !state.is_empty());
        for (index, take) in takes(session, track).iter().enumerate() {
            let Some(id) = take["id"]
                .as_i64()
                .and_then(|id| i32::try_from(id).ok())
                .filter(|&id| id > 0)
            else {
                continue;
            };
            let lane = Rect::from_min_size(
                bounds.min + vec2(0., HEIGHT * index as f32),
                vec2(bounds.width(), HEIGHT),
            );
            if !ui.is_rect_visible(lane) {
                continue;
            }
            let (header, canvas) = columns.split(lane);
            let number = take["number"]
                .as_u64()
                .filter(|&n| n > 0)
                .unwrap_or(index as u64 + 1);
            let label = format!("Take {number}");
            let response = ui.interact(
                lane,
                ui.id().with((
                    "take-lane",
                    track.id,
                    id,
                    session.stamp().generation,
                    session.stamp().revision,
                )),
                Sense::click_and_drag(),
            );
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, !frozen, &label));
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_has_popup(egui::accesskit::HasPopup::Menu);
            });
            let keyboard = response.has_focus()
                && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
            let menu = if response.secondary_clicked() || keyboard {
                Some(egui::SetOpenCommand::Bool(true))
            } else if response.clicked() {
                Some(egui::SetOpenCommand::Bool(false))
            } else {
                None
            };
            egui::Popup::menu(&response)
                .anchor(header)
                .open_memory(menu)
                .show(|ui| {
                    menu::header(ui, &label, None, "");
                    for (label, command) in [
                        (
                            "Use whole take",
                            Command::CompAudioTake {
                                track: track.id,
                                take_id: id,
                                beats: None,
                            },
                        ),
                        (
                            "Flatten takes",
                            Command::FlattenAudioTakes { track: track.id },
                        ),
                        (
                            "Delete take",
                            Command::DeleteAudioTake {
                                track: track.id,
                                take_id: id,
                            },
                        ),
                    ] {
                        let (icon, ink) = match command {
                            Command::CompAudioTake { .. } => (menu::Glyph::Tick, None),
                            Command::FlattenAudioTakes { .. } => {
                                (menu::Glyph::Consolidate, Some(themed(DANGER)))
                            }
                            _ => {
                                ui.separator();
                                (menu::Glyph::Trash, Some(themed(DANGER)))
                            }
                        };
                        let button = menu::command(ui, icon, label, ink, !frozen, "");
                        if keyboard && label == "Use whole take" {
                            button.request_focus();
                        }
                        if button.clicked() {
                            commands.push(command);
                            ui.close();
                        }
                    }
                });
            let painter = ui.painter().with_clip_rect(lane);
            painter.rect_filled(header, 0., themed(PANEL));
            if response.has_focus() {
                painter.rect_stroke(
                    header.shrink(1.),
                    2.,
                    Stroke::new(1., themed(AMBER)),
                    StrokeKind::Inside,
                );
            }
            painter.hline(
                lane.x_range(),
                lane.bottom() - 0.5,
                Stroke::new(1., themed(LINE)),
            );
            title(
                painter.with_clip_rect(header),
                header.left_center() + vec2(12., 0.),
                &label,
                (header.width() - 16.).max(0.),
                11.,
                themed(MUTED),
            );

            let Some(waveform) = take["sample"]
                .as_str()
                .and_then(|sample| assets.waveforms.get(sample))
                .and_then(|wave| wave.as_ref().ok())
            else {
                continue;
            };
            let origin = song
                .tempo
                .seconds_at(crate::song::number(&take["originBeat"], 0.));
            let offset = crate::song::number(&take["sourceOffsetFrames"], 0.).max(0.);
            let length = crate::song::number(&take["lengthFrames"], 0.).max(0.);
            let rate = f64::from(waveform.sample_rate);
            let beat_at = |frame| song.tempo.beat_at_seconds(origin + frame / rate);
            let start = beat_at(offset);
            let end = beat_at((offset + length).min(waveform.frames as f64));
            if start >= end {
                continue;
            }
            let frame_at = |x| {
                ((song.tempo.seconds_at(scale.beat(x)) - origin) * rate)
                    .clamp(offset, offset + length)
            };
            let band = |a, b| {
                Rect::from_min_max(
                    pos2(scale.x(a), canvas.top() + 3.),
                    pos2(scale.x(b), canvas.bottom() - 3.),
                )
            };
            let painted = band(start, end);
            let painter = painter.with_clip_rect(canvas);
            let color = track_color(track.color);
            let paint_audio = |part: Rect, strength| {
                if painter.clip_rect().intersects(part) {
                    painter.rect_filled(part, 2., color.gamma_multiply(strength));
                    audio_view::waveform(
                        &painter.with_clip_rect(part),
                        painted,
                        waveform,
                        waveform_style(),
                        themed(INK).gamma_multiply(strength),
                        frame_at,
                        |_| 1.,
                    );
                }
            };
            paint_audio(painted, 0.35);
            for (source, clip) in crate::song::array(&row["audioClips"])
                .iter()
                .zip(&track.clips)
            {
                let frame = crate::song::number(&source["sourceOffsetFrames"], 0.);
                if source["takeId"].as_i64() == Some(i64::from(id))
                    && clip.active
                    && (clip.start - beat_at(frame)).abs() < 1e-4
                {
                    let (a, b) = (clip.start.max(start), clip.end.min(end));
                    if a < b {
                        paint_audio(band(a, b), 0.85);
                    }
                }
            }

            let primary = egui::PointerButton::Primary;
            let (press, pointer, alt) = ui.input(|input| {
                (
                    input.pointer.press_origin(),
                    input.pointer.latest_pos(),
                    input.modifiers.alt,
                )
            });
            let grid = self.edit_grid(song);
            let beat = |x: f32| {
                if alt {
                    scale.beat(x)
                } else {
                    grid.snap(scale.beat(x))
                }
                .clamp(start, end)
            };
            if !frozen
                && response.drag_started_by(primary)
                && let Some(press) = press.filter(|&point| canvas.contains(point))
            {
                self.takes.swipe = Some(Swipe {
                    track: track.id,
                    take: id,
                    stamp: session.stamp(),
                    start: beat(press.x),
                });
            }
            if let Some(swipe) = self
                .takes
                .swipe
                .filter(|swipe| swipe.track == track.id && swipe.take == id)
                && let Some(pointer) = pointer
            {
                let end = beat(pointer.x);
                let beats = [swipe.start.min(end), swipe.start.max(end)];
                if beats[0] < beats[1] {
                    if response.dragged_by(primary) {
                        painter.rect_filled(
                            band(beats[0], beats[1]),
                            2.,
                            themed(SOLO).linear_multiply(0.35),
                        );
                    }
                    if response.drag_stopped_by(primary) {
                        commands.push(Command::CompAudioTake {
                            track: track.id,
                            take_id: id,
                            beats: Some(beats),
                        });
                    }
                }
            }
        }
    }
}
