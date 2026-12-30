// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, Modifiers, PointerButton};
use ndms_project::ProjectDocument;
use ndms_session::{ProjectSession, TrackKind};

use super::*;
use crate::devices_editor::{DeviceEditor, device_name, tests as editor};

fn filter(slug: &str, selected: usize, changes: &[(&str, f64)]) -> Filter {
    let registration = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|r| r.slug == slug)
        .unwrap();
    Filter::new(slug, selected, |id| {
        let (index, definition) = registration
            .parameters
            .iter()
            .enumerate()
            .find(|(_, p)| p.id == id)?;
        let value = changes
            .iter()
            .find(|entry| entry.0 == id)
            .map_or(f64::from(definition.default), |entry| entry.1);
        Some((index, value))
    })
    .unwrap_or_else(|| panic!("no {slug} graph for filter {selected}"))
}

#[test]
fn filter_graph_response_uses_actual_cutoff_ranges_modes_and_slopes() {
    for (slug, span) in [
        ("volt", [20.0, 18_000.0]),
        ("aurora", [20.0, 18_000.0]),
        ("operator", [60.0, 18_000.0]),
        ("bass", [30.0, 18_000.0]),
        ("sampler", [20.0, 20_000.0]),
        ("mosaic", [20.0, 20_000.0]),
        ("consort", [20.0, 20_000.0]),
        ("pentad", [20.0, 20_000.0]),
        ("monolith", [16.0, 20_000.0]),
        ("twin", [20.0, 20_000.0]),
    ] {
        for selected in 0..response::choices(slug).len() {
            let filter = filter(slug, selected, &[]);
            assert_eq!([filter.hz(0.0), filter.hz(1.0)], span, "{slug}");
            assert!(
                filter
                    .response(filter.hz(filter.cutoff.1))
                    .gain_db
                    .is_finite(),
                "{slug}"
            );
        }
    }

    // DbSpan in VoltFilter (the base), SamplerViews.cs:716, PentadViews.cs:73, ConsortViews.cs:187,
    // MonolithViews.cs:86 and TwinViews.cs:252 at ea4778c2.
    for (slug, decibels) in [
        ("volt", [12.0, -48.0]),
        ("aurora", [12.0, -48.0]),
        ("operator", [12.0, -48.0]),
        ("bass", [12.0, -48.0]),
        ("synth", [12.0, -48.0]),
        ("sampler", [18.0, -42.0]),
        ("mosaic", [18.0, -42.0]),
        ("consort", [18.0, -42.0]),
        ("pentad", [18.0, -42.0]),
        ("monolith", [24.0, -36.0]),
        ("twin", [18.0, -36.0]),
    ] {
        assert_eq!(filter(slug, 0, &[]).decibels, decibels, "{slug}");
    }

    let changes = [("filfreq", 0.5), ("filreso", 0.0)];
    let low = filter("bass", 0, &changes);
    let fc = 540_000.0_f64.sqrt();
    assert!((low.hz(low.cutoff.1) - fc).abs() < 1e-9);
    assert!((low.response(fc).gain_db - 20.0 * 0.25_f64.log10()).abs() < 1e-9);
    assert!(low.response(30.0).gain_db > -0.1);
    assert!(low.response(18_000.0).gain_db < -90.0);
    let high = filter(
        "bass",
        0,
        &[("filtype", 1.0 / 3.0), ("filfreq", 0.5), ("filreso", 0.0)],
    );
    assert!(high.response(30.0).gain_db < -90.0);
    assert!(high.response(18_000.0).gain_db > -0.1);

    let dry = filter("sampler", 0, &[("filtertype", 0.0)]);
    assert_eq!(
        [dry.response(20.0).gain_db, dry.response(20_000.0).gain_db],
        [0.0, 0.0]
    );
    let notch = filter("sampler", 0, &[("filtertype", 0.0), ("filternotch", 1.0)]);
    assert!(notch.response(notch.hz(notch.cutoff.1)).gain_db < -90.0);
}

