// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The live note overlay follows Nota RecordPreview.cs at ea4778c2.

use eframe::egui::{self, Color32, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};
use ndms_recording::{RecordingSpan, TakePreview};
use ndms_session::{ProjectSession, SessionTakeKind, TrackId};
use ndms_transport::TempoMap;

use super::{Phase, RecordingState};
use crate::arrangement::Selection;
use crate::studio::SessionSelection;
use crate::theme::{self, AMBER, CANVAS, PANEL, SUBTLE};

#[derive(Clone)]
pub(crate) struct MidiTake {
    pub(crate) track: TrackId,
    pub(crate) scene: Option<usize>,
    pub(crate) start: f64,
    pub(crate) now: f64,
    pub(crate) end: f64,
    notes: Vec<LiveNote>,
}

#[derive(Clone)]
struct LiveNote {
    pitch: u8,
    start: f64,
    end: f64,
    colour_progress: f32,
}

impl RecordingState {
    pub(crate) fn midi_takes(&self, session: &ProjectSession) -> Vec<MidiTake> {
        if !self.capturing() {
            return Vec::new();
        }
        let Ok(tempo) = session.playback_tempo() else {
            return Vec::new();
        };
        if self.active_slot.is_none()
            && let Phase::Capturing(capture) = &self.phase
        {
            let arrangement = capture.arrangement_midi_previews(session, &tempo);
            if !arrangement.is_empty() {
                return arrangement;
            }
        }
        self.live_slot_takes()
            .filter_map(|take| {
                let plan = take.plan;
                if plan.kind != SessionTakeKind::Midi || plan.stamp != session.stamp() {
                    return None;
                }
                let (preview, now) = take.preview()?;
                let elapsed = now.saturating_sub(plan.count_in_frames);
                let relative = |sample: i128| {
                    let frame = (sample - i128::from(plan.count_in_frames))
                        .max(i128::from(plan.start_frame));
                    (tempo.beat_at_sample(frame as f64, plan.rate) - plan.start_beat).max(0.0)
                };
                let notes = MidiTake::notes(&preview, now.into(), plan.rate, relative, None);
                let position = relative(now.into());
                let length = plan
                    .clip_length(&tempo, elapsed)
                    .unwrap_or(4.0)
                    .max(position);
                Some(MidiTake {
                    track: plan.track,
                    scene: Some(plan.scene),
                    start: 0.0,
                    now: position,
                    end: length,
                    notes,
                })
            })
            .collect()
    }
}

impl MidiTake {
    #[cfg(test)]
    pub(super) fn has_midi_notes(&self) -> bool {
        !self.notes.is_empty()
    }

    pub(super) fn arrangement(
        track: TrackId,
        preview: &TakePreview,
        span: RecordingSpan,
        now: i128,
        rate: u32,
        tempo: &TempoMap,
    ) -> Self {
        let begin = span.punch_in.unwrap_or(span.start);
        let (pass, origin) = span.loop_frames.map_or((begin, begin), |step| {
            let first = span
                .project_loop
                .map_or(step, |region| region.start_frame + step - begin);
            let first_end = i128::from(begin) + i128::from(first);
            if now < first_end {
                (begin, begin)
            } else {
                let pass = now - (now - first_end) % i128::from(step);
                (
                    pass as u64,
                    span.project_loop.map_or(begin, |region| region.start_frame),
                )
            }
        });
        let beat = |sample: i128| {
            tempo.beat_at_sample(
                (sample - i128::from(pass) + i128::from(origin)) as f64,
                rate,
            )
        };
        let notes = Self::notes(preview, now, rate, beat, (pass != begin).then_some(pass));
        let start = notes
            .iter()
            .map(|note| note.start)
            .fold(beat(pass.into()), f64::min);
        let now = beat(now);
        Self {
            track,
            scene: None,
            start,
            now,
            end: now,
            notes,
        }
    }

