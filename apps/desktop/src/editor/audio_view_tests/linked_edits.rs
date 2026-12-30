// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

fn project(root: &std::path::Path, track: Value, frames: Vec<[f32; 2]>) -> ProjectSession {
    fs::create_dir_all(root.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav_with_channels(&root.join(SAMPLE), 2)
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([track]);
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(root).unwrap())
}

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    ndms_engine::Renderer::prepare(document, 48_000)
        .unwrap()
        .render(60_000, 256)
        .unwrap()
        .frames
}

#[test]
fn f0909_reverse_keeps_the_take_and_retained_clock_through_history_and_reopen() {
    for warped in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("original.nota");
        let mut frames = vec![[0.0; 2]; 96_000];
        frames[12_000..36_000].fill([0.125, 0.0]);
        frames[36_000..60_000].fill([0.75, 0.0]);
        let mut clip = json!({
            "sample": SAMPLE, "takeId": 7, "startBeat": 0.5,
            "sourceOffsetFrames": 12_000, "lengthFrames": 48_000, "gain": 0.5,
            "volumeEnvelope":[{"beat":0,"value":0.5,"extra":123}],
            "retainedTiming": {"originalStartBeat": 1, "flatBpm": 240,
                               "startSeconds": 0.25, "endSeconds": 0.75}
        });
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(5);
            clip["warpBeats"] = json!(2);
            clip["warpMarkers"] = json!([{"beat":0,"src":12000},{"beat":2,"src":60000}]);
        } else {
            clip["pitchSemitones"] = json!(12);
        }
        let track = json!({"type":0, "pan":-1, "audioClips":[clip],
            "takes":[{"id":7, "group":2, "sample":SAMPLE, "originBeat":0,
                      "sourceOffsetFrames":0, "lengthFrames":96_000}]});
        let mut view = EnvelopeView::new();
        view.editor.clip_panel.audio.pick(Section::Playback);
        view.assets = assets(frames.clone());
        let mut session = project(&root, track, frames);
        let source = fs::read(root.join(SAMPLE)).unwrap();
        let original = session.document().manifest().clone();
        let before = render(session.document());
        let (screen, _) = view.draw(&session, 0, 0., vec![]);
        let (_, edits) = view.click(&session, 0, 0., &screen, "Reverse");
        assert!(matches!(
            edits.as_slice(),
            [Command::SetClipReversed { reversed: true, .. }]
        ));
        session.apply(session.stamp(), &edits).unwrap();
        let mut expected = original.clone();
        expected["tracks"][0]["audioClips"][0]["reversed"] = json!(true);
        assert_eq!(session.document().manifest(), &expected);
        let after = render(session.document());
        assert_eq!([before[18_000][0], before[30_000][0]], [0.03125, 0.1875]);
        assert_eq!([after[18_000][0], after[30_000][0]], [0.1875, 0.03125]);
        assert!(
            after[..12_000]
                .iter()
                .chain(&after[36_000..])
                .all(|f| *f == [0.; 2])
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(render(session.document()) == before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
        assert!(render(session.document()) == after);
        let saved = temp.path().join("reversed.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        let reference = &reopened.manifest()["tracks"][0]["audioClips"][0]["sample"];
        let file = reopened
            .resolve_sample(reference.as_str().unwrap())
            .unwrap();
        assert_eq!(fs::read(file).unwrap(), source);
        expected["tracks"][0]["audioClips"][0]["sample"] = reference.clone();
        expected["tracks"][0]["takes"][0]["sample"] = reference.clone();
        assert_eq!(reopened.manifest()["tracks"], expected["tracks"]);
        assert!(render(&reopened) == after);
        assert_eq!(fs::read(root.join(SAMPLE)).unwrap(), source);
    }
}

#[test]
fn f0909_pitch_steps_change_the_speed_of_plain_clips_and_only_the_pitch_of_warped_ones() {
    for (warped, reversed) in [(false, false), (true, false), (false, true), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        // A 480 Hz tone for one second.
        let frames: Vec<_> = (0..48_000)
            .map(|i| [(i as f32 * std::f32::consts::TAU / 100.).sin() * 0.5; 2])
            .collect();
        let mut clip = json!({"sample":SAMPLE,"startBeat":0,"lengthFrames":48_000,
            "pitchSemitones":11.4,"reversed":reversed});
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(3);
            clip["warpBeats"] = json!(2);
            clip["warpMarkers"] = json!([{"beat":0,"src":0},{"beat":2,"src":48_000}]);
        }
        let mut view = EnvelopeView::new();
        view.editor.clip_panel.audio.pick(Section::Playback);
        view.assets = assets(frames.clone());
        let track = json!({"type":0,"audioClips":[clip]});
        let mut session = project(&temp.path().join("tone.nota"), track, frames.clone());
        let original = session.document().manifest().clone();
        let (screen, _) = view.draw(&session, 0, 0., vec![]);
        // The step starts at the rounded value.
        let (_, edits) = view.click(&session, 0, 0., &screen, "+");
        assert!(matches!(
            edits[..],
            [Command::SetClipPitch { semitones: 12., .. }]
        ));
        session.apply(session.stamp(), &edits).unwrap();
        let audio = render(session.document());
        let crossings = |range: std::ops::Range<usize>| {
            (audio[range].windows(2))
                .filter(|pair| pair[0][0] < 0. && pair[1][0] >= 0.)
                .count()
        };
        // 960 Hz over a quarter second.
        assert!(crossings(6_000..18_000).abs_diff(240) <= 1);
        let tail = if warped { 239..=241 } else { 0..=0 };
        assert!(tail.contains(&crossings(30_000..42_000)));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);

        let clip = session
            .clip_id(
                session.track_id(0).unwrap(),
                ndms_session::ClipKind::Audio,
                0,
            )
            .unwrap();
        for bad in [-48.5, 49., f64::NAN] {
            let edit = [Command::SetClipPitch {
                clip,
                semitones: bad,
            }];
            assert!(session.apply(session.stamp(), &edit).is_err());
        }
        let edit = [Command::SetClipPitch {
            clip,
            semitones: 48.,
        }];
        session.apply(session.stamp(), &edit).unwrap();
        let (screen, _) = view.draw(&session, 0, 0., vec![]);
        let (screen, edits) = view.click(&session, 0, 0., &screen, "+");
        assert!(edits.is_empty());
        let (_, edits) = view.click(&session, 0, 0., &screen, "−");
        assert!(matches!(
            edits[..],
            [Command::SetClipPitch { semitones: 47., .. }]
        ));
    }
}

