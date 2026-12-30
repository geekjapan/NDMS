// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::Path,
    time::{Duration, Instant},
};

use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_realtime::GraphStamp;
use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::json;

use super::*;
use crate::{
    Desktop, Workspace,
    browser::BrowserAudio,
    devices_editor::{DeviceEditor, EffectRequest, EffectTarget, tests as device_tests},
};

fn document() -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type": 1, "name": "Cloud", "instrument": {"kind": 10},
                "midiClips": [{"startBeat": 0, "lengthBeats": 2, "active": true,
                    "notes": [{"pitch": 54, "start": 0, "length": 1, "velocity": 0.8}]}]
            }]
        }))
        .unwrap()
}

fn screen(
    ctx: &Context,
    editor: &mut DeviceEditor,
    session: &ProjectSession,
    width: f32,
    events: Vec<Event>,
) -> (egui::FullOutput, Vec<Command>) {
    let track = session.track_id(0);
    editor.refresh(session, track);
    let mut commands = Vec::new();
    let output = ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 1100.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            commands.clear();
            egui::CentralPanel::default().show(ctx, |ui| {
                let right = ui.max_rect().right();
                editor.show(ui, session, track, &mut commands);
                assert!(
                    ui.min_rect().right() <= right + 1.0,
                    "{} exceeds {right} at width {width}",
                    ui.min_rect().right()
                );
            });
        },
    );
    (output, commands)
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn select(ctx: &Context, editor: &mut DeviceEditor, session: &ProjectSession, width: f32) -> Rect {
    let (closed, _) = screen(ctx, editor, session, width, vec![]);
    let at = device_tests::text_position(&closed.shapes, "Grain");
    screen(
        ctx,
        editor,
        session,
        width,
        vec![
            Event::PointerMoved(at),
            pointer(at, true),
            pointer(at, false),
        ],
    );
    plot(&screen(ctx, editor, session, width, vec![]).0)
}

fn plot(output: &egui::FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|item| match &item.shape {
            // GrainWaveViz.cs:120.
            Shape::Rect(rect)
                if rect.fill == theme::role("BgSunken")
                    && (rect.rect.height() - 104.0).abs() < 0.1 =>
            {
                Some(rect.rect.shrink2(egui::vec2(5.0, 6.0)))
            }
            _ => None,
        })
        .expect("Grain waveform plot")
}

fn point(plot: Rect, position: f32) -> Pos2 {
    Pos2::new(plot.left() + plot.width() * position, plot.center().y)
}

fn position(session: &ProjectSession) -> f32 {
    let document = session.document();
    ndms_instruments::read_parameter_values(
        document,
        &document.manifest()["tracks"][0]["instrument"],
    )
    .unwrap()[0]
}

fn rename(session: &mut ProjectSession, track: TrackId) {
    session
        .apply_manual(
            session.stamp(),
            &[Command::RenameTrack {
                track,
                name: "Renamed".into(),
            }],
        )
        .unwrap();
}

#[test]
fn grain_card_follows_factory_source_replacement_and_undo() {
    use ndms_session::preset::{PresetTarget, factory_catalog};
    let mut session = ProjectSession::new(document());
    let track = session.track_id(0).unwrap();
    let preset = factory_catalog()
        .iter()
        .find(|row| row.id == "grain/Bit Rain")
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::ApplyDevicePreset {
                target: PresetTarget::InPlace { track, index: 0 },
                patch: preset.patch(true).unwrap(),
                tag: Some((preset.id.clone(), preset.name().into())),
            }],
        )
        .unwrap();
    let ctx = device_tests::test_context();
    let mut editor = DeviceEditor::default();
    select(&ctx, &mut editor, &session, 365.0);
    let mut check = |session: &ProjectSession, name: &str| {
        let frame = screen(&ctx, &mut editor, session, 365.0, vec![]).0;
        device_tests::text_position(&frame.shapes, name);
    };
    check(&session, "Digital Bits");
    let asset = ndms_project::PreparedAudio::stage(
        std::sync::Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.1; 2]; 1000],
        }),
        1,
    )
    .unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            ndms_session::PreparedSampleTarget::Instrument {
                track,
                kind: SampleInstrumentKind::Grain,
            },
            asset,
            42,
            "Sample 2",
        )
        .unwrap();
    check(&session, "Sample 2");
    session.undo(session.stamp()).unwrap();
    check(&session, "Digital Bits");
    session.redo(session.stamp()).unwrap();
    check(&session, "Sample 2");
}

