// SPDX-License-Identifier: AGPL-3.0-only
// Clip contents follow Nota ArrangementView.LaneControl.cs and StereoWaveforms.cs at ea4778c2.

use super::*;

const BEAT: f32 = 48.0;

fn open(tracks: Value) -> Harness {
    let mut ui = Harness::new(f64::from(BEAT));
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = tracks;
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = f64::from(BEAT);
    ui
}

fn lane(frame: &FullOutput, name: &str) -> Rect {
    bounds(control(frame, &format!("{name} arrangement lane")).1)
}

fn rect_of(frame: &FullOutput, name: &str) -> Rect {
    bounds(control(frame, name).1)
}

/// The painted peaks between two beats of a lane, from top to bottom.
/// Each is the drawing's own rectangle with its reach above and below the middle.
fn traces(frame: &FullOutput, lane: Rect, [from, to]: [f32; 2]) -> Vec<(Rect, [f32; 2])> {
    let beats = lane.left() + from * BEAT - 1.0..=lane.left() + to * BEAT + 1.0;
    let mut found: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|shape| {
            let Shape::Mesh(mesh) = &shape.shape else {
                return None;
            };
            let area = shape.clip_rect;
            let inside = lane.y_range().contains(area.center().y)
                && beats.contains(&area.left())
                && beats.contains(&area.right());
            if !inside {
                return None;
            }
            // The faded edge of the shape lies outside the level.
            let visible = mesh.vertices.iter().filter(|v| v.color.a() > 0);
            let reach = visible.map(|v| area.center().y - v.pos.y);
            let up = reach.clone().max_by(f32::total_cmp)?;
            Some((area, [up, reach.min_by(f32::total_cmp)?]))
        })
        .collect();
    found.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()));
    found.dedup_by_key(|(area, _)| area.top());
    found
}

#[test]
fn stereo_clips_show_left_above_right_on_rows_of_80_px_and_more() {
    let clip =
        |sample: &str, start: f64| json!({"sample":sample,"startBeat":start,"lengthFrames":48_000});
    let mut retained = clip("stereo.wav", 6.);
    retained["retainedTiming"] =
        json!({"originalStartBeat":6,"flatBpm":120,"startSeconds":3,"endSeconds":4});
    let mut looped = clip("stereo.wav", 9.);
    looped["loop"] = json!({"begin":0.,"end":2.,"offset":0.,"duration":4.});
    let mut ui = open(json!([{"type":0,"name":"Voice","audioClips":[
        clip("stereo.wav", 0.), clip("mono.wav", 3.), retained, looped
    ]}]));
    let ws = ui.app.workspace.as_mut().unwrap();
    for (name, stereo) in [("stereo.wav", true), ("mono.wav", false)] {
        let mut wave = crate::song::Waveform::from_audio(ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.75, -0.25]; 48_000],
        });
        wave.stereo = stereo;
        ws.assets
            .waveforms
            .insert(name.into(), Ok(std::sync::Arc::new(wave)));
    }
    ws.refresh();
    // StereoWaveforms.cs 20-27 splits from 56 px of content, which is a row of 80 px.
    for (height, expected) in [
        (54., [1, 1, 1, 1]),
        (79., [1, 1, 1, 1]),
        (80., [2, 1, 1, 2]),
        (128., [2, 1, 1, 2]),
    ] {
        let ws = ui.app.workspace.as_mut().unwrap();
        ws.arrangement.sizing.set_all_heights(&ws.song, height);
        ui.frame(vec![]);
        let frame = ui.frame(vec![]);
        let row = lane(&frame, "Voice");
        assert_eq!(row.height(), height);
        let spans = [[0., 2.], [3., 5.], [6., 8.], [9., 13.]];
        let shown = spans.map(|span| traces(&frame, row, span));
        assert_eq!(shown.each_ref().map(Vec::len), expected, "{height}");
        if expected[0] == 2 {
            let [(left, loud), (right, soft)] = shown[0].as_slice() else {
                unreachable!()
            };
            assert_eq!(left.height(), right.height());
            assert_eq!(right.top() - left.bottom(), 2.);
            let amp = left.height() / 2. - 1.;
            assert!((loud[0] - 0.75 * amp).abs() < 1., "{loud:?} of {amp}");
            assert!((soft[1] + 0.25 * amp).abs() < 1., "{soft:?} of {amp}");
        }
    }
}

