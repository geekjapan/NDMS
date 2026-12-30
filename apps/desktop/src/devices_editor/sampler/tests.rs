// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, epaint::ClippedShape};
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::{DeviceKind, PreparedSampleTarget, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::devices_editor::{DeviceEditor, tests as card_test};

struct Harness {
    ctx: egui::Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new() -> Self {
        Self::with_audio(
            (0..4800)
                .map(|i| {
                    if !(640..3840).contains(&i) {
                        [0.0; 2]
                    } else {
                        let amp = if i < 2400 { 0.22 } else { 0.67 };
                        [if i / 40 % 2 == 0 { amp } else { -amp }; 2]
                    }
                })
                .collect(),
        )
    }

    fn with_audio(frames: Vec<[f32; 2]>) -> Self {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Sampler Track","instrument":{"kind":1},
                    "midiClips":[{"startBeat":0,"lengthBeats":2,
                        "notes":[{"pitch":60,"start":0,"length":1.5,"velocity":0.9}]}]}]
            }))
            .unwrap();
        let sample = PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48_000,
                frames,
            }),
            2,
        )
        .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        session
            .assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::Instrument {
                    track,
                    kind: SampleInstrumentKind::Sampler,
                },
                sample,
                60,
                "Sample 1",
            )
            .unwrap();
        let mut this = Self {
            ctx: card_test::test_context(),
            editor: DeviceEditor::default(),
            session,
            track,
        };
        let (closed, _) = this.frame(vec![]);
        this.click(card_test::text_position(&closed, "Sampler"));
        this
    }

    fn frame(&mut self, events: Vec<Event>) -> (Vec<ClippedShape>, Vec<Command>) {
        let (output, commands) = card_test::frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            1020.0,
        );
        (output.shapes, commands)
    }

    fn waveform(&mut self) -> (Rect, Vec<ClippedShape>) {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (shapes, _) = self.frame(vec![]);
            if let Some(rect) = shapes.iter().find_map(|shape| match &shape.shape {
                // SamplerViews.cs:506.
                Shape::Rect(rect)
                    if rect.fill == crate::theme::role("BgSunken")
                        && rect.rect.height() == 116.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            }) {
                return (rect, shapes);
            }
            assert!(Instant::now() < deadline, "Sampler waveform did not load");
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn click(&mut self, at: Pos2) -> Vec<Command> {
        self.frame(vec![
            Event::PointerMoved(at),
            button(at, true),
            button(at, false),
        ])
        .1
    }

    fn apply(&mut self, edits: &[Command]) {
        self.session.apply(self.session.stamp(), edits).unwrap();
    }

    fn set_program(&mut self, program: SamplerProgram) {
        let device = self
            .session
            .device_id(self.track, DeviceKind::Instrument, 0)
            .unwrap();
        self.apply(&[Command::SetSamplerProgram { device, program }]);
    }

    fn program(&self) -> SamplerProgram {
        self.session.sampler_editor_program(self.track).unwrap().0
    }

    fn double_click(&mut self, at: Pos2) -> Vec<Command> {
        assert!(self.click(at).is_empty());
        self.click(at)
    }

    fn controls(&self) -> Vec<f32> {
        self.session.sampler_editor_program(self.track).unwrap().1
    }

    fn render(&self) -> Vec<[f32; 2]> {
        ndms_engine::Renderer::prepare(self.session.document(), 48_000)
            .unwrap()
            .render(6000, 128)
            .unwrap()
            .frames
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn sampler_mod_dot_follows_the_live_lfo_and_disappears_at_rest() {
    let mut h = Harness::new();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    h.apply(&[Command::SetDeviceParameter {
        device,
        index: 30,
        value: 1.,
    }]);
    let (_, shapes) = h.waveform();
    assert!(h.click(card_test::text_position(&shapes, "Mod")).is_empty());
    let before = h.session.stamp();
    let stamp = ndms_realtime::GraphStamp {
        generation: before.generation,
        revision: before.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(h.session.document(), 48_000).unwrap();
    h.editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, stamp).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, stamp);
    let dot = |h: &mut Harness| {
        let (shapes, commands) = h.frame(vec![]);
        assert!(commands.is_empty());
        let points = shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Path(p) if p.points.len() == 128 => Some(&p.points),
                _ => None,
            })
            .unwrap();
        shapes.iter().find_map(|s| match &s.shape {
            Shape::Circle(c) if c.radius == 3.5 && c.stroke.width == 1.5 => Some((
                (c.center.x - points[0].x) / (points[64].x - points[0].x) * 0.5,
                (c.center.y - points[0].y) / (points[32].y - points[0].y),
            )),
            _ => None,
        })
    };
    assert!(dot(&mut h).is_none());
    control.play();
    let mut block = [[0.; 2]; 128];
    for i in 1..=3 {
        audio.process(&mut block);
        let (phase, value) = dot(&mut h).expect("playing Sampler should mark the LFO curve");
        let expected = i as f32 * 128. * 30. / 48_000.;
        assert!((phase - expected).abs() < 0.001, "{phase} != {expected}");
        assert!((value - (std::f32::consts::TAU * expected).sin()).abs() < 0.001);
    }
    control.stop();
    audio.process(&mut block);
    assert!(dot(&mut h).is_none());
    assert_eq!(h.session.stamp(), before);
}

#[test]
fn sampler_mod_view_tracks_pitch_edits_playback_and_undo() {
    let mut h = Harness::new();
    let (_, shapes) = h.waveform();
    assert!(h.click(card_test::text_position(&shapes, "Mod")).is_empty());
    let (shapes, _) = h.frame(vec![]);
    card_test::text_position(&shapes, "0 st");
    let before = h.render();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    h.apply(&[set(38, 0.25), set(39, 0.5), set(40, 0.75), set(31, 1.)]);
    let check = |shapes: &[ClippedShape], above: bool| {
        card_test::text_position(shapes, if above { "+24.0 st" } else { "−24.0 st" });
        let points = shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Path(path)
                    if !path.closed
                        && path.points.len() == 4
                        && path.points[0].y == path.points[3].y
                        && path.points[1].y != path.points[0].y =>
                {
                    Some(&path.points)
                }
                _ => None,
            })
            .expect("pitch envelope with a peak and a return to zero");
        let width = points[3].x - points[0].x;
        assert!((points[1].x - points[0].x - 0.1125 * width).abs() < 0.01);
        assert!((points[2].x - points[1].x - 0.25 * width).abs() < 0.01);
        assert_eq!(points[1].y < points[0].y, above);
        assert!(shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::Path(path) if path.closed && path.fill.a() > 0 && path.points == points[..3])));
    };
    let (shapes, _) = h.frame(vec![]);
    card_test::text_position(&shapes, "1/4");
    check(&shapes, true);
    let up = h.render();
    assert!(up != before);
    h.apply(&[set(40, 0.25)]);
    check(&h.frame(vec![]).0, false);
    assert!(h.render() != up);
    h.session.undo(h.session.stamp()).unwrap();
    check(&h.frame(vec![]).0, true);
    assert!(h.render() == up);
    h.session.redo(h.session.stamp()).unwrap();
    check(&h.frame(vec![]).0, false);
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("pitch.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    let saved = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert_eq!(
        saved
            .sampler_editor_program(saved.track_id(0).unwrap())
            .unwrap()
            .1,
        h.controls()
    );
}