/// GrainInstrumentCard.cs:69-82
#[test]
fn f1149_the_card_tells_how_many_grains_start_each_second() {
    let mut session = ProjectSession::new(document());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let ctx = device_tests::test_context();
    let mut editor = DeviceEditor::default();
    select(&ctx, &mut editor, &session, 720.0);
    for (size, density, rate) in [(0.0, 1.0, "2000 gr/s"), (1.0, 1.0, "20 gr/s")] {
        let set = [("grainsize", size), ("density", density)].map(|(id, value)| {
            let index = ndms_session::builtin_instrument_parameter_index(KIND, id).unwrap();
            Command::SetDeviceParameter {
                device,
                index,
                value,
            }
        });
        session.apply(session.stamp(), &set).unwrap();
        let (output, _) = screen(&ctx, &mut editor, &session, 720.0, vec![]);
        let shown = device_tests::find_text_position(&output.shapes, rate);
        assert!(shown.is_some(), "{rate}");
    }
}

#[test]
fn grain_position_drag_survives_save_and_undo_and_rejects_stale_release() {
    let ctx = device_tests::test_context();
    let mut editor = DeviceEditor::default();
    let mut session = ProjectSession::new(document());
    let width = 248.0;
    let plot = select(&ctx, &mut editor, &session, width);
    let from = point(plot, 0.14);
    let to = point(plot, 0.72);
    let baseline = position(&session);
    assert!(
        screen(
            &ctx,
            &mut editor,
            &session,
            width,
            vec![Event::PointerMoved(from), pointer(from, true)]
        )
        .1
        .is_empty()
    );
    let (preview, commands) = screen(
        &ctx,
        &mut editor,
        &session,
        width,
        vec![Event::PointerMoved(to)],
    );
    assert!(commands.is_empty());
    // GrainWaveViz.cs:29.
    assert!(preview.shapes.iter().any(
        |item| matches!(&item.shape, Shape::LineSegment { points, stroke }
        if stroke.color == theme::role("AccentBright") && (points[0].x - to.x).abs() < 0.2)
    ));
    let (_, edits) = screen(&ctx, &mut editor, &session, width, vec![pointer(to, false)]);
    assert!(
        matches!(&edits[..], [Command::SetDeviceParameter { index: 0, value, .. }] if (*value - 0.72).abs() < 1e-5),
        "{edits:?}"
    );
    session.apply_manual(session.stamp(), &edits).unwrap();
    assert!((position(&session) - 0.72).abs() < 1e-5);
    session.undo(session.stamp()).unwrap();
    assert_eq!(position(&session), baseline);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Grain.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(position(&reopened), position(&session));

    screen(
        &ctx,
        &mut editor,
        &session,
        width,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    let track = session.track_id(0).unwrap();
    rename(&mut session, track);
    screen(
        &ctx,
        &mut editor,
        &session,
        width,
        vec![Event::PointerMoved(to)],
    );
    let (_, rejected) = screen(&ctx, &mut editor, &session, width, vec![pointer(to, false)]);
    assert!(rejected.is_empty());
}

fn drop_sample(ctx: &Context, app: &mut Desktop, plot: Rect, path: &Path) -> EffectTarget {
    let width = 800.0;
    let from = Pos2::new(6.0, plot.top());
    let to = plot.center();
    let session = &app.workspace.as_ref().unwrap().session;
    screen(
        ctx,
        &mut app.device_editor,
        session,
        width,
        vec![Event::PointerMoved(from), pointer(from, true)],
    );
    egui::DragAndDrop::set_payload(ctx, BrowserAudio(path.to_owned()));
    screen(
        ctx,
        &mut app.device_editor,
        session,
        width,
        vec![Event::PointerMoved(to)],
    );
    let (_, edits) = screen(
        ctx,
        &mut app.device_editor,
        session,
        width,
        vec![pointer(to, false)],
    );
    assert!(edits.is_empty());
    let request = app
        .device_editor
        .effect_request
        .take()
        .expect("sample drop request");
    assert!(matches!(&request.request, EffectRequest::LoadGrain(actual) if actual == path));
    request
}

fn finish_job(app: &mut Desktop, ctx: &Context, error: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.card_job.is_some() {
        assert!(
            Instant::now() < deadline,
            "Grain sample preparation timed out"
        );
        app.tick_card_job(ctx);
        std::thread::yield_now();
    }
    assert_eq!(app.notice.as_ref().unwrap().error, error);
}

#[test]
fn grain_browser_drop_commits_real_pcm_and_paints_the_live_cloud_on_it() {
    let ctx = device_tests::test_context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document(), &ctx, false));
    let width = 800.0;
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let instrument = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let plot = select(&ctx, &mut app.device_editor, session, width);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Pulse_F#3.wav");
    let mut frames = vec![[0.04, -0.03]; 24000];
    for frame in &mut frames[12000..18000] {
        *frame = [0.55, -0.7];
    }
    let sample = Audio {
        sample_rate: 48000,
        frames,
    };
    sample.write_wav(&path).unwrap();

    let request = drop_sample(&ctx, &mut app, plot, &path);
    assert_eq!(request.device, instrument);
    app.card_request(&ctx, request).unwrap();
    finish_job(&mut app, &ctx, false);
    let session = &app.workspace.as_ref().unwrap().session;
    let sampler = &session.document().manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(sampler["rootNote"], 54);
    let reference = sampler["sample"].as_str().unwrap().to_owned();
    assert!(!reference.contains("Pulse_F"));
    assert_eq!(
        session
            .document()
            .resident_sample(Path::new(&reference))
            .unwrap()
            .0
            .frames,
        sample.frames
    );

    let saved = dir.path().join("Drop.nota");
    ndms_storage::save_as(session.document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    let saved_sampler = &reopened.manifest()["tracks"][0]["instrument"]["sampler"];
    assert_eq!(saved_sampler["rootNote"], 54);
    let saved_reference = saved_sampler["sample"].as_str().unwrap();
    assert!(!Path::new(saved_reference).is_absolute());
    assert_eq!(
        Audio::read(&reopened.resolve_sample(saved_reference).unwrap())
            .unwrap()
            .frames,
        sample.frames
    );

    let mut renderer = Renderer::prepare(session.document(), 48000).unwrap();
    let stamp = session.stamp();
    let graph_stamp = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let meters = DeviceMeters::observe(&mut renderer, graph_stamp)
        .unwrap()
        .unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph_stamp);
    control.play();
    let mut heard_grains = false;
    for _ in 0..10 {
        let mut block = [[0.0; 2]; 128];
        audio.process(&mut block);
        heard_grains |= block.iter().flatten().any(|sample| sample.abs() > 0.001);
    }
    assert!(heard_grains);
    let mut scope = [0.0; GRAIN_SCOPE_VALUES];
    let (live, heads, _) = meters.grain(session, track, &mut scope).unwrap();
    assert_eq!(live[0], 1.0);
    assert!(live[1] > 0.0);
    assert!(heads.iter().any(|&head| (0.29..0.31).contains(&head)));
    app.device_editor.device_meters = Some(meters);
    let deadline = Instant::now() + Duration::from_secs(10);
    let display = loop {
        let (display, _) = screen(&ctx, &mut app.device_editor, session, width, vec![]);
        if device_tests::find_text_position(&display.shapes, "0.50 s · 48.0 kHz").is_some() {
            break display;
        }
        assert!(
            Instant::now() < deadline,
            "Grain card did not load dropped waveform"
        );
        std::thread::yield_now();
    };
    // GrainWaveViz.cs:152.
    assert!(display.shapes.iter().any(
        |item| matches!(&item.shape, Shape::LineSegment { points, stroke }
        if stroke.color == theme::role("VizInk") && (points[1].y - points[0].y).abs() > 15.0
            && points[0].x > point(plot, 0.5).x && points[0].x < point(plot, 0.75).x)
    ));
    assert!(!display.shapes.iter().any(
        |item| matches!(&item.shape, Shape::LineSegment { points, stroke }
        if stroke.color == theme::role("VizInk") && (points[1].y - points[0].y).abs() > 15.0
            && points[0].x < point(plot, 0.45).x)
    ));
    let position = point(plot, live[2]);
    assert!(
        display
            .shapes
            .iter()
            .any(|item| matches!(&item.shape, Shape::Circle(circle)
        if (circle.center.x - position.x).abs() < 0.2 && plot.contains(circle.center)))
    );

    let stale_request = drop_sample(&ctx, &mut app, plot, &path);
    app.card_request(&ctx, stale_request).unwrap();
    rename(&mut app.workspace.as_mut().unwrap().session, track);
    finish_job(&mut app, &ctx, true);
    let session = &mut app.workspace.as_mut().unwrap().session;
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"]["sample"],
        reference
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        session.document().manifest()["tracks"][0]["instrument"]["sampler"]["sample"].is_null()
    );
    assert!(!session.can_undo());
    let mut scope = [0.0; GRAIN_SCOPE_VALUES];
    assert!(
        app.device_editor
            .device_meters
            .as_ref()
            .unwrap()
            .grain(session, track, &mut scope)
            .is_none()
    );
}