#[test]
fn f0915_volume_point_shapes_both_waveforms_during_drag_and_reverts_on_escape() {
    for (warped, retained) in [(false, false), (true, false), (false, true), (true, true)] {
        let temp = tempfile::tempdir().unwrap();
        let mut clip = json!({
            "sample":SAMPLE,"startBeat":0,"lengthFrames":96_000,"reversed":true,
            "adsr":{"sustain":0.75},
            "volumeEnvelope":[{"beat":2.0, "value":0.8}],
            "panEnvelope":[{"beat":1.0, "value":0.0, "extra":"keep"}]
        });
        let length = if retained { 8 } else { 4 };
        if retained {
            clip["retainedTiming"] =
                json!({"originalStartBeat":0,"flatBpm":240,"startSeconds":0.,"endSeconds":2.});
            clip["volumeEnvelope"] = json!([{"beat":2.,"value":0.8},{"beat":4.,"value":0.8}]);
        }
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(5);
            clip["warpBeats"] = json!(length);
            clip["warpMarkers"] =
                json!([{"beat":0,"src":0},{"beat":1,"src":12000},{"beat":length,"src":96000}]);
        }
        let frames = vec![[0.8, -0.6]; 96_000];
        let track = json!({"type":0, "pan":-1, "audioClips":[clip]});
        let mut session = project(&temp.path().join("original.nota"), track, frames.clone());
        let assets = assets(frames);
        let song = Song::read(&session, &assets);
        let mut draw = linked_canvas(song.tracks[0].id, assets, 420.);
        // The canvas installs the theme that the track palette comes from.
        let color = track_color(song.tracks[0].color);
        let (sample, _) = draw(&session, vec![]);
        draw(&session, click_tool(&sample, "Envelope"));
        let (screen, _) = draw(&session, vec![]);
        let area = wave_rect(&screen);
        let start = screen
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Circle(c)
                    if c.fill == themed(AMBER)
                        && c.center.y > 350.
                        && (c.center.x - area.center().x).abs() < 1. =>
                {
                    Some(c.center)
                }
                _ => None,
            })
            .expect("volume point");
        let end = start + vec2(0., (area.height() - WAVE_TOP - 12.) * 0.4);
        let heights = |screen: &FullOutput| {
            [true, false].map(|editor| waveform_height(screen, color, 0.5, editor))
        };
        let full = heights(&screen);
        let before = render(session.document());
        let stamp = session.stamp();
        for cancel in [true, false] {
            draw(
                &session,
                vec![Event::PointerMoved(start), button(start, true)],
            );
            let (held, edits) = draw(&session, vec![Event::PointerMoved(end)]);
            assert!(edits.is_empty() && !session.can_undo());
            let draft = heights(&held);
            for (a, b) in draft.into_iter().zip(full) {
                assert!(
                    (a / b - 0.5).abs() < 0.07,
                    "warp={warped} retained={retained} heights {full:?} -> {draft:?}"
                );
            }
            if cancel {
                let (escaped, edits) =
                    draw(&session, vec![envelope_key(Key::Escape, Modifiers::NONE)]);
                assert!(edits.is_empty());
                assert_eq!(heights(&escaped), full);
                assert!(draw(&session, vec![button(end, false)]).1.is_empty());
                assert_eq!(session.stamp(), stamp);
                continue;
            }
            let (released, edits) = draw(&session, vec![button(end, false)]);
            assert_eq!(heights(&released)[0], draft[0]);
            assert_eq!(edits.len(), 1);
            session.apply(stamp, &edits).unwrap();
            assert_eq!(heights(&draw(&session, vec![]).0), draft);
        }
        let edited = render(session.document());
        assert!((before[48_000][0] - 0.48).abs() < 1e-4);
        assert!((edited[48_000][0] - 0.24).abs() < 1e-4);
        session.undo(session.stamp()).unwrap();
        assert!(render(session.document()) == before);
        assert_eq!(heights(&draw(&session, vec![]).0), full);
        session.redo(session.stamp()).unwrap();
        assert!(render(session.document()) == edited);
        let saved = temp.path().join("edited.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["audioClips"][0]["panEnvelope"][0]["extra"],
            "keep"
        );
        assert!(render(&reopened) == edited);
    }
}