#[test]
fn sampler_reports_slice_notes_hover_times_and_warp_beats_on_waveform() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    program.first_note = 60;
    program.set_cuts(vec![1200, -2400]);
    h.set_program(program.clone());
    let (wave, shapes) = h.waveform();
    for note in ["C4", "C♯4", "D4"] {
        assert!(wave.contains(card_test::text_position(&shapes, note)));
    }
    let point = wave.center() - egui::vec2(wave.width() / 8., 0.);
    let (shapes, edits) = h.frame(vec![Event::PointerMoved(point)]);
    assert!(edits.is_empty());
    card_test::text_position(&shapes, "C♯4 · 0.025–0.050 s");
    let zoom = card_test::text_position(&shapes, "Zoom in");
    assert!(h.click(zoom).is_empty());
    let (_, shapes) = h.waveform();
    let reset = card_test::text_position(&shapes, "2.0× · Fit");
    assert!(wave.contains(reset));
    assert!(h.click(reset).is_empty());
    card_test::text_position(&h.waveform().1, "0.000–0.100 s");
    program.sliced = false;
    program.playback = SamplerPlayback::Stretch;
    program.set_warp_markers(vec![[0., 0.], [2400., 0.5], [4800., 1.]]);
    h.set_program(program);
    let (shapes, edits) = h.frame(vec![Event::PointerMoved(wave.center())]);
    assert!(edits.is_empty());
    assert!(wave.contains(card_test::text_position(&shapes, "1.5")));
}

#[test]
fn sampler_scrollbar_pans_zooms_and_resets_without_editing_slices() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    program.set_cuts(vec![2400]);
    h.set_program(program);
    let (wave, shapes) = h.waveform();
    let stamp = h.session.stamp();
    assert!(
        h.click(card_test::text_position(&shapes, "Zoom in"))
            .is_empty()
    );
    let start = wave.center_bottom() - egui::vec2(0., 5.);
    let end = start
        + egui::vec2(
            (wave.width() - 12.) * 0.125,
            -std::f32::consts::LN_2 / 0.012,
        );
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        assert!(h.frame(events).1.is_empty());
    }
    card_test::text_position(&h.waveform().1, "0.050–0.075 s");
    let left = wave.left_bottom() + egui::vec2(7., -5.);
    assert!(h.click(left).is_empty());
    card_test::text_position(&h.waveform().1, "0.000–0.025 s");
    assert!(h.double_click(start).is_empty());
    card_test::text_position(&h.waveform().1, "0.000–0.100 s");
    assert_eq!(h.session.stamp(), stamp);
}

#[test]
fn sampler_waveform_middle_drag_zooms_and_pans_without_edits() {
    let mut h = Harness::new();
    let stamp = h.session.stamp();
    let (wave, _) = h.waveform();
    let start = wave.center();
    let end = start + egui::vec2(wave.width() * 0.20, -std::f32::consts::LN_2 / 0.012);
    let middle = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Middle,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![Event::PointerMoved(start), middle(start, true)],
        vec![Event::PointerMoved(end)],
        vec![middle(end, false)],
    ] {
        assert!(h.frame(events).1.is_empty());
    }
    let (_, shapes) = h.waveform();
    card_test::text_position(&shapes, "0.015–0.065 s");
    assert!(h.double_click(start).is_empty());
    let (_, shapes) = h.waveform();
    card_test::text_position(&shapes, "0.000–0.100 s");
    assert_eq!(h.session.stamp(), stamp);
}

#[test]
fn sampler_waveform_auditions_only_the_clicked_slice_on_the_current_graph() {
    let mut h = Harness::with_audio(
        (0..4800)
            .map(|i| if i < 2400 { [0.5, 0.] } else { [0., 0.5] })
            .collect(),
    );
    let mut program = h.program();
    program.sliced = true;
    program.policy = SamplerSlicePolicy::Gate;
    program.loop_mode = SamplerLoopMode::Forward;
    program.set_cuts(vec![2400]);
    h.set_program(program);
    let before = h.session.stamp();
    let stamp = ndms_realtime::GraphStamp {
        generation: before.generation,
        revision: before.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(h.session.document(), 48_000).unwrap();
    h.editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, stamp).unwrap();
    let (_control, mut audio) = ndms_realtime::connect(renderer, stamp);
    let (wave, _) = h.waveform();
    let click = wave.center() + egui::vec2(wave.width() * 0.25, 0.);
    assert!(h.click(click).is_empty());
    let mut output = [[0.; 2]; 128];
    for _ in 0..8 {
        audio.process(&mut output);
    }
    assert!(output.iter().any(|f| f[1].abs() > 0.01));
    assert!(output.iter().all(|f| f[0].abs() < 0.001));
    assert_eq!(h.session.stamp(), before);
    for _ in 0..32 {
        audio.process(&mut output);
    }
    assert!(output.iter().flatten().all(|v| v.abs() < 0.001));
    h.apply(&[Command::RenameTrack {
        track: h.track,
        name: "Stale".into(),
    }]);
    assert!(
        h.click(wave.center() - egui::vec2(wave.width() * 0.25, 0.))
            .is_empty()
    );
    for _ in 0..8 {
        audio.process(&mut output);
        assert!(output.iter().flatten().all(|v| v.abs() < 0.001));
    }
}

#[test]
fn sampler_waveform_inserts_interpolated_warps_and_removes_them_with_history() {
    let mut h = Harness::new();
    let mut original = h.program();
    original.playback = SamplerPlayback::Sync;
    original.source_bpm = 120.;
    original.set_warp_markers(vec![[0., 0.], [1200., 0.125], [4800., 0.5]]);
    h.set_program(original.clone());
    let (wave, _) = h.waveform();
    let edits = h.double_click(wave.center());
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    let inserted = h.program();
    assert_eq!(
        inserted.warp_markers(),
        &[[0., 0.], [1200., 0.125], [2400., 0.25], [4800., 0.5]]
    );
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Markers.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let saved = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        saved
            .sampler_editor_program(saved.track_id(0).unwrap())
            .unwrap()
            .0,
        inserted
    );
    let edits = h.double_click(wave.center());
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    assert_eq!(h.program(), original);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), inserted);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), original);
}

#[test]
fn sampler_waveform_preserves_manual_cuts_when_regenerating_and_double_click_removes() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    program.first_note = 127;
    h.set_program(program);
    let (wave, _) = h.waveform();
    let at = wave.center() + egui::vec2(wave.width() / 16., 0.);
    let edits = h.double_click(at);
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    assert_eq!(h.program().cuts(), &[2700]);
    assert_eq!(h.program().first_note, 126);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Equal regions"));
    h.apply(&edits);
    let grid = h.program();
    assert_eq!(
        grid.cuts(),
        &[-600, -1200, -1800, -2400, 2700, -3000, -3600, -4200]
    );
    assert_eq!(grid.first_note, 119);
    let edits = h.double_click(at);
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    assert_eq!(
        h.program().cuts(),
        &[-600, -1200, -1800, -2400, -3000, -3600, -4200]
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), grid);
}

#[test]
fn sampler_region_grid_follows_trim_in_one_edit_and_manual_mode_keeps_it() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    program.playback = SamplerPlayback::Stretch;
    program.set_cuts(vec![200, 1200]);
    h.set_program(program);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Equal regions"));
    h.apply(&edits);
    let untrimmed = h.program();
    let (_, shapes) = h.waveform();
    let trim = h.click(card_test::text_position(&shapes, "Trim silence"));
    h.apply(&trim);
    let trimmed = h.program();
    assert_eq!(
        trimmed.cuts(),
        &[200, -1040, 1200, -1440, -1840, -2240, -2640, -3040, -3440]
    );
    assert_eq!(trimmed.playback, SamplerPlayback::Stretch);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), untrimmed);
    assert_eq!(h.controls()[4], 0.);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), trimmed);
    assert_eq!(h.controls()[5], 0.8);
    h.session.undo(h.session.stamp()).unwrap();
    let (_, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Manual"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Trim silence"));
    h.apply(&edits);
    assert_eq!(h.program(), untrimmed);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Slice"));
    h.apply(&edits);
    assert!(!h.program().sliced);
    assert_eq!(h.program().playback, SamplerPlayback::Stretch);
}