    fn notes(
        preview: &TakePreview,
        now: i128,
        rate: u32,
        beat: impl Fn(i128) -> f64,
        pass: Option<u64>,
    ) -> Vec<LiveNote> {
        preview
            .notes()
            .iter()
            .filter_map(|note| {
                let start = note.start_sample();
                if start > now {
                    return None;
                }
                let end = note.end_sample().unwrap_or(now).min(now);
                let visible_start = pass.map_or(start, |pass| start.max(pass.into()));
                if end < visible_start || visible_start > start && end == visible_start {
                    return None;
                }
                let progress = ((now - start) as f64 / (0.15 * f64::from(rate))).clamp(0.0, 1.0);
                Some(LiveNote {
                    pitch: note.pitch,
                    start: beat(visible_start),
                    end: beat(end),
                    colour_progress: (1.0 - (1.0 - progress).powi(2)) as f32,
                })
            })
            .collect()
    }

    pub(crate) fn editor_target(
        takes: &[Self],
        slot: Option<SessionSelection>,
        arrangement: Option<Selection>,
    ) -> Option<&Self> {
        takes.iter().find(|take| match (slot, take.scene) {
            (Some(SessionSelection::Slot { track, scene }), Some(target)) => {
                track == take.track && scene == target
            }
            (None, None) => arrangement.is_some_and(|s| s.track == take.track && s.clip.is_none()),
            _ => false,
        })
    }

    fn paint_notes(
        &self,
        painter: &Painter,
        color: Color32,
        x: impl Fn(f64) -> f32,
        y: impl Fn(u8) -> f32,
        height: f32,
    ) {
        for note in &self.notes {
            let left = x(note.start);
            let right = x(note.end).max(left + 2.0);
            let rect = Rect::from_min_size(pos2(left, y(note.pitch)), vec2(right - left, height));
            if rect.intersects(painter.clip_rect()) {
                painter.rect_filled(
                    rect,
                    1.0,
                    theme::mix(theme::color(AMBER), color, note.colour_progress),
                );
            }
        }
    }

    pub(crate) fn paint_miniature(
        &self,
        painter: &Painter,
        rect: Rect,
        color: Color32,
        x: impl Fn(f64) -> f32,
    ) {
        if !rect.is_positive() || self.notes.is_empty() {
            return;
        }
        let (low, high) = self.notes.iter().fold((127, 0), |(low, high), note| {
            (low.min(note.pitch), high.max(note.pitch))
        });
        let row = (rect.height() / f32::from(high - low + 1)).clamp(1.0, 3.0);
        let top = rect.center().y - row * f32::from(high - low + 1) * 0.5;
        self.paint_notes(
            &painter.with_clip_rect(rect),
            color,
            x,
            |pitch| top + f32::from(high - pitch) * row,
            (row - 1.0).max(1.0),
        );
    }

