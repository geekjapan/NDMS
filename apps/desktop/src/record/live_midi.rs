// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The live note overlay follows Nota RecordPreview.cs at ea4778c2.

use eframe::egui::{self, Color32, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};
use ndms_recording::{MidiReplay, TakeFrame, TakePreview};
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
    pub(crate) target_clip: Option<usize>,
}

#[derive(Clone)]
struct LiveNote {
    pitch: u8,
    start: f64,
    end: f64,
    colour_progress: f32,
}

impl LiveNote {
    /// The note as a loop of `length` beats plays it, cut where the loop starts again.
    fn laps(&self, length: f64) -> impl Iterator<Item = Self> + '_ {
        let first = (self.start / length).floor();
        let last = (self.end / length).ceil().max(first + 1.0);
        (first as u64..last as u64).map(move |lap| {
            let from = lap as f64 * length;
            Self {
                start: (self.start - from).max(0.0),
                end: (self.end - from).min(length),
                ..self.clone()
            }
        })
    }
}

fn colour_progress(age: i128, rate: u32) -> f32 {
    let progress = (age as f64 / (0.15 * f64::from(rate))).clamp(0.0, 1.0);
    (1.0 - (1.0 - progress).powi(2)) as f32
}

#[derive(Default)]
pub(super) struct LoopPreview {
    replay: Option<MidiReplay>,
    pending: Option<std::sync::mpsc::Receiver<Result<ndms_engine::MidiPreview, String>>>,
}

impl crate::Desktop {
    pub(super) fn update_loop_preview(&mut self, ctx: &egui::Context) {
        let active = self.workspace.as_ref().filter(|workspace| {
            matches!(&self.recording.phase, Phase::Capturing(capture)
                if self.recording.active_slot.is_none()
                    && capture.loop_preview_active(workspace.session.stamp()))
        });
        if active.is_none() && self.recording.loop_preview.replay.is_none() {
            return;
        }
        let Some(control) = self.playback.recording_preview_control() else {
            self.recording.loop_preview = LoopPreview::default();
            return;
        };
        let Some(workspace) = active.filter(|workspace| {
            let stamp = workspace.session.stamp();
            let graph = control.snapshot().stamp;
            graph.generation == stamp.generation && graph.revision == stamp.revision
        }) else {
            if self.recording.loop_preview.replay.is_some() {
                control.cancel_midi_preview();
                self.recording.loop_preview = LoopPreview::default();
            }
            return;
        };
        let session = &workspace.session;
        let Phase::Capturing(capture) = &self.recording.phase else {
            return;
        };
        let Some(replay) = capture.loop_midi_replay() else {
            return;
        };
        if let Err(error) = self
            .recording
            .loop_preview
            .update(ctx, control, session, replay)
        {
            self.recording.message = Some(format!("Could not preview recorded MIDI. {error}"));
        }
    }
}

impl LoopPreview {
    #[cfg(test)]
    pub(super) fn wait_for_prepared(&mut self) {
        if let Some(pending) = &mut self.pending {
            super::stepped::wait_for_result(pending);
        }
    }