#[test]
fn sampler_beat_grid_requires_source_tempo_and_reacts_to_bpm_buttons() {
    let mut h = Harness::with_audio(vec![[0.25, -0.25]; 24_000]);
    let mut program = h.program();
    program.sliced = true;
    program.set_cuts(vec![1200, -3600]);
    h.set_program(program);
    let (_, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Beat cuts"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    card_test::text_position(&shapes, "Set source BPM first");
    let edits = h.click(card_test::text_position(&shapes, "Set 120 BPM"));
    h.apply(&edits);
    let original = h.program();
    assert_eq!(original.cuts(), &[1200, -6000, -12_000, -18_000]);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "÷2"));
    h.apply(&edits);
    assert_eq!(h.program().source_bpm, 60.);
    assert_eq!(h.program().cuts(), &[1200, -12_000]);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), original);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "×2"));
    h.apply(&edits);
    assert_eq!(h.program().source_bpm, 240.);
    assert_eq!(h.program().cuts().len(), 8);
}

#[test]
fn sampler_waveform_beat_grid_uses_sixteenths_and_preserves_original_manual_flags() {
    let mut h = Harness::with_audio(vec![[0.25, -0.25]; 24_000]);
    let mut program = h.program();
    program.sliced = true;
    program.source_bpm = 120.;
    program.set_cuts(vec![1200, -3600]);
    h.set_program(program.clone());
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Beat cuts"));
    h.apply(&edits);
    assert_eq!(h.program().cuts(), &[1200, -6000, -12_000, -18_000]);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), program);
}