    pub(crate) fn piano_roll(&self, ui: &mut Ui, track: &crate::song::Track) {
        ui.label(theme::secondary(format!(
            "{} / Recording MIDI",
            track.title
        )));
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::hover());
        let area = response.rect;
        if area.width() <= 36.0 || area.height() <= 0.0 {
            return;
        }
        let keys = 36.0;
        let row = 13.0;
        let grid = Rect::from_min_max(pos2(area.left() + keys, area.top()), area.max);
        let painter = painter.with_clip_rect(area);
        let top = self
            .notes
            .last()
            .map_or(67, |note| note.pitch.saturating_add(4).min(127));
        let left = self.start.max(self.now - 3.8);
        let x = |beat| grid.left() + ((beat - left) as f32 / 4.0) * grid.width();
        let y = |pitch| area.top() + (i16::from(top) - i16::from(pitch)) as f32 * row;
        for pitch in (0..=top).rev().take((area.height() / row).ceil() as usize) {
            let black = matches!(pitch % 12, 1 | 3 | 6 | 8 | 10);
            let tone = if black { PANEL } else { CANVAS };
            let y = y(pitch);
            painter.rect_filled(
                Rect::from_min_size(pos2(area.left(), y), vec2(area.width(), row)),
                0.0,
                theme::color(tone),
            );
            painter.hline(area.x_range(), y, Stroke::new(1.0, theme::color(SUBTLE)));
            if pitch % 12 == 0 {
                painter.text(
                    pos2(area.left() + 4.0, y + row * 0.5),
                    egui::Align2::LEFT_CENTER,
                    format!("C{}", i16::from(pitch) / 12 - 1),
                    egui::FontId::monospace(10.0),
                    theme::color(theme::MUTED),
                );
            }
        }
        let grid = painter.with_clip_rect(grid);
        for beat in (left.ceil() as i64)..=(left + 4.0).floor() as i64 {
            grid.vline(
                x(beat as f64),
                area.y_range(),
                Stroke::new(1.0, theme::color(SUBTLE)),
            );
        }
        self.paint_notes(&grid, theme::track_color(track.color), x, y, row - 2.0);
        grid.vline(
            x(self.now),
            area.y_range(),
            Stroke::new(1.0, theme::color(AMBER)),
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{Desktop, Workspace, editor::EditorTransport, mixer, settings::Language};
    use ndms_midi::{MidiEvent, MidiEventKind};
    use ndms_project::ProjectDocument;
    use serde_json::json;
    use std::time::{Duration, Instant};

    pub(in crate::record) const TRACK_MENU: crate::arrangement::add_track::TrackMenu<'static> =
        crate::arrangement::add_track::TrackMenu {
            language: Language::English,
            recent: &[],
        };

    pub(in crate::record) fn setup(ctx: &egui::Context) -> Desktop {
        theme::install_offscreen(ctx, false);
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120}, "sceneCount":2,
                "session":{"launchQuant":0},
                "tracks":[
                    {"type":1,"armed":true,"name":"Take"},
                    {"type":1,"armed":true,"name":"Other"},
                    {"type":1,"name":"Unrouted"}
                ]
            }))
            .unwrap();
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.workspace = Some(Workspace::new(document, ctx, false));
        desktop
    }

    pub(in crate::record) fn event(track: usize, released: bool) -> MidiEvent {
        let pitch = 61 + track as u8;
        MidiEvent {
            frame_offset: 0,
            track,
            role: 0,
            channel: 0,
            kind: if released {
                MidiEventKind::NoteOff {
                    note_id: 1,
                    pitch,
                    velocity: 0,
                }
            } else {
                MidiEventKind::NoteOn {
                    note_id: 1,
                    pitch,
                    velocity: 0.8,
                }
            },
        }
    }

    pub(in crate::record) fn frame(
        ctx: &egui::Context,
        color: Color32,
        mut render: impl FnMut(&mut Ui),
    ) -> Vec<Rect> {
        fn collect(shape: &egui::Shape, color: Color32, notes: &mut Vec<Rect>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, color, notes))
                }
                egui::Shape::Rect(rect)
                    if rect.fill == color && (1.0..=11.0).contains(&rect.rect.height()) =>
                {
                    notes.push(rect.rect);
                }
                _ => {}
            }
        }
        let drawn = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 480.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| render(ui));
            },
        );
        let mut notes = Vec::new();
        for shape in &drawn.shapes {
            collect(&shape.shape, color, &mut notes);
        }
        notes
    }

    pub(in crate::record) fn await_take(
        desktop: &Desktop,
        ready: impl Fn(&[MidiTake]) -> bool,
    ) -> Vec<MidiTake> {
        let session = &desktop.workspace.as_ref().unwrap().session;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let takes = desktop.recording.midi_takes(session);
            if ready(&takes) {
                return takes;
            }
            assert!(
                Instant::now() < deadline,
                "capture preview was not published"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn f0694_live_arrangement_and_piano_roll_grow_only_the_recording_take() {
        let ctx = egui::Context::default();
        let mut desktop = setup(&ctx);
        let temp = tempfile::tempdir().unwrap();
        let workspace = desktop.workspace.as_ref().unwrap();
        let generation = workspace.session.stamp().generation;
        let track = workspace.session.track_id(0).unwrap();
        let other = workspace.session.track_id(1).unwrap();
        let color = theme::track_color(workspace.song.track(track).unwrap().color);
        let span = RecordingSpan {
            start: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
        };
        let (mut capture, mut input) = super::super::Capture::synthetic_midi_preview(
            temp.path(),
            &workspace.session,
            span,
            &[1, 0],
            true,
        );
        assert_eq!(input.push_pickup(generation, 3_000, &[event(0, false)]), 1);
        assert_eq!(
            input.push(generation, 2_000, &[event(1, false), event(2, false)]),
            1
        );
        capture.preview_test_clock(12_000);
        desktop.recording.phase = Phase::Capturing(Box::new(capture));
        let first = await_take(&desktop, |takes| {
            takes.len() == 2 && takes.iter().all(|take| take.notes.len() == 1)
        });
        assert_eq!(first[0].track, track);
        assert_eq!(first[0].start, -0.125);
        assert_eq!(first[0].notes[0].pitch, 61);
        assert_eq!(first[1].track, other);
        assert_eq!(first[1].notes[0].pitch, 62);

        let paint = |desktop: &mut Desktop, takes: &[MidiTake], selected: Selection| {
            let workspace = desktop.workspace.as_mut().unwrap();
            workspace.arrangement.select(selected.track);
            let arrangement = frame(&ctx, color, |ui| {
                workspace.arrangement.show(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &workspace.assets,
                    crate::arrangement::ArrangementTransport {
                        beat: takes.first().map_or(0.0, |take| take.now),
                        playing: false,
                        recording: takes,
                        session_recording: &[],
                        pending_audio_track: None,
                    },
                    TRACK_MENU,
                    &mixer::CueOutput::Disabled,
                );
            });
            let piano = frame(&ctx, color, |ui| {
                let commands = workspace.editor.show(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &workspace.assets,
                    Some(selected),
                    EditorTransport {
                        beat: 0.0,
                        arrangement: None,
                        recording: MidiTake::editor_target(takes, None, Some(selected)),
                    },
                );
                assert!(commands.is_empty());
            });
            (arrangement, piano)
        };
        let selected = Selection { track, clip: None };
        let widths = |shapes: (Vec<Rect>, Vec<Rect>)| {
            assert_eq!((shapes.0.len(), shapes.1.len()), (1, 1), "{shapes:?}");
            [shapes.0[0].width(), shapes.1[0].width()]
        };
        let early = widths(paint(&mut desktop, &first, selected));
        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(24_000);
        let later = desktop
            .recording
            .midi_takes(&desktop.workspace.as_ref().unwrap().session);
        let grown = widths(paint(&mut desktop, &later, selected));
        assert!(grown[0] > early[0] && grown[1] > early[1]);
        let wrong = Selection {
            track: other,
            clip: None,
        };
        assert!(paint(&mut desktop, &later, wrong).1.is_empty());

        assert_eq!(input.push(generation, 24_000, &[event(0, true)]), 1);
        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(36_000);
        let released = await_take(&desktop, |takes| {
            takes.first().is_some_and(|take| take.notes[0].end == 1.0)
        });
        assert_eq!(widths(paint(&mut desktop, &released, selected)), grown);
        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.request_stop();
        let workspace = desktop.workspace.as_ref().unwrap();
        let stopped = desktop.recording.midi_takes(&workspace.session);
        assert!(stopped.is_empty());
        assert!(paint(&mut desktop, &stopped, selected).1.is_empty());
        assert_eq!(
            desktop
                .workspace
                .as_ref()
                .unwrap()
                .session
                .stamp()
                .generation,
            generation
        );
        assert!(!desktop.workspace.as_ref().unwrap().session.is_dirty());
    }
}
