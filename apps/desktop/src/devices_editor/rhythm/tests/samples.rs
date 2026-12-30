// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::{Desktop, Workspace, browser::BrowserAudio};

fn desktop(panel: &Panel) -> Desktop {
    let mut app = Desktop::empty(None, vec![]);
    app.workspace = Some(Workspace::new(
        panel.session.document().clone(),
        &panel.ctx,
        false,
    ));
    app
}

fn session(app: &Desktop) -> &ProjectSession {
    &app.workspace.as_ref().unwrap().session
}

fn signal(path: &Path, amplitude: f32) {
    ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..4800)
            .map(|i| [if i % 64 < 32 { amplitude } else { -amplitude }; 2])
            .collect(),
    }
    .write_wav_with_channels(path, 1)
    .unwrap();
}

fn hit(session: &ProjectSession, voice: u8) -> Vec<[f32; 2]> {
    let doc = session.document();
    ndms_instruments::render_rhythm_voice(doc, &doc.manifest()["tracks"][0], voice, 0.8)
        .unwrap()
        .frames
}

fn drop_files(panel: &Panel, app: &Desktop, label: &str, paths: &[PathBuf]) {
    let session = session(app);
    let at = tests::text_position(&panel.frame_for(session, vec![]).0, label);
    drop_at(panel, session, at, paths);
}

fn drop_at(panel: &Panel, session: &ProjectSession, at: Pos2, paths: &[PathBuf]) {
    let (_, edits) = panel.input(
        session,
        RawInput {
            events: vec![Event::PointerMoved(at)],
            dropped_files: paths
                .iter()
                .map(|path| egui::DroppedFile {
                    path: Some(path.clone()),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
    );
    assert!(edits.is_empty());
}

fn click(panel: &Panel, app: &Desktop, label: &str) -> Vec<Command> {
    let session = session(app);
    let at = tests::text_position(&panel.frame_for(session, vec![]).0, label);
    panel
        .frame_for(
            session,
            vec![
                Event::PointerMoved(at),
                pointer(at, true, Modifiers::NONE),
                pointer(at, false, Modifiers::NONE),
            ],
        )
        .1
}

fn graph(panel: &Panel, app: &Desktop) -> Pos2 {
    panel
        .frame_for(session(app), vec![])
        .0
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if (r.rect.height() - 58.).abs() < 0.5 && r.rect.width() > 200. =>
            {
                Some(r.rect.center())
            }
            _ => None,
        })
        .expect("visible Rhythm graph")
}

fn finish(app: &mut Desktop, ctx: &Context, error: bool) {
    app.tick_card_job(ctx);
    let until = Instant::now() + Duration::from_secs(5);
    while app.card_job.is_some() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
        app.tick_card_job(ctx);
    }
    let notice = app
        .notice
        .as_ref()
        .expect("Rhythm drop did not reach the file job");
    assert_eq!(notice.error, error, "{}", notice.message);
}

fn pick(panel: &Panel, app: &mut Desktop, expected: &str, file: Option<PathBuf>) {
    let mut opened = false;
    let cancel = file.is_none();
    let before = session(app).stamp();
    app.begin_rhythm_sample(&panel.ctx, |name| {
        assert_eq!(name, expected);
        opened = true;
        file
    })
    .unwrap();
    assert!(opened, "no picker for {expected}");
    if cancel {
        assert!(app.card_job.is_none());
        assert_eq!(session(app).stamp(), before);
    } else {
        finish(app, &panel.ctx, false);
        assert_eq!(session(app).stamp().revision, before.revision + 1);
    }
}

fn apply_click(panel: &Panel, app: &mut Desktop, label: &str) {
    let commands = click(panel, app, label);
    assert_eq!(commands.len(), 1);
    let project = &mut app.workspace.as_mut().unwrap().session;
    project.apply_manual(project.stamp(), &commands).unwrap();
}

