// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::json;

use super::*;
use crate::{Action, Desktop, Workspace};

fn project(ctx: &Context) -> (tempfile::TempDir, Desktop) {
    crate::theme::install_offscreen(ctx, false);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Samples.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    let mut frames = vec![[0.125, 0.125]; 24_000];
    frames[6_000..12_000].fill([0.5, -0.125]);
    frames[12_000..18_000].fill([-0.25, 0.375]);
    Audio {
        sample_rate: 24_000,
        frames,
    }
    .write_wav(&root.join("samples/input.wav"))
    .unwrap();
    fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [
                {"type": 0, "name": "Audio", "audioClips": [
                    {"sample": "samples/input.wav", "name": "Trimmed", "startBeat": 1,
                     "sourceOffsetFrames": 6000, "lengthFrames": 12000,
                     "reversed": true, "gain": 0.5},
                    {"sample": "samples/input.wav", "startBeat": 1.75, "lengthFrames": 3000}
                ]},
                {"type": 1, "name": "Sampler", "instrument": {"kind": 1}},
                {"type": 1, "name": "Drum Rack", "instrument": {"kind": 4}},
                {"type": 0, "name": "Other audio"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        ProjectDocument::open(&root).unwrap(),
        ctx,
        false,
    ));
    app.workspace.as_mut().unwrap().arrangement.show_time = false;
    (temp, app)
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn frame(app: &mut Desktop, ctx: &Context, time: f64, events: Vec<Event>) {
    let _ = ctx.run(
        RawInput {
            events,
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 500.0))),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            egui::CentralPanel::default().show(ctx, |ui| {
                let workspace = app.workspace.as_mut().unwrap();
                let input = workspace.arrangement.show(
                    ui,
                    &workspace.session,
                    &workspace.song,
                    &workspace.assets,
                    (0., false),
                    TrackMenu {
                        language: crate::settings::Language::English,
                        recent: &[],
                    },
                    &CueOutput::Disabled,
                );
                let stamp = workspace.session.stamp();
                if let Some(track) = input.sample_peek {
                    actions.push(Action::OpenMixerDevices(stamp.generation, track, None));
                }
                if !input.commands.is_empty() {
                    actions.push(Action::PanelCommands(stamp, input.commands));
                }
            });
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    );
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn press(app: &mut Desktop, ctx: &Context, time: f64, start: Pos2) {
    frame(app, ctx, time, Vec::new());
    frame(
        app,
        ctx,
        time + 0.01,
        vec![Event::PointerMoved(start), pointer(start, true)],
    );
}

fn finish_sample(app: &mut Desktop, ctx: &Context) {
    app.tick_card_job(ctx);
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.card_job.is_some() {
        assert!(Instant::now() < deadline);
        app.tick_card_job(ctx);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!app.notice.as_ref().unwrap().error);
}

#[test]
fn f0897_arrangement_drag_peeks_and_assigns_the_reversed_trim_in_one_undo() {
    let ctx = Context::default();
    let (temp, mut app) = project(&ctx);
    let before = session(&app).document().manifest().clone();
    let track = session(&app).track_id(1).unwrap();
    let clip = pos2(8. + HEADER + 1.5 * 28., 8. + OVERVIEW + RULER + 15.);
    let sampler = clip + vec2(18., ROW);

    press(&mut app, &ctx, 0., clip);
    frame(&mut app, &ctx, 0.05, vec![Event::PointerMoved(sampler)]);
    frame(&mut app, &ctx, 0.60, Vec::new());
    assert!(app.devices_detail_visible);
    assert_eq!(
        app.workspace.as_ref().unwrap().selected_track(),
        Some(track)
    );
    assert_eq!(session(&app).document().manifest(), &before);
    frame(&mut app, &ctx, 0.61, vec![pointer(sampler, false)]);
    finish_sample(&mut app, &ctx);

    let session = session(&app);
    let document = session.document();
    assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
    let sample = document.manifest()["tracks"][1]["instrument"]["sampler"]["sample"]
        .as_str()
        .expect("Sampler sample");
    let audio = Audio::read(&document.resolve_sample(sample).unwrap()).unwrap();
    assert_eq!(audio.sample_rate, 24_000);
    assert_eq!(audio.frames.len(), 12_000);
    assert_eq!(audio.frames[1_000], [-0.25, 0.375]);
    assert_eq!(audio.frames[10_000], [0.5, -0.125]);
    assert_eq!(session.stamp().revision, 1);

    let copy = temp.path().join("Reopened.nota");
    ndms_storage::save_as(document, &copy).unwrap();
    let saved = ProjectDocument::open(&copy).unwrap();
    let saved_ref = saved.manifest()["tracks"][1]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    let saved_audio = Audio::read(&saved.resolve_sample(saved_ref).unwrap()).unwrap();
    assert_eq!(saved_audio.frames, audio.frames);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(self::session(&app).document().manifest(), &before);
    assert!(!self::session(&app).can_undo());
}

