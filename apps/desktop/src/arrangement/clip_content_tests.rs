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

/// ArrangementView.LaneControl.cs 1523 hides the source and 1600-1613 draws the clip where it lands.
#[test]
fn a_clip_dragged_to_another_track_shows_its_notes_there() {
    let clip = |start: f64, pitch: u8| {
        json!({"startBeat":start,"lengthBeats":2,"name":format!("Note {pitch}"),
            "notes":[{"pitch":pitch,"start":0,"length":2}]})
    };
    let mut ui = open(json!([
        {"type":1,"name":"Keys","color":1,"midiClips":[clip(1., 60)]},
        {"type":1,"name":"Bass","color":2,"midiClips":[clip(6., 48)]}
    ]));
    let initial = ui.frame(vec![]);
    let keys = lane(&initial, "Keys");
    let bass = lane(&initial, "Bass");
    let own = [[keys.bottom() - 9., 4.]];
    assert_eq!(notes(&initial, keys, [1., 3.]), own);
    let press = pos2(keys.left() + 2. * BEAT, keys.center().y);
    let below = pos2(press.x + BEAT, bass.center().y);
    let before = ui.workspace().session.stamp();
    ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);
    ui.frame(vec![Event::PointerMoved(below)]);
    let dragged = ui.frame(vec![]);
    // The range is now 48 to 60. One pitch is 30 / 13 px, and the clip is on the top one.
    let step = 30. / 13.;
    let shown = notes(&dragged, bass, [2., 4.]);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!((shown[0][0] - (bass.top() + 19.)).abs() < 0.01, "{shown:?}");
    assert!((shown[0][1] - step).abs() < 0.01, "{shown:?}");
    assert!(notes(&dragged, keys, [1., 3.]).is_empty());
    let colour = |index: usize| track_color(ui.workspace().song.tracks[index].color);
    assert_ne!(colour(0), colour(1));
    let body = mix(crate::theme::role("BgApp"), colour(1), 0.20).gamma_multiply(0.5);
    assert!(dragged.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(shape) if shape.fill == body && bass.contains_rect(shape.rect))
    }));

    // Back on its own track, the clip is drawn in its lane again.
    ui.frame(vec![Event::PointerMoved(press)]);
    let back = ui.frame(vec![]);
    assert_eq!(notes(&back, keys, [1., 3.]), own);
    assert!(notes(&back, bass, [2., 4.]).is_empty());
    ui.frame(vec![Event::PointerMoved(below)]);
    ui.frame(vec![pointer(below, false)]);
    ui.frame(vec![]);
    let session = &ui.workspace().session;
    assert_eq!(session.stamp().revision, before.revision + 1);
    let tracks = &session.document().manifest()["tracks"];
    assert!(tracks[0]["midiClips"].as_array().unwrap().is_empty());
    let landed = tracks[1]["midiClips"].as_array().unwrap();
    assert!(landed.iter().any(|clip| clip["startBeat"] == 2.));
}