#[test]
fn sampler_waveform_drag_changes_playback_once_and_survives_save_and_undo() {
    let mut harness = Harness::new();
    let (wave, shapes) = harness.waveform();
    let zoom = card_test::text_position(&shapes, "Zoom in");
    assert!(harness.click(zoom).is_empty());
    let (_, zoomed) = harness.waveform();
    card_test::text_position(&zoomed, "0.025–0.075 s");
    let fit = card_test::text_position(&zoomed, "Fit");
    assert!(harness.click(fit).is_empty());

    let original = harness.render();
    assert!(original.iter().flatten().any(|value| value.abs() > 0.01));
    let start = wave.left_top() + egui::vec2(1.0, 7.0);
    let end = Pos2::new(wave.center().x, start.y);
    assert!(
        harness
            .frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(harness.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    assert_eq!(harness.controls()[4], 0.0);
    let commands = harness.frame(vec![button(end, false)]).1;
    assert_eq!(commands.len(), 2);
    harness.apply(&commands);
    assert_eq!(harness.controls()[4], 0.5);
    assert_eq!(harness.controls()[8], 0.5);

    let edited = harness.render();
    assert!(
        original[..240]
            .iter()
            .flatten()
            .all(|value| value.abs() < 1e-6)
    );
    assert!(
        edited[..240]
            .iter()
            .flatten()
            .any(|value| value.abs() > 0.1)
    );
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Sampler.nota");
    ndms_storage::save_as(harness.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = reopened.track_id(0).unwrap();
    assert_eq!(reopened.sampler_editor_program(track).unwrap().1[4], 0.5);

    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.controls()[4], 0.0);
    assert_eq!(harness.render(), original);
    harness.session.redo(harness.session.stamp()).unwrap();
    assert_eq!(harness.render(), edited);

    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    harness.apply(&[Command::SetDeviceParameter {
        device,
        index: 7,
        value: 0.5,
    }]);
    let (wave, _) = harness.waveform();
    let from = Pos2::new(wave.center().x, wave.bottom() - 6.0);
    let to = Pos2::new(wave.left() + wave.width() * 0.65, from.y);
    assert!(
        harness
            .frame(vec![Event::PointerMoved(from), button(from, true)])
            .1
            .is_empty()
    );
    assert!(harness.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    harness.apply(&[Command::RenameTrack {
        track: harness.track,
        name: "Renamed Sampler".into(),
    }]);
    assert!(harness.frame(vec![button(to, false)]).1.is_empty());
    assert_eq!(harness.controls()[8], 0.5);

    assert!(
        harness
            .frame(vec![Event::PointerMoved(from), button(from, true)])
            .1
            .is_empty()
    );
    assert!(harness.frame(vec![Event::PointerMoved(to)]).1.is_empty());
    let loop_edit = harness.frame(vec![button(to, false)]).1;
    assert_eq!(loop_edit.len(), 1);
    harness.apply(&loop_edit);
    assert_eq!(harness.controls()[8], 0.65);
    let reset = harness.double_click(to);
    assert_eq!(reset.len(), 1);
    harness.apply(&reset);
    assert_eq!(harness.controls()[8], 0.5);
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.controls()[8], 0.65);
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.controls()[8], 0.5);
}

#[test]
fn sampler_trim_root_and_slice_program_persist_and_undo() {
    let mut harness = Harness::new();
    let (_, shapes) = harness.waveform();
    let trim = harness.click(card_test::text_position(&shapes, "Trim silence"));
    harness.apply(&trim);
    let values = harness.controls();
    assert_eq!(
        (values[4], values[5], values[8], values[9]),
        (640.0 / 4800.0, 0.8, 640.0 / 4800.0, 0.8)
    );

    let (shapes, _) = harness.frame(vec![]);
    harness.click(card_test::text_position(&shapes, "Pitch"));
    let e4 = key_position(&mut harness, 60, 64);
    let root = harness.click(e4);
    harness.apply(&root);
    let instrument = || &harness.session.document().manifest()["tracks"][0]["instrument"];
    assert_eq!(instrument()["sampler"]["rootNote"], 64);

    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    let mut program = harness
        .session
        .sampler_editor_program(harness.track)
        .unwrap()
        .0;
    program.sliced = true;
    program.policy = SamplerSlicePolicy::Gate;
    program.fade_in = 0.02_f32.into();
    program.fade_out = 0.03_f32.into();
    program.set_cuts(vec![-1600, 3100]);
    harness.apply(&[Command::SetSamplerProgram {
        device,
        program: program.clone(),
    }]);
    assert_eq!(
        harness
            .session
            .sampler_editor_program(harness.track)
            .unwrap(),
        (program.clone(), values.clone())
    );
    harness.apply(&[Command::SetDeviceParameter {
        device,
        index: 21,
        value: 0.75,
    }]);
    let (saved, edited) = harness
        .session
        .sampler_editor_program(harness.track)
        .unwrap();
    assert_eq!(saved, program);
    assert_eq!(edited[21], 0.75);

    let (shapes, _) = harness.frame(vec![]);
    harness.click(card_test::text_position(&shapes, "Sample"));
    // The clip starts at the playhead: SamplerSlicePanel.cs:410.
    harness.editor.playhead = 2.0;
    let (_, shapes) = harness.waveform();
    let export = harness.click(card_test::text_position(&shapes, "Create MIDI clip"));
    assert_eq!(export.len(), 2);
    harness.apply(&export);
    let clip = &harness.session.document().manifest()["tracks"][0]["midiClips"][1];
    assert_eq!(clip["startBeat"], 2.0);
    assert_eq!(clip["name"], "Sample 1");
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(
        notes
            .iter()
            .map(|note| note["pitch"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [36, 37, 38]
    );
    assert!((notes[1]["start"].as_f64().unwrap() - 0.04).abs() < 1e-9);
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(
        harness.session.document().manifest()["tracks"][0]["midiClips"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Slices.nota");
    ndms_storage::save_as(harness.session.document(), &path).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        session
            .sampler_editor_program(session.track_id(0).unwrap())
            .unwrap(),
        (program, edited)
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"]["rootNote"],
        64
    );
    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.controls(), values);
    harness.session.undo(harness.session.stamp()).unwrap();
    assert!(
        !harness
            .session
            .sampler_editor_program(harness.track)
            .unwrap()
            .0
            .sliced
    );
}

#[test]
fn sampler_root_detection_and_pcm_snap_respect_boundaries() {
    assert_eq!(detect_root("samples/Layers_F♯3 Eb4.wav"), Some(63));
    assert_eq!(detect_root("samples/C-1.wav"), Some(0));
    assert_eq!(detect_root("samples/Chords_C42.wav"), None);
    let sample = Sample::new(Arc::new(Audio {
        sample_rate: 48_000,
        frames: vec![[0.0; 2], [-0.8; 2], [-0.2; 2], [0.4; 2], [0.2; 2], [0.0; 2]],
    }))
    .unwrap();
    assert_eq!(sample.trim, Some([1, 5]));
    assert_eq!(sample.snap(2, 2..=4), 3);
    assert_eq!(sample.snap(2, 2..=2), 2);
    assert_eq!(sample.peaks(1, 4), [-0.8, 0.4]);
}

fn analysis_signal() -> Vec<[f32; 2]> {
    (0..96_000)
        .map(|i| {
            let amp = if (12_000..12_400).contains(&(i % 24_000)) {
                0.6
            } else if (22_000..23_000).contains(&i) {
                0.014
            } else {
                0.01
            };
            [amp, -amp]
        })
        .collect()
}

fn wait_for_analysis(h: &mut Harness) -> Vec<Command> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (shapes, commands) = h.frame(vec![]);
        if card_test::find_text_position(&shapes, "Analyzing…").is_none() {
            return commands;
        }
        assert!(commands.is_empty());
        assert!(Instant::now() < deadline, "Sampler analysis did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn sampler_opens_damaged_legacy_state_and_recovers_through_the_card() {
    let sample = Harness::with_audio(analysis_signal());
    let (doc, reference) = sample
        .session
        .document()
        .with_plugin_state(b"SLC1")
        .unwrap();
    let mut raw = doc.manifest().clone();
    raw["tracks"][0]["instrument"]["state"] = json!(reference);
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("legacy.nota");
    ndms_storage::save_as(&doc.with_manifest(raw).unwrap(), &bundle).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let mut h = Harness {
        ctx: card_test::test_context(),
        editor: DeviceEditor::default(),
        track: session.track_id(0).unwrap(),
        session,
    };
    let (closed, _) = h.frame(vec![]);
    h.click(card_test::text_position(&closed, "Sampler"));
    let (_, shapes) = h.waveform();
    assert_eq!(h.program(), SamplerProgram::default());
    assert!(h.render().iter().flatten().any(|&v| v != 0.));
    assert!(
        h.click(card_test::text_position(&shapes, "Slice"))
            .is_empty()
    );
    let edits = wait_for_analysis(&mut h);
    h.apply(&edits);
    let repaired = h.program();
    assert_eq!(repaired.cuts(), &[-12000, -36000, -60000, -84000]);
    h.session.undo(h.session.stamp()).unwrap();
    let doc = h.session.document();
    let state = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    assert_eq!(
        std::fs::read(doc.resolve_bundle_file(state).unwrap()).unwrap(),
        b"SLC1"
    );
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), repaired);
}

#[test]
fn sampler_external_range_refreshes_once_and_leaves_history_and_replaced_cuts_alone() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    program.set_cuts(vec![100, 2000]);
    h.set_program(program);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Equal regions"));
    h.apply(&edits);
    let old = h.program();
    let (_, shapes) = h.waveform();
    assert!(h.click(card_test::text_position(&shapes, "Mod")).is_empty());
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    let start = |value| Command::SetDeviceParameter {
        device,
        index: 4,
        value,
    };
    h.apply(&[start(0.25)]);
    let (_, edits) = h.frame(vec![]);
    assert!(matches!(
        edits.as_slice(),
        [Command::SetSamplerProgram { .. }]
    ));
    h.apply(&edits);
    let grid = h.program();
    assert_eq!(
        grid.cuts(),
        &[100, -1650, 2000, -2100, -2550, -3000, -3450, -3900, -4350]
    );
    assert!(h.frame(vec![]).1.is_empty());
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("grid.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let saved = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let (saved_grid, params) = saved
        .sampler_editor_program(saved.track_id(0).unwrap())
        .unwrap();
    assert_eq!(saved_grid, grid);
    assert_eq!(params[4], 0.25);
    for expected in [0.25, 0.] {
        h.session.undo(h.session.stamp()).unwrap();
        assert!(h.frame(vec![]).1.is_empty(), "Undo must not create edits");
        assert_eq!(h.controls()[4], expected);
        assert_eq!(h.program(), old);
    }
    for expected in [&old, &grid] {
        h.session.redo(h.session.stamp()).unwrap();
        assert!(h.frame(vec![]).1.is_empty(), "Redo must not create edits");
        assert_eq!(&h.program(), expected);
    }
    let mut replaced = grid.clone();
    replaced.set_cuts(vec![520, -1010, 2800]);
    h.apply(&[
        start(0.1),
        Command::SetSamplerProgram {
            device,
            program: replaced.clone(),
        },
    ]);
    assert!(h.frame(vec![]).1.is_empty());
    assert_eq!(h.program(), replaced);
    h.apply(&[Command::SetDeviceParameter {
        device,
        index: 8,
        value: 0.4,
    }]);
    assert!(
        h.frame(vec![]).1.is_empty(),
        "loop changes must not regenerate cuts"
    );
}

#[test]
fn sampler_external_range_reanalyzes_transients_and_rejects_outdated_results() {
    let mut h = Harness::with_audio(analysis_signal());
    let mut program = h.program();
    program.sliced = true;
    program.set_cuts(vec![300, -12000, 28000, -36000, -60000, -84000]);
    h.set_program(program.clone());
    h.waveform();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    let trim = Command::SetDeviceParameter {
        device,
        index: 4,
        value: 11700. / 96000.,
    };
    h.apply(&[trim]);
    let edits = wait_for_analysis(&mut h);
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    assert_eq!(h.program().cuts(), &[300, 28000, -36000, -60000, -84000]);
    assert!(h.frame(vec![]).1.is_empty());
    h.apply(&[Command::SetDeviceParameter {
        device,
        index: 5,
        value: 0.8,
    }]);
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    card_test::text_position(&shapes, "Analyzing…");
    program.set_cuts(vec![1111, 22222]);
    h.set_program(program.clone());
    assert!(wait_for_analysis(&mut h).is_empty());
    assert_eq!(h.program(), program);
}

#[test]
fn sampler_does_not_analyze_the_same_card_trim_again_when_no_cuts_changed() {
    let mut h = Harness::with_audio(vec![[0.2; 2]; 4800]);
    let mut program = h.program();
    program.sliced = true;
    h.set_program(program);
    let (wave, _) = h.waveform();
    let from = wave.left_center() + egui::vec2(1., 0.);
    let to = wave.center();
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(to)],
        vec![button(to, false)],
    ] {
        assert!(h.frame(events).1.is_empty());
    }
    let edits = wait_for_analysis(&mut h);
    h.apply(&edits);
    assert!(h.program().cuts().is_empty());
    assert_eq!(h.controls()[4], 0.5);
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    assert!(card_test::find_text_position(&shapes, "Analyzing…").is_none());
}