#[test]
fn f0915_pick_adsr_with_a_tool_active_keep_handles_and_reset_all_in_one_step() {
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat": 0, "lengthFrames":96_000,
        "adsr": {"attack":1, "release":0.5},
        "volumeEnvelope":[{"beat":1, "value":0.75}],
        "panEnvelope":[{"beat":1, "value":-0.5}]
    }));
    let original = session.document().manifest().clone();
    let mut view = EnvelopeView::new();
    let (mut output, _) = view.draw(&session, 0, 0., vec![]);
    for label in ["Envelope", "Draw", "Volume", "ADSR"] {
        let (next, edits) = view.click(&session, 0, 0., &output, label);
        assert!(edits.is_empty());
        output = next;
    }
    let attack = |output: &FullOutput| {
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r)
                    if [color(SUBTLE), color(AMBER)].contains(&r.fill)
                        && r.rect.size() == vec2(7., 7.) =>
                {
                    Some(r.rect.center())
                }
                _ => None,
            })
            .min_by(|a, b| a.x.total_cmp(&b.x))
            .expect("attack handle")
    };
    let from = attack(&output);
    let end = from + vec2(47., 0.);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(from), button(from, true)],
    );
    let (held, edits) = view.draw(&session, 0, 0., vec![Event::PointerMoved(end)]);
    assert!(edits.is_empty());
    assert!((attack(&held).x - end.x).abs() < 1.);
    let (_, edits) = view.draw(&session, 0, 0., vec![button(end, false)]);
    assert!(matches!(edits.as_slice(),[Command::SetAudioClipAdsr{adsr,..}] if adsr.attack>1.));
    session.apply(session.stamp(), &edits).unwrap();
    let changed = session.document().manifest().clone();
    let (mut output, _) = view.draw(&session, 0, 0., vec![]);
    for label in ["Sample", "Envelope"] {
        (output, _) = view.click(&session, 0, 0., &output, label);
    }
    assert!((attack(&output).x - end.x).abs() < 1.);
    // The side panel has a "Reset" of its own, below the tools.
    let reset = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == "Reset" => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
        .min_by(|a, b| a.y.total_cmp(&b.y))
        .expect("the envelope menu");
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(reset), button(reset, true)],
    );
    view.draw(&session, 0, 0., vec![button(reset, false)]);
    let (menu, _) = view.draw(&session, 0, 0., vec![]);
    let (_, edits) = view.click(&session, 0, 0., &menu, "Reset all envelopes");
    assert_eq!(edits.len(), 3);
    session.apply(session.stamp(), &edits).unwrap();
    let reset = session.document().manifest().clone();
    for key in ["volumeEnvelope", "panEnvelope", "adsr"] {
        assert!(reset["tracks"][0]["audioClips"][0][key].is_null(), "{key}");
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &changed);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &reset);
}