/// ArrangementView.LaneControl.cs 121-129 and 2244-2275.
#[test]
fn a_solid_clip_draws_its_title_over_notes_that_start_at_its_top() {
    let clip = |start: f64, name: &str| {
        json!({"startBeat":start,"lengthBeats":2,"name":name,
            "notes":[{"pitch":60,"start":0,"length":2}]})
    };
    let mut ui = open(json!([
        {"type":1,"name":"Keys","midiClips":[clip(0., "Plain"), clip(3., "Picked")]}
    ]));
    let ws = ui.app.workspace.as_mut().unwrap();
    let track = ws.session.track_id(0).unwrap();
    ws.arrangement.selection = Some(Selection {
        track,
        clip: Some(1),
    });
    ui.app.settings.current.appearance.clip_style = crate::theme::ClipStyle::Solid;
    ui.app.settings.apply_stored_appearance(&ui.ctx);
    ui.frame(vec![]);
    let frame = ui.frame(vec![]);
    let row = lane(&frame, "Keys");
    let tone = track_color(ui.workspace().song.tracks[0].color);
    let boxes = |from: f32, to: f32| {
        let mut found = Vec::new();
        for (order, shape) in frame.shapes.iter().enumerate() {
            let Shape::Rect(shape) = &shape.shape else {
                continue;
            };
            let sides = (shape.rect.left() - row.left() - from * BEAT).abs() < 0.01
                && (shape.rect.right() - row.left() - to * BEAT).abs() < 0.01;
            if sides && row.contains_rect(shape.rect) {
                found.push((order, shape.clone()));
            }
        }
        found
    };
    let note = |from: f32, to: f32| {
        let at = |shape: &Shape| {
            matches!(shape, Shape::LineSegment { points, .. }
            if (points[0].x - row.left() - from * BEAT).abs() < 1.5
                && (points[1].x - row.left() - to * BEAT).abs() < 1.5
                && row.contains(points[0]) && points[0].y == points[1].y)
        };
        frame
            .shapes
            .iter()
            .position(|shape| at(&shape.shape))
            .unwrap()
    };
    // The one pitch of the track is 4 px high at the bottom of the clip.
    assert_eq!(notes(&frame, row, [0., 2.]), [[row.bottom() - 6., 4.]]);
    for (span, band, outlined) in [
        (
            [0., 2.],
            mix(tone, crate::theme::role("ShadeDown"), 0.30),
            false,
        ),
        ([3., 5.], themed(AMBER), true),
    ] {
        let found = boxes(span[0], span[1]);
        let body = &found
            .iter()
            .find(|(_, shape)| shape.fill == tone)
            .unwrap()
            .1;
        assert_eq!(
            body.rect.y_range(),
            egui::Rangef::new(row.top() + 2., row.bottom() - 2.)
        );
        let (order, title) = found.iter().find(|(_, shape)| shape.fill == band).unwrap();
        assert_eq!(
            title.rect.y_range(),
            egui::Rangef::new(row.top() + 2., row.top() + 14.)
        );
        assert!(
            *order > note(span[0], span[1]),
            "the title covers the notes"
        );
        let strokes = found.iter().filter(|(_, shape)| shape.stroke.width > 0.);
        assert_eq!(strokes.count(), usize::from(outlined));
    }
    let clip = Rect::from_min_max(pos2(100., 40.), pos2(300., 90.));
    let fades = clip_adsr_frame(clip, 1.).rect;
    assert_eq!([fades.top(), fades.bottom()], [46., 87.]);
    ui.app.settings.current.appearance.clip_style = crate::theme::ClipStyle::Tinted;
    ui.app.settings.apply_stored_appearance(&ui.ctx);
    let fades = clip_adsr_frame(clip, 1.).rect;
    assert_eq!([fades.top(), fades.bottom()], [58.5, 87.]);
}

/// ArrangementView.LaneControl.cs 568 and 1846: a move along the track carries the clip itself,
/// and the linked clips on their own tracks with it.
#[test]
fn a_clip_moved_along_its_track_and_its_linked_clip_move_as_they_are() {
    let clip = |name: &str| {
        json!({"startBeat":1,"lengthBeats":2,"name":name,
            "notes":[{"pitch":60,"start":0,"length":2}]})
    };
    let mut ui = open(json!([
        {"type":3,"name":"Band","editLink":true},
        {"type":1,"name":"Keys","color":1,"groupId":0,"midiClips":[clip("A")]},
        {"type":1,"name":"Bass","color":2,"groupId":0,"midiClips":[clip("B")]}
    ]));
    let initial = ui.frame(vec![]);
    let rows = ["Keys", "Bass"].map(|name| lane(&initial, name));
    let press = pos2(rows[0].left() + 2. * BEAT, rows[0].center().y);
    ui.frame(vec![Event::PointerMoved(press), pointer(press, true)]);
    ui.frame(vec![Event::PointerMoved(press + vec2(3. * BEAT, 0.))]);
    let dragged = ui.frame(vec![]);
    for (index, row) in rows.into_iter().enumerate() {
        let own = [[row.bottom() - 9., 4.]];
        assert_eq!(notes(&dragged, row, [4., 6.]), own);
        assert!(notes(&dragged, row, [1., 3.]).is_empty());
        let tone = track_color(ui.workspace().song.tracks[index + 1].color);
        let body = mix(crate::theme::role("BgApp"), tone, 0.20);
        let bodies = dragged.shapes.iter().filter(|shape| {
            matches!(&shape.shape, Shape::Rect(shape)
                if shape.fill == body && row.contains_rect(shape.rect)
                    && (shape.rect.left() - row.left() - 4. * BEAT).abs() < 0.01)
        });
        assert_eq!(bodies.count(), 1);
    }
    assert!(!dragged.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(shape) if shape.fill == themed(AMBER).linear_multiply(0.22))
    }));
}

