// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// The Sample tab's tools: MosaicInstrumentCard.cs 499-506 and MosaicWaveSection.cs 101-119 at ea4778c2.

use std::time::{Duration, Instant};

use super::*;
use ndms_instruments::MosaicWaveformSource;
use ndms_session::{MosaicLoop, MosaicSampleMarker};

const LEN: usize = 4800;

/// A square wave with half cycles of 32 frames between two stretches 78 dB below it.
fn bursts() -> Audio {
    Audio {
        sample_rate: 48_000,
        frames: (0..LEN)
            .map(|at| match at {
                1000..3800 if (at - 1000) / 32 % 2 == 0 => [0.8; 2],
                1000..3800 => [-0.8; 2],
                _ => [0.0001; 2],
            })
            .collect(),
    }
}

fn markers(h: &Harness) -> [f64; 4] {
    h.session
        .command_snapshot()
        .mosaic_zone_sample(h.track, 0)
        .unwrap()
        .unwrap()
        .markers
}

fn wave(output: &FullOutput) -> Option<Rect> {
    output.shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Rect(shape)
            if shape.fill == theme::color(theme::WELL) && shape.rect.height() == 96.0 =>
        {
            Some(shape.rect.shrink(7.0))
        }
        _ => None,
    })
}

/// Waits for the selected zone's waveform.
fn load(h: &mut Harness) -> FullOutput {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let output = h.render();
        if wave(&output).is_some() {
            return output;
        }
        assert!(Instant::now() < deadline, "the waveform did not load");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Clicks a button of the section and returns whether it was enabled.
fn tool(h: &mut Harness, name: &str) -> bool {
    use eframe::egui::accesskit::{Action, ActionRequest};

    let tree = load(h).platform_output.accesskit_update.unwrap();
    let (target, node) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(name))
        .unwrap_or_else(|| panic!("missing {name}"));
    let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *target,
        action: Action::Click,
        data: None,
    })]);
    assert_eq!(commands.len(), usize::from(!node.is_disabled()));
    h.session.apply(h.session.stamp(), &commands).unwrap();
    !node.is_disabled()
}

#[test]
fn f1273_snap_and_trim_move_the_markers_where_nota_puts_them() {
    let session = Harness::with_sample(bursts(), 1).session;
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic sample tools.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());

    // The sample in memory, and the one that stays on disk.
    for (session, on_disk) in [(session, false), (reopened, true)] {
        let mut h = Harness::with_session(session);
        let source = h
            .session
            .command_snapshot()
            .mosaic_zone_sample(h.track, 0)
            .unwrap()
            .unwrap()
            .source;
        assert_eq!(matches!(source, MosaicWaveformSource::Wav(_)), on_disk);
        let before = h.session.stamp().revision;

        // A marker at its default stays there, except for the start.
        assert!(tool(&mut h, "Snap to zero"));
        assert_eq!(markers(&h), [1032.0, -1.0, -1.0, -1.0]);
        assert!(tool(&mut h, "Trim silence"));
        assert_eq!(markers(&h), [1000.0, 3801.0, -1.0, -1.0]);
        assert_eq!(h.session.stamp().revision, before + 2);

        let place = |marker, frame| Command::EditMosaic {
            track: h.track,
            edit: MosaicEdit::ZoneSampleMarker {
                index: 0,
                marker,
                frame: Some(frame),
            },
        };
        let placed = [
            place(MosaicSampleMarker::Start, 1010),
            place(MosaicSampleMarker::End, 3700),
            place(MosaicSampleMarker::LoopStart, 1100),
            place(MosaicSampleMarker::LoopEnd, 3000),
        ];
        h.session.apply(h.session.stamp(), &placed).unwrap();
        assert!(tool(&mut h, "Snap to zero"));
        assert_eq!(markers(&h), [1032.0, 3689.0, 1096.0, 2985.0]);
        // One click is one step.
        h.session.undo(h.session.stamp()).unwrap();
        assert_eq!(markers(&h), [1010.0, 3700.0, 1100.0, 3000.0]);
        // Trimming leaves the loop.
        assert!(tool(&mut h, "Trim silence"));
        assert_eq!(markers(&h), [1000.0, 3801.0, 1100.0, 3000.0]);
    }
}