fn key_up(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn f0961_secondary_tools_follow_tab_and_keep_the_gesture_until_release() {
    let mut session = session(json!({
        "sample": SAMPLE, "startBeat":0, "lengthFrames":96_000,
        "volumeEnvelope":[{"beat":2., "value":0.5}]
    }));
    let mut view = EnvelopeView::new();
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    let (out, _) = view.click(&session, 0, 0., &out, "Envelope");
    let point = envelope_path(&out)[1];
    let select = vec![
        Event::PointerMoved(point),
        button(point, true),
        button(point, false),
    ];
    assert!(view.draw(&session, 0, 0., select).1.is_empty());
    view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Num5, Modifiers::SHIFT), key_up(Key::Num5)],
    );
    view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Tab, Modifiers::NONE)],
    );
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(point), button(point, true)],
    );
    let stamp = session.stamp();
    assert!(matches!(view.editor.clip_envelope_preview(stamp),
        Some((_,_,Command::SetClipEnvelope{points,..})) if points.is_empty()));
    view.draw(&session, 0, 0., vec![key_up(Key::Tab)]);
    let (_, edits) = view.draw(&session, 0, 0., vec![button(point, false)]);
    assert_eq!(edits.len(), 1);
    session.apply(stamp, &edits).unwrap();
    assert!(
        session.document().manifest()["tracks"][0]["audioClips"][0]["volumeEnvelope"].is_null()
    );
    session.undo(session.stamp()).unwrap();
    let (screen, _) = view.draw(&session, 0, 0., vec![]);
    let to = point + vec2(0., 30.);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(point), button(point, true)],
    );
    let (_, move_edit) = view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(to), button(to, false)],
    );
    assert!(
        matches!(move_edit.as_slice(), [Command::SetClipEnvelope{points,..}] if points.len()==1 && points[0].value<0.5)
    );
    let mut choose = click_tool(&screen, "Line");
    for event in &mut choose {
        if let Event::PointerButton { button, .. } = event {
            *button = PointerButton::Secondary;
        }
    }
    view.draw(&session, 0, 0., choose);
    let from = pos2(envelope_path(&screen)[0].x + 2., point.y + 35.);
    let to = point - vec2(10., 30.);
    view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Tab, Modifiers::NONE)],
    );
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(from), button(from, true)],
    );
    view.draw(&session, 0, 0., vec![Event::PointerMoved(to)]);
    // The old level starts again behind the line (EnvelopeLine.cs:37-38).
    assert!(
        matches!(view.editor.clip_envelope_preview(session.stamp()), Some((_,_,Command::SetClipEnvelope {points,..})) if points.len()==4 && points[0].value==0.)
    );
    view.draw(
        &session,
        0,
        0.,
        vec![envelope_key(Key::Escape, Modifiers::NONE)],
    );
    assert!(view.editor.clip_envelope_preview(session.stamp()).is_none());
    assert!(
        view.draw(&session, 0, 0., vec![button(to, false), key_up(Key::Tab)])
            .1
            .is_empty()
    );
    assert!(!session.can_undo());
}