/// One drag of a clip's edge or loop, and what it shows until the release.
struct Reshaping {
    press: [f32; 2],
    alt: bool,
    to: f32,
    body: [f32; 2],
    notes: &'static [[f32; 2]],
    gone: [f32; 2],
    bar: Option<f32>,
    tip: &'static str,
}

/// ArrangementView.LaneControl.cs 557-622 and 1747-1800: the clip itself takes the new length, and
/// its notes stay in the song, scale or repeat. 1530-1537 and 2253-2257 mark the edge that is held.
/// 1630-1645 names the beat of that edge, the start of a stretch or the loop's offset.
#[test]
fn a_dragged_edge_changes_the_clip_itself_and_names_its_beat() {
    let phrase = |region: Value| {
        json!({"startBeat":1,"lengthBeats":4,"name":"A","loop":region,
            "notes":[{"pitch":60,"start":0,"length":1},{"pitch":60,"start":2,"length":2}]})
    };
    let looped = json!({"begin":0,"end":2,"offset":0});
    let (middle, corner) = (0., 21.);
    for (region, drag) in [
        (
            Value::Null,
            Reshaping {
                press: [4.95, middle],
                alt: false,
                to: 3.95,
                body: [1., 4.],
                notes: &[[1., 2.], [3., 4.]],
                gone: [3., 5.],
                bar: Some(4.),
                tip: "2.1",
            },
        ),
        (
            Value::Null,
            Reshaping {
                press: [1.05, middle],
                alt: false,
                to: 2.55,
                body: [2.5, 5.],
                notes: &[[3., 5.]],
                gone: [1., 2.],
                bar: Some(2.5),
                tip: "1.3.5",
            },
        ),
        (
            Value::Null,
            Reshaping {
                press: [4.95, middle],
                alt: true,
                to: 2.95,
                body: [1., 3.],
                notes: &[[1., 1.5], [2., 3.]],
                gone: [3., 5.],
                bar: Some(3.),
                tip: "1.2",
            },
        ),
        (
            Value::Null,
            Reshaping {
                press: [4.95, corner],
                alt: false,
                to: 8.95,
                body: [1., 9.],
                notes: &[[1., 2.], [3., 5.], [5., 6.], [7., 9.]],
                gone: [2., 3.],
                bar: Some(9.),
                tip: "3.2",
            },
        ),
        (
            looped.clone(),
            Reshaping {
                press: [1.05, middle],
                alt: false,
                to: 2.05,
                body: [2., 5.],
                notes: &[[3., 4.]],
                gone: [1., 2.],
                bar: Some(2.),
                tip: "1.3",
            },
        ),
        (
            looped,
            Reshaping {
                press: [3., middle],
                alt: true,
                to: 3.5,
                body: [1., 5.],
                notes: &[[1.5, 2.5], [3.5, 4.5]],
                gone: [1., 2.],
                bar: None,
                tip: "Offset 1.5 beats",
            },
        ),
    ] {
        let mut ui = open(json!([{"type":1,"name":"Keys","midiClips":[phrase(region)]}]));
        ui.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .grid_settings
            .snap = false;
        let first = ui.frame(vec![]);
        let row = lane(&first, "Keys");
        let modifiers = if drag.alt {
            Modifiers::ALT
        } else {
            Modifiers::NONE
        };
        let press = pos2(
            row.left() + drag.press[0] * BEAT,
            row.center().y + drag.press[1],
        );
        let to = pos2(row.left() + drag.to * BEAT, press.y);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        let before = ui.workspace().session.stamp();
        ui.frame_with_modifiers(
            vec![Event::PointerMoved(press), button(press, true)],
            modifiers,
        );
        ui.frame_with_modifiers(vec![Event::PointerMoved(to)], modifiers);
        let held = ui.frame_with_modifiers(vec![], modifiers);
        let name = drag.tip;
        let tone = track_color(ui.workspace().song.tracks[0].color);
        let shown = |frame: &FullOutput| {
            for span in drag.notes {
                assert_eq!(notes(frame, row, *span).len(), 1, "{name}: {span:?}");
            }
            assert!(notes(frame, row, drag.gone).is_empty(), "{name}");
            let bodies = bodies(frame, row, tone);
            assert_eq!(bodies.len(), 1, "{name}: {bodies:?}");
            for (edge, beat) in [bodies[0].left(), bodies[0].right()].iter().zip(drag.body) {
                assert!((edge - row.left() - beat * BEAT).abs() < 0.01, "{name}");
            }
        };
        shown(&held);
        assert_eq!(
            edge_bars(&held, row),
            drag.bar.into_iter().collect::<Vec<_>>()
        );
        assert!(paints_text(&held, name, ui.screen), "{name}");
        assert_eq!(ui.workspace().session.stamp(), before);
        ui.frame_with_modifiers(vec![button(to, false)], modifiers);
        ui.frame(vec![Event::PointerMoved(pos2(8., 8.))]);
        let landed = ui.frame(vec![]);
        shown(&landed);
        assert!(!paints_text(&landed, name, ui.screen), "{name}");
        assert_eq!(
            ui.workspace().session.stamp().revision,
            before.revision + 1,
            "{name}"
        );
    }
}