#[test]
fn sampler_undo_of_disabled_trim_preserves_existing_cuts_on_enable() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.set_cuts(vec![-1000, 3000]);
    h.set_program(program.clone());
    h.waveform();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    h.apply(&[Command::SetDeviceParameter {
        device,
        index: 5,
        value: 0.5,
    }]);
    assert!(h.frame(vec![]).1.is_empty());
    h.session.undo(h.session.stamp()).unwrap();
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    let edits = h.click(card_test::text_position(&shapes, "Slice"));
    assert_eq!(edits.len(), 1, "undone trim requested a fresh analysis");
    h.apply(&edits);
    assert_eq!(h.program().cuts(), program.cuts());
}

#[test]
fn sampler_external_trim_while_disabled_rebuilds_the_selected_grid_on_enable() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    h.set_program(program);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Equal regions"));
    h.apply(&edits);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Slice"));
    h.apply(&edits);
    let disabled = h.program();
    h.waveform();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    h.apply(&[Command::SetDeviceParameter {
        device,
        index: 5,
        value: 0.5,
    }]);
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    let edits = h.click(card_test::text_position(&shapes, "Slice"));
    h.apply(&edits);
    assert_eq!(
        h.program().cuts(),
        &[-300, -600, -900, -1200, -1500, -1800, -2100]
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert!(h.frame(vec![]).1.is_empty());
    assert_eq!(h.program(), disabled);
}

#[test]
fn sampler_range_field_previews_cuts_and_commits_only_on_release() {
    let mut h = Harness::new();
    let mut program = h.program();
    program.sliced = true;
    h.set_program(program);
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Equal regions"));
    h.apply(&edits);
    let before = h.program();
    let (wave, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Range (frames)"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    let from = card_test::text_position(&shapes, "4800");
    let to = from - egui::vec2(160., 0.);
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(from.lerp(to, 0.5))],
        vec![Event::PointerMoved(to)],
    ] {
        assert!(
            h.frame(events).1.is_empty(),
            "range field edited during drag"
        );
    }
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    let marker = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r)
                if r.rect.size() == egui::vec2(7., 9.) && wave.contains(r.rect.center()) =>
            {
                Some(((r.rect.center().x - wave.left()) / wave.width() * 4800.).round() as i64)
            }
            _ => None,
        })
        .unwrap();
    assert!(marker < 600);
    let edits = h.frame(vec![button(to, false)]).1;
    h.apply(&edits);
    assert_eq!(h.program().cuts()[0], -marker);
    assert!(h.controls()[5] < 1.);
    h.session.undo(h.session.stamp()).unwrap();
    assert!(h.frame(vec![]).1.is_empty());
    assert_eq!(h.program(), before);
    assert_eq!(h.controls()[5], 1.);
}

#[test]
fn sampler_range_drag_previews_the_new_grid_before_one_undoable_edit() {
    for (method, expected) in [
        ("Beat cuts", vec![1200, -9000, 10000, -15000, -21000]),
        (
            "Equal regions",
            vec![
                1200, -5625, -8250, 10000, -10875, -13500, -16125, -18750, -21375,
            ],
        ),
    ] {
        let mut h = Harness::with_audio(vec![[0.25, -0.25]; 24_000]);
        let mut program = h.program();
        program.sliced = true;
        program.source_bpm = 120.;
        program.set_cuts(vec![1200, 10000]);
        h.set_program(program);
        let (_, shapes) = h.waveform();
        let edits = h.click(card_test::text_position(&shapes, method));
        h.apply(&edits);
        let before = h.program();
        let (wave, _) = h.waveform();
        let from = wave.left_center() + egui::vec2(1., 0.);
        let to = wave.left_center() + egui::vec2(wave.width() / 8., 0.);
        assert!(
            h.frame(vec![Event::PointerMoved(from), button(from, true)])
                .1
                .is_empty()
        );
        let (shapes, edits) = h.frame(vec![Event::PointerMoved(to)]);
        assert!(edits.is_empty());
        let drawn: Vec<_> = shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r)
                    if r.rect.size() == egui::vec2(7., 9.) && wave.contains(r.rect.center()) =>
                {
                    let x = (r.rect.center().x - wave.left()) / wave.width();
                    let frame = (x * 24000.).round() as i64;
                    // SamplerSliceWave.cs:427-428.
                    Some(if r.fill == crate::theme::role("TextPrimary") {
                        frame
                    } else {
                        -frame
                    })
                }
                _ => None,
            })
            .collect();
        assert_eq!(drawn, expected[1..], "{method}");
        assert_eq!(h.program(), before);
        let edits = h.frame(vec![button(to, false)]).1;
        h.apply(&edits);
        let after = h.program();
        assert_eq!(after.cuts(), expected);
        assert_eq!(h.controls()[4], 0.125);
        h.session.undo(h.session.stamp()).unwrap();
        assert!(h.frame(vec![]).1.is_empty());
        assert_eq!(h.program(), before);
        assert_eq!(h.controls()[4], 0.);
        h.session.redo(h.session.stamp()).unwrap();
        assert!(h.frame(vec![]).1.is_empty());
        assert_eq!(h.program(), after);
    }
}

#[test]
fn sampler_grid_drag_commits_only_on_release_and_can_regenerate() {
    let mut h = Harness::with_audio(vec![[0.25, -0.25]; 24_000]);
    let mut program = h.program();
    program.sliced = true;
    program.source_bpm = 120.;
    program.set_cuts(vec![1200]);
    h.set_program(program);
    for (method, field) in [("Beat cuts", "120.0 BPM"), ("Equal regions", "8")] {
        let (_, shapes) = h.waveform();
        let edits = h.click(card_test::text_position(&shapes, method));
        h.apply(&edits);
        let previous = h.program();
        let (_, shapes) = h.waveform();
        let start = card_test::text_position(&shapes, field);
        let end = start + egui::vec2(80., 0.);
        for events in [
            vec![Event::PointerMoved(start), button(start, true)],
            vec![Event::PointerMoved(start.lerp(end, 0.5))],
            vec![Event::PointerMoved(end)],
        ] {
            assert!(
                h.frame(events).1.is_empty(),
                "{method} changed before release"
            );
        }
        let edits = h.frame(vec![button(end, false)]).1;
        assert_eq!(edits.len(), 1);
        h.apply(&edits);
        let next = h.program();
        assert_ne!(next.cuts(), previous.cuts());
        assert!(next.cuts().contains(&1200));
        h.session.undo(h.session.stamp()).unwrap();
        assert_eq!(h.program(), previous);
        h.session.redo(h.session.stamp()).unwrap();
        assert_eq!(h.program(), next);
    }
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Clear cuts"));
    h.apply(&edits);
    assert!(h.program().cuts().is_empty());
    let (_, shapes) = h.waveform();
    let edits = h.click(card_test::text_position(&shapes, "Generate"));
    h.apply(&edits);
    assert!(h.program().cuts().len() > 7);
    h.session.undo(h.session.stamp()).unwrap();
    assert!(h.program().cuts().is_empty());
}