#[test]
fn f0961_select_click_adds_a_point_and_right_click_removes_or_straightens() {
    let mut session = session(json!({"sample":SAMPLE,"lengthFrames":96000,"startBeat":0,
        "volumeEnvelope":[{"beat":0.5,"value":0.25,"curve":0.35},{"beat":3.5,"value":0.75}]}));
    let before = session.document().manifest().clone();
    let mut view = EnvelopeView::new();
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    let (out, _) = view.click(&session, 0, 0., &out, "Envelope");
    let line = envelope_path(&out);
    let center = line[line.len() / 2];
    let extra = center + vec2(0., 60.);
    let mut click = |s: &ProjectSession, at, button| {
        let event = |pressed| Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        view.draw(s, 0, 0., vec![Event::PointerMoved(at), event(true)]);
        view.draw(s, 0, 0., vec![event(false)]).1
    };
    let edits = click(&session, extra, PointerButton::Primary);
    assert!(matches!(edits.as_slice(), [Command::SetClipEnvelope{points,..}] if points.len()==3));
    session.apply(session.stamp(), &edits).unwrap();
    let edits = click(&session, extra, PointerButton::Secondary);
    assert!(matches!(edits.as_slice(), [Command::SetClipEnvelope{points,..}] if points.len()==2));
    session.apply(session.stamp(), &edits).unwrap();
    let edits = click(&session, center, PointerButton::Secondary);
    assert!(
        matches!(edits.as_slice(), [Command::SetClipEnvelope{points,..}] if points.len()==2 && points[0].curve==0.)
    );
    session.apply(session.stamp(), &edits).unwrap();
    for _ in 0..3 {
        session.undo(session.stamp()).unwrap();
    }
    assert_eq!(session.document().manifest(), &before);
    let point = line[1];
    assert!(click(&session, point, PointerButton::Primary).is_empty());
    let edits = click(&session, point, PointerButton::Primary);
    assert!(matches!(edits.as_slice(), [Command::SetClipEnvelope{points,..}] if points.len()==1));
}

#[test]
fn f0961_ctrl_after_press_moves_at_quarter_speed_and_escapes_the_grid() {
    let mut session = session(
        json!({"sample":SAMPLE, "startBeat":0, "lengthFrames":96_000,
        "volumeEnvelope":[{"beat":2., "value":0.5}]}),
    );
    let before = session.document().manifest().clone();
    let mut view = EnvelopeView::new();
    view.editor.grid_settings.snap = true;
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    let (out, _) = view.click(&session, 0, 0., &out, "Envelope");
    let line = envelope_path(&out);
    let from = line[1];
    let rect = wave_rect(&out);
    let to = from + vec2(rect.width() * 0.30, -(rect.height() - WAVE_TOP - 12.) * 0.4);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(from), button(from, true)],
    );
    let (_, edits) = view.draw(
        &session,
        0,
        0.,
        vec![
            Event::PointerMoved(to),
            envelope_click(to, Modifiers::CTRL, false),
        ],
    );
    let [Command::SetClipEnvelope { points, .. }] = edits.as_slice() else {
        panic!("{edits:?}")
    };
    assert!(
        (points[0].beat - 2.3).abs() < 1e-4 && (points[0].value - 0.6).abs() < 1e-4,
        "{points:?}"
    );
    session.apply(session.stamp(), &edits).unwrap();
    let moved = session.document().manifest().clone();
    session.undo(session.stamp()).unwrap();
    assert_eq!(&before, session.document().manifest());
    session.redo(session.stamp()).unwrap();
    assert_eq!(&moved, session.document().manifest());
}