#[test]
fn f0897_drum_rack_assigns_the_first_free_pad_and_preserves_the_clip() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let before = session(&app).document().manifest().clone();
    let clip = pos2(8. + HEADER + 1.5 * 28., 8. + OVERVIEW + RULER + 15.);
    let drum = clip + vec2(18., ROW * 2.);
    let track = session(&app).track_id(2).unwrap();
    let rack = session(&app)
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    for (time, expected) in [(0., 36), (1., 37)] {
        press(&mut app, &ctx, time, clip);
        frame(&mut app, &ctx, time + 0.05, vec![Event::PointerMoved(drum)]);
        frame(&mut app, &ctx, time + 0.10, vec![pointer(drum, false)]);
        finish_sample(&mut app, &ctx);
        let state = session(&app).rack_state(rack).unwrap();
        let chain = state.chains.last().unwrap();
        assert_eq!(chain.trigger, expected);
        let sample = chain.sampler.as_ref().unwrap();
        assert_eq!(sample.root, expected);
        assert_eq!(sample.frames, 12_000);
        assert_eq!(&sample.samples[2000..2002], &[-0.25, 0.375]);
    }
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).rack_state(rack).unwrap().chains.len(), 1);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
}

#[test]
fn f0897_cancelled_and_stale_drags_leave_no_sample_or_clip_move() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let clip = pos2(8. + HEADER + 1.5 * 28., 8. + OVERVIEW + RULER + 15.);
    let sampler = clip + vec2(18., ROW);
    press(&mut app, &ctx, 0., clip);
    frame(&mut app, &ctx, 0.05, vec![Event::PointerMoved(sampler)]);
    frame(
        &mut app,
        &ctx,
        0.10,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    frame(&mut app, &ctx, 0.11, vec![pointer(sampler, false)]);
    app.tick_card_job(&ctx);
    assert!(!session(&app).can_undo());
    assert!(app.card_job.is_none());

    press(&mut app, &ctx, 1., clip);
    frame(&mut app, &ctx, 1.05, vec![Event::PointerMoved(sampler)]);
    let track = session(&app).track_id(1).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::RenameTrack {
            track,
            name: "Renamed Sampler".into(),
        }]),
        &ctx,
    );
    let manifest = session(&app).document().manifest().clone();
    frame(&mut app, &ctx, 1.10, vec![pointer(sampler, false)]);
    app.tick_card_job(&ctx);
    assert!(app.card_job.is_none());
    assert_eq!(session(&app).document().manifest(), &manifest);
    assert_eq!(session(&app).stamp().revision, 1);
}

#[test]
fn f0897_held_clip_switches_to_session_and_drops_into_its_audio_slot() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let (_temp, mut app) = project(&ctx);
    app.settings.current.language = crate::settings::Language::English;
    app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    let before = session(&app).document().manifest().clone();
    let draw = |app: &mut Desktop, time, events| {
        let output = ctx.run(
            RawInput {
                events,
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1320., 820.))),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.draw(ctx, &mut actions);
                for action in actions {
                    app.dispatch(action, ctx);
                }
            },
        );
        output
            .platform_output
            .accesskit_update
            .expect("desktop controls")
    };
    let bounds = |tree: &egui::accesskit::TreeUpdate, label| {
        let rect = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(label) || node.value() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("missing control: {label}"));
        Rect::from_min_max(
            pos2(rect.x0 as f32, rect.y0 as f32),
            pos2(rect.x1 as f32, rect.y1 as f32),
        )
    };
    let tree = draw(&mut app, 0., Vec::new());
    let origin = bounds(&tree, "Trimmed");
    let start = pos2(origin.left() + 12., origin.top() + 9.);
    let session_tab = bounds(&tree, "Session").center();
    draw(&mut app, 0.01, vec![Event::PointerMoved(start)]);
    draw(&mut app, 0.02, vec![pointer(start, true)]);
    draw(
        &mut app,
        0.03,
        vec![Event::PointerMoved(start + vec2(12., 30.))],
    );
    assert!(
        egui::DragAndDrop::has_payload_of_type::<ClipSample>(&ctx),
        "No clip payload from {origin:?}, pointer {start:?}, widget {:?}, arrangement {:?}",
        ctx.dragged_id(),
        app.workspace
            .as_ref()
            .unwrap()
            .arrangement
            .drag
            .map(|drag| (drag.id, drag.edge.is_some())),
    );
    draw(&mut app, 0.10, vec![Event::PointerMoved(session_tab)]);
    assert_eq!(app.view, crate::View::Arrangement);
    let current = draw(&mut app, 0.65, Vec::new());
    assert_eq!(app.view, crate::View::Session);
    let edit = bounds(&current, "Edit slot on Other audio in scene 2");
    let slot = pos2(edit.left() - 10., edit.center().y);
    draw(&mut app, 0.70, vec![Event::PointerMoved(slot)]);
    draw(&mut app, 0.75, vec![pointer(slot, false)]);
    finish_sample(&mut app, &ctx);

    let session = session(&app);
    let document = session.document();
    assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
    let placed = &document.manifest()["tracks"][3]["sessionSlots"][0];
    assert_eq!(placed["scene"], 1);
    assert_eq!(placed["audio"]["lengthFrames"], 12_000);
    let source = placed["audio"]["sample"].as_str().unwrap();
    let audio = Audio::read(&document.resolve_sample(source).unwrap()).unwrap();
    assert_eq!(audio.frames[1_000], [-0.25, 0.375]);
}