#[test]
fn sampler_analyzes_selected_pcm_and_commits_slice_edits_once() {
    let mut h = Harness::with_audio(analysis_signal());
    let (wave, shapes) = h.waveform();
    let at = card_test::text_position(&shapes, "Slice");
    let (shapes, commands) = h.frame(vec![
        Event::PointerMoved(at),
        button(at, true),
        button(at, false),
    ]);
    assert!(commands.is_empty());
    card_test::text_position(&shapes, "Analyzing…");
    let commands = wait_for_analysis(&mut h);
    assert_eq!(commands.len(), 1);
    h.apply(&commands);
    assert!(h.program().sliced);
    assert_eq!(h.program().cuts(), &[-12000, -36000, -60000, -84000]);
    h.session.undo(h.session.stamp()).unwrap();
    assert!(!h.program().sliced);
    h.session.redo(h.session.stamp()).unwrap();
    let mut program = h.program();
    program.set_cuts(vec![300, -12000, 28000, -36000, -60000, -84000]);
    h.set_program(program.clone());
    let (_, shapes) = h.waveform();
    card_test::text_position(&shapes, "Sensitivity");
    let start = card_test::text_position(&shapes, "55%");
    let end = start + egui::vec2(100., 0.);
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        assert!(h.frame(events).1.is_empty());
    }
    let commands = wait_for_analysis(&mut h);
    h.apply(&commands);
    let high = h.program();
    assert_eq!(
        high.cuts(),
        &[300, -12000, -21360, 28000, -36000, -60000, -84000]
    );
    let (_, shapes) = h.waveform();
    card_test::text_position(&shapes, "100%");
    let start = wave.left_center() + egui::vec2(0.1, 0.);
    let end = wave.left_center() + egui::vec2(wave.width() * 11700. / 96000., 0.);
    for events in [
        vec![Event::PointerMoved(start), button(start, true)],
        vec![Event::PointerMoved(end)],
        vec![button(end, false)],
    ] {
        assert!(h.frame(events).1.is_empty());
    }
    let commands = wait_for_analysis(&mut h);
    h.apply(&commands);
    assert!((h.controls()[4] - 11700. / 96000.).abs() < 1e-6);
    assert_eq!(
        h.program().cuts(),
        &[300, -21300, 28000, -36000, -60000, -84000]
    );
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), high);
    assert_eq!(h.controls()[4], 0.);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program(), program);
}

#[test]
fn sampler_analysis_finishes_on_another_tab_and_never_overwrites_a_newer_edit() {
    let mut h = Harness::with_audio(analysis_signal());
    let (_, shapes) = h.waveform();
    let switch = card_test::text_position(&shapes, "Mod");
    assert!(
        h.click(card_test::text_position(&shapes, "Slice"))
            .is_empty()
    );
    let mut edits = h.click(switch);
    edits.extend(wait_for_analysis(&mut h));
    assert_eq!(
        edits.len(),
        1,
        "Slice must finish without returning to Sample"
    );
    h.apply(&edits);
    assert_eq!(h.program().cuts(), &[-12000, -36000, -60000, -84000]);
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    card_test::text_position(&shapes, "Pitch env");
    h.session.undo(h.session.stamp()).unwrap();
    assert!(h.frame(vec![]).1.is_empty());
    assert!(!h.program().sliced);
    h.session.redo(h.session.stamp()).unwrap();
    assert!(
        h.click(card_test::text_position(&shapes, "Sample"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Beat cuts"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    let detect = card_test::text_position(&shapes, "Detect BPM");
    assert!(h.click(detect).is_empty());
    let mut edits = h.click(switch);
    edits.extend(wait_for_analysis(&mut h));
    assert_eq!(edits.len(), 1);
    h.apply(&edits);
    assert_eq!(h.program().source_bpm, 120.);
    let beats: Vec<_> = (1..16).map(|i| -6000 * i).collect();
    assert_eq!(h.program().cuts(), beats);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program().source_bpm, 0.);
    assert_eq!(h.program().cuts(), &[-12000, -36000, -60000, -84000]);
    let (shapes, edits) = h.frame(vec![]);
    assert!(edits.is_empty());
    assert!(
        h.click(card_test::text_position(&shapes, "Sample"))
            .is_empty()
    );
    let (_, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Detect BPM"))
            .is_empty()
    );
    let mut manual = h.program();
    manual.source_bpm = 83.;
    manual.set_cuts(vec![400, 28000]);
    h.set_program(manual.clone());
    assert!(h.click(switch).is_empty());
    assert!(wait_for_analysis(&mut h).is_empty());
    assert_eq!(h.program(), manual);
}

#[test]
fn sampler_detects_tempo_off_thread_and_discards_stale_results() {
    let mut h = Harness::with_audio(analysis_signal());
    let (_, shapes) = h.waveform();
    let detect = card_test::text_position(&shapes, "Detect BPM");
    assert!(h.click(detect).is_empty());
    h.apply(&[Command::RenameTrack {
        track: h.track,
        name: "Changed".into(),
    }]);
    assert!(wait_for_analysis(&mut h).is_empty());
    assert_eq!(h.program().source_bpm, 0.);
    let (_, shapes) = h.waveform();
    let detect = card_test::text_position(&shapes, "Detect BPM");
    assert!(h.click(detect).is_empty());
    let commands = wait_for_analysis(&mut h);
    assert_eq!(commands.len(), 1);
    h.apply(&commands);
    assert_eq!(h.program().source_bpm, 120.);
    assert!(h.program().cuts().is_empty());
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.program().source_bpm, 0.);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.program().source_bpm, 120.);

    let mut h = Harness::with_audio(vec![[0.; 2]; 4800]);
    let (_, shapes) = h.waveform();
    assert!(
        h.click(card_test::text_position(&shapes, "Detect BPM"))
            .is_empty()
    );
    assert!(wait_for_analysis(&mut h).is_empty());
    card_test::text_position(&h.waveform().1, "Tempo not found");
    assert_eq!(h.program().source_bpm, 0.);
}

#[test]
fn sampler_analyzes_each_trimmed_window_from_its_own_start() {
    let audio = Audio {
        sample_rate: 48000,
        frames: analysis_signal(),
    };
    // Reference outputs from SamplerAnalysis.cs and AudioOnsets.cs at ea4778c2.
    for (a, b, ordinary, sensitive, high_bpm) in [
        (
            0,
            96000,
            vec![12000, 36000, 60000, 84000],
            vec![12000, 21360, 36000, 60000, 84000],
            Some(150.),
        ),
        (
            11700,
            96000,
            vec![36000, 60000, 84000],
            vec![21300, 36000, 60000, 84000],
            Some(120.),
        ),
        (21500, 23500, vec![], vec![21740], None),
        (
            12100,
            63300,
            vec![36000, 60000],
            vec![21460, 36000, 60000],
            Some(120.),
        ),
    ] {
        for sensitivity in [1, 55, 100] {
            let actual = source::transients(&audio, a, b, sensitivity);
            let expected = if sensitivity == 100 {
                &sensitive
            } else {
                &ordinary
            };
            assert_eq!(&actual, expected, "{a}..{b} at {sensitivity}%");
            let bpm = if sensitivity == 100 {
                high_bpm
            } else if ordinary.is_empty() {
                None
            } else {
                Some(120.)
            };
            assert_eq!(source::tempo(&actual, 48_000.), bpm);
        }
    }
}

#[test]
fn sampler_transient_cuts_detect_stereo_attacks_and_follow_playable_range() {
    let sample = Sample::new(Arc::new(Audio {
        sample_rate: 48_000,
        frames: (0..12_000)
            .map(|i| {
                if (2800..3200).contains(&i) || (8300..8700).contains(&i) {
                    [0.6, -0.6]
                } else {
                    [0.0; 2]
                }
            })
            .collect(),
    }))
    .unwrap();
    assert_eq!(
        source::transients(&sample.audio, 0, 12_000, 55),
        vec![2800, 8300]
    );
    assert_eq!(
        source::transients(&sample.audio, 3000, 12_000, 55),
        vec![8300]
    );
}