#[test]
fn f0909_split_uses_song_time_at_the_visible_midpoint_of_retained_material() {
    for warped in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut frames = vec![[0.125, 0.0]; 48_000];
        frames[24_000..].fill([0.75, 0.0]);
        let mut clip = json!({
            "sample":SAMPLE, "takeId":7, "startBeat":0.5, "reversed":true, "lengthFrames":48000,
            "volumeEnvelope":[{"beat":1, "value":0.5}],
            "retainedTiming":{"originalStartBeat":1,"flatBpm":240,"startSeconds":0.25,"endSeconds":0.75}
        });
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(5);
            clip["warpBeats"] = json!(2);
            clip["warpMarkers"] = json!([{"beat":0,"src":0},{"beat":2,"src":48000}]);
        } else {
            clip["pitchSemitones"] = json!(12);
        }
        let track = json!({"type":0, "pan":-1,"audioClips":[clip],
            "takes":[{"id":7,"group":2,"sample":SAMPLE,"originBeat":0,"sourceOffsetFrames":0,"lengthFrames":48000}]});
        let mut view = EnvelopeView::new();
        view.assets = assets(frames.clone());
        view.editor.clip_panel.audio.pick(Section::Playback);
        let mut session = project(&temp.path().join("original.nota"), track, frames);
        let before = session.document().manifest().clone();
        let audio = render(session.document());
        let (screen, _) = view.draw(&session, 0, 0., vec![]);
        let (screen, _) = view.click(&session, 0, 0., &screen, "Split");
        let center = wave_rect(&screen).center();
        let click = vec![
            Event::PointerMoved(center),
            button(center, true),
            button(center, false),
        ];
        let (_, edits) = view.draw(&session, 0, 0., click.clone());
        assert!(
            matches!(edits.as_slice(),[Command::SplitAudioClipAtBeat{beat,..}] if (*beat-1.).abs()<1e-6),
            "warp {warped}, {edits:?}"
        );
        let (screen, _) = view.click(&session, 0, 0., &screen, "Envelope");
        let point = envelope_path(&screen)[1];
        assert!(
            (point.x - center.x).abs() < 1.,
            "warp {warped}, point {point:?}, center {center:?}"
        );
        let (_, split) = view.draw(&session, 0, 0., click);
        assert_eq!(edits, split);
        session.apply(session.stamp(), &split).unwrap();
        let sliced = session.document().manifest().clone();
        let pieces = sliced["tracks"][0]["audioClips"].as_array().unwrap();
        assert_eq!(pieces.len(), 2);
        for (i, piece) in pieces.iter().enumerate() {
            assert_eq!(piece["takeId"], 7);
            assert_eq!(piece["reversed"], true);
            let clock = &piece["retainedTiming"];
            assert_eq!(clock["startSeconds"], 0.25 + 0.25 * i as f64);
            assert_eq!(clock["endSeconds"], 0.5 + 0.25 * i as f64);
            assert_eq!(clock["originalStartBeat"], 1. + i as f64);
        }
        let after = render(session.document());
        for frame in [18_000, 30_000] {
            assert_eq!(after[frame], audio[frame], "warp {warped}, frame {frame}");
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(render(session.document()) == audio);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &sliced);
        let saved = temp.path().join("split.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        let reopened = ProjectDocument::open(&saved).unwrap();
        assert!(render(&reopened) == after);
        let track = &reopened.manifest()["tracks"][0];
        for (piece, expected) in track["audioClips"].as_array().unwrap().iter().zip(pieces) {
            assert_eq!(piece["takeId"], 7);
            assert_eq!(piece["sample"], track["takes"][0]["sample"]);
            assert_eq!(piece["retainedTiming"], expected["retainedTiming"]);
        }

        // A direction change must read only the source interval of this piece.
        let first = session
            .clip_id(
                session.track_id(0).unwrap(),
                ndms_session::ClipKind::Audio,
                0,
            )
            .unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetClipReversed {
                    clip: first,
                    reversed: false,
                }],
            )
            .unwrap();
        let changed = render(session.document());
        for frame in [18_000, 30_000] {
            assert_eq!(
                changed[frame], after[frame],
                "reverse one piece, warp {warped}, frame {frame}"
            );
        }
        session.undo(session.stamp()).unwrap();
        assert!(render(session.document()) == after);
    }
}