/// At its cutoff a four-pole ladder with feedback k passes 1/|k - 4|.
#[test]
fn twin_and_consort_ladders_draw_the_pinned_resonance_at_their_cutoff() {
    let at_cutoff = |filter: Filter| {
        let response = filter.response(filter.hz(filter.cutoff.1));
        (response.gain_db, response.edited_db.unwrap())
    };
    let db = |gain: f64| 20.0 * gain.log10();
    // TwinViews.cs:299-316 at ea4778c2: k = 4 res, and Osc 1 alone goes through the ladder.
    let twin = [
        ("lo.a.ldcut", 0.5),
        ("lo.a.ldres", 0.5),
        ("lo.a.ldslope", 1.0),
        ("lo.a.o1bal", 1.0),
    ];
    let (sum, ladder) = at_cutoff(filter("twin", 0, &twin));
    assert!((sum - db(0.5)).abs() < 1e-9, "{sum}");
    assert!((ladder - db(0.5)).abs() < 1e-9, "{ladder}");
    // ConsortViews.cs:215-225 at ea4778c2: k = 4.3 * 0.95 reso.
    let consort = [
        ("cutoff", 0.5),
        ("reso", 0.5),
        ("spacing", 0.5),
        ("filtmode", 0.5),
        ("basscomp", 0.0),
    ];
    let (right, left) = at_cutoff(filter("consort", 0, &consort));
    assert!((right + db(1.9575)).abs() < 1e-9, "{right}");
    assert!((left + db(1.9575)).abs() < 1e-9, "{left}");
}

/// SynthViz.cs:361-368 at ea4778c2: the envelope opens the cutoff by up to four octaves.
#[test]
fn synth_graph_draws_where_the_envelope_takes_the_cutoff() {
    let low_pass = [("filtype", 1.0 / 3.0), ("cutoff", 0.3), ("resonance", 0.0)];
    let sweep = |amount| filter("synth", 0, &[&low_pass[..], &[("filenv", amount)]].concat());
    let swept = sweep(0.75);
    let opened = swept.hz(0.3) * 4.0;
    let level = swept.response(opened).secondary_db.unwrap();
    assert!((level - 20.0 * 0.5_f64.log10()).abs() < 1e-9, "{level}");
    assert!(sweep(0.5).response(opened).secondary_db.is_none());
    let off = filter("synth", 0, &[("filtype", 0.0), ("filenv", 1.0)]);
    assert!(off.response(1_000.0).secondary_db.is_none());
}

#[test]
fn filter_graph_spectrum_displays_measured_post_filter_frequency_and_level() {
    let count = spectrum::SPECTRUM_SAMPLES;
    let rate = 48_000.0;
    let filter = filter("volt", 0, &[]);
    let mut samples = vec![0.0; count];
    assert!(spectrum::bands(rate, &samples, &filter).is_none());
    assert!(spectrum::bands(rate, &samples[1..], &filter).is_none());

    for (i, sample) in samples.iter_mut().enumerate() {
        *sample = 0.5 * (std::f32::consts::TAU * 32.0 * i as f32 / count as f32).sin();
    }
    let bands = spectrum::bands(rate, &samples, &filter).unwrap();
    let (band, db) = bands
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap();
    let hz = filter.hz((band as f64 + 0.5) / bands.len() as f64);
    assert!((hz - 750.0).abs() < 50.0, "{hz}");
    assert!((db - (-6.0206)).abs() < 0.1, "{db}");
    assert!(bands[100] < -85.0);
}