    fn update(
        &mut self,
        ctx: &egui::Context,
        control: &mut ndms_realtime::Control,
        session: &ProjectSession,
        (replay, input_rate, opening): (MidiReplay, u32, Option<TempoMap>),
    ) -> Result<(), String> {
        let snapshot = control.snapshot();
        if self
            .replay
            .as_ref()
            .is_some_and(|old| old.replace_start() != replay.replace_start())
        {
            // A new Replace pass can silence the preceding pass before the first key-up.
            control.cancel_midi_preview();
            *self = Self::default();
        }
        if let Some(pending) = &self.pending {
            let result = match pending.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err("Preview worker stopped.".into())
                }
            };
            self.pending = None;
            match control.preview_midi(snapshot.stamp, result?) {
                Ok(()) => {}
                Err(ndms_realtime::PublishError::Full) => {
                    control.cancel_midi_preview();
                    self.replay = None;
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        if self.replay.is_some() && control.midi_preview_rejected() {
            control.cancel_midi_preview();
            return Err("The current playback graph cannot preview this take.".into());
        }
        if self
            .replay
            .as_ref()
            .is_some_and(|old| replay.unchanged_since(old))
        {
            return Ok(());
        }
        self.replay = Some(replay.clone());
        let document = session.document().clone();
        let tempo = session.playback_tempo().map_err(|e| e.to_string())?;
        let rate = snapshot.sample_rate;
        let (send, receive) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("recording-preview".into())
            .spawn(move || {
                let result = replay
                    .prepare(&document, opening.as_ref().unwrap_or(&tempo), input_rate)
                    .map_err(|e| e.to_string())
                    .and_then(|candidate| {
                        ndms_engine::MidiPreview::prepare_at_tempo(&candidate, rate, &tempo)
                            .map_err(|e| e.to_string())
                    });
                if send.send(result).is_ok() {
                    ctx.request_repaint();
                }
            })
            .map_err(|e| e.to_string())?;
        self.pending = Some(receive);
        Ok(())
    }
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
                let relative = |sample: i128| take.beats(&tempo, sample);
                let mut notes = MidiTake::notes(&preview, now.into(), plan.rate, relative);
                let mut position = relative(now.into());
                if let Some(length) = plan.overdub_length() {
                    notes = notes.iter().flat_map(|note| note.laps(length)).collect();
                    position %= length;
                }
                let length = (take.length(&tempo, now)).unwrap_or(4.0).max(position);
                Some(MidiTake {
                    track: plan.track,
                    scene: Some(plan.scene),
                    start: 0.0,
                    now: position,
                    end: length,
                    notes,
                    target_clip: None,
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

    #[cfg(test)]
    pub(super) fn note_spans(&self) -> Vec<(f64, f64)> {
        self.notes
            .iter()
            .map(|note| (note.start, note.end))
            .collect()
    }

    pub(super) fn arrangement(
        (session, index): (&ProjectSession, usize),
        preview: &TakePreview,
        // The take's first frame, and the beat that it had when recording was requested.
        (begin, cue, take_frame): (u64, f64, impl Fn(u64) -> Option<TakeFrame>),
        now: i128,
        rate: u32,
        beat: impl Fn(i128) -> f64,
        replace: Option<u64>,
    ) -> Option<Self> {
        let track = session.track_id(index)?;
        let row = &session.document().manifest()["tracks"][index];
        let target_clip =
            ndms_recording::midi_recording_target(crate::song::array(&row["midiClips"]), cue)
                .map(|i| i + crate::song::array(&row["audioClips"]).len());
        let position = take_frame(now.max(0) as u64);
        let cursor = position
            .as_ref()
            .map_or_else(|| beat(now), |p| beat(p.frame.into()));
        let mut start = match position.as_ref().map_or(begin, |p| p.start) {
            first if first == begin => cue,
            lap => beat(lap.into()),
        };
        let mut end = cursor;
        let mut notes = Vec::new();
        for note in preview.notes() {
            let head = note.start_sample();
            // The journal gives a same-sample tap one frame of audible duration.
            let release = note.end_sample().map(|end| end.max(head + 1));
            let stop = release.unwrap_or(now).min(now);
            let mut sample = replace.map_or(head, |cut| head.max(cut.into()));
            if sample > stop || sample > head && sample == stop {
                continue;
            }
            // A held key closes at the loop end and continues at the next loop start.
            loop {
                let frame = sample.max(begin.into()) as u64;
                let Some(part) = take_frame(frame) else {
                    break;
                };
                let boundary = i128::from(frame) + i128::from(part.remaining);
                let until = stop.min(boundary);
                let shift = i128::from(part.frame) - i128::from(frame);
                let left = beat(sample + shift);
                let mut right = beat(until + shift);
                if right <= left && until > sample {
                    // A slower tempo took the playhead back past the start of the note.
                    right = left + ndms_recording::RETURNED_NOTE_BEATS;
                }
                if until == boundary
                    && release != Some(until)
                    && right - left < ndms_recording::MIN_LOOP_HEAD_BEATS
                {
                    if until == stop {
                        break;
                    }
                    sample = until;
                    continue;
                }
                start = start.min(left);
                end = end.max(right);
                notes.push(LiveNote {
                    pitch: note.pitch,
                    start: left,
                    end: right,
                    colour_progress: colour_progress(now - head, rate),
                });
                if until == stop {
                    break;
                }
                sample = until;
            }
        }
        Some(Self {
            track,
            scene: None,
            start,
            now: cursor,
            end,
            notes,
            target_clip,
        })
    }

    fn notes(
        preview: &TakePreview,
        now: i128,
        rate: u32,
        beat: impl Fn(i128) -> f64,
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
                Some(LiveNote {
                    pitch: note.pitch,
                    start: beat(start),
                    end: beat(end),
                    colour_progress: colour_progress(now - start, rate),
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
            (None, None) => arrangement.is_some_and(|s| {
                s.track == take.track && (s.clip.is_none() || s.clip == take.target_clip)
            }),
            _ => false,
        })
    }

    pub(crate) fn pitches(&self) -> impl Iterator<Item = f32> {
        self.notes.iter().map(|note| f32::from(note.pitch))
    }

    /// `place` gives the top and the height of a pitch.
    pub(crate) fn paint_notes(
        &self,
        painter: &Painter,
        color: Color32,
        x: impl Fn(f64) -> f32,
        place: impl Fn(f32) -> (f32, f32),
    ) {
        for note in &self.notes {
            let left = x(note.start);
            let right = x(note.end).max(left + 2.0);
            let (top, height) = place(f32::from(note.pitch));
            let rect = Rect::from_min_size(pos2(left, top), vec2(right - left, height));
            if rect.intersects(painter.clip_rect()) {
                painter.rect_filled(
                    rect,
                    1.0,
                    theme::mix(theme::color(AMBER), color, note.colour_progress),
                );
            }
        }
    }

    /// Overlay live and held recorded notes onto an editable piano roll grid
    /// (Nota ea4778c2 managed/Nota.App/PianoRollView.cs 2816-2830).
    pub(crate) fn paint_on_roll(
        &self,
        painter: &Painter,
        color: Color32,
        x: impl Fn(f64) -> f32,
        y: impl Fn(u8) -> Option<f32>,
        height: f32,
    ) {
        for note in &self.notes {
            let Some(top) = y(note.pitch) else {
                continue;
            };
            let left = x(note.start);
            let right = x(note.end).max(left + 2.0);
            let rect = Rect::from_min_size(pos2(left, top), vec2(right - left, height));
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
        self.paint_notes(&painter.with_clip_rect(rect), color, x, |pitch| {
            (top + (f32::from(high) - pitch) * row, (row - 1.0).max(1.0))
        });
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
        if let Some(clip) = self.target_clip.and_then(|i| track.clips.get(i))
            && let crate::song::ClipContent::Midi(notes) = &clip.content
        {
            for note in notes {
                grid.rect_filled(
                    Rect::from_min_max(
                        pos2(x(clip.start + note.start), y(note.pitch as u8)),
                        pos2(x(clip.start + note.end), y(note.pitch as u8) + row - 2.0),
                    ),
                    1.0,
                    theme::color(theme::MUTED),
                );
            }
        }
        self.paint_notes(&grid, theme::track_color(track.color), x, |pitch| {
            (area.top() + (f32::from(top) - pitch) * row, row - 2.0)
        });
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
    fn f0700_taps_and_short_loop_heads_have_the_same_duration_live_and_after_stop() {
        use crate::record::{Capture, arrangement_tests::stop_take};
        let ctx = egui::Context::default();
        let mut app = setup(&ctx);
        let tmp = tempfile::tempdir().unwrap();
        let session = &app.workspace.as_ref().unwrap().session;
        let generation = session.stamp().generation;
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            tmp.path(),
            session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(24_000),
                project_loop: Some(ndms_recording::ProjectLoop {
                    start_frame: 0,
                    audio_first_frame: 0,
                }),
            },
            &[0],
            true,
        );
        for (frame, released) in [
            (6_000, false),
            (6_000, true),
            (23_900, false),
            (30_000, true),
        ] {
            assert_eq!(input.push(generation, frame, &[event(0, released)]), 1);
        }
        capture.preview_test_clock(42_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        let takes = await_take(&app, |takes| {
            takes
                .first()
                .and_then(|t| t.notes.last())
                .is_some_and(|n| n.start == 0. && n.end == 0.25)
        });
        let live: Vec<_> = takes[0].notes.iter().map(|n| (n.start, n.end)).collect();
        let Phase::Capturing(capture) = &app.recording.phase else {
            panic!()
        };
        let session = &app.workspace.as_ref().unwrap().session;
        let (replay, rate, _) = capture.loop_midi_replay().unwrap();
        let candidate = replay
            .prepare(session.document(), &session.playback_tempo().unwrap(), rate)
            .unwrap();
        stop_take(&mut app, &ctx);
        let doc = app.workspace.as_ref().unwrap().session.document();
        let notes = doc.manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(takes[0].notes.len(), notes.len());
        let saved: Vec<_> = notes
            .iter()
            .map(|n| {
                let start = n["start"].as_f64().unwrap();
                (start, start + n["length"].as_f64().unwrap())
            })
            .collect();
        assert_eq!(live, saved);
        assert_eq!(
            candidate.manifest()["tracks"][0]["midiClips"][0]["notes"],
            serde_json::json!(notes)
        );
    }

    #[test]
    fn f0700_replace_waits_for_a_fresh_key_and_the_roll_matches_the_landed_take() {
        use crate::Action;
        use crate::record::{Capture, RecordingAction, arrangement_tests::stop_take};
        let ctx = egui::Context::default();
        theme::install_offscreen(&ctx, false);
        let tmp = tempfile::tempdir().unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120,"loopOn":true,"loopStart":0,"loopEnd":1},
                "tracks":[{"type":1,"armed":true,"midiClips":[
                    {"startBeat":0,"lengthBeats":1,"active":true,
                     "notes":[{"pitch":60,"start":0.5,"length":0.25,"velocity":0.5}]},
                    {"startBeat":2,"lengthBeats":1,"active":true,"notes":[]}
                ]}]
            }))
            .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(Workspace::new(document, &ctx, false));
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let (mut capture, mut input) = Capture::synthetic_midi_preview(
            tmp.path(),
            session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: Some(24_000),
                project_loop: Some(ndms_recording::ProjectLoop {
                    start_frame: 0,
                    audio_first_frame: 0,
                }),
            },
            &[0],
            true,
        );
        assert_eq!(input.push(stamp.generation, 18_000, &[event(0, false)]), 1);
        capture.preview_test_clock(21_000);
        app.recording.phase = Phase::Capturing(Box::new(capture));
        app.dispatch(
            Action::Recording(RecordingAction::SetLoopMode { replace: true }),
            &ctx,
        );
        assert_eq!(input.push(stamp.generation, 30_000, &[event(0, true)]), 1);
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(42_000);
        let takes = await_take(&app, |takes| {
            takes
                .first()
                .is_some_and(|t| t.notes.len() == 2 && t.notes[1].end == 0.25)
        });
        let selected = |clip| {
            Some(Selection {
                track,
                clip: Some(clip),
            })
        };
        let take = MidiTake::editor_target(&takes, None, selected(0)).unwrap();
        assert!(MidiTake::editor_target(&takes, None, selected(1)).is_none());
        assert_eq!((take.start, take.now, take.end), (0., 0.75, 1.));
        assert_eq!((take.notes[0].start, take.notes[0].end), (0.75, 1.));
        assert_eq!(take.notes[1].start, 0.);
        let workspace = app.workspace.as_ref().unwrap();
        let row = workspace.song.track(track).unwrap();
        let paint = |color| frame(&ctx, color, |ui| take.piano_roll(ui, row));
        assert_eq!(paint(theme::track_color(row.color)).len(), 2);
        assert_eq!(paint(theme::color(theme::MUTED)).len(), 1);
        assert_eq!(workspace.session.stamp(), stamp);
        assert_eq!(input.push(stamp.generation, 54_000, &[event(0, false)]), 1);
        assert_eq!(input.push(stamp.generation, 60_000, &[event(0, true)]), 1);
        let Phase::Capturing(capture) = &mut app.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(66_000);
        let takes = await_take(&app, |takes| {
            takes
                .first()
                .is_some_and(|t| t.notes.len() == 1 && t.notes[0].end == 0.5)
        });
        assert_eq!(takes[0].notes[0].start, 0.25);
        stop_take(&mut app, &ctx);
        let after = app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone();
        let notes = &after["tracks"][0]["midiClips"][0]["notes"];
        assert_eq!(notes.as_array().unwrap().len(), 2);
        assert_eq!(notes[0], before["tracks"][0]["midiClips"][0]["notes"][0]);
        assert_eq!(notes[1]["pitch"], 61);
        assert_eq!(notes[1]["start"], 0.25);
        assert_eq!(notes[1]["length"], 0.25);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &before
        );
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(
            app.workspace
                .as_ref()
                .unwrap()
                .session
                .document()
                .manifest(),
            &after
        );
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
        let span = ndms_recording::RecordingSpan {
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
                        audio_recording: &[],
                        session_recording: &[],
                        pending_audio_track: None,
                        mixer: Default::default(),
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

    #[test]
    fn f0694_editable_piano_roll_overlays_held_notes_and_edits_during_a_take() {
        // Nota ea4778c2 keeps the piano roll interactive during a take and draws live/held
        // take notes on top of the clip grid (managed/Nota.App/PianoRollView.cs 2816-2830).
        let ctx = egui::Context::default();
        theme::install_offscreen(&ctx, false);
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{
                    "type":1,"armed":true,"name":"Take",
                    "midiClips":[{
                        "startBeat":0,"lengthBeats":4,"active":true,
                        "notes":[{"pitch":60,"start":0.0,"length":1.0,"velocity":0.8}]
                    }]
                }]
            }))
            .unwrap();
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.workspace = Some(Workspace::new(document, &ctx, false));
        let temp = tempfile::tempdir().unwrap();
        let workspace = desktop.workspace.as_ref().unwrap();
        let generation = workspace.session.stamp().generation;
        let track = workspace.session.track_id(0).unwrap();
        let color = theme::track_color(workspace.song.track(track).unwrap().color);
        let selected = Selection {
            track,
            clip: Some(0),
        };
        let (mut capture, mut input) = super::super::Capture::synthetic_midi_preview(
            temp.path(),
            &workspace.session,
            ndms_recording::RecordingSpan {
                start: 0,
                punch_in: None,
                punch_out: None,
                loop_frames: None,
                project_loop: None,
            },
            &[0],
            true,
        );
        // Hold pitch 61 (C#4) from beat 0.5 while recording over the existing clip.
        assert_eq!(input.push(generation, 12_000, &[event(0, false)]), 1);
        capture.preview_test_clock(24_000);
        desktop.recording.phase = Phase::Capturing(Box::new(capture));
        let takes = await_take(&desktop, |takes| {
            takes.first().is_some_and(|take| take.notes.len() == 1)
        });
        assert_eq!(takes[0].target_clip, Some(0));

        // 1. Live/held note is overlaid on top of the editable piano roll and grows with the clock.
        let paint_roll = |desktop: &mut Desktop, takes: &[MidiTake]| -> Vec<Rect> {
            let workspace = desktop.workspace.as_mut().unwrap();
            let mut rects = Vec::new();
            let drawn = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 540.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = workspace.editor.show(
                            ui,
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            Some(selected),
                            EditorTransport {
                                beat: takes[0].now,
                                arrangement: None,
                                recording: MidiTake::editor_target(takes, None, Some(selected)),
                            },
                        );
                    });
                },
            );
            fn collect_live(shape: &egui::Shape, color: Color32, out: &mut Vec<Rect>) {
                match shape {
                    egui::Shape::Vec(shapes) => {
                        shapes.iter().for_each(|s| collect_live(s, color, out))
                    }
                    egui::Shape::Rect(rect)
                        if rect.fill == color && (1.0..=11.0).contains(&rect.rect.height()) =>
                    {
                        out.push(rect.rect)
                    }
                    _ => {}
                }
            }
            for shape in &drawn.shapes {
                collect_live(&shape.shape, color, &mut rects);
            }
            rects
        };
        let early = paint_roll(&mut desktop, &takes);
        assert_eq!(early.len(), 1, "expected live held note overlay: {early:?}");
        let Phase::Capturing(capture) = &mut desktop.recording.phase else {
            panic!()
        };
        capture.preview_test_clock(48_000);
        let later = desktop
            .recording
            .midi_takes(&desktop.workspace.as_ref().unwrap().session);
        let grown = paint_roll(&mut desktop, &later);
        assert_eq!(
            grown.len(),
            1,
            "expected grown held note overlay: {grown:?}"
        );
        assert!(
            grown[0].width() > early[0].width(),
            "held note should grow on the editable roll ({:?} -> {:?})",
            early[0],
            grown[0]
        );

        // 2. The piano roll remains editable during the take (clicking "Add note" produces a command
        //    that applies to the open project while the take continues).
        let mut add_button_pos = None;
        let out_first = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 540.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let workspace = desktop.workspace.as_mut().unwrap();
                    let _ = workspace.editor.show(
                        ui,
                        &workspace.session,
                        &workspace.song,
                        &workspace.assets,
                        Some(selected),
                        EditorTransport {
                            beat: later[0].now,
                            arrangement: None,
                            recording: MidiTake::editor_target(&later, None, Some(selected)),
                        },
                    );
                });
            },
        );
        for shape in &out_first.shapes {
            fn find_add(shape: &egui::Shape, found: &mut Option<egui::Pos2>) {
                match shape {
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| find_add(s, found)),
                    egui::Shape::Text(text) if text.galley.text() == "Add note" => {
                        *found = Some(text.pos + text.galley.rect.center().to_vec2());
                    }
                    _ => {}
                }
            }
            find_add(&shape.shape, &mut add_button_pos);
        }
        let pos = add_button_pos.expect("editable piano roll toolbar should show Add note");
        let mut emitted = Vec::new();
        for pressed in [true, false] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(960.0, 540.0))),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let workspace = desktop.workspace.as_mut().unwrap();
                        emitted.extend(workspace.editor.show(
                            ui,
                            &workspace.session,
                            &workspace.song,
                            &workspace.assets,
                            Some(selected),
                            EditorTransport {
                                beat: later[0].now,
                                arrangement: None,
                                recording: MidiTake::editor_target(&later, None, Some(selected)),
                            },
                        ));
                    });
                },
            );
        }
        assert!(
            !emitted.is_empty(),
            "clicking Add note on the piano roll during a take must emit an edit command"
        );
        let stamp = desktop.workspace.as_ref().unwrap().session.stamp();
        desktop.dispatch(crate::Action::PanelCommands(stamp, emitted), &ctx);
        assert!(desktop.recording.capturing());
        let clip_notes = desktop
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(clip_notes.len(), 2, "edit should apply while take runs");
    }
}