/// Places of the points at beats 1, 2 and 3 of a clip that is four beats long.
fn three_points(output: &FullOutput) -> [Pos2; 3] {
    let path = envelope_path(output);
    let (left, right) = (path[0].x, path.last().unwrap().x);
    [0.25, 0.5, 0.75].map(|part| pos2(egui::lerp(left..=right, part), path[1].y))
}

/// ClipEnvelopeEditor adds with Shift and toggles with Ctrl, then the points move together.
#[test]
fn f2154_shift_click_adds_an_envelope_point_and_control_click_toggles_one() {
    let session = session(json!({
        "sample": SAMPLE, "startBeat":0, "lengthFrames":96_000,
        "volumeEnvelope":[
            {"beat":1., "value":0.5}, {"beat":2., "value":0.5}, {"beat":3., "value":0.5}
        ]
    }));
    let mut view = EnvelopeView::new();
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    let (out, _) = view.click(&session, 0, 0., &out, "Envelope");
    let marks = three_points(&out);
    let mut press = |at: Pos2, modifiers: Modifiers| {
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        for events in [
            vec![Event::PointerMoved(at), press(true)],
            vec![press(false)],
            vec![],
        ] {
            assert!(view.draw(&session, 0, 0., events).1.is_empty());
        }
        let (out, _) = view.draw(&session, 0, 0., vec![]);
        out.shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) if text.galley.text().ends_with(" of 3 selected") => {
                    Some(text.galley.text().to_owned())
                }
                _ => None,
            })
            .expect("the point count beside the waveform")
    };
    let control = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    assert_eq!(press(marks[0], Modifiers::NONE), "1 of 3 selected");
    assert_eq!(press(marks[1], Modifiers::SHIFT), "2 of 3 selected");
    assert_eq!(press(marks[2], control), "3 of 3 selected");
    assert_eq!(press(marks[0], control), "2 of 3 selected");
    let from = marks[1];
    let to = from + vec2(0., 20.);
    view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(from), button(from, true)],
    );
    let (_, edits) = view.draw(
        &session,
        0,
        0.,
        vec![Event::PointerMoved(to), button(to, false)],
    );
    let [Command::SetClipEnvelope { points, .. }] = edits.as_slice() else {
        panic!("{edits:?}")
    };
    assert_eq!(points[0].value, 0.5);
    assert!(points[1].value < 0.5 && points[1].value == points[2].value);
}

#[test]
fn f2154_dragging_empty_envelope_space_selects_the_points_in_the_frame() {
    let session = session(json!({
        "sample": SAMPLE, "startBeat":0, "lengthFrames":96_000,
        "volumeEnvelope":[
            {"beat":1., "value":0.5}, {"beat":2., "value":0.5}, {"beat":3., "value":0.5}
        ]
    }));
    let mut view = EnvelopeView::new();
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    let (out, _) = view.click(&session, 0, 0., &out, "Envelope");
    let marks = three_points(&out);
    let from = marks[0] + vec2(-20., -30.);
    let to = marks[1] + vec2(20., 25.);
    for events in [
        vec![Event::PointerMoved(from), button(from, true)],
        vec![Event::PointerMoved(to)],
        vec![button(to, false)],
    ] {
        assert!(view.draw(&session, 0, 0., events).1.is_empty());
    }
    let (out, _) = view.draw(&session, 0, 0., vec![]);
    assert!(out.shapes.iter().any(|entry| matches!(
        &entry.shape, Shape::Text(text) if text.galley.text() == "2 of 3 selected"
    )));
}