#[test]
fn filter_graph_card_drags_cutoff_and_resonance_with_one_undo() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut editor = DeviceEditor::default();
    let ctx = editor::test_context();
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Instrument,
                name: "Filter interaction".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    let stage = DeviceKind::Instrument;
    session
        .apply(
            session.stamp(),
            &[
                Command::RemoveDevice {
                    device: session.device_id(track, stage, 0).unwrap(),
                },
                Command::InsertDevice {
                    track,
                    kind: stage,
                    builtin_kind: 6,
                    index: 0,
                },
            ],
        )
        .unwrap();
    let device = session.device_id(track, stage, 0).unwrap();
    let (closed, _) = editor::frame(&ctx, &mut editor, &session, track, None);
    let title = editor::text_position(&closed, &device_name("volt"));
    editor::frame(&ctx, &mut editor, &session, track, Some(title));

    let (open, _) = editor::frame(&ctx, &mut editor, &session, track, None);
    let tab = editor::text_position(&open, "Filter");
    editor::frame(&ctx, &mut editor, &session, track, Some(tab));
    let (open, _) = editor::frame(&ctx, &mut editor, &session, track, None);
    assert!(editor::find_text_position(&open, "Filter 1").is_some());
    assert!(editor::find_text_position(&open, "Filter 2").is_some());
    let plot = open
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == WELL && (rect.rect.height() - HEIGHT).abs() < 0.1 => {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("missing filter plot");
    let filter = filter("volt", 0, &[]);
    let at = |x: f64, y: f32| {
        egui::pos2(
            plot.left() + x as f32 * plot.width(),
            plot.bottom() - y * plot.height(),
        )
    };
    let a4 = at(filter.fraction(440.0), 0.5);
    let (hover, _) = editor::frame_with_events(
        &ctx,
        &mut editor,
        &session,
        track,
        vec![Event::PointerMoved(a4)],
    );
    let label = format!("440 Hz · A4\n{:+.1} dB", filter.response(440.0).gain_db);
    assert!(
        editor::find_text_position(&hover, &label).is_some(),
        "{label}"
    );

    let end = at(0.31, 0.75);
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    for events in [vec![button(a4, true)], vec![Event::PointerMoved(end)]] {
        let (_, edits) = editor::frame_with_events(&ctx, &mut editor, &session, track, events);
        assert!(edits.is_empty());
    }
    let (_, edits) =
        editor::frame_with_events(&ctx, &mut editor, &session, track, vec![button(end, false)]);
    assert!(
        matches!(&edits[..], [
        Command::SetDeviceParameter { device: first, index: 16, value: cutoff },
        Command::SetDeviceParameter { device: second, index: 17, value: resonance },
    ] if *first == device && *second == device
        && (*cutoff - 0.31).abs() < 0.001 && (*resonance - 0.75).abs() < 0.001),
        "{edits:?}"
    );
    let original = session.document().manifest().clone();
    session.apply(session.stamp(), &edits).unwrap();
    let manifest = session.document().manifest();
    let values = ndms_instruments::read_parameter_values(
        session.document(),
        &manifest["tracks"][0]["instrument"],
    )
    .unwrap();
    assert!((values[16] - 0.31).abs() < 0.001);
    assert!((values[17] - 0.75).abs() < 0.001);

    let (updated, _) = editor::frame(&ctx, &mut editor, &session, track, None);
    let label = format!("{:.0} Hz", 20.0 * 900.0_f64.powf(0.31));
    assert!(editor::find_text_position(&updated, &label).is_some());
    session.undo(session.stamp()).unwrap();
    assert_eq!(*session.document().manifest(), original);
}

fn open_volt(ctx: &egui::Context, editor: &mut DeviceEditor, song: &ProjectSession) -> Rect {
    let track = song.track_id(0).unwrap();
    for label in [device_name("volt").as_str(), "Filter"] {
        let shapes = editor::frame(ctx, editor, song, track, None).0;
        let at = editor::text_position(&shapes, label);
        editor::frame(ctx, editor, song, track, Some(at));
    }
    editor::frame(ctx, editor, song, track, None)
        .0
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Rect(r) if r.fill == WELL && (r.rect.height() - HEIGHT).abs() < 0.1 => {
                Some(r.rect)
            }
            _ => None,
        })
        .unwrap()
}

fn volt_session() -> ProjectSession {
    let mut song = ProjectSession::new(ProjectDocument::new());
    song.apply(song.stamp(), &[Command::CreateInstrumentTrack { kind: 6 }])
        .unwrap();
    song
}