/// The bodies of a track's clips. The pieces of a repeating clip count as one.
fn bodies(frame: &FullOutput, row: Rect, tone: Color32) -> Vec<Rect> {
    let body = mix(crate::theme::role("BgApp"), tone, 0.20);
    let mut found = Vec::new();
    let mut pieces = Rect::NOTHING;
    for shape in &frame.shapes {
        match &shape.shape {
            Shape::Rect(shape) if shape.fill == body && row.contains_rect(shape.rect) => {
                found.push(shape.rect);
            }
            Shape::Path(path) if path.fill == body => {
                let area = Rect::from_points(&path.points);
                if row.contains_rect(area) {
                    pieces |= area;
                }
            }
            _ => {}
        }
    }
    found.extend(pieces.is_positive().then_some(pieces));
    found
}

/// The beats of a lane whose clip edge is marked for a resize.
fn edge_bars(frame: &FullOutput, row: Rect) -> Vec<f32> {
    let hot = grid_ink("MarkerHot");
    let bars = frame.shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Rect(shape) if shape.fill == hot && row.contains_rect(shape.rect) => {
            assert_eq!(shape.rect.width(), 2.5);
            Some(((shape.rect.center().x - row.left()) / BEAT * 8.).round() / 8.)
        }
        _ => None,
    });
    bars.collect()
}

/// ArrangementView.LaneControl.cs 598-622: the linked clips take the change with the one that is
/// held. Only that one marks its edge (1533-1537), and it does so before the press as well.
#[test]
fn linked_clips_change_with_a_dragged_edge_and_only_the_held_one_is_marked() {
    let clip = |name: &str| {
        json!({"startBeat":1,"lengthBeats":4,"name":name,
            "notes":[{"pitch":60,"start":0,"length":4}]})
    };
    let mut ui = open(json!([
        {"type":3,"name":"Band","editLink":true},
        {"type":1,"name":"Keys","color":1,"groupId":0,"midiClips":[clip("A")]},
        {"type":1,"name":"Bass","color":2,"groupId":0,"midiClips":[clip("B")]}
    ]));
    let first = ui.frame(vec![]);
    let rows = ["Keys", "Bass"].map(|name| lane(&first, name));
    let press = pos2(rows[0].left() + 4.95 * BEAT, rows[0].center().y);
    ui.frame(vec![Event::PointerMoved(press)]);
    let hovered = ui.frame(vec![]);
    let marks = |frame: &FullOutput| rows.map(|row| edge_bars(frame, row));
    let unmarked: [Vec<f32>; 2] = Default::default();
    assert_eq!(marks(&hovered), [vec![5.], vec![]]);
    let inside = press - vec2(BEAT, 0.);
    ui.frame(vec![Event::PointerMoved(inside)]);
    assert_eq!(marks(&ui.frame(vec![])), unmarked);
    ui.frame(vec![Event::PointerMoved(press)]);
    ui.frame(vec![pointer(press, true)]);
    ui.frame(vec![Event::PointerMoved(press - vec2(2. * BEAT, 0.))]);
    let held = ui.frame(vec![]);
    assert_eq!(marks(&held), [vec![3.], vec![]]);
    for (index, row) in rows.into_iter().enumerate() {
        assert_eq!(notes(&held, row, [1., 3.]).len(), 1);
        assert!(notes(&held, row, [1., 5.]).is_empty());
        let tone = track_color(ui.workspace().song.tracks[index + 1].color);
        let bodies = bodies(&held, row, tone);
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!((bodies[0].right() - row.left() - 3. * BEAT).abs() < 0.01);
    }
    ui.frame(vec![Event::PointerMoved(press), pointer(press, false)]);
    let back = ui.frame(vec![]);
    // Releasing lets the unselected group shrink to its slim bar, so read each lane's new row.
    for row in ["Keys", "Bass"].map(|name| lane(&back, name)) {
        assert_eq!(notes(&back, row, [1., 5.]).len(), 1);
    }
}