#[test]
fn sound_tab_offers_a_file_picker_before_the_first_sample() {
    let panel = Panel::new(245.);
    let mut app = desktop(&panel);
    let shapes = panel.frame_for(session(&app), vec![]).0;
    assert!(tests::find_text_position(&shapes, "Reverse").is_none());
    assert!(click(&panel, &app, "Load file…").is_empty());
    pick(&panel, &mut app, "Kick", None);
    assert!(!session(&app).can_undo());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.wav");
    signal(&path, 0.25);
    assert!(click(&panel, &app, "Sample").is_empty());
    pick(&panel, &mut app, "Kick", Some(path));
    let before = hit(session(&app), 0);
    assert!(click(&panel, &app, "Voice controls").is_empty());
    let shapes = panel.frame_for(session(&app), vec![]).0;
    for label in [
        "Start", "Length", "Tune", "Decay", "Drive", "Level", "Reverse",
    ] {
        tests::text_position(&shapes, label);
    }
    for label in ["Tone", "Punch"] {
        assert!(tests::find_text_position(&shapes, label).is_none());
    }
    let start = tests::text_position(&shapes, "Start");
    let length = tests::text_position(&shapes, "Length");
    let tune = tests::text_position(&shapes, "Tune");
    assert!(start.y < length.y && length.y < tune.y);
    tests::text_position(&shapes, "%");
    tests::text_position(&shapes, "st");
    apply_click(&panel, &mut app, "Reverse");
    let reverse = hit(session(&app), 0);
    assert!(reverse != before);
    apply_click(&panel, &mut app, "Synth");
    assert!(hit(session(&app), 0) != reverse);
    apply_click(&panel, &mut app, "Sample");
    assert!(hit(session(&app), 0) == reverse);
}