#[test]
fn f2014_filter_pad_types_each_axis_and_cancels_without_moving_the_other() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    use egui::Key;
    let ctx = editor::test_context();
    let mut editor = DeviceEditor::default();
    let mut song = volt_session();
    let before = song.document().manifest().clone();
    let at = open_volt(&ctx, &mut editor, &song).center();
    let track = song.track_id(0).unwrap();
    let mut draw = |song: &ProjectSession, events| {
        editor::frame_with_events(&ctx, &mut editor, song, track, events)
    };
    let open = || click(at, PointerButton::Primary, Modifiers::ALT);
    assert!(draw(&song, open()).1.is_empty());
    for (index, text, expected, modifiers) in [
        (16, "1.2 kHz", 60f64.log(900.), Modifiers::NONE),
        (17, "73%", 0.73, Modifiers::SHIFT),
    ] {
        draw(&song, vec![]);
        assert!(ctx.wants_keyboard_input());
        assert!(draw(&song, vec![Event::Text(text.into())]).1.is_empty());
        let edits = draw(&song, key(Key::Tab, modifiers)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "{edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
    let (focused, _) = draw(&song, vec![]);
    editor::text_position(&focused, "1.20 kHz");
    draw(&song, vec![Event::Text("17 kHz".into())]);
    assert!(draw(&song, key(Key::Escape, Modifiers::NONE)).1.is_empty());
    draw(&song, vec![]);
    assert!(!ctx.wants_keyboard_input());
    let edited = song.document().manifest().clone();
    for _ in 0..2 {
        song.undo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &before);
    for _ in 0..2 {
        song.redo(song.stamp()).unwrap();
    }
    assert_eq!(song.document().manifest(), &edited);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("filter.nota");
    ndms_storage::save_as(song.document(), &path).unwrap();
    let reloaded = ProjectDocument::open(&path).unwrap();
    let values = ndms_instruments::read_parameter_values(
        &reloaded,
        &reloaded.manifest()["tracks"][0]["instrument"],
    )
    .unwrap();
    assert!((values[16] - 60f32.log(900.)).abs() < 1e-6);
    assert!((values[17] - 0.73).abs() < 1e-6);
}

#[test]
fn f2014_filter_pad_records_drag_and_typed_cutoff_as_separate_undo_steps() {
    check_recorded_pad(false);
}

#[test]
fn returning_an_axis_to_its_start_keeps_the_whole_pad_gesture_in_one_undo() {
    check_recorded_pad(true);
}

fn check_recorded_pad(move_resonance: bool) {
    use crate::devices_editor::effect_panel::tests::{button, click, key};
    use crate::{Action, Desktop, Workspace};
    let ctx = editor::test_context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        volt_session().document().clone(),
        &ctx,
        false,
    ));
    let mut editor = DeviceEditor::default();
    let song = &app.workspace.as_ref().unwrap().session;
    let track = song.track_id(0).unwrap();
    let before = song.document().manifest().clone();
    let plot = open_volt(&ctx, &mut editor, song);
    let resonance = filter("volt", 0, &[]).resonance.1 as f32;
    let pos = |x| {
        egui::pos2(
            plot.left() + x * plot.width(),
            plot.bottom() - resonance * plot.height(),
        )
    };
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    let mut render = |app: &mut Desktop, beat, events| {
        app.playback.beat = beat;
        app.publish_graph_recording(&ctx);
        let song = &app.workspace.as_ref().unwrap().session;
        let stamp = song.stamp();
        let edits = editor::frame_with_events(&ctx, &mut editor, song, track, events).1;
        app.record_parameter_drags(&ctx);
        if !edits.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, edits), &ctx);
        }
        app.finish_parameter_pointer(&ctx);
    };
    render(
        &mut app,
        1.,
        vec![Event::PointerMoved(pos(0.1)), button(pos(0.1), true)],
    );
    let mut middle = pos(0.3);
    if move_resonance {
        middle.y = plot.center().y;
    }
    render(&mut app, 2., vec![Event::PointerMoved(middle)]);
    render(&mut app, 3., vec![Event::PointerMoved(pos(0.6))]);
    render(&mut app, 4., vec![button(pos(0.6), false)]);
    let after_drag = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let lanes = after_drag["tracks"][0]["automation"].as_array().unwrap();
    if move_resonance {
        assert_eq!(lanes.len(), 2);
        let resonance_lane = &lanes[1];
        assert_eq!(resonance_lane["pluginParamId"], "fil1reso");
        let points = resonance_lane["points"].as_array().unwrap();
        assert!(
            points
                .iter()
                .any(|p| p["beat"] == 2. && (p["value"].as_f64().unwrap() - 0.5).abs() < 1e-5)
        );
        assert!(
            (points.last().unwrap()["value"].as_f64().unwrap() - f64::from(resonance)).abs() < 1e-5
        );
    } else {
        assert_eq!(
            lanes.len(),
            1,
            "horizontal drag also changed resonance: {lanes:?}"
        );
    }
    let lane = &lanes[0];
    assert_eq!(lane["pluginParamId"], "fil1freq", "{lane}");
    for (beat, value) in [(2., 0.3), (3., 0.6)] {
        assert!(
            lane["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["beat"] == beat && (p["value"].as_f64().unwrap() - value).abs() < 1e-5),
            "{lane}"
        );
    }
    render(
        &mut app,
        5.,
        click(pos(0.7), PointerButton::Primary, Modifiers::ALT),
    );
    render(&mut app, 5., vec![]);
    render(&mut app, 6., vec![Event::Text("600 Hz".into())]);
    render(&mut app, 6., key(egui::Key::Enter, Modifiers::NONE));
    let edited = app
        .workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()
        .clone();
    let points = &edited["tracks"][0]["automation"][0]["points"];
    assert!(
        points
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["beat"] == 6.0 && (p["value"].as_f64().unwrap() - 0.5).abs() < 1e-5),
        "{points}"
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        *app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        after_drag
    );
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(
        *app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        before
    );
    app.dispatch(Action::Redo, &ctx);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(
        *app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        edited
    );
}