#[test]
fn sampler_card_slices_to_numbered_drum_pads_and_roundtrips_stereo() {
    use ndms_racks::{RackKind, read_state};

    let pcm: Vec<_> = (0..4800)
        .map(|i| {
            let amplitude = if i / 32 % 2 == 0 { 0.5 } else { -0.5 };
            match i {
                600..1800 => [amplitude, 0.0],
                1800..3000 => [0.0, amplitude],
                3000..4200 => [amplitude, -amplitude],
                _ => [0.9, 0.9],
            }
        })
        .collect();
    let mut harness = Harness::with_audio(pcm.clone());
    let track = harness.track;
    let device = harness
        .session
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    let mut program = harness.session.sampler_editor_program(track).unwrap().0;
    program.sliced = true;
    program.policy = SamplerSlicePolicy::Gate;
    program.loop_mode = SamplerLoopMode::PingPong;
    program.first_note = 127;
    program.fade_in = 0.02_f32.into();
    program.set_cuts(vec![-500, -1800, 3000, 4500]);
    harness.apply(&[
        Command::SetSamplerProgram { device, program },
        Command::SetDeviceParameter {
            device,
            index: 4,
            value: 0.125,
        },
        Command::SetDeviceParameter {
            device,
            index: 5,
            value: 0.875,
        },
        Command::SetDeviceParameter {
            device,
            index: 13,
            value: 0.0,
        },
        Command::SetDeviceParameter {
            device,
            index: 21,
            value: 0.65,
        },
        Command::SetMute { track, value: true },
    ]);

    let folder = tempfile::tempdir().unwrap();
    let initial = folder.path().join("Source.nota");
    ndms_storage::save_as(harness.session.document(), &initial).unwrap();
    harness.session = ProjectSession::new(ProjectDocument::open(&initial).unwrap());
    harness.track = harness.session.track_id(0).unwrap();
    harness.editor = DeviceEditor::default();
    let (closed, _) = harness.frame(vec![]);
    harness.click(card_test::text_position(&closed, "Sampler"));

    let before = harness.session.document().manifest().clone();
    let reference = before["tracks"][0]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    let wav = harness
        .session
        .document()
        .resolve_sample(reference)
        .unwrap();
    let initial_wav = std::fs::read(&wav).unwrap();
    let (_, shapes) = harness.waveform();
    // The clip starts at the playhead: SamplerSlicePanel.cs:420.
    harness.editor.playhead = 2.0;
    let edits = harness.click(card_test::text_position(&shapes, "Slice to Drum Rack"));
    assert_eq!(edits.len(), 1);
    harness.apply(&edits);
    assert_eq!(std::fs::read(wav).unwrap(), initial_wav);
    let document = harness.session.document();
    assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
    let saved = document.manifest().clone();

    harness.session.undo(harness.session.stamp()).unwrap();
    assert_eq!(harness.session.document().manifest(), &before);
    harness.session.redo(harness.session.stamp()).unwrap();
    assert_eq!(harness.session.document().manifest(), &saved);

    let target = folder.path().join("Rack.nota");
    ndms_storage::save_as(harness.session.document(), &target).unwrap();
    let mut reopened = ProjectDocument::open(&target).unwrap();
    let track = &reopened.manifest()["tracks"][1];
    assert_eq!(track["name"], "Sample 1 Rack");
    assert_eq!(track["instrument"]["kind"], 4);
    let clip = &track["midiClips"][0];
    assert_eq!(clip["name"], "Sample 1");
    assert_eq!(clip["startBeat"], 2.0);
    assert_eq!(clip["lengthBeats"], 0.25);
    let notes = clip["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 3);
    let rack = read_state(
        &reopened,
        RackKind::Drum,
        track["instrument"]["state"].as_str(),
    )
    .unwrap();
    assert_eq!(rack.chains.len(), 3);
    for (i, ((pad, note), pitch)) in rack.chains.iter().zip(notes).zip(125..=127).enumerate() {
        assert_eq!(pad.trigger, pitch);
        assert_eq!(pad.name, format!("Sample 1 {}", i + 1));
        assert_eq!(note["pitch"], pitch);
        assert!((note["start"].as_f64().unwrap() - i as f64 * 0.05).abs() < 1e-9);
        assert!((note["length"].as_f64().unwrap() - 0.05).abs() < 1e-9);
        let sample = pad.sampler.as_ref().unwrap();
        assert_eq!(
            (
                sample.root,
                sample.channels,
                sample.frames,
                sample.sample_rate
            ),
            (pitch, 2, 1200, 48_000.0)
        );
        let start = 600 + i * 1200;
        assert!(
            sample
                .samples
                .iter()
                .copied()
                .eq(pcm[start..start + 1200].iter().flatten().copied())
        );
        let payload = pad.instrument.payload.bytes();
        let state = ndms_instruments::sampler_editor_program(&json!(null), payload).unwrap();
        let values = ndms_instruments::sampler_controls(&json!(null), payload).unwrap();
        assert!(!state.sliced && !state.one_shot_pad && state.cuts().is_empty());
        assert_eq!(state.policy, SamplerSlicePolicy::Gate);
        assert_eq!(state.fade_in, f64::from(0.02_f32));
        assert_eq!(
            [
                values[4], values[5], values[7], values[8], values[9], values[21]
            ],
            [0.0, 1.0, 1.0, 0.0, 1.0, 0.65]
        );
    }

    let mut manifest = reopened.manifest().clone();
    manifest["tracks"].as_array_mut().unwrap().remove(0);
    reopened = reopened.with_manifest(manifest).unwrap();
    let audio = ndms_engine::Renderer::prepare(&reopened, 48_000)
        .unwrap()
        .render(52_000, 128)
        .unwrap()
        .frames;
    for (i, channel) in [0, 1].into_iter().enumerate() {
        let start = 48_000 + i * 1200;
        let frames = &audio[start + 160..start + 1100];
        assert!(frames.iter().any(|frame| frame[channel].abs() > 0.08));
        assert!(frames.iter().all(|frame| frame[1 - channel].abs() < 1e-6));
    }
}

#[test]
fn sampler_rack_pad_preserves_source_warp_inside_the_slice() {
    let mut program = SamplerProgram::default();
    program.sliced = true;
    program.policy = SamplerSlicePolicy::Trigger;
    program.playback = SamplerPlayback::Sync;
    program.source_bpm = 120.0;
    program.set_warp_markers(vec![[0.0, 0.0], [24_000.0, 0.5], [48_000.0, 2.0]]);

    let slice = 12_000..36_000;
    let pad = program.rack_pad(slice.clone());
    assert!(!pad.sliced);
    assert!(pad.one_shot_pad);
    assert_eq!(
        pad.warp_markers(),
        &[[0.0, 0.0], [12_000.0, 0.25], [24_000.0, 1.0]]
    );
    program.sliced = false;
    for (at, direction) in [
        (16.0, 1.0),
        (11_995.0, 1.0),
        (12_080.0, -1.0),
        (23_800.0, -1.0),
    ] {
        let ratio = |program: &SamplerProgram, position| {
            program.stretch_ratio((48_000.0, 48_000.0), 24_000.0, position, direction, 16)
        };
        assert!((ratio(&pad, at) - ratio(&program, slice.start as f64 + at)).abs() < 1e-9);
    }
}

/// A key's middle on the page's keyboard.
fn key_position(harness: &mut Harness, root: u8, note: u8) -> Pos2 {
    let (shapes, _) = harness.frame(vec![]);
    let board = shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Rect(rect) if rect.fill == crate::theme::WELL && rect.rect.height() == 72.0 => {
            Some(rect.rect)
        }
        _ => None,
    });
    let board = board.expect("the root keyboard");
    let key = f32::from(note - keyboard::lowest(root)) + 0.5;
    egui::pos2(
        board.left() + 4.0 + key * (board.width() - 8.0) / 49.0,
        board.bottom() - 10.0,
    )
}