#[test]
fn f1273_a_silent_sample_has_no_edges_to_trim() {
    let mut h = Harness::with_sample(
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; LEN],
        },
        1,
    );
    assert!(!tool(&mut h, "Trim silence"));
    assert_eq!(markers(&h), [0.0, -1.0, -1.0, -1.0]);
}

#[test]
fn f1273_the_sample_section_edits_and_shows_the_loop_crossfade() {
    let mut h = Harness::with_sample(bursts(), 1);
    let edit = |changes| Command::EditMosaic {
        track: h.track,
        edit: MosaicEdit::Zone {
            index: 0,
            changes: Some(changes),
        },
    };
    let forward = edit(MosaicZoneEdit {
        loop_mode: Some(MosaicLoop::Forward),
        ..Default::default()
    });
    let ping_pong = edit(MosaicZoneEdit {
        loop_mode: Some(MosaicLoop::PingPong),
        ..Default::default()
    });
    // The blended end of the loop, as a share of the sample.
    let blended = |h: &mut Harness| {
        load(h).shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Rect(shape) if shape.fill == theme::color(theme::SOLO).gamma_multiply(0.3) => {
                Some(shape.rect.width())
            }
            _ => None,
        })
    };
    h.session.apply(h.session.stamp(), &[forward]).unwrap();
    assert_eq!(blended(&mut h), None);
    h.edit_number("Loop crossfade (ms)", 20.0);
    assert_eq!(h.zones()[0].crossfade, 0.02);
    assert_eq!(h.zones()[1].crossfade, 0.0);
    // 960 of the 4,800 frames.
    let short = blended(&mut h).unwrap();
    h.edit_number("Loop crossfade (ms)", 500.0);
    assert_eq!(h.zones()[0].crossfade, 0.5);
    // At most half of the loop, which is the whole sample here.
    let long = blended(&mut h).unwrap();
    assert!((long / short - 2.5).abs() < 0.01, "{short} {long}");
    h.session.apply(h.session.stamp(), &[ping_pong]).unwrap();
    assert_eq!(blended(&mut h), None);
    for _ in 0..2 {
        h.session.undo(h.session.stamp()).unwrap();
    }
    assert_eq!(h.zones()[0].crossfade, 0.02);
}

#[test]
fn f1273_the_waveform_shows_where_the_selected_zone_sounds() {
    use ndms_realtime::GraphStamp;

    let mut h = Harness::with_sample(bursts(), 1);
    let line = |output: &FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            Shape::LineSegment { points, stroke }
                if stroke.color == theme::color(theme::INK)
                    && stroke.width == 1.0
                    && points[0].x == points[1].x
                    && (points[0].y - points[1].y).abs() == 82.0 =>
            {
                Some(points[0].x)
            }
            _ => None,
        })
    };
    assert_eq!(line(&load(&mut h)), None);

    let stamp = h.session.stamp();
    let graph = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = Renderer::prepare(h.session.document(), 48_000).unwrap();
    h.editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    let mut play = |blocks| {
        for _ in 0..blocks {
            audio.process(&mut [[0.0; 2]; 128]);
        }
    };
    play(4);
    let early = line(&load(&mut h)).expect("the sounding zone has a position");
    play(12);
    let later = line(&load(&mut h)).expect("the sounding zone still has a position");
    let width = wave(&load(&mut h)).unwrap().width();
    let moved = f64::from((later - early) / width);
    // Twelve blocks of 128 frames in a sample of 4,800.
    assert!((moved - 0.32).abs() < 0.05, "{moved}");

    // Another zone has no position while this one sounds.
    let output = load(&mut h);
    h.click(text_position(&output.shapes, "Next"));
    assert_eq!(line(&load(&mut h)), None);
}