/// ArrangementView.LaneControl.cs 2359-2416: the waveform keeps its place while an edge moves, so
/// the release does not change the picture.
#[test]
fn an_audio_clip_under_a_drag_looks_as_it_does_after_the_release() {
    let plain = json!({"sample":"samples/input.wav","startBeat":1,"lengthFrames":48_000});
    let mut looped = plain.clone();
    looped["loop"] = json!({"begin":0.,"end":2.,"offset":0.,"duration":4.});
    for (clip, press, below, alt, to, span) in [
        (&plain, 2.95, 0., false, 1.95, [1., 2.]),
        (&plain, 1.05, 0., false, 1.55, [1.5, 3.]),
        (&plain, 2.95, 21., false, 6.95, [1., 7.]),
        (&looped, 4.95, 0., false, 3.95, [1., 4.]),
        (&looped, 3., 0., true, 3.5, [1., 5.]),
    ] {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: (0..48_000)
                .map(|frame| [frame as f32 / 48_000.; 2])
                .collect(),
        };
        let (_dir, mut app) = clip_sample_tests::project_with_file(&ctx, &audio, |manifest| {
            manifest["tracks"] = json!([{"type":0,"name":"Voice","audioClips":[clip]}]);
        });
        let ws = app.workspace.as_mut().unwrap();
        ws.arrangement.pixels_per_beat = f64::from(BEAT);
        ws.arrangement.grid_settings.snap = false;
        let wave = Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            audio,
        )));
        ws.assets.waveforms.insert("samples/input.wav".into(), wave);
        ws.refresh();
        let screen = SCREEN;
        let mut ui = Harness { app, ctx, screen };
        let first = ui.frame(vec![]);
        let row = lane(&first, "Voice");
        let tone = track_color(ui.workspace().song.tracks[0].color);
        let contour = |frame: &FullOutput| -> Vec<Pos2> {
            let shapes = frame.shapes.iter().filter(|shape| {
                row.contains_rect(shape.clip_rect.intersect(row)) && shape.clip_rect.width() > 1.
            });
            shapes
                .filter_map(|shape| match &shape.shape {
                    Shape::Mesh(mesh) if row.y_range().contains(shape.clip_rect.center().y) => {
                        Some(mesh.vertices.iter().map(|vertex| vertex.pos))
                    }
                    _ => None,
                })
                .flatten()
                .collect()
        };
        let modifiers = if alt { Modifiers::ALT } else { Modifiers::NONE };
        let press = pos2(row.left() + press * BEAT, row.center().y + below);
        let to = pos2(row.left() + to * BEAT, press.y);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        let before = ui.workspace().session.stamp();
        let moved = vec![Event::PointerMoved(press), button(press, true)];
        ui.frame_with_modifiers(moved, modifiers);
        ui.frame_with_modifiers(vec![Event::PointerMoved(to)], modifiers);
        let held = ui.frame_with_modifiers(vec![], modifiers);
        ui.frame_with_modifiers(vec![button(to, false)], modifiers);
        ui.frame(vec![Event::PointerMoved(pos2(8., 8.))]);
        let landed = ui.frame(vec![]);
        assert_eq!(
            ui.workspace().session.stamp().revision,
            before.revision + 1,
            "{span:?}"
        );
        for frame in [&held, &landed] {
            let bodies = bodies(frame, row, tone);
            assert_eq!(bodies.len(), 1, "{span:?}: {bodies:?}");
            assert!((bodies[0].left() - row.left() - span[0] * BEAT).abs() < 0.01);
            assert!((bodies[0].right() - row.left() - span[1] * BEAT).abs() < 0.01);
        }
        let [held, landed, first] = [&held, &landed, &first].map(contour);
        assert!(!held.is_empty() && held.len() == landed.len(), "{span:?}");
        assert_ne!(held, first, "{span:?}");
        for (a, b) in held.iter().zip(&landed) {
            assert!((*a - *b).length() < 0.05, "{span:?}: {a:?} {b:?}");
        }
    }
}