fn page_texts(harness: &mut Harness) -> Vec<String> {
    let (shapes, _) = harness.frame(vec![]);
    let texts = shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Text(text) => Some(text.galley.job.text.clone()),
        _ => None,
    });
    texts.collect()
}

#[test]
fn the_loop_choice_sets_mode_and_direction_together() {
    // SamplerModel.cs:70-80. A choice also writes the trimmed loop points.
    let mut harness = Harness::new();
    let untouched = harness.controls();
    for (label, mode, reverse) in [
        ("Fwd", 0.5, 0.0),
        ("Rev", 0.5, 1.0),
        ("Ping", 1.0, 0.0),
        ("Off", 0.0, 0.0),
    ] {
        let (_, shapes) = harness.waveform();
        let edits = harness.click(card_test::text_position(&shapes, label));
        harness.apply(&edits);
        let values = harness.controls();
        assert_eq!((values[7], values[6]), (mode, reverse), "{label}");
    }
    for _ in 0..4 {
        harness.session.undo(harness.session.stamp()).unwrap();
    }
    assert_eq!(harness.controls(), untouched, "each choice is one step");
}

#[test]
fn each_page_sums_up_what_it_holds() {
    // SamplerInstrumentCard.cs, the text beside its tabs.
    let mut harness = Harness::new();
    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    let set = |harness: &mut Harness, values: &[(usize, f64)]| {
        let edits: Vec<_> = values
            .iter()
            .map(|&(index, value)| Command::SetDeviceParameter {
                device,
                index,
                value,
            })
            .collect();
        harness.apply(&edits);
    };
    let has = |harness: &mut Harness, text: &str| {
        let page = page_texts(harness);
        assert!(
            page.iter().any(|on| on == text),
            "missing {text} in {page:?}"
        );
    };
    let open = |harness: &mut Harness, tab: &str| {
        let (shapes, _) = harness.frame(vec![]);
        harness.click(card_test::text_position(&shapes, tab));
    };
    harness.waveform();
    has(&mut harness, "48 kHz · 0.10 s · root C4");
    let mut program = harness.program();
    program.playback = SamplerPlayback::Stretch;
    program.source_bpm = 96.0;
    harness.set_program(program);
    has(&mut harness, "stretch · 96.0 BPM");
    open(&mut harness, "Pitch");
    has(&mut harness, "root C4 · keytrack 100%");
    open(&mut harness, "Filter");
    has(&mut harness, "off · the sample passes untouched");
    // Notch is a switch over the four types, and 24 dB its slope.
    set(
        &mut harness,
        &[(14, 1.0 / 3.0), (58, 1.0), (57, 1.0), (15, 0.5)],
    );
    has(&mut harness, "Notch 24 dB/oct · 632 Hz · reso 0%");
    let (shapes, _) = harness.frame(vec![]);
    let edits = harness.click(card_test::text_position(&shapes, "HP"));
    harness.apply(&edits);
    let values = harness.controls();
    assert_eq!((values[58], values[14]), (0.0, 2.0 / 3.0));
}

#[test]
fn velocity_returns_at_the_depth_it_had() {
    let mut harness = Harness::new();
    let device = harness
        .session
        .device_id(harness.track, DeviceKind::Instrument, 0)
        .unwrap();
    harness.apply(&[Command::SetDeviceParameter {
        device,
        index: 20,
        value: 0.35,
    }]);
    let (shapes, _) = harness.frame(vec![]);
    harness.click(card_test::text_position(&shapes, "Env"));
    let mut toggle = |expected: f32| {
        let (shapes, _) = harness.frame(vec![]);
        let at = card_test::text_position(&shapes, "Velocity → Volume");
        let edits = harness.click(at);
        harness.apply(&edits);
        assert_eq!(harness.controls()[20], expected);
    };
    toggle(0.0);
    toggle(0.35);
}

#[test]
fn a_controller_moves_the_mod_wheel_that_the_card_shows() {
    use ndms_engine::LiveMidiEvent;
    use ndms_midi::{MidiEvent, MidiEventKind};

    // SamplerVoices.cpp:15 stores controller 1 in the Mod Wheel control itself.
    let mut harness = Harness::new();
    let stamp = harness.session.stamp();
    let graph = ndms_realtime::GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = ndms_engine::Renderer::prepare(harness.session.document(), 48_000).unwrap();
    harness.editor.device_meters =
        crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    let shown = |harness: &mut Harness| {
        let page = page_texts(harness);
        let at = page.iter().position(|text| text == "Mod wheel").unwrap();
        page[at..].iter().find(|text| text.ends_with('%')).cloned()
    };
    assert_eq!(shown(&mut harness).as_deref(), Some("0%"));
    let event = LiveMidiEvent::new(MidiEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: MidiEventKind::ControlChange {
            controller: 1,
            value: 127,
        },
    });
    renderer.queue_live_midi(&[event]).unwrap();
    renderer.process_live_preview(&mut [[0.0; 2]; 128], None);
    assert_eq!(shown(&mut harness).as_deref(), Some("100%"));
    assert_eq!(harness.session.stamp(), stamp, "the patch stays as it was");
}

#[test]
fn what_follows_the_waveform_stays_in_place_when_it_arrives() {
    let mut sliced = SamplerProgram::default();
    sliced.sliced = true;
    sliced.source_bpm = 120.0;
    sliced.set_cuts(vec![1200, -2400]);
    let mut warped = SamplerProgram::default();
    warped.playback = SamplerPlayback::Sync;
    warped.source_bpm = 120.0;
    warped.set_warp_markers(vec![[0.0, 0.0], [4800.0, 0.2]]);
    for program in [SamplerProgram::default(), sliced, warped] {
        let is_sliced = program.sliced;
        let mut h = Harness::new();
        h.set_program(program);
        h.waveform();
        h.editor.sampler.source = Default::default();
        // Tall enough for the whole card.
        let mut draw = || {
            let (ctx, editor) = (&h.ctx, &mut h.editor);
            card_test::frame_with_events_at_height(ctx, editor, &h.session, h.track, vec![], 4000.0)
                .0
                .shapes
        };
        let loading = draw();
        card_test::text_position(&loading, "Loading waveform…");
        // SamplerInstrumentCard.cs:278-282: "Random start" is hidden in Sliced mode.
        let below = |shapes: &[_]| {
            let mut ys = vec![
                card_test::text_position(shapes, "Snap to zero").y,
                card_test::text_position(shapes, "Slice").y,
                card_test::text_position(shapes, "Gain").y,
            ];
            if !is_sliced {
                ys.push(card_test::text_position(shapes, "Random start").y);
            }
            ys
        };
        let before = below(&loading);
        let loaded = loop {
            let shapes = draw();
            if card_test::find_text_position(&shapes, "Loading waveform…").is_none() {
                break shapes;
            }
            std::thread::yield_now();
        };
        assert_eq!(below(&loaded), before);
    }
}