#[test]
fn grain_legacy_edits_keep_held_notes_but_a_root_change_requires_repreparation() {
    use crate::playback::RoutingEdit;

    let mut manifest = document().manifest().clone();
    manifest["tracks"][0]["instrument"]["sampler"] = json!({"params":[0.125,0.5],"rootNote":60});
    let mut session = ProjectSession::new(document().with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let mut playing = Renderer::prepare(session.document(), 48_000).unwrap();
    let mut out = [[0.; 2]; 2048];
    playing.process(&mut out);
    for (index, value) in [(0, 0.55), (19, 0.), (19, 0.8)] {
        let before = RoutingEdit::before(&session);
        session
            .apply_manual(
                session.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index,
                    value,
                }],
            )
            .unwrap();
        assert!(before.instrument_controls(&session));
        let mut next = Renderer::prepare(session.document(), 48_000).unwrap();
        assert!(next.continue_routing_from(&mut playing));
        next.continue_session_wires(&mut playing, true);
        next.process(&mut out);
        assert_eq!(out.iter().flatten().any(|s| s.abs() > 0.001), value != 0.);
        playing = next;
    }
    let before = RoutingEdit::before(&session);
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetSampleRoot {
                track,
                kind: SampleInstrumentKind::Grain,
                root: 62,
            }],
        )
        .unwrap();
    assert!(!before.instrument_controls(&session));
}