#[test]
fn sample_units_round_trip_through_the_card_and_region_handles_share_one_edit() {
    let panel = Panel::new(340.);
    let mut app = desktop(&panel);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.wav");
    signal(&path, 0.5);
    drop_files(&panel, &app, "Kick", &[path]);
    finish(&mut app, &panel.ctx, false);
    assert!(click(&panel, &app, "Voice controls").is_empty());
    for (field, text, index, expected) in [("0.00", "6 st", 0, 0.75), ("100.0", "80%", 61, 0.8)] {
        assert!(click(&panel, &app, field).is_empty());
        panel.frame_for(session(&app), vec![]);
        let (_, commands) = panel.frame_for(
            session(&app),
            vec![
                Event::Text(text.into()),
                Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        assert_eq!(commands.len(), 1, "{text} {commands:?}");
        let project = &mut app.workspace.as_mut().unwrap().session;
        project.apply_manual(project.stamp(), &commands).unwrap();
        let state = project.rhythm_state(project.track_id(0).unwrap()).unwrap();
        assert_eq!(state.parameters[index], expected, "{text}");
    }
    assert!(click(&panel, &app, "Sample region").is_empty());
    let project = session(&app);
    let until = Instant::now() + Duration::from_secs(5);
    while tests::find_text_position(&panel.frame_for(project, vec![]).0, "0.000 – 0.080 s")
        .is_none()
    {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    let at = graph(&panel, &app);
    let start = at - egui::vec2(120., 0.);
    let end = at - egui::vec2(60., 0.);
    panel.frame_for(
        project,
        vec![
            Event::PointerMoved(start),
            pointer(start, true, Modifiers::NONE),
        ],
    );
    panel.frame_for(project, vec![Event::PointerMoved(end)]);
    let (_, commands) = panel.frame_for(project, vec![pointer(end, false, Modifiers::NONE)]);
    assert_eq!(commands.len(), 1, "{commands:?}");
    let project = &mut app.workspace.as_mut().unwrap().session;
    let track = project.track_id(0).unwrap();
    let before = project.rhythm_state(track).unwrap();
    project.apply_manual(project.stamp(), &commands).unwrap();
    let after = project.rhythm_state(track).unwrap();
    let values = &after.parameters;
    assert!(values[60] > 0.1 && (values[60] + values[61] - 0.8).abs() < 1e-6);
    project.undo(project.stamp()).unwrap();
    assert_eq!(project.rhythm_state(track).unwrap(), before);
    project.redo(project.stamp()).unwrap();
    assert_eq!(project.rhythm_state(track).unwrap(), after);
}

/// RhythmInstrumentCard.cs:425-435 and 452-458: Alt-click types the nearer region line, or the
/// decay of a synth hit. The press itself moves nothing.
#[test]
fn alt_click_types_the_nearer_region_line_and_the_hit_decay() {
    let panel = Panel::new(340.);
    let mut app = desktop(&panel);
    let track = session(&app).track_id(0).unwrap();
    let type_at = |app: &mut Desktop, across: f32, text: &str| {
        let at = graph(&panel, app) + egui::vec2(across, 0.);
        let press = |pressed| pointer(at, pressed, Modifiers::ALT);
        let events = vec![Event::PointerMoved(at), press(true), press(false)];
        let (_, commands) = panel.frame_for(session(app), events);
        assert!(commands.is_empty(), "{commands:?}");
        panel.frame_for(session(app), vec![]);
        let enter = Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (_, commands) = panel.frame_for(session(app), vec![Event::Text(text.into()), enter]);
        assert_eq!(commands.len(), 1, "{text}: {commands:?}");
        let project = &mut app.workspace.as_mut().unwrap().session;
        let before = project.rhythm_state(track).unwrap();
        project.apply_manual(project.stamp(), &commands).unwrap();
        let after = project.rhythm_state(track).unwrap();
        project.undo(project.stamp()).unwrap();
        assert_eq!(project.rhythm_state(track).unwrap(), before, "{text}");
        project.redo(project.stamp()).unwrap();
        after.parameters
    };
    assert!(click(&panel, &app, "Hit contour").is_empty());
    let tune = session(&app).rhythm_state(track).unwrap().parameters[0];
    let hit = type_at(&mut app, 40., "35%");
    assert!(hit[0] == tune && (hit[1] - 0.35).abs() < 1e-6, "{hit:?}");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.wav");
    signal(&path, 0.5);
    drop_files(&panel, &app, "Kick", &[path]);
    finish(&mut app, &panel.ctx, false);
    assert!(click(&panel, &app, "Sample region").is_empty());
    let until = Instant::now() + Duration::from_secs(5);
    let shown = |app: &Desktop| panel.frame_for(session(app), vec![]).0;
    while tests::find_text_position(&shown(&app), "0.000 – 0.100 s").is_none() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    for (across, text, start, length) in [
        (-120., "25%", 0.25, 0.75),
        (120., "60", 0.25, 0.35),
        // The lines keep 1 % between them.
        (-120., "90 %", 0.59, 0.01),
        (120., "10%", 0.59, 0.01),
    ] {
        let values = type_at(&mut app, across, text);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(
            close(values[60], start) && close(values[61], length),
            "{text}: {:?}",
            &values[60..62]
        );
    }
}

#[test]
fn pad_menu_opens_the_picker_for_the_clicked_voice_and_preserves_the_playing_kit() {
    let mut panel = Panel::new(248.);
    panel.edit(RhythmEdit::AddVoiceFx { voice: 3, kind: 4 });
    let mut app = desktop(&panel);
    let track = session(&app).track_id(0).unwrap();
    let before = session(&app).rhythm_state(track).unwrap();
    let effects = session(&app).rhythm_voice_fx(track, 3).unwrap();
    let pos = tests::text_position(&panel.frame_for(session(&app), vec![]).0, "Rim");
    let menu = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let (_, edits) = panel.frame_for(
        session(&app),
        vec![Event::PointerMoved(pos), menu(true), menu(false)],
    );
    assert!(edits.is_empty());
    assert!(click(&panel, &app, "Load sample…").is_empty());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rim.wav");
    signal(&path, 0.5);
    pick(&panel, &mut app, "Rim", Some(path));
    let project = &mut app.workspace.as_mut().unwrap().session;
    let loaded = project.rhythm_state(track).unwrap();
    assert_eq!(loaded.selected_voice, 3);
    assert!(loaded.sample_sources[3]);
    assert_eq!(loaded.banks, before.banks);
    assert_eq!(project.rhythm_voice_fx(track, 3).unwrap(), effects);
    project.undo(project.stamp()).unwrap();
    assert_eq!(project.rhythm_state(track).unwrap(), before);
    project.redo(project.stamp()).unwrap();
    assert_eq!(project.rhythm_state(track).unwrap(), loaded);
}

#[test]
fn missing_waveform_can_be_repaired_and_double_click_loads_after_one_region_edit() {
    let mut panel = Panel::new(325.);
    let synth = hit(&panel.session, 0);
    let document = panel.session.document();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["instrument"]["voiceSamples"] = json!([
        {"voice":0,"sample":"samples/gone.wav","source":"kit/03 Thump.wav"}
    ]);
    panel.session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let mut app = desktop(&panel);
    assert!(hit(session(&app), 0) == synth);
    let shapes = panel.frame_for(session(&app), vec![]).0;
    for label in [
        "Kick",
        "Thump",
        "Load file…",
        "Missing sample · Playing synth",
    ] {
        tests::text_position(&shapes, label);
    }
    assert!(tests::find_text_position(&shapes, "Reverse").is_none());
    assert!(click(&panel, &app, "Sample").is_empty());
    pick(&panel, &mut app, "Kick", None);
    assert!(click(&panel, &app, "Sample region").is_empty());
    let wait = |app: &Desktop, label: &str| {
        let until = Instant::now() + Duration::from_secs(5);
        while tests::find_text_position(&panel.frame_for(session(app), vec![]).0, label).is_none() {
            assert!(Instant::now() < until, "{label}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let graph_click = |app: &Desktop, time| {
        let at = graph(&panel, app);
        let (_, commands) = panel.input(
            session(app),
            RawInput {
                time: Some(time),
                events: vec![
                    Event::PointerMoved(at),
                    pointer(at, true, Modifiers::NONE),
                    pointer(at, false, Modifiers::NONE),
                ],
                ..Default::default()
            },
        );
        commands
    };
    wait(&app, "Waveform unavailable");
    assert!(graph_click(&app, 1.).is_empty());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("restored.wav");
    signal(&path, 0.5);
    pick(&panel, &mut app, "Kick", Some(path));
    wait(&app, "0.000 – 0.100 s");
    let shapes = panel.frame_for(session(&app), vec![]).0;
    tests::text_position(&shapes, "Reverse");
    assert!(tests::find_text_position(&shapes, "Missing sample · Playing synth").is_none());
    let loaded = hit(session(&app), 0);
    assert!(loaded != synth);
    // RhythmViews.cs OnPointerPressed: the first press moves the nearer line, the second one
    // only loads. In the middle both lines are as near, and Start wins.
    let commands = graph_click(&app, 2.);
    assert_eq!(commands.len(), 1, "{commands:?}");
    let project = &mut app.workspace.as_mut().unwrap().session;
    let track = project.track_id(0).unwrap();
    project.apply_manual(project.stamp(), &commands).unwrap();
    let region = project.rhythm_state(track).unwrap().parameters[60..62].to_vec();
    assert!((region[0] - 0.5).abs() < 0.01, "{region:?}");
    assert!((region[0] + region[1] - 1.).abs() < 1e-6, "{region:?}");
    app.begin_rhythm_sample(&panel.ctx, |_| panic!("single click opened the picker"))
        .unwrap();
    assert!(graph_click(&app, 2.1).is_empty());
    pick(&panel, &mut app, "Kick", None);
    let project = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(
        project.rhythm_state(track).unwrap().parameters[60..62],
        region
    );
    project.undo(project.stamp()).unwrap();
    assert!(hit(project, 0) == loaded);
    project.undo(project.stamp()).unwrap();
    assert!(hit(project, 0) == synth);
    assert!(!project.document().warnings().is_empty());
    project.redo(project.stamp()).unwrap();
    assert!(hit(project, 0) == loaded);
}

#[test]
fn native_drop_uses_first_decodable_audio_and_selects_the_pad_in_one_undo() {
    let mut panel = Panel::new(245.);
    panel.edit(RhythmEdit::SetParameters {
        values: vec![
            (7, 0.1),
            (10, 0.2),
            (63, 0.3),
            (64, 0.4),
            (65, 1.),
            (12, 0.6),
        ],
    });
    let mut app = desktop(&panel);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local-only.WAV");
    let last = dir.path().join("last.wav");
    let midi = dir.path().join("skip.mid");
    let broken = dir.path().join("broken.wav");
    signal(&path, 0.5);
    signal(&last, -0.5);
    signal(&midi, -0.5);
    std::fs::write(&broken, b"bad RIFF").unwrap();
    let track = session(&app).track_id(0).unwrap();
    let before = session(&app).rhythm_state(track).unwrap();
    let synth = hit(session(&app), 1);
    drop_files(&panel, &app, "Snare", &[midi, broken, path.clone(), last]);
    finish(&mut app, &panel.ctx, false);

    let session = &mut app.workspace.as_mut().unwrap().session;
    let after = session.rhythm_state(track).unwrap();
    let mut expected = before.clone();
    expected.selected_voice = 1;
    expected.sample_sources[1] = true;
    for (i, value) in [(7, 0.5), (10, 1.), (63, 0.), (64, 1.)] {
        expected.parameters[i] = value;
    }
    assert_eq!(after, expected);
    let row = &session.document().manifest()["tracks"][0]["instrument"]["voiceSamples"][0];
    assert_eq!(row["voice"], 1);
    let sample = session
        .document()
        .resident_sample(Path::new(row["sample"].as_str().unwrap()))
        .unwrap();
    assert_eq!(sample.0.frames[0], [0.5; 2]);
    let loaded = hit(session, 1);
    assert!(loaded != synth && loaded.iter().flatten().any(|v| v.abs() > 0.001));
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), before);
    assert!(hit(session, 1) == synth);
    session.redo(session.stamp()).unwrap();
    assert!(hit(session, 1) == loaded);
    std::fs::remove_file(path).unwrap();
    let bundle = dir.path().join("drums.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert!(
        !reopened
            .document()
            .manifest()
            .to_string()
            .contains("local-only")
    );
    assert_eq!(
        reopened
            .rhythm_state(reopened.track_id(0).unwrap())
            .unwrap(),
        after
    );
    assert!(hit(&reopened, 1) == loaded);
}

#[test]
fn browser_file_drag_reaches_the_rhythm_card_and_checks_folder_approval_at_release() {
    let panel = Panel::new(245.);
    let ctx = &panel.ctx;
    crate::theme::install_offscreen(ctx, false);
    let mut app = desktop(&panel);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    signal(&root.join("OneShot.wav"), 0.5);
    app.browser.set_pack_roots(ctx, vec![root]);
    let track = session(&app).track_id(0).unwrap();
    let frame = |app: &mut Desktop, events| {
        let session = &mut app.workspace.as_mut().unwrap().session;
        app.browser.pump(ctx, session, Some(track), 0.).unwrap();
        app.device_editor.refresh(session, Some(track));
        ctx.run(
            RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(900., 1050.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("browser")
                    .exact_width(400.)
                    .show(ctx, |ui| {
                        app.browser.show(ui, session, Some(track), 0.);
                    });
                CentralPanel::default().show(ctx, |ui| {
                    let mut edits = vec![];
                    app.device_editor.show(ui, session, Some(track), &mut edits);
                    assert!(edits.is_empty());
                });
            },
        )
        .shapes
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while tests::find_text_position(&frame(&mut app, vec![]), "OneShot.wav").is_none() {
        assert!(
            Instant::now() < deadline,
            "browser did not list synthetic WAV"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    let click = |pos, pressed| pointer(pos, pressed, Modifiers::NONE);
    let at = tests::text_position(&frame(&mut app, vec![]), "Rhythm");
    frame(
        &mut app,
        vec![Event::PointerMoved(at), click(at, true), click(at, false)],
    );
    for (voice, approved) in [("Clap", true), ("Tom", false)] {
        let shapes = frame(&mut app, vec![]);
        let source = tests::text_position(&shapes, "OneShot.wav");
        let pad = tests::text_position(&shapes, voice);
        frame(
            &mut app,
            vec![Event::PointerMoved(source), click(source, true)],
        );
        frame(
            &mut app,
            vec![Event::PointerMoved(source + egui::vec2(30., 0.))],
        );
        assert!(
            egui::DragAndDrop::has_payload_of_type::<BrowserAudio>(ctx),
            "{voice} at {source:?} to {pad:?}"
        );
        frame(&mut app, vec![Event::PointerMoved(pad)]);
        frame(&mut app, vec![click(pad, false)]);
        if !approved {
            app.browser.set_pack_roots(ctx, vec![]);
        }
        finish(&mut app, ctx, !approved);
        let state = session(&app).rhythm_state(track).unwrap();
        assert_eq!(state.selected_voice, 2);
        assert!(state.sample_sources[2]);
        assert!(!state.sample_sources[6]);
    }
}

#[test]
fn contour_and_waveform_accept_replacements_and_bad_files_leave_history_alone() {
    let panel = Panel::new(340.);
    let mut app = desktop(&panel);
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("a.wav");
    let other = dir.path().join("b.wav");
    signal(&original, 0.5);
    signal(&other, -0.5);
    assert!(click(&panel, &app, "Hit contour").is_empty());
    drop_at(&panel, session(&app), graph(&panel, &app), &[original]);
    finish(&mut app, &panel.ctx, false);
    let before = hit(session(&app), 0);
    assert!(click(&panel, &app, "Sample region").is_empty());
    drop_at(&panel, session(&app), graph(&panel, &app), &[other]);
    finish(&mut app, &panel.ctx, false);
    let after = hit(session(&app), 0);
    assert!(before != after && after.iter().flatten().any(|v| v.abs() > 0.001));
    let project = &mut app.workspace.as_mut().unwrap().session;
    project.undo(project.stamp()).unwrap();
    assert!(hit(project, 0) == before);
    let old = project.stamp();
    drop_files(&panel, &app, "Snare", &[dir.path().join("absent.wav")]);
    finish(&mut app, &panel.ctx, true);
    let project = &mut app.workspace.as_mut().unwrap().session;
    assert_eq!(project.stamp(), old);
    project.redo(old).unwrap();
    assert!(hit(project, 0) == after);
}

#[test]
fn stale_queued_or_decoding_files_do_not_overwrite_a_new_edit() {
    let panel = Panel::new(340.);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hit.wav");
    signal(&path, 0.5);
    for started in [false, true] {
        let mut app = desktop(&panel);
        drop_files(&panel, &app, "Tom", std::slice::from_ref(&path));
        if started {
            app.begin_rhythm_sample(&panel.ctx, |_| unreachable!())
                .unwrap();
            assert!(app.card_job.is_some());
        }
        let project = &mut app.workspace.as_mut().unwrap().session;
        let track = project.track_id(0).unwrap();
        let stamp = project
            .apply(
                project.stamp(),
                &[Command::EditRhythm {
                    track,
                    edit: RhythmEdit::SelectBank { bank: 2 },
                }],
            )
            .unwrap();
        finish(&mut app, &panel.ctx, true);
        assert_eq!(session(&app).stamp(), stamp);
        let state = session(&app).rhythm_state(track).unwrap();
        assert_eq!(state.current_bank, 2);
        assert_eq!(state.sample_sources, [false; 8]);
        assert_eq!(state.selected_voice, 0);
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn pad_audition_on_the_live_master_follows_replacement_undo_and_redo() {
    let mut panel = Panel::new(248.);
    panel.edit(RhythmEdit::ClearBank { bank: 0 });
    let ctx = &panel.ctx;
    let mut app = desktop(&panel);
    let dir = tempfile::tempdir().unwrap();
    let positive = dir.path().join("positive.wav");
    let negative = dir.path().join("negative.wav");
    signal(&positive, 0.5);
    signal(&negative, -0.5);
    let mut clock = crate::record::stepped::SteppedClock::connect(&mut app);
    app.playback.play_recording_test_clock();
    let ready = |app: &mut Desktop, clock: &mut crate::record::stepped::SteppedClock| {
        for _ in 0..200 {
            app.playback.wait_for_prepared_graph();
            let workspace = app.workspace.as_mut().unwrap();
            app.playback.tick(
                ctx,
                &mut workspace.session,
                &workspace.song.tempo,
                64.,
                Default::default(),
                |_| {},
            );
            assert_eq!(app.playback.error, None);
            if app.playback.studio_ready(&workspace.session) && app.playback.playing {
                return;
            }
            clock.step();
        }
        panic!(
            "waiting for graph {:?}",
            app.workspace.as_ref().unwrap().session.stamp()
        );
    };
    ready(&mut app, &mut clock);
    let audition = |app: &mut Desktop, clock: &mut crate::record::stepped::SteppedClock| {
        ready(app, clock);
        let project = &app.workspace.as_ref().unwrap().session;
        let track = project.track_id(0).unwrap();
        let mut editor = crate::devices_editor::DeviceEditor {
            device_meters: app.playback.device_meters(project),
            ..Default::default()
        };
        let mut click = |label| {
            let mut frame =
                |at| tests::frame_at_height(ctx, &mut editor, project, track, at, 1050.);
            let at = tests::text_position(&frame(None).0, label);
            assert!(frame(Some(at)).1.is_empty());
        };
        click("Rhythm");
        let mut capture = app.playback.capture_test_master(project);
        click("Sample 1");
        let mut frames = [[0.; 2]; 8192];
        for _ in 0..200 {
            if capture.available_frames() >= frames.len() {
                break;
            }
            assert_eq!(capture.fault(), None);
            clock.step();
        }
        assert!(
            capture.available_frames() >= frames.len(),
            "only {} frames rendered",
            capture.available_frames()
        );
        capture.seal();
        assert_eq!(capture.read(&mut frames), frames.len());
        assert_eq!(capture.fault(), None);
        frames
            .iter()
            .find(|frame| frame[0].abs() > 0.001)
            .expect("audible master")[0]
    };
    drop_files(&panel, &app, "Kick", &[positive]);
    finish(&mut app, ctx, false);
    assert!(audition(&mut app, &mut clock) > 0.);
    drop_files(&panel, &app, "Sample 1", &[negative]);
    finish(&mut app, ctx, false);
    assert!(audition(&mut app, &mut clock) < 0.);
    app.dispatch(crate::Action::Undo, ctx);
    assert!(audition(&mut app, &mut clock) > 0.);
    app.dispatch(crate::Action::Redo, ctx);
    assert!(audition(&mut app, &mut clock) < 0.);
}