#[test]
fn filter_menu_includes_numeric_entry_and_automation_for_the_same_pad() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    let ctx = editor::test_context();
    let mut editor = DeviceEditor::default();
    let song = volt_session();
    let at = open_volt(&ctx, &mut editor, &song).center();
    let track = song.track_id(0).unwrap();
    let mut frame = |events| editor::frame_with_events(&ctx, &mut editor, &song, track, events);
    frame(click(at, PointerButton::Secondary, Modifiers::NONE));
    let menu = frame(vec![]).0;
    editor::text_position(&menu, "Show automation");
    editor::text_position(&menu, "Reset to default");
    let entry = editor::text_position(&menu, "Type value…");
    let header = editor::text_position(&menu, "Parameter");
    assert!(header.y < entry.y);
    assert!(
        frame(click(entry, PointerButton::Primary, Modifiers::NONE))
            .1
            .is_empty()
    );
    frame(vec![]);
    assert!(ctx.wants_keyboard_input());
    frame(vec![Event::Text("600 Hz".into())]);
    let changes = frame(key(egui::Key::Enter, Modifiers::NONE)).1;
    assert!(
        matches!(&changes[..], [Command::SetDeviceParameter{index:16,value,..}] if (*value-0.5).abs()<1e-6),
        "{changes:?}"
    );
}

#[test]
fn f2014_volt_steps_from_the_graph_to_cutoff_and_back() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    let ctx = editor::test_context();
    let mut editor = DeviceEditor::default();
    let mut song = volt_session();
    let at = open_volt(&ctx, &mut editor, &song).center();
    let track = song.track_id(0).unwrap();
    let mut draw = |song: &ProjectSession, events| {
        editor::frame_with_events(&ctx, &mut editor, song, track, events)
    };
    draw(&song, click(at, PointerButton::Primary, Modifiers::ALT));
    draw(&song, vec![]);
    let first = ctx.memory(|m| m.focused()).unwrap();
    for _ in 0..2 {
        draw(&song, vec![]);
        assert!(
            draw(&song, key(egui::Key::Tab, Modifiers::NONE))
                .1
                .is_empty()
        );
    }
    for (text, index, expected) in [("2 kHz", 16, 100f64.log(900.)), ("48%", 17, 0.48)] {
        draw(&song, vec![]);
        if index == 16 {
            assert_ne!(ctx.memory(|m| m.focused()), Some(first));
        }
        draw(&song, vec![Event::Text(text.into())]);
        let edits = draw(&song, key(egui::Key::Tab, Modifiers::SHIFT)).1;
        assert!(
            matches!(&edits[..], [Command::SetDeviceParameter{index:i,value,..}] if *i==index && (*value-expected).abs()<1e-6),
            "{text} {edits:?}"
        );
        song.apply(song.stamp(), &edits).unwrap();
    }
}