#[test]
fn grain_picker_and_shape_buttons_follow_the_playable_parameters() {
    use crate::{
        control_automation::{Request, take},
        devices_editor::parameters::automation_parameters,
    };
    use ndms_session::AutomationTarget;

    let mut manifest = document().manifest().clone();
    manifest["tracks"][0]["instrument"]["sampler"] = json!({"params":[0.125,0.5]});
    let session = ProjectSession::new(document().with_manifest(manifest).unwrap());
    let doc = session.document();
    let node = &doc.manifest()["tracks"][0]["instrument"];
    let controls: Vec<_> = automation_parameters(doc, DeviceKind::Instrument, node).collect();
    assert_eq!(controls.len(), 23);
    assert_eq!(controls[0].2, 0.125);
    for (i, (index, name, _, _)) in controls.iter().enumerate() {
        assert_eq!(*index, i);
        assert_eq!(
            Some(name.as_str()),
            ndms_instruments::named_automation_parameter(KIND, i)
        );
    }

    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let ctx = device_tests::test_context();
    let mut editor = DeviceEditor::default();
    select(&ctx, &mut editor, &session, 280.);
    for (label, index) in [("Gauss", 21), ("Key", 11)] {
        let output = screen(&ctx, &mut editor, &session, 280., vec![]).0;
        let at = device_tests::text_position(&output.shapes, label);
        take(&ctx);
        let (_, commands) = screen(
            &ctx,
            &mut editor,
            &session,
            280.,
            vec![
                Event::PointerMoved(at),
                pointer(at, true),
                pointer(at, false),
            ],
        );
        assert!(
            matches!(commands.as_slice(), [Command::SetDeviceParameter{device, index:i, ..}] if *device==id && *i==index)
        );
        assert!(
            matches!(take(&ctx), Some((_,Request::Follow(AutomationTarget::Device{device, param}))) if device==id && param==index),
            "{label}"
        );
    }
}

#[test]
fn grain_waveform_drag_records_the_turning_point_in_one_undo_step() {
    use crate::{
        Action,
        control_automation::{Request, take},
    };
    use ndms_session::AutomationTarget;
    let ctx = device_tests::test_context();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(document(), &ctx, false));
    app.dispatch(Action::ToggleTempoRecording, &ctx);
    app.playback.playing = true;
    let mut editor = DeviceEditor::default();
    let session = &app.workspace.as_ref().unwrap().session;
    let before = session.document().manifest().clone();
    let track = session.track_id(0).unwrap();
    let id = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let area = select(&ctx, &mut editor, session, 365.);
    let [start, peak, end] = [0.13, 0.77, 0.43].map(|x| point(area, x));
    take(&ctx);
    for (beat, events) in [
        (
            0.125,
            vec![Event::PointerMoved(start), pointer(start, true)],
        ),
        (0.25, vec![Event::PointerMoved(peak)]),
        (0.375, vec![Event::PointerMoved(end), pointer(end, false)]),
    ] {
        app.playback.beat = beat;
        app.publish_graph_recording(&ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let (_, commands) = screen(&ctx, &mut editor, session, 365., events);
        if beat == 0.125 {
            assert!(
                matches!(take(&ctx), Some((_,Request::Follow(AutomationTarget::Device{device, param:0}))) if device==id)
            );
        }
        app.record_parameter_drags(&ctx);
        if !commands.is_empty() {
            app.dispatch(Action::PanelCommands(stamp, commands), &ctx);
        }
        app.finish_parameter_pointer(&ctx);
    }
    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.document().manifest().clone();
    let lane = &after["tracks"][0]["automation"][0];
    assert_eq!(lane["pluginParamId"], "position");
    let points = lane["points"].as_array().unwrap();
    for (beat, value) in [(0.125, 0.13), (0.25, 0.77), (0.375, 0.43)] {
        assert!(
            points
                .iter()
                .any(|p| p["beat"] == beat && (p["value"].as_f64().unwrap() - value).abs() < 1e-5),
            "{points:?}"
        );
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &before);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
}