/// The painted notes of a lane between two beats, as (top, height), from top to bottom.
fn notes(frame: &FullOutput, lane: Rect, [from, to]: [f32; 2]) -> Vec<[f32; 2]> {
    fn lines(shape: &Shape, out: &mut Vec<([Pos2; 2], f32)>) {
        match shape {
            Shape::Vec(children) => children.iter().for_each(|shape| lines(shape, out)),
            Shape::LineSegment { points, stroke } => out.push((*points, stroke.width)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for shape in &frame.shapes {
        if lane.y_range().contains(shape.clip_rect.center().y) {
            lines(&shape.shape, &mut found);
        }
    }
    let x = |beat: f32| lane.left() + beat * BEAT;
    let mut found: Vec<_> = found
        .into_iter()
        .filter(|([a, b], _)| {
            a.y == b.y
                && lane.contains(*a)
                && (a.x - x(from)).abs() < 1.5
                && (b.x - x(to)).abs() < 1.5
        })
        .map(|([a, _], width)| [a.y - width / 2., width])
        .collect();
    found.sort_by(|a, b| a[0].total_cmp(&b[0]));
    found
}

#[test]
fn midi_clips_of_one_track_share_the_pitch_scale_of_the_whole_track() {
    let clip = |start: f64, pitches: &[u8]| {
        let notes: Vec<_> = pitches
            .iter()
            .map(|pitch| json!({"pitch":pitch,"start":0,"length":2}))
            .collect();
        json!({"startBeat":start,"lengthBeats":2,"notes":notes})
    };
    let mut ui = open(json!([
        {"type":1,"name":"Keys","midiClips":[clip(0., &[60]), clip(3., &[72]), clip(6., &[60, 72])]},
        {"type":1,"name":"Bass","midiClips":[clip(0., &[36])]},
        {"type":1,"name":"Wide","midiClips":[clip(0., &[0]), clip(3., &[127])]}
    ]));
    let frame = ui.frame(vec![]);
    // LaneControl.cs 1739-1766: a step of at most 4 px per pitch, counted from the lowest one.
    let near = |found: &[[f32; 2]], expected: &[[f32; 2]]| {
        assert_eq!(found.len(), expected.len(), "{found:?} {expected:?}");
        for (a, b) in found.iter().zip(expected) {
            assert!((a[0] - b[0]).abs() < 0.01, "{found:?} {expected:?}");
            assert!((a[1] - b[1]).abs() < 0.01, "{found:?} {expected:?}");
        }
    };
    let keys = lane(&frame, "Keys");
    let (top, bottom) = (keys.top() + 19., keys.bottom() - 5.);
    let step = (bottom - top) / 13.;
    let (low, high) = ([bottom - step, step], [top, step]);
    near(&notes(&frame, keys, [0., 2.]), &[low]);
    near(&notes(&frame, keys, [3., 5.]), &[high]);
    near(&notes(&frame, keys, [6., 8.]), &[high, low]);

    let bass = lane(&frame, "Bass");
    near(&notes(&frame, bass, [0., 2.]), &[[bass.bottom() - 9., 4.]]);

    // 128 pitches in 30 px still leave a line of 1 px inside the clip.
    let wide = lane(&frame, "Wide");
    let (top, bottom) = (wide.top() + 19., wide.bottom() - 5.);
    near(&notes(&frame, wide, [0., 2.]), &[[bottom - 30. / 128., 1.]]);
    near(&notes(&frame, wide, [3., 5.]), &[[top, 1.]]);
}

#[test]
fn a_recorded_session_pass_uses_the_pitch_scale_of_its_own_slot() {
    // LaneControl.cs 2014 takes the range from the slot's notes alone.
    let mut ui = open(json!([{"type":1,"name":"Keys","sessionSlots":[
        {"scene":0,"name":"Riff","lengthBeats":4,"loop":true,"notes":[
            {"pitch":48,"start":0,"length":1},{"pitch":55,"start":2,"length":1}
        ]}
    ]}]));
    let ws = ui.app.workspace.as_mut().unwrap();
    let previews = [crate::record::SessionClipPreview {
        track: ws.session.track_id(0).unwrap(),
        scene: 0,
        span: ndms_recording::SessionSpan {
            start_beat: 1.,
            end_beat: 7.,
            phase: 0.,
            gain: 1.,
        },
    }];
    let frame = ui.ctx.run(
        RawInput {
            screen_rect: Some(SCREEN),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ws.arrangement.show(
                    ui,
                    &ws.session,
                    &ws.song,
                    &ws.assets,
                    ArrangementTransport {
                        session_recording: &previews,
                        ..(0., true).into()
                    },
                    TrackMenu {
                        language: crate::settings::Language::English,
                        recent: &[],
                    },
                    &CueOutput::Disabled,
                );
            });
        },
    );
    let row = lane(&frame, "Keys");
    // Eight pitches in 30 px, so 3.75 px each.
    let (low, high) = ([row.bottom() - 8.75, 3.75], [row.top() + 19., 3.75]);
    for (span, expected) in [([1., 2.], low), ([3., 4.], high), ([5., 6.], low)] {
        assert_eq!(notes(&frame, row, span), [expected], "{span:?}");
    }
}

#[test]
fn a_running_audio_take_covers_the_clip_below_and_splits_its_channels() {
    use crate::record::live_audio::tests::{Feed, linear};
    let mut ui = open(json!([
        {"type":0,"name":"Voice","audioClips":[
            {"sample":"old.wav","startBeat":0,"lengthFrames":96_000}
        ]},
        {"type":0,"name":"Mono"}
    ]));
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 80.);
    let (state, mut feed) = Feed::start(&ws.session, linear(24_000), &[2, 1]);
    // From beat 1 to 2.5 on the stereo track and to 2 on the mono one.
    feed.push((&state, &ws.session), 0, 24_000, ([0.75, -0.25], 36_000));
    feed.push((&state, &ws.session), 1, 24_000, ([0.5, 0.9], 24_000));
    ui.app.recording = state;
    ui.frame(vec![]);
    let frame = ui.frame(vec![]);
    let record = |alpha| crate::theme::color(crate::theme::DANGER).gamma_multiply_u8(alpha);
    let take = |row: Rect| {
        let shapes = frame.shapes.iter().map(|shape| &shape.shape);
        let found: Vec<_> = shapes
            .filter_map(|shape| match shape {
                Shape::Rect(shape) if row.contains_rect(shape.rect) => Some(shape),
                _ => None,
            })
            .collect();
        let place = found.iter().position(|shape| shape.fill == record(0x33));
        let place = place.expect("the red box of the take");
        // The lane's own colour hides what the take replaces.
        let mask = found[place - 1];
        assert_eq!(mask.fill, crate::theme::color(crate::theme::CANVAS));
        assert_eq!(mask.rect, found[place].rect.expand2(vec2(0., 1.)));
        assert_eq!(found[place].stroke, Stroke::new(1.5, record(0xc0)));
        found[place].rect
    };
    let voice = lane(&frame, "Voice");
    let shown = take(voice);
    let beat = |row: Rect, beat: f32| row.left() + beat * BEAT;
    assert_eq!(
        shown.y_range(),
        egui::Rangef::new(voice.top() + 2., voice.bottom() - 2.)
    );
    assert!((shown.left() - beat(voice, 1.)).abs() < 0.01);
    assert!((shown.right() - beat(voice, 2.5)).abs() < 0.01);
    // StereoWaveforms.cs 151-168: left above right, with a gap of 2 px.
    let waves = traces(&frame, voice, [1., 2.5]);
    let [(left, loud), (right, soft)] = waves.as_slice() else {
        panic!("{waves:?}");
    };
    assert_eq!(right.top() - left.bottom(), 2.);
    let amp = left.height() / 2. - 1.;
    assert!((loud[0] - 0.75 * amp).abs() < 0.01, "{loud:?} of {amp}");
    assert!((soft[0] + 0.25 * amp).abs() < 0.01, "{soft:?} of {amp}");

    let mono = lane(&frame, "Mono");
    assert!((take(mono).right() - beat(mono, 2.)).abs() < 0.01);
    let waves = traces(&frame, mono, [1., 2.]);
    let [(area, level)] = waves.as_slice() else {
        panic!("{waves:?}");
    };
    assert!((level[0] - 0.5 * (area.height() / 2. - 1.)).abs() < 0.01);
    let labels = |row: Rect| {
        let texts = frame.shapes.iter().filter(|shape| match &shape.shape {
            Shape::Text(text) => text.galley.text() == "REC" && row.contains(text.pos),
            _ => false,
        });
        texts.count()
    };
    assert_eq!([labels(voice), labels(mono)], [1, 1]);

    // The lane of an automated track keeps showing what is being recorded.
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    ui.frame(vec![]);
    let frame = ui.frame(vec![]);
    let voice = rect_of(&frame, "Voice automation · Volume");
    let boxes = frame.shapes.iter().filter(|shape| {
        matches!(&shape.shape, Shape::Rect(shape)
            if shape.fill == record(0x33) && voice.y_range().contains(shape.rect.center().y))
    });
    assert_eq!(boxes.count(), 1);
}