/// SamplerViews.cs:704,746-747 draws 30 Hz to 18 kHz and drags the cutoff by the octaves crossed.
#[test]
fn the_sampler_picture_spans_less_than_its_cutoff() {
    let sampler = filter("sampler", 0, &[("filtertype", 1.0 / 3.0), ("cutoff", 0.5)]);
    assert!((sampler.axis_hz(0.0) - 30.0).abs() < 1e-9);
    assert!((sampler.axis_hz(1.0) - 18_000.0).abs() < 1e-6);
    assert!(sampler.fraction(20.0) < 0.0);
    assert!(sampler.fraction(20_000.0) > 1.0);
    // From the left edge to the right, the cutoff passes the 600-fold range that is drawn.
    let crossed = sampler.hz(sampler.travel()) / sampler.hz(0.0);
    assert!((crossed - 600.0).abs() < 1e-6);
    // MosaicInstrumentCard.cs:670 shows its filter with the Sampler's graph.
    let mosaic = filter("mosaic", 0, &[]);
    assert_eq!(mosaic.travel(), sampler.travel());
    assert_eq!(mosaic.axis_hz(0.25), sampler.axis_hz(0.25));
    let other = filter("volt", 0, &[]);
    assert_eq!(other.travel(), 1.0);
    assert_eq!(other.axis_hz(0.25), other.hz(0.25));
}

#[test]
fn the_curves_reach_the_decibels_of_the_pinned_graphs() {
    let at_cutoff = |slug: &str, changes: &[(&str, f64)]| {
        let filter = filter(slug, 0, changes);
        filter.response(filter.hz(filter.cutoff.1)).gain_db
    };
    let near = |actual: f64, expected: f64| {
        assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
    };
    // MonolithViews.cs:88-95: level up to the cutoff, 24 dB for each tenth of the width past it.
    let monolith = |emphasis| [("cutoff", 0.5), ("emph", emphasis), ("basscomp", 1.0)];
    near(at_cutoff("monolith", &monolith(0.0)), 0.0);
    near(at_cutoff("monolith", &monolith(1.0)), 22.0);
    let ladder = filter("monolith", 0, &monolith(0.0));
    near(ladder.response(ladder.hz(0.25)).gain_db, 0.0);
    near(ladder.response(ladder.hz(0.6)).gain_db, -24.0);
    // PentadViews.cs:98: the feedback stays 3 % below the point of oscillation.
    let pentad = [("cutoff", 0.5), ("reso", 0.85), ("lowcomp", 0.0)];
    near(at_cutoff("pentad", &pentad), 13.67);
    // VoltFilter.cs:117-126: the band-pass is level, and Aurora's Morph is a bell.
    for resonance in [0.0, 0.5, 1.0] {
        let band = [("fil1type", 2.0 / 3.0), ("fil1reso", resonance)];
        near(at_cutoff("volt", &band), 0.0);
        let band = [("fil1type", 0.5), ("resonance", resonance)];
        near(at_cutoff("aurora", &band), 0.0);
        let bell = [
            ("fil1type", 1.0),
            ("resonance", resonance),
            ("fil1slope", 1.0),
        ];
        near(
            at_cutoff("aurora", &bell),
            20.0 * (1.0 + 3.0 * resonance).log10(),
        );
    }
    near(
        at_cutoff(
            "aurora",
            &[("fil1type", 0.0), ("resonance", 1.0), ("fil1slope", 0.0)],
        ),
        20.0,
    );
    // SamplerViews.cs:725: the Sampler's band-pass follows its damping.
    near(
        at_cutoff("sampler", &[("filtertype", 1.0), ("resonance", 0.0)]),
        -6.02,
    );
}

#[test]
fn each_graph_has_the_decibel_range_and_the_names_of_its_own_axis() {
    // FilterGraphBase.cs:36 and its overrides.
    for (slug, decibels) in [
        ("volt", [12.0, -48.0]),
        ("aurora", [12.0, -48.0]),
        ("synth", [12.0, -48.0]),
        ("bass", [12.0, -48.0]),
        ("operator", [12.0, -48.0]),
        ("monolith", [24.0, -36.0]),
        ("twin", [18.0, -36.0]),
        ("sampler", [18.0, -42.0]),
        ("mosaic", [18.0, -42.0]),
        ("consort", [18.0, -42.0]),
        ("pentad", [18.0, -42.0]),
    ] {
        assert_eq!(filter(slug, 0, &[]).decibels, decibels, "{slug}");
    }
    // FilterGraphBase.cs:279-283: the ends, and what lies clear of them.
    let names = |slug: &str| {
        filter(slug, 0, &[])
            .marks()
            .map(axis_label)
            .collect::<Vec<_>>()
    };
    let inner = ["100 Hz", "200 Hz", "500 Hz", "1 k", "2 k", "5 k", "10 k"];
    assert_eq!(
        names("sampler"),
        [&["30 Hz", "50 Hz"][..], &inner, &["18 k"]].concat()
    );
    assert_eq!(
        names("operator"),
        [&["60 Hz"][..], &inner, &["18 k"]].concat()
    );
    assert_eq!(
        names("consort"),
        [&["20 Hz", "50 Hz"][..], &inner, &["20 k"]].concat()
    );
}

#[test]
fn an_off_filter_lights_no_cutoff_on_the_sampler_and_the_mosaic() {
    for slug in ["sampler", "mosaic"] {
        assert!(filter(slug, 0, &[("filtertype", 0.0)]).idle(), "{slug}");
        assert!(
            !filter(slug, 0, &[("filtertype", 1.0 / 3.0)]).idle(),
            "{slug}"
        );
    }
}

#[test]
fn the_spectrum_rises_quickly_falls_slowly_and_goes_with_the_signal() {
    // FilterGraphBase.cs:371-376, read every 33 ms.
    let filter = filter("volt", 0, &[]);
    let count = SPECTRUM_SAMPLES;
    let tone: Vec<f32> = (0..count)
        .map(|i| 0.5 * (std::f32::consts::TAU * 32.0 * i as f32 / count as f32).sin())
        .collect();
    let silence = vec![0.0; count];
    let ctx = egui::Context::default();
    let mut time = 0.0;
    let mut read = |samples: Option<&[f32]>, after: f64| {
        time += after;
        let mut peak = None;
        let input = egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let signal = samples.map(|samples| (48_000.0, samples));
                let bands = spectrum::follow(ui, egui::Id::new("graph"), signal, &filter);
                peak = bands.map(|bands| bands.into_iter().fold(f32::MIN, f32::max));
            });
        });
        peak
    };
    let near = |actual: Option<f32>, expected: f32| {
        let actual = actual.expect("a visible spectrum");
        assert!((actual - expected).abs() < 0.1, "{actual} != {expected}");
    };
    let level = -6.02;
    let mut shown = -120.0 + (level + 120.0) * 0.6;
    near(read(Some(&tone), 1.0), shown);
    // The next frame comes too soon for another reading.
    near(read(Some(&tone), 0.008), shown);
    shown += (level - shown) * 0.6;
    near(read(Some(&tone), 0.03), shown);
    let mut readings = 0;
    while let Some(peak) = read(Some(&silence), 0.034) {
        shown += (-120.0 - shown) * 0.15;
        near(Some(peak), shown);
        readings += 1;
        assert!(readings < 20);
    }
    // It outlives the sound, and leaves once it is near the floor.
    assert!(readings > 5, "{readings}");
    assert!(shown + (-120.0 - shown) * 0.15 <= -88.0);
    assert!(read(Some(&tone), 0.034).is_some());
    assert_eq!(read(None, 0.034), None);
}

#[test]
fn a_filter_curve_is_filled_and_the_held_handle_glows() {
    // FilterGraphBase.cs:118 and 229-250.
    let ctx = editor::test_context();
    let mut editor = DeviceEditor::default();
    let song = volt_session();
    let plot = open_volt(&ctx, &mut editor, &song);
    let track = song.track_id(0).unwrap();
    let mut draw = |events| editor::frame_with_events(&ctx, &mut editor, &song, track, events).0;
    let halo = |shapes: &[egui::epaint::ClippedShape]| {
        let mut circles = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Circle(circle) if plot.contains(circle.center) && circle.radius == 8.0 => {
                Some(circle.center)
            }
            _ => None,
        });
        circles.next()
    };
    let idle = draw(vec![]);
    let filled = idle.iter().any(|shape| match &shape.shape {
        Shape::Mesh(mesh) => {
            let bounds = mesh.calc_bounds();
            plot.expand(1.0).contains_rect(bounds) && bounds.width() > plot.width() * 0.9
        }
        _ => false,
    });
    assert!(filled);
    assert_eq!(halo(&idle), None);
    let at = plot.center();
    let button = |pressed| Event::PointerButton {
        pos: at,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    draw(vec![Event::PointerMoved(at)]);
    draw(vec![button(true)]);
    let to = at + egui::vec2(20.0, -12.0);
    let held = halo(&draw(vec![Event::PointerMoved(to)])).expect("a halo");
    assert!((held.x - to.x).abs() < 1.0, "{held:?}");
    draw(vec![button(false)]);
    assert_eq!(halo(&draw(vec![])), None);
}
