// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::{Duration, Instant};

use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput};
use ndms_instruments::SamplerPlayback;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::*;
use crate::{Action, Desktop, Workspace};

fn project(ctx: &Context) -> (tempfile::TempDir, Desktop) {
    project_with(ctx, |_| {})
}

pub(super) fn project_with(
    ctx: &Context,
    configure: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, Desktop) {
    let mut frames = vec![[0.125, 0.125]; 24_000];
    frames[6_000..12_000].fill([0.5, -0.125]);
    frames[12_000..18_000].fill([-0.25, 0.375]);
    project_with_audio(ctx, frames, configure)
}

fn project_with_audio(
    ctx: &Context,
    frames: Vec<[f32; 2]>,
    configure: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, Desktop) {
    let audio = Audio {
        sample_rate: 24_000,
        frames,
    };
    project_with_file(ctx, &audio, configure)
}

pub(super) fn project_with_file(
    ctx: &Context,
    audio: &Audio,
    configure: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, Desktop) {
    crate::theme::install_offscreen(ctx, false);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Samples.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    audio.write_wav(&root.join("samples/input.wav")).unwrap();
    let mut manifest = json!({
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
    });
    configure(&mut manifest);
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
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

fn frame(app: &mut Desktop, ctx: &Context, time: f64, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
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
    )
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
fn new_track_drop_scrolls_past_the_source_and_leaves_implicit_partners_alone() {
    let ctx = Context::default();
    let (_temp, mut app) = project_with(&ctx, |data| {
        data["tracks"] = json!([
            {"type":3, "editLink":true},
            {"type":1,"groupId":0,"midiClips":[{"startBeat":1,"lengthBeats":2,"name":"A"}]},
            {"type":1,"groupId":0,"midiClips":[{"startBeat":1,"lengthBeats":2,"name":"B"}]},
            {"type":0},{"type":0},{"type":0},{"type":0},{"type":0},
            {"type":2,"returnIndex":0}
        ]);
    });
    let start = pos2(
        8. + HEADER + 2. * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + ROW + 20.,
    );
    // The Return row stays above Master at the bottom (ArrangementView.cs:223), both at FOOTER_ROW.
    let end = pos2(start.x, 500. - 8. - 2. * sizing::FOOTER_ROW - 6.);
    press(&mut app, &ctx, 0., start);
    for i in 1..=90 {
        frame(
            &mut app,
            &ctx,
            0.02 * f64::from(i),
            vec![Event::PointerMoved(end)],
        );
    }
    assert_eq!(
        session(&app).document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        9
    );
    frame(&mut app, &ctx, 2., vec![pointer(end, false)]);
    let rows = &session(&app).document().manifest()["tracks"];
    assert_eq!(rows.as_array().unwrap().len(), 10);
    assert_eq!(rows[1]["midiClips"], json!([]));
    assert_eq!(rows[2]["midiClips"][0]["name"], "B");
    assert_eq!(rows[8]["midiClips"][0]["name"], "A");
    assert_eq!(rows[9]["type"], 2);
}

#[test]
fn audio_drop_below_tracks_keeps_the_trim_and_does_not_load_the_sampler() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let before = session(&app).document().manifest().clone();
    let clip = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 15.,
    );
    let end = clip + vec2(56., 4. * ROW);
    press(&mut app, &ctx, 0., clip);
    frame(&mut app, &ctx, 0.05, vec![Event::PointerMoved(end)]);
    assert_eq!(session(&app).document().manifest(), &before);
    frame(&mut app, &ctx, 0.1, vec![pointer(end, false)]);
    let after = session(&app).document().manifest().clone();
    let rows = &after["tracks"];
    assert_eq!(rows.as_array().unwrap().len(), 5);
    assert_eq!(rows[0]["audioClips"].as_array().unwrap().len(), 1);
    assert_eq!(rows[1], before["tracks"][1]);
    assert_eq!(rows[4]["audioClips"][0]["startBeat"], 3.);
    assert_eq!(rows[4]["audioClips"][0]["sourceOffsetFrames"], 6000);
    assert_eq!(rows[4]["audioClips"][0]["reversed"], true);
    assert!(app.card_job.is_none());
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

#[test]
fn f0897_arrangement_drag_peeks_and_assigns_the_reversed_trim_in_one_undo() {
    let ctx = Context::default();
    let (temp, mut app) = project(&ctx);
    let before = session(&app).document().manifest().clone();
    let track = session(&app).track_id(1).unwrap();
    let clip = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 15.,
    );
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
    assert!(audio.frames[..6_000].iter().all(|f| *f == [-0.25, 0.375]));
    assert!(audio.frames[6_000..].iter().all(|f| *f == [0.5, -0.125]));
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

pub(super) fn warp_arrangement_clip(manifest: &mut Value) {
    manifest["transport"]["bpm"] = json!(90);
    let clip = &mut manifest["tracks"][0]["audioClips"][0];
    clip["reversed"] = json!(false);
    clip["warpEnabled"] = json!(1);
    clip["warpMode"] = json!(4);
    clip["warpBeats"] = json!(2.);
    clip["warpPlayStart"] = json!(0.5);
    clip["warpPlayEnd"] = json!(1.5);
    clip["warpMarkers"] = json!([
        {"src": 6000, "beat": 0.},
        {"src": 10500, "beat": 0.375},
        {"src": 12000, "beat": 1.},
        {"src": 15000, "beat": 1.5},
        {"src": 18000, "beat": 2.}
    ]);
}

fn render_sampler_drop(document: &ProjectDocument, bpm: u32) -> Vec<[f32; 2]> {
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(bpm);
    manifest["tracks"] = json!([manifest["tracks"][1].clone()]);
    manifest["tracks"][0]["midiClips"] = json!([{
        "startBeat": 0., "lengthBeats": 2.,
        "notes": [{"start": 0., "length": 2., "pitch": 60, "velocity": 1.}]
    }]);
    let project = document.with_manifest(manifest).unwrap();
    ndms_engine::Renderer::prepare(&project, 48_000)
        .unwrap()
        .render(52_000, 128)
        .unwrap()
        .frames
}

fn drop_on_instrument(app: &mut Desktop, ctx: &Context) {
    // The middle of the title band, clear of the fade handles under it.
    let clip = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 9.,
    );
    let sampler = clip + vec2(18., ROW);
    let start = ctx.input(|input| input.time) + 1.;
    press(app, ctx, start, clip);
    frame(app, ctx, start + 0.05, vec![Event::PointerMoved(sampler)]);
    frame(app, ctx, start + 0.10, vec![pointer(sampler, false)]);
    finish_sample(app, ctx);
}

#[test]
fn f1136_sampler_keeps_trimmed_warp_pcm_markers_and_tempo_in_one_undo() {
    let ctx = Context::default();
    let (temp, mut app) = project_with(&ctx, warp_arrangement_clip);
    let before = session(&app).document().manifest().clone();
    let source = session(&app)
        .document()
        .resolve_sample("samples/input.wav")
        .unwrap();
    let source_bytes = fs::read(&source).unwrap();
    drop_on_instrument(&mut app, &ctx);

    let document = session(&app).document();
    assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
    assert_eq!(fs::read(&source).unwrap(), source_bytes);
    let sample = document.manifest()["tracks"][1]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    let audio = Audio::read(&document.resolve_sample(sample).unwrap()).unwrap();
    assert_eq!(audio.sample_rate, 24_000);
    assert_eq!(audio.frames.len(), 6_000);
    assert_eq!(
        audio.frames,
        Audio::read(&source).unwrap().frames[9_000..15_000]
    );

    let copy = temp.path().join("Warp.nota");
    ndms_storage::save_as(document, &copy).unwrap();
    let reopened = ProjectDocument::open(&copy).unwrap();
    let reopened_session = ProjectSession::new(reopened.clone());
    let track = reopened_session.track_id(1).unwrap();
    let (program, _) = reopened_session.sampler_editor_program(track).unwrap();
    assert_eq!(program.playback, SamplerPlayback::Sync);
    assert_eq!(program.warp_mode, 1);
    assert_eq!(program.source_bpm, 300.);
    assert_eq!(
        program.warp_markers(),
        &[[0., 0.], [1_500., 0.125], [3_000., 0.75], [6_000., 1.25]]
    );

    let slow = render_sampler_drop(&reopened, 90);
    let fast = render_sampler_drop(&reopened, 180);
    for output in [&slow, &fast] {
        assert!(
            output[3_000..8_000]
                .iter()
                .any(|frame| frame[0].abs() > 0.01)
        );
    }
    assert!(
        slow[29_000..35_000]
            .iter()
            .any(|frame| frame[0].abs() > 0.01)
    );
    assert!(
        fast[29_000..35_000]
            .iter()
            .all(|frame| frame[0].abs() < 0.001)
    );

    assert_eq!(session(&app).stamp().revision, 1);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
}

pub(super) fn load_trim_waveform(workspace: &mut Workspace) {
    let sample = "samples/input.wav";
    let audio = Audio::read(&workspace.session.document().resolve_sample(sample).unwrap()).unwrap();
    workspace.assets.waveforms.insert(
        sample.into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            audio,
        ))),
    );
    workspace.refresh();
}

fn has_separate_peaks(output: &egui::FullOutput, ink: Color32, x: f32, step: f32) -> bool {
    let peak = |frame: f32| {
        let center = x + (frame + 0.5) * step;
        output.shapes.iter().any(|shape| {
            let mid = shape.clip_rect.center().y;
            matches!(&shape.shape, Shape::Mesh(mesh) if mesh.vertices.iter().any(|v|
                v.color == ink && (v.pos.x - center).abs() <= 1.0 && v.pos.y < mid - 8.))
        })
    };
    peak(1.) && !peak(5.) && peak(9.)
}

fn wait_for_peaks(
    app: &mut Desktop,
    ctx: &Context,
    time: f64,
    check: impl Fn(&egui::FullOutput) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let workspace = app.workspace.as_mut().unwrap();
        if workspace.assets.poll() {
            workspace.refresh();
        }
        let output = frame(app, ctx, time, vec![]);
        if check(&output) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "two transients still merge at {time}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn f0904_zoomed_lanes_resolve_different_windows_of_one_wav_and_follow_scroll() {
    let ctx = Context::default();
    let mut frames = vec![[0.; 2]; 1_572_864];
    for base in [768000, 960000, 768300, 959700] {
        frames[base + 1] = [1., -1.];
        frames[base + 9] = [0.9, -0.9];
    }
    let (_temp, mut app) = project_with_audio(&ctx, frames, |m| {
        m["tracks"] = json!([
            {"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":1,"sourceOffsetFrames":756000,"lengthFrames":24000}]},
            {"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":1,"sourceOffsetFrames":936000,"lengthFrames":48000,
                "warpEnabled":1,"warpMode":5,"warpBeats":4,"warpPlayStart":1,"warpPlayEnd":3,"reversed":true,
                "warpMarkers":[{"src":936000,"beat":0},{"src":960000,"beat":2},{"src":984000,"beat":4}]}]}
        ]);
    });
    let w = app.workspace.as_mut().unwrap();
    let ink = |row: usize| track_color(w.song.tracks[row].color).gamma_multiply(140. / 255.);
    let (forward, reverse) = (ink(0), ink(1));
    w.arrangement.pixels_per_beat = 96000.;
    let x = 8. + HEADER + 360.;
    for shift in [0., 300., 0.] {
        app.workspace.as_mut().unwrap().arrangement.first_beat =
            2. + shift / 12000. - 360. / 96000.;
        wait_for_peaks(&mut app, &ctx, 1., |o| {
            has_separate_peaks(o, forward, x, 8.) && has_separate_peaks(o, reverse, x, -8.)
        });
    }
    assert!(!session(&app).can_undo());
}

#[test]
fn f0904_reverse_trim_reveals_the_original_samples_in_preview_and_after_undo_redo() {
    let ctx = Context::default();
    let mut frames = vec![[0.; 2]; 196_608];
    frames[95998] = [1., -1.];
    frames[95990] = [0.9, -0.9];
    let (temp, mut app) = project_with_audio(&ctx, frames, |m| {
        m["tracks"] = json!([{"type":0,"audioClips":[{"sample":"samples/input.wav","startBeat":1,
            "sourceOffsetFrames":96000,"lengthFrames":24000,"reversed":true}]}]);
    });
    let workspace = app.workspace.as_mut().unwrap();
    load_trim_waveform(workspace);
    let ink = track_color(workspace.song.tracks[0].color).gamma_multiply(140. / 255.);
    workspace.arrangement.pixels_per_beat = 96000.;
    workspace.arrangement.first_beat = 3. - 320. / 96000.;
    workspace.arrangement.grid_settings.snap = false;
    let before = session(&app).document().manifest().clone();
    let x = 8. + HEADER + 320.;
    let edge = pos2(x - 1., 8. + OVERVIEW + sections::HEIGHT + RULER + ROW / 2.);
    let end = edge + vec2(160., 0.);
    press(&mut app, &ctx, 0., edge);
    frame(&mut app, &ctx, 0.1, vec![Event::PointerMoved(end)]);
    wait_for_peaks(&mut app, &ctx, 0.15, |o| {
        // The clip itself shows them (ArrangementView.LaneControl.cs 2359-2416).
        has_separate_peaks(o, ink, x, 8.)
    });
    assert_eq!(session(&app).document().manifest(), &before);
    frame(&mut app, &ctx, 0.2, vec![pointer(end, false)]);
    let after = session(&app).document().manifest().clone();
    let clip = &after["tracks"][0]["audioClips"][0];
    assert_eq!(clip["lengthFrames"], 24020);
    assert_eq!(clip["sourceOffsetFrames"], 95980.);
    wait_for_peaks(&mut app, &ctx, 0.25, |o| has_separate_peaks(o, ink, x, 8.));
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!has_separate_peaks(
        &frame(&mut app, &ctx, 0.3, vec![]),
        ink,
        x,
        8.
    ));
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
    wait_for_peaks(&mut app, &ctx, 0.4, |o| has_separate_peaks(o, ink, x, 8.));
    let path = temp.path().join("Trim.nota");
    ndms_storage::save_as(session(&app).document(), &path).unwrap();
    let restored = ProjectDocument::open(&path).unwrap();
    let saved = &restored.manifest()["tracks"][0]["audioClips"][0];
    assert_eq!(saved["sourceOffsetFrames"], 95980.);
    assert_eq!(saved["lengthFrames"], 24020);
    assert_eq!(saved["reversed"], true);

    // Rebuild the overview and detail from the saved asset with disk streaming.
    let mut reopened = Workspace::new(restored, &ctx, true);
    reopened.arrangement.show_time = false;
    reopened.arrangement.pixels_per_beat = 96000.;
    reopened.arrangement.first_beat = 3. - 320. / 96000.;
    app.workspace = Some(reopened);
    wait_for_peaks(&mut app, &ctx, 0.5, |o| has_separate_peaks(o, ink, x, 8.));
    assert!(!session(&app).can_undo());
}

#[test]
fn audio_edge_drag_trims_warp_and_loop_without_moving_the_source_or_its_markers() {
    for (reversed, looped, left, delta) in [
        (false, false, true, 0.25_f64),
        (true, false, true, 0.25),
        (false, false, false, -0.25),
        (true, false, false, -0.25),
        (false, false, false, 0.75),
        (true, false, true, -0.75),
        (true, true, true, 0.25),
        (false, true, false, 0.75),
    ] {
        let ctx = Context::default();
        let (temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let track = &mut manifest["tracks"][0];
            track["midiClips"] = json!([{"startBeat":5., "lengthBeats":1.,"notes":[]}]);
            let clips = track["audioClips"].as_array_mut().unwrap();
            clips.truncate(1);
            let clip = &mut clips[0];
            clip["warpMode"] = json!(5);
            clip["reversed"] = json!(reversed);
            clip["warpMarkers"][2]["extra"] = json!(42);
            clip["adsr"] = json!({"attack":0.01,"release":0.01});
            clip["volumeEnvelope"] = json!([{"beat":0.0,"value":0.875},{"beat":0.75,"value":0.5}]);
            clip["panEnvelope"] = json!([{"beat":0.0,"value":-0.25}]);
            if looped {
                clip["loop"] = json!({"begin":0.0,"end":0.5,"offset":0.125,"duration":1.0});
                clip["loopTiming"] = json!({"offset":0.5,"duration":3.0});
            }
        });
        let workspace = app.workspace.as_mut().unwrap();
        workspace.arrangement.pixels_per_beat = 128.;
        workspace.arrangement.grid_settings.snap = false;
        load_trim_waveform(workspace);
        let before = session(&app).document().manifest().clone();
        let start = pos2(
            8. + HEADER + if left { 128. + 1. } else { 256. - 1. },
            8. + OVERVIEW + sections::HEIGHT + RULER + ROW / 2.,
        );
        let end = start + vec2((delta * 128.) as f32, 0.);
        for time in [0., 1.] {
            // Rest on the edge first, so the clip's name tip does not open under the press.
            frame(&mut app, &ctx, time, vec![Event::PointerMoved(start)]);
            press(&mut app, &ctx, time, start);
            frame(&mut app, &ctx, time + 0.25, vec![Event::PointerMoved(end)]);
            assert_eq!(session(&app).document().manifest(), &before);
            if time == 0. {
                frame(
                    &mut app,
                    &ctx,
                    0.5,
                    vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                );
            }
            frame(&mut app, &ctx, time + 0.75, vec![pointer(end, false)]);
            if time == 0. {
                assert_eq!(session(&app).document().manifest(), &before);
                assert!(!session(&app).can_undo());
            }
        }
        let mut expected = before.clone();
        let clip = &mut expected["tracks"][0]["audioClips"][0];
        let actual_delta = if looped {
            delta
        } else {
            delta.clamp(-0.5, 0.5)
        };
        if left {
            clip["startBeat"] = json!(1.0 + actual_delta);
        }
        if looped {
            if left {
                clip["loop"]["offset"] = json!(0.125 + delta);
                clip["loopTiming"]["offset"] = json!(0.5 + delta);
            }
            clip["loop"]["duration"] = json!(if left { 1.0 - delta } else { 1.0 + delta });
        } else if left != reversed {
            clip["warpPlayStart"] = json!(0.5 + if left { actual_delta } else { -actual_delta });
        } else {
            clip["warpPlayEnd"] = json!(1.5 + if left { -actual_delta } else { actual_delta });
        }
        assert_eq!(
            session(&app).document().manifest(),
            &expected,
            "{reversed} {looped} {left} {delta}"
        );
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &expected);
        let saved = temp.path().join("edited.nota");
        ndms_storage::save_as(session(&app).document(), &saved).unwrap();
        let opened = ProjectDocument::open(&saved).unwrap();
        let sample = &opened.manifest()["tracks"][0]["audioClips"][0]["sample"];
        assert_eq!(
            fs::read(opened.resolve_sample(sample.as_str().unwrap()).unwrap()).unwrap(),
            fs::read(temp.path().join("Samples.nota/samples/input.wav")).unwrap()
        );
        expected["tracks"][0]["audioClips"][0]["sample"] = sample.clone();
        assert_eq!(opened.manifest()["tracks"], expected["tracks"]);
    }
}

#[test]
fn warp_edge_passes_a_split_boundary_and_only_clears_an_exhausted_plain_loop() {
    for (fields, delta, remains_looped) in [
        (
            json!({"warpSourceWindow":{"playStart":0.25,"playEnd":1.75,"startBeat":0.75}}),
            0.75,
            false,
        ),
        (
            json!({"loop":{"begin":0., "end":0.5, "offset":1., "duration":1.}}),
            -0.5,
            false,
        ),
        (
            json!({"loop":{"begin":0., "end":0.5, "offset":0.125, "duration":1.}}),
            -0.5,
            true,
        ),
        (
            json!({"loop":{"begin":0., "end":0.5, "offset":0., "duration":1., "extra":true}}),
            -0.5,
            true,
        ),
        (
            json!({"loop":{"begin":0., "end":0.5, "offset":0., "duration":1.},"loopTiming":{"offset":0., "duration":2.}}),
            -0.5,
            true,
        ),
    ] {
        let ctx = Context::default();
        let (_temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clips = manifest["tracks"][0]["audioClips"].as_array_mut().unwrap();
            clips.truncate(1);
            clips[0]["warpMode"] = json!(5);
            clips[0]
                .as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
        });
        let workspace = app.workspace.as_mut().unwrap();
        workspace.arrangement.pixels_per_beat = 128.;
        workspace.arrangement.grid_settings.snap = false;
        load_trim_waveform(workspace);
        let before = session(&app).document().manifest().clone();
        let start = pos2(
            8. + HEADER + 255.,
            8. + OVERVIEW + sections::HEIGHT + RULER + ROW / 2.,
        );
        let end = start + vec2(128. * delta, 0.);
        press(&mut app, &ctx, 0., start);
        frame(&mut app, &ctx, 0.25, vec![Event::PointerMoved(end)]);
        frame(&mut app, &ctx, 0.5, vec![pointer(end, false)]);
        let mut expected = before.clone();
        let clip = &mut expected["tracks"][0]["audioClips"][0];
        if remains_looped {
            clip["loop"]["duration"] = json!(0.5);
        } else if delta < 0. {
            clip.as_object_mut().unwrap().remove("loop");
            clip["warpPlayEnd"] = json!(1.);
        } else {
            // resizeAudioClip (ClipArrangementOps.cpp:642-652) stops at warpBeats, not at the cut.
            clip.as_object_mut().unwrap().remove("warpSourceWindow");
            clip["warpPlayEnd"] = json!(2.);
        }
        assert_eq!(session(&app).document().manifest(), &expected);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).document().manifest(), &expected);
    }
}

#[test]
fn f2129_narrow_unfaded_mid_edge_still_trims_instead_of_writing_a_release() {
    for height in [ROW, 49.0, 54.0, 30.0, 47.0, 128.0] {
        let ctx = Context::default();
        let (_temp, mut app) = project_with(&ctx, |manifest| {
            let clips = manifest["tracks"][0]["audioClips"].as_array_mut().unwrap();
            clips.truncate(1);
            clips[0]["lengthFrames"] = json!(6000);
            clips[0]["reversed"] = json!(false);
        });
        let track = session(&app).track_id(0).unwrap();
        let arrangement = &mut app.workspace.as_mut().unwrap().arrangement;
        arrangement.sizing.set_heights(&[track], height);
        arrangement.pixels_per_beat = 28.;
        arrangement.grid_settings.snap = false;
        load_trim_waveform(app.workspace.as_mut().unwrap());
        let before = session(&app).document().manifest().clone();
        frame(&mut app, &ctx, 0., vec![]);
        let start = pos2(
            8. + HEADER + 1.5 * 28. - 1.,
            8. + OVERVIEW + sections::HEIGHT + RULER + height / 2.,
        );
        let end = start - vec2(8., 0.);
        frame(
            &mut app,
            &ctx,
            0.25,
            vec![Event::PointerMoved(start), pointer(start, true)],
        );
        frame(&mut app, &ctx, 0.5, vec![Event::PointerMoved(end)]);
        frame(&mut app, &ctx, 0.75, vec![pointer(end, false)]);
        let clip = &session(&app).document().manifest()["tracks"][0]["audioClips"][0];
        assert!(clip["adsr"].is_null(), "{height}: {clip}");
        assert!(
            clip["lengthFrames"].as_u64().unwrap() < 6000,
            "{height}: {clip}"
        );
        assert_eq!(clip["sourceOffsetFrames"], 6000);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
    }
}

#[test]
fn f2129_split_fade_corners_preview_cancel_and_commit_one_undo_per_drag() {
    for (zoom, full_length) in [(28.0, false), (28.0, true), (112.0, false)] {
        let ctx = Context::default();
        let (_temp, mut app) = project_with(&ctx, |manifest| {
            manifest["tracks"][0]["audioClips"]
                .as_array_mut()
                .unwrap()
                .truncate(1);
        });
        let workspace = app.workspace.as_mut().unwrap();
        workspace.arrangement.pixels_per_beat = zoom;
        load_trim_waveform(workspace);
        let s = session(&app);
        let clip = s
            .clip_id(s.track_id(0).unwrap(), ndms_session::ClipKind::Audio, 0)
            .unwrap();
        app.dispatch(
            Action::PanelCommands(
                s.stamp(),
                vec![Command::SplitAudioClipAtBeat {
                    clip,
                    beat: 1.5,
                    fade_at_cut: true,
                }],
            ),
            &ctx,
        );
        let before = session(&app).document().manifest().clone();
        let cut_x = 8. + HEADER + 1.5 * zoom as f32;
        let content_y = 8. + OVERVIEW + sections::HEIGHT + RULER + 33.;
        let mut time = 0.0;
        let mut draw = |app: &mut Desktop, events| {
            time += 0.25;
            frame(app, &ctx, time, events)
        };
        draw(&mut app, vec![]);
        for (index, stage, direction) in [(0, "release", -1.0), (1, "attack", 1.0)] {
            let stamp = session(&app).stamp();
            let original_clip = &before["tracks"][0]["audioClips"][index];
            assert_eq!(original_clip["adsr"][stage], 0.008);
            let hover = pos2(cut_x + direction * 4., content_y);
            let corner = |output: &egui::FullOutput, hot: bool| {
                output
                    .shapes
                    .iter()
                    .filter_map(|painted| {
                        let egui::Shape::Rect(square) = &painted.shape else {
                            return None;
                        };
                        let point = square.rect.center();
                        ((square.rect.size() - vec2(7., 7.)).length_sq() < 1e-4
                            && (point.x - cut_x) * direction > 0.
                            && painted.clip_rect.contains(point)
                            && (!hot || square.fill == themed(AMBER)))
                        .then_some(point)
                    })
                    .min_by(|a, b| (a.x - cut_x).abs().total_cmp(&(b.x - cut_x).abs()))
                    .unwrap_or_else(|| panic!("missing {stage} square at scale {zoom}"))
            };
            let grab = corner(&draw(&mut app, vec![Event::PointerMoved(hover)]), false);
            let longer = grab + vec2(direction * 8., 0.);
            let mut regrab = longer;
            for cancel in [true, false] {
                draw(
                    &mut app,
                    vec![Event::PointerMoved(grab), pointer(grab, true)],
                );
                let draft = draw(&mut app, vec![Event::PointerMoved(longer)]);
                let preview = corner(&draft, true);
                assert!(
                    (preview.x - longer.x).abs() < 0.01,
                    "{stage}, zoom {zoom}, cap {full_length}, cancel {cancel}: {grab:?} -> {longer:?}, painted {preview:?}"
                );
                assert_eq!(session(&app).stamp(), stamp);
                assert_eq!(session(&app).document().manifest(), &before);
                if cancel {
                    draw(
                        &mut app,
                        vec![Event::Key {
                            key: Key::Escape,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: Modifiers::NONE,
                        }],
                    );
                }
                let release = if !cancel && full_length {
                    let far = grab + vec2(direction * zoom as f32, 0.);
                    regrab = corner(&draw(&mut app, vec![Event::PointerMoved(far)]), true);
                    far
                } else {
                    longer
                };
                draw(&mut app, vec![pointer(release, false)]);
                if cancel {
                    assert_eq!(session(&app).stamp(), stamp);
                    assert_eq!(session(&app).document().manifest(), &before);
                }
            }
            let s = session(&app);
            let extended = s.document().manifest().clone();
            let clip = &extended["tracks"][0]["audioClips"][index];
            let duration = clip["adsr"][stage].as_f64().unwrap();
            if full_length {
                assert_eq!(duration, 0.5);
            } else {
                assert!((0.008..0.5).contains(&duration));
            }
            let mut expected = before.clone();
            expected["tracks"][0]["audioClips"][index]["adsr"][stage] = clip["adsr"][stage].clone();
            assert_eq!(extended, expected);
            assert_eq!(s.stamp().revision, stamp.revision + 1);

            let short = grab - vec2(direction * 10., 0.);
            draw(
                &mut app,
                vec![Event::PointerMoved(regrab), pointer(regrab, true)],
            );
            draw(&mut app, vec![Event::PointerMoved(short)]);
            draw(&mut app, vec![pointer(short, false)]);
            let s = session(&app);
            assert_eq!(s.stamp().revision, stamp.revision + 2);
            let mut cleared = before.clone();
            cleared["tracks"][0]["audioClips"][index]
                .as_object_mut()
                .unwrap()
                .remove("adsr");
            assert_eq!(s.document().manifest(), &cleared);
            let trim = pos2(cut_x + direction * 2., grab.y - 14.);
            assert_eq!(
                draw(&mut app, vec![Event::PointerMoved(trim)])
                    .platform_output
                    .cursor_icon,
                egui::CursorIcon::ResizeHorizontal
            );
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(session(&app).document().manifest(), &extended);
            app.dispatch(Action::Undo, &ctx);
            assert_eq!(session(&app).document().manifest(), &before);
        }
    }
}

#[test]
fn f1136_sampler_preserves_the_split_forward_warp_window() {
    let ctx = Context::default();
    let (_temp, mut app) = project_with(&ctx, warp_arrangement_clip);
    let s = session(&app);
    let clip = s
        .clip_id(s.track_id(0).unwrap(), ndms_session::ClipKind::Audio, 0)
        .unwrap();
    app.dispatch(
        Action::PanelCommands(
            s.stamp(),
            vec![ndms_session::Command::SplitAudioClipAtBeat {
                clip,
                beat: 1.25,
                fade_at_cut: false,
            }],
        ),
        &ctx,
    );
    let before = session(&app).document().manifest().clone();
    let right = before["tracks"][0]["audioClips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|clip| clip["startBeat"] == 1.25)
        .unwrap();
    assert!(!right["warpSourceWindow"].is_null());
    drop_on_instrument(&mut app, &ctx);

    let s = session(&app);
    let track = s.track_id(1).unwrap();
    let (program, _) = s.sampler_editor_program(track).unwrap();
    assert_eq!(program.playback, SamplerPlayback::Sync);
    assert_eq!(program.warp_mode, 1);
    assert_eq!(
        program.warp_markers(),
        &[[0., 0.], [600., 0.25], [3600., 0.75]]
    );
    let document = s.document();
    let raw = Audio::read(&document.resolve_sample("samples/input.wav").unwrap()).unwrap();
    assert_eq!(assigned_sampler_audio(s).frames, raw.frames[11_400..15_000]);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
}

#[test]
fn f1136_sampler_keeps_a_consolidated_tempo_ramp_editable() {
    let ctx = Context::default();
    let (_temp, mut app) = project_with(&ctx, |manifest| {
        warp_arrangement_clip(manifest);
        manifest["master"]["automation"] = json!([{"target": 6, "points": [
            {"beat": 0., "value": 120.}, {"beat": 4., "value": 180.}
        ]}]);
    });
    let s = session(&app);
    app.dispatch(
        Action::PanelCommands(
            s.stamp(),
            vec![ndms_session::Command::ConsolidateClips {
                tracks: vec![s.track_id(0).unwrap()],
                start_beat: 0.,
                end_beat: 4.,
                sample_rate: 24_000,
            }],
        ),
        &ctx,
    );
    let before = session(&app).document().manifest().clone();
    let clip = &before["tracks"][0]["audioClips"][0];
    assert!(clip["warpMarkers"].as_array().unwrap().len() > 64);
    let original = Audio::read(
        &session(&app)
            .document()
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    drop_on_instrument(&mut app, &ctx);
    let s = session(&app);
    let track = s.track_id(1).unwrap();
    let (program, _) = s.sampler_editor_program(track).unwrap();
    assert_eq!(program.playback, SamplerPlayback::Sync);
    let markers = program.warp_markers();
    assert!((3..=64).contains(&markers.len()));
    assert_eq!(markers[0], [0., 0.]);
    assert_eq!(
        markers[markers.len() - 1],
        [original.frames.len() as f64, 4.]
    );
    assert_eq!(assigned_sampler_audio(s).frames, original.frames);
    for [a, b] in markers.array_windows() {
        for i in 0..=16 {
            let t = f64::from(i) / 16.;
            let beat = a[1] + (b[1] - a[1]) * t;
            let frame = a[0] + (b[0] - a[0]) * t;
            let expected = 96_000. * (beat / 8.).ln_1p();
            assert!((frame - expected).abs() < 3., "tempo drift at beat {beat}");
        }
    }
}

#[test]
fn f1136_sampler_keeps_extreme_forward_warp_editable() {
    let cases = [
        (0, 2, 20_000., 0.04),
        (1, 3, 20_000., 0.04),
        (2, 4, 20_000., 0.04),
        (3, 0, 20_000., 0.04),
        (4, 1, 20_000., 0.04),
        (4, 1, 200., 0.5),
    ];
    let pcm: Vec<_> = (0..24_000)
        .map(|frame| {
            let phase = std::f32::consts::TAU * frame as f32 / 24_000.;
            [0.5 * (220. * phase).sin(), 0.5 * (330. * phase).sin()]
        })
        .collect();
    for (clip_mode, sampler_mode, frame, beat) in cases {
        let ctx = Context::default();
        let (temp, mut app) = project_with_audio(&ctx, pcm.clone(), |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["warpMode"] = json!(clip_mode);
            clip["sourceOffsetFrames"] = json!(0);
            clip["lengthFrames"] = json!(24_000);
            clip["warpPlayStart"] = json!(0.);
            clip["warpPlayEnd"] = json!(1.);
            clip["warpMarkers"] = json!([
                {"src": 0, "beat": 0.}, {"src": 0.25, "beat": 0.01},
                {"src": frame, "beat": beat}, {"src": frame + 0.25, "beat": beat + 0.01},
                {"src": 23_999.75, "beat": 0.99}, {"src": 24_000, "beat": 1.}
            ]);
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        let s = session(&app);
        assert_eq!(s.stamp().revision, 1);
        let document = s.document();
        let raw = Audio::read(&document.resolve_sample("samples/input.wav").unwrap()).unwrap();
        assert_eq!(assigned_sampler_audio(s).frames, raw.frames);
        assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);

        let saved = temp.path().join("Warp.nota");
        ndms_storage::save_as(document, &saved).unwrap();
        let mut reopened = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
        let track = reopened.track_id(1).unwrap();
        let (program, _) = reopened.sampler_editor_program(track).unwrap();
        assert_eq!(
            program.playback,
            SamplerPlayback::Sync,
            "clip mode {clip_mode}"
        );
        assert_eq!(program.warp_mode, sampler_mode);
        assert_eq!(
            program.warp_markers(),
            &[[0., 0.], [frame, beat], [24_000., 1.]]
        );
        assert_eq!(program.source_bpm, 60.);

        let output = render_sampler_drop(reopened.document(), 90);
        assert!(output.iter().flatten().all(|sample| sample.is_finite()));
        // After a speed-limited segment, Sampler.cpp follows the remaining
        // markers in beat time and completes any leftover PCM at source BPM.
        let end = if frame == 20_000. { 50_134 } else { 31_597 };
        let peak = output[..end]
            .iter()
            .flatten()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max);
        assert!(
            peak > 0.01,
            "peak {peak} for clip mode {clip_mode}, marker {frame}/{beat}"
        );
        assert!(
            output[end + 100..]
                .iter()
                .flatten()
                .all(|sample| sample.abs() < 0.001)
        );

        let device = reopened
            .device_id(track, DeviceKind::Instrument, 0)
            .unwrap();
        let mut edited = program.clone();
        let markers = vec![[0., 0.], [frame + 100., beat + 0.05], [24_000., 1.]];
        edited.set_warp_markers(markers.clone());
        reopened
            .apply(
                reopened.stamp(),
                &[ndms_session::Command::SetSamplerProgram {
                    device,
                    program: edited,
                }],
            )
            .unwrap();
        let edit_copy = temp.path().join("Edited.nota");
        ndms_storage::save_as(reopened.document(), &edit_copy).unwrap();
        let edit_copy = ProjectSession::new(ProjectDocument::open(&edit_copy).unwrap());
        assert_eq!(
            edit_copy
                .sampler_editor_program(edit_copy.track_id(1).unwrap())
                .unwrap()
                .0
                .warp_markers(),
            markers
        );
        reopened.undo(reopened.stamp()).unwrap();
        assert_eq!(reopened.sampler_editor_program(track).unwrap().0, program);

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f1136_sampler_plays_a_transposed_warp_at_its_source_pitch_and_length() {
    let pcm: Vec<_> = (0..24_000)
        .map(|frame| {
            let tone = 0.5 * (std::f32::consts::TAU * 220. * frame as f32 / 24_000.).sin();
            [tone, tone]
        })
        .collect();
    // The sample and its program leave the clip's transposition behind (ClipAudioExport.cs:38-72).
    let mut untransposed: Vec<Vec<[f32; 2]>> = Vec::new();
    for pitch in [0, 12, -12] {
        let ctx = Context::default();
        let (temp, mut app) = project_with_audio(&ctx, pcm.clone(), |manifest| {
            warp_arrangement_clip(manifest);
            manifest["tracks"][0]["audioClips"][0]["pitchSemitones"] = json!(pitch);
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        let s = session(&app);
        assert_eq!(s.stamp().revision, 1);
        assert_eq!(s.document().manifest()["tracks"][0], before["tracks"][0]);
        assert!(assigned_sampler_audio(s).frames == pcm[9_000..15_000]);

        let path = temp.path().join("Transposed.nota");
        ndms_storage::save_as(s.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let (program, _) = reopened
            .sampler_editor_program(reopened.track_id(1).unwrap())
            .unwrap();
        assert_eq!(program.playback, SamplerPlayback::Sync);
        assert_eq!(
            program.warp_markers(),
            &[[0., 0.], [1_500., 0.125], [3_000., 0.75], [6_000., 1.25]]
        );
        assert_eq!(
            reopened.document().manifest()["tracks"][1]["instrument"]["sampler"]["rootNote"],
            60
        );
        for (index, bpm) in [90, 180].into_iter().enumerate() {
            let output = render_sampler_drop(reopened.document(), bpm);
            if pitch == 0 {
                untransposed.push(output.clone());
            }
            assert!(output == untransposed[index], "{pitch} st, {bpm} BPM");
            let end = (1.25 * 48_000. * 60. / f64::from(bpm)) as usize;
            let magnitude = |window: &[[f32; 2]], hz: f64| {
                let [real, imaginary] =
                    window
                        .iter()
                        .enumerate()
                        .fold([0., 0.], |[real, imaginary], (i, frame)| {
                            let (sin, cos) =
                                (std::f64::consts::TAU * hz * i as f64 / 48_000.).sin_cos();
                            let sample = f64::from(frame[0]);
                            [real + sample * cos, imaginary + sample * sin]
                        });
                real.hypot(imaginary)
            };
            let peak = |window: &[[f32; 2]]| {
                (80..=470)
                    .step_by(5)
                    .map(f64::from)
                    .map(|hz| (hz, magnitude(window, hz)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .unwrap()
                    .0
            };
            // A fifth of the note resolves 12 Hz at 180 BPM.
            for (window, near) in [(end / 5..end * 2 / 5, 12.), (end / 5..end * 4 / 5, 10.)] {
                let hz = peak(&output[window]);
                assert!((hz - 220.).abs() < near, "{pitch} st, {bpm} BPM: {hz} Hz");
            }
            assert!(
                output[end - 1_500..end - 500]
                    .iter()
                    .any(|f| f[0].abs() > 0.01)
            );
            assert!(
                output[end + 100..]
                    .iter()
                    .flatten()
                    .all(|v| v.abs() < 0.001)
            );
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
    }
}

#[test]
fn f1136_sampler_preserves_loop_phase_repeats_and_partial_tail() {
    let ctx = Context::default();
    let pcm = (0..24_000)
        .map(|frame| {
            let tone = 0.5 * (std::f32::consts::TAU * 220. * frame as f32 / 24_000.).sin();
            if frame < 12_000 {
                [tone, 0.]
            } else {
                [0., tone]
            }
        })
        .collect();
    let (temp, mut app) = project_with_audio(&ctx, pcm, |manifest| {
        warp_arrangement_clip(manifest);
        manifest["tracks"][0]["audioClips"][0]["warpMode"] = json!(0);
        manifest["tracks"][0]["audioClips"][0]["loop"] =
            json!({"begin": 0.125, "end": 0.875, "offset": -0.5, "duration": 1.4375});
    });
    let before = session(&app).document().manifest().clone();
    let source = session(&app)
        .document()
        .resolve_sample("samples/input.wav")
        .unwrap();
    let source = Audio::read(&source).unwrap();
    drop_on_instrument(&mut app, &ctx);
    let s = session(&app);
    assert_eq!(s.stamp().revision, 1);
    assert_eq!(s.document().manifest()["tracks"][0], before["tracks"][0]);
    let expected: Vec<_> = source.frames[11_700..14_250]
        .iter()
        .chain(&source.frames[11_100..14_250])
        .chain(&source.frames[11_100..11_550])
        .copied()
        .collect();
    assert!(assigned_sampler_audio(s).frames == expected);

    let path = temp.path().join("Loop.nota");
    ndms_storage::save_as(s.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let (program, _) = reopened
        .sampler_editor_program(reopened.track_id(1).unwrap())
        .unwrap();
    assert_eq!(program.playback, SamplerPlayback::Sync);
    assert_eq!(
        program.warp_markers(),
        &[
            [0., 0.],
            [300., 0.125],
            [2_550., 0.5],
            [3_450., 0.875],
            [5_700., 1.25],
            [6_150., 1.4375],
        ]
    );
    assert!(assigned_sampler_audio(&reopened).frames == expected);
    let check_render = |output: &[[f32; 2]], clock: &ndms_transport::TempoMap| {
        let frame_at = |beat| (clock.seconds_at(beat) * 48_000.) as usize;
        for (start, end, channel) in [
            (0.035, 0.075, 0),
            (0.34, 0.42, 1),
            (0.62, 0.74, 0),
            (1.0, 1.13, 1),
            (1.32, 1.39, 0),
        ] {
            let window = &output[frame_at(start)..frame_at(end)];
            let energy = |channel: usize| window.iter().map(|f| f[channel].abs()).sum::<f32>();
            assert!(
                energy(channel) > 10. && energy(channel) > 2. * energy(1 - channel),
                "{} BPM at beat {start}: left {} right {}",
                clock.bpm_at(start),
                energy(0),
                energy(1)
            );
        }
        assert!(
            output[frame_at(1.4375) + 100..]
                .iter()
                .flatten()
                .all(|v| v.abs() < 0.001)
        );
    };
    for bpm in [120, 180] {
        check_render(
            &render_sampler_drop(reopened.document(), bpm),
            &ndms_transport::TempoMap::constant(f64::from(bpm)).unwrap(),
        );
    }
    let mut ramp = reopened.document().manifest().clone();
    ramp["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0., "value": 120.}, {"beat": 1.5, "value": 180.}
    ]}]);
    let clock = ndms_transport::TempoMap::from_manifest(&ramp).unwrap();
    let ramp = reopened.document().with_manifest(ramp).unwrap();
    check_render(&render_sampler_drop(&ramp, 120), &clock);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    assert!(!session(&app).can_undo());
}

#[test]
fn f1136_sampler_keeps_loop_silence_and_extreme_ratios_editable() {
    for outside_warp in [true, false] {
        let ctx = Context::default();
        let (temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            if outside_warp {
                clip["loop"] = json!({"begin": 0.75, "end": 1.25, "duration": 0.5});
            } else {
                clip["loop"] = json!({"begin": 0., "end": 0.5, "duration": 0.5});
                clip["warpMarkers"] = json!([
                    {"src": 6_000, "beat": 0.}, {"src": 10_000, "beat": 0.5},
                    {"src": 10_200, "beat": 1.}, {"src": 15_000, "beat": 1.5},
                    {"src": 18_000, "beat": 2.}
                ]);
            }
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        let s = session(&app);
        assert_eq!(s.document().manifest()["tracks"][0], before["tracks"][0]);
        let path = temp.path().join("Loop.nota");
        ndms_storage::save_as(s.document(), &path).unwrap();
        let saved = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let (program, _) = saved
            .sampler_editor_program(saved.track_id(1).unwrap())
            .unwrap();
        assert_eq!(program.playback, SamplerPlayback::Sync);
        assert_eq!(program.warp_mode, 1);
        let audio = assigned_sampler_audio(&saved);
        if outside_warp {
            assert_eq!(
                program.warp_markers(),
                &[[0., 0.], [1500., 0.25], [4500., 0.5]]
            );
            assert_eq!(audio.frames.len(), 4500);
            assert!(audio.frames[..1500].iter().all(|f| *f == [-0.25, 0.375]));
            assert!(audio.frames[1500..].iter().all(|f| *f == [0.; 2]));
        } else {
            assert_eq!(program.warp_markers(), &[[0., 0.], [200., 0.5]]);
            assert_eq!(audio.frames, vec![[0.5, -0.125]; 200]);
        }
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(assigned_sampler_audio(session(&app)).frames, audio.frames);
    }
}

#[test]
fn f1136_sampler_imports_the_proportionally_trimmed_reverse_warp_as_raw_pcm() {
    let pcm: Vec<_> = (0..24_000)
        .map(|frame| {
            let tone = 0.5 * (std::f32::consts::TAU * 220. * frame as f32 / 24_000.).sin();
            if frame < 12_000 {
                [tone, 0.]
            } else {
                [0., tone]
            }
        })
        .collect();
    for (saved_total, markers, play_end, last_frame) in [
        (json!(4.), true, 1.375, 14_250),
        (Value::Null, true, 1.375, 14_250),
        (json!(2.), true, 0., 18_000),
        (json!(2.), false, 1.5, 15_000),
    ] {
        let ctx = Context::default();
        let (temp, mut app) = project_with_audio(&ctx, pcm.clone(), |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            if saved_total.is_null() {
                clip.as_object_mut().unwrap().remove("warpBeats");
            } else {
                clip["warpBeats"] = saved_total;
            }
            if !markers {
                clip.as_object_mut().unwrap().remove("warpMarkers");
            }
            clip["reversed"] = json!(true);
            clip["warpPlayEnd"] = json!(play_end);
            clip["pitchSemitones"] = json!(12);
            clip["loop"] = json!({"begin": 0.125, "end": 0.75, "offset": 0.25, "duration": 1.5});
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        let s = session(&app);
        assert_eq!(s.stamp().revision, 1);
        assert_eq!(s.document().manifest()["tracks"][0], before["tracks"][0]);

        let path = temp.path().join("Reverse.nota");
        ndms_storage::save_as(s.document(), &path).unwrap();
        let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let track = reopened.track_id(1).unwrap();
        let (program, _) = reopened.sampler_editor_program(track).unwrap();
        assert_eq!(program.playback, SamplerPlayback::Repitch);
        assert!(program.warp_markers().is_empty());
        assert_eq!(
            reopened.document().manifest()["tracks"][1]["instrument"]["sampler"]["rootNote"],
            60
        );
        let audio = assigned_sampler_audio(&reopened);
        let expected: Vec<_> = pcm[9_000..last_frame].iter().rev().copied().collect();
        assert_eq!(audio.sample_rate, 24_000);
        assert_eq!(audio.frames.len(), expected.len());
        assert!(audio.frames == expected);

        for bpm in [90, 180] {
            let output = render_sampler_drop(reopened.document(), bpm);
            let end = expected.len() * 2;
            for (start, channel) in [(1_000, 1), (end - 2_000, 0)] {
                let window = &output[start..start + 500];
                assert!(window.iter().any(|frame| frame[channel].abs() > 0.01));
                assert!(window.iter().all(|frame| frame[1 - channel].abs() < 0.001));
            }
            assert!(
                output[end + 100..]
                    .iter()
                    .flatten()
                    .all(|v| v.abs() < 0.001)
            );
        }

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        assert!(!session(&app).can_undo());
    }
}

#[test]
fn f1136_sampler_crops_before_interpolating_native_warp_markers_and_bpm() {
    for (mode, sampler_mode) in [(0, 2), (1, 3), (2, 4), (3, 0), (4, 1)] {
        let ctx = Context::default();
        let (temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["warpMode"] = json!(mode);
            clip["warpPlayEnd"] = json!(1.375);
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        let path = temp.path().join("Sync.nota");
        ndms_storage::save_as(session(&app).document(), &path).unwrap();
        let saved = ProjectSession::new(ProjectDocument::open(&path).unwrap());
        let (program, _) = saved
            .sampler_editor_program(saved.track_id(1).unwrap())
            .unwrap();
        let source = Audio::read(
            &saved
                .document()
                .resolve_sample("samples/input.wav")
                .unwrap(),
        )
        .unwrap();
        let sample = assigned_sampler_audio(&saved);
        assert_eq!(sample.frames.len(), 5_250);
        assert!(sample.frames == source.frames[9_000..14_250]);
        assert_eq!(program.playback, SamplerPlayback::Sync);
        assert_eq!(program.warp_mode, sampler_mode);
        assert_eq!(
            program.warp_markers(),
            &[[0., 0.], [1_500., 0.125], [3_000., 0.75], [5_250., 1.125]]
        );
        assert!((program.source_bpm - 308.571_428_571_428_56).abs() < 1e-9);
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
    }
}

#[test]
fn f1136_sampler_does_not_copy_untrimmed_audio_from_outer_warp_anchors() {
    let ctx = Context::default();
    let (_temp, mut app) = project_with(&ctx, |manifest| {
        warp_arrangement_clip(manifest);
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["warpPlayStart"] = json!(0.);
        clip["warpPlayEnd"] = json!(1.);
        clip["warpMarkers"] = json!([
            {"src":0,"beat":0.},{"src":12_000,"beat":0.25},{"src":24_000,"beat":1.}
        ]);
    });
    drop_on_instrument(&mut app, &ctx);
    let s = session(&app);
    let (program, _) = s.sampler_editor_program(s.track_id(1).unwrap()).unwrap();
    let source = Audio::read(&s.document().resolve_sample("samples/input.wav").unwrap()).unwrap();
    let sample = assigned_sampler_audio(s);
    assert_eq!(sample.frames.len(), 12_000);
    assert!(sample.frames == source.frames[6_000..18_000]);
    assert_eq!(
        program.warp_markers(),
        &[[0., 0.], [6_000., 0.125], [12_000., 0.5]]
    );
}

#[test]
fn f1136_sampler_without_source_markers_stores_bpm_only() {
    let ctx = Context::default();
    let (_temp, mut app) = project_with(&ctx, |manifest| {
        warp_arrangement_clip(manifest);
        manifest["tracks"][0]["audioClips"][0]["warpMarkers"] = json!([]);
    });
    drop_on_instrument(&mut app, &ctx);
    let saved = session(&app);
    let (program, _) = saved
        .sampler_editor_program(saved.track_id(1).unwrap())
        .unwrap();
    assert_eq!(program.playback, SamplerPlayback::Sync);
    assert_eq!(program.source_bpm, 240.);
    assert!(program.warp_markers().is_empty());
}

#[test]
fn f1136_sampler_repitch_keeps_raw_trim_and_derived_bpm() {
    let ctx = Context::default();
    let (temp, mut app) = project_with(&ctx, |manifest| {
        warp_arrangement_clip(manifest);
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["warpMode"] = json!(5);
        clip["warpPlayEnd"] = json!(1.375);
        clip["pitchSemitones"] = json!(12);
        clip["retainedTiming"] = json!({
            "originalStartBeat": 1., "flatBpm": 90., "startSeconds": 2. / 3., "endSeconds": 1.25
        });
    });
    let before = session(&app).document().manifest().clone();
    drop_on_instrument(&mut app, &ctx);
    let document = session(&app).document();
    let path = temp.path().join("Repitch.nota");
    ndms_storage::save_as(document, &path).unwrap();
    let saved = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let (program, _) = saved
        .sampler_editor_program(saved.track_id(1).unwrap())
        .unwrap();
    assert_eq!(program.playback, SamplerPlayback::Repitch);
    assert_eq!(program.source_bpm, 240.);
    assert!(program.warp_markers().is_empty());
    let original = Audio::read(&document.resolve_sample("samples/input.wav").unwrap()).unwrap();
    assert_eq!(
        assigned_sampler_audio(&saved).frames,
        original.frames[9_000..14_250]
    );
    assert_eq!(document.manifest()["tracks"][0], before["tracks"][0]);
    let after = document.manifest().clone();
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(session(&app).document().manifest(), &before);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(session(&app).document().manifest(), &after);
}

#[test]
fn f1136_sampler_rejects_nonmonotonic_source_markers() {
    for reversed in [false, true] {
        let ctx = Context::default();
        let (_temp, app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["reversed"] = json!(reversed);
            clip["warpMarkers"] = json!([
                {"src": 6_000, "beat": 0.}, {"src": 12_000, "beat": 1.},
                {"src": 18_000, "beat": 0.75}
            ]);
        });
        assert!(rejects_sampler_clip(&app));
    }
}

#[test]
fn f1136_sampler_rejects_invalid_reverse_clip_metadata() {
    for (field, value) in [
        ("warpMode", json!(99)),
        ("loop", json!({"begin": 0.75, "end": 0.125, "duration": 1.})),
        (
            "loop",
            json!({"begin": 0.125, "end": 0.75, "duration": 1., "offset": "bad"}),
        ),
        (
            "warpSourceWindow",
            json!({"playStart": "bad", "playEnd": 1., "startBeat": 1.}),
        ),
        ("pitchSemitones", json!(144)),
    ] {
        let ctx = Context::default();
        let (_temp, app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["reversed"] = json!(true);
            clip[field] = value;
        });
        assert!(rejects_sampler_clip(&app), "{field}");
    }
}

fn rejects_sampler_clip(app: &Desktop) -> bool {
    let s = session(app);
    let clip = s
        .clip_id(s.track_id(0).unwrap(), ndms_session::ClipKind::Audio, 0)
        .unwrap();
    let prepare = s
        .prepare_clip_sample(
            s.stamp(),
            clip,
            ndms_session::PreparedSampleTarget::Instrument {
                track: s.track_id(1).unwrap(),
                kind: ndms_session::SampleInstrumentKind::Sampler,
            },
        )
        .unwrap();
    matches!(prepare(), Err(ndms_session::SessionError::InvalidEdit(_)))
}

fn assigned_sampler_audio(session: &ProjectSession) -> Audio {
    let document = session.document();
    let sample = document.manifest()["tracks"][1]["instrument"]["sampler"]["sample"]
        .as_str()
        .unwrap();
    Audio::read(&document.resolve_sample(sample).unwrap()).unwrap()
}

#[test]
fn f1136_replacing_a_synced_drop_clears_timing_for_reverse_audio() {
    for retained_loop in [false, true] {
        let ctx = Context::default();
        let (_temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            if retained_loop {
                let clip = &mut manifest["tracks"][0]["audioClips"][0];
                clip["loop"] = json!({"begin": 0.125, "end": 0.75, "duration": 1.});
                clip["loopTiming"] = json!({"offset": 0.25, "duration": 1.25, "fades": 0});
                manifest["tracks"][1]["instrument"]["sampler"]["sample"] =
                    json!("samples/input.wav");
            }
        });
        let track = session(&app).track_id(1).unwrap();
        if retained_loop {
            let s = session(&app);
            let device = s.device_id(track, DeviceKind::Instrument, 0).unwrap();
            let (mut program, _) = s.sampler_editor_program(track).unwrap();
            program.playback = SamplerPlayback::Sync;
            program.set_warp_markers(vec![[0., 0.], [24_000., 1.]]);
            app.dispatch(
                Action::PanelCommands(
                    s.stamp(),
                    vec![Command::SetSamplerProgram { device, program }],
                ),
                &ctx,
            );
        } else {
            drop_on_instrument(&mut app, &ctx);
        }
        let s = session(&app);
        let (first, _) = s.sampler_editor_program(track).unwrap();
        assert_eq!(first.playback, SamplerPlayback::Sync);
        let clip = s
            .clip_id(s.track_id(0).unwrap(), ndms_session::ClipKind::Audio, 0)
            .unwrap();
        app.dispatch(
            Action::PanelCommands(
                s.stamp(),
                vec![ndms_session::Command::SetClipReversed {
                    clip,
                    reversed: true,
                }],
            ),
            &ctx,
        );
        let before = session(&app).stamp();
        assert_eq!(
            session(&app).document().manifest()["tracks"][0]["audioClips"][0]["reversed"],
            true
        );
        drop_on_instrument(&mut app, &ctx);
        let s = session(&app);
        assert_eq!(s.stamp().revision, before.revision + 1);
        let (next, _) = s.sampler_editor_program(track).unwrap();
        assert!(next.warp_markers().is_empty());
        assert_eq!(next.source_bpm, 0.);
        assert_eq!(next.playback, SamplerPlayback::Stretch);
        let audio = assigned_sampler_audio(s);
        assert_eq!(audio.frames.len(), 6_000);
        assert!(audio.frames[..3000].iter().all(|f| *f == [-0.25, 0.375]));
        assert!(audio.frames[3000..].iter().all(|f| *f == [0.5, -0.125]));
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(
            session(&app).sampler_editor_program(track).unwrap().0,
            first
        );
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(session(&app).sampler_editor_program(track).unwrap().0, next);
        assert_eq!(assigned_sampler_audio(session(&app)).frames, audio.frames);
    }
}

#[test]
fn f0897_drum_rack_assigns_the_first_free_pad_and_preserves_the_clip() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let before = session(&app).document().manifest().clone();
    let clip = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 15.,
    );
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
fn f0897_grain_and_racks_receive_unpitched_raw_warp_windows() {
    for kind in [10, 3, 4] {
        let ctx = Context::default();
        let (temp, mut app) = project_with(&ctx, |manifest| {
            warp_arrangement_clip(manifest);
            let clip = &mut manifest["tracks"][0]["audioClips"][0];
            clip["reversed"] = json!(true);
            clip["pitchSemitones"] = json!(12);
            manifest["tracks"][1]["instrument"]["kind"] = json!(kind);
        });
        let before = session(&app).document().manifest().clone();
        drop_on_instrument(&mut app, &ctx);
        assert_eq!(
            session(&app).document().manifest()["tracks"][0],
            before["tracks"][0]
        );
        let check = |s: &ProjectSession| {
            let frames = if kind == 10 {
                assigned_sampler_audio(s).frames
            } else {
                let rack = s
                    .device_id(s.track_id(1).unwrap(), DeviceKind::Instrument, 0)
                    .unwrap();
                let state = s.rack_state(rack).unwrap();
                let sample = state.chains.last().unwrap().sampler.as_ref().unwrap();
                sample
                    .samples
                    .chunks_exact(2)
                    .map(|pair| [pair[0], pair[1]])
                    .collect()
            };
            // 0.5..1.5 of two beats crops the source to 9000..15000 before reversal.
            assert_eq!(frames.len(), 6000, "instrument {kind}");
            assert!(frames[..3000].iter().all(|f| *f == [-0.25, 0.375]));
            assert!(frames[3000..].iter().all(|f| *f == [0.5, -0.125]));
        };
        check(session(&app));
        app.dispatch(Action::Undo, &ctx);
        assert_eq!(session(&app).document().manifest(), &before);
        app.dispatch(Action::Redo, &ctx);
        check(session(&app));
        let saved = temp.path().join("Copied.nota");
        ndms_storage::save_as(session(&app).document(), &saved).unwrap();
        check(&ProjectSession::new(ProjectDocument::open(&saved).unwrap()));
    }
}

#[test]
fn f0897_pad_voice_and_slot_use_the_trim_without_baking_in_pitch() {
    let ctx = Context::default();
    let (temp, mut app) = project_with(&ctx, |manifest| {
        let clip = &mut manifest["tracks"][0]["audioClips"][0];
        clip["name"] = json!("Break");
        clip["pitchSemitones"] = json!(12);
        clip["reversed"] = json!(false);
        manifest["tracks"][1]["instrument"]["kind"] = json!(12);
    });
    let track = |index| session(&app).track_id(index).unwrap();
    let rack = session(&app)
        .device_id(track(2), DeviceKind::Instrument, 0)
        .unwrap();
    let clip = session(&app).clip_id(track(0), ClipKind::Audio, 0).unwrap();
    let before = session(&app).document().manifest().clone();
    for target in [
        PreparedSampleTarget::RackInsert {
            rack,
            drum_pad: Some(48),
        },
        PreparedSampleTarget::RhythmVoice {
            track: track(1),
            voice: 5,
        },
        PreparedSampleTarget::SessionAudioSlot {
            track: track(3),
            scene: 2,
            beat: 0.,
        },
    ] {
        let source = ClipSample {
            stamp: session(&app).stamp(),
            clip,
        };
        ClipSampleDrop { source, target }.enqueue(&ctx);
        finish_sample(&mut app, &ctx);
    }
    let after = session(&app).document().manifest().clone();
    assert_eq!(after["tracks"][0], before["tracks"][0]);
    for _ in 0..3 {
        app.dispatch(Action::Undo, &ctx);
    }
    assert_eq!(session(&app).document().manifest(), &before);
    for _ in 0..3 {
        app.dispatch(Action::Redo, &ctx);
    }
    assert_eq!(session(&app).document().manifest(), &after);
    let saved = temp.path().join("Targets.nota");
    ndms_storage::save_as(session(&app).document(), &saved).unwrap();
    let s = ProjectSession::new(ProjectDocument::open(&saved).unwrap());
    let rack = s
        .device_id(s.track_id(2).unwrap(), DeviceKind::Instrument, 0)
        .unwrap();
    let state = s.rack_state(rack).unwrap();
    let pad = state.chains.iter().find(|c| c.trigger == 48).unwrap();
    assert_eq!(pad.name, "Break");
    let sample = pad.sampler.as_ref().unwrap();
    assert_eq!(sample.frames, 12000);
    assert_eq!(&sample.samples[..2], &[0.5, -0.125]);
    assert_eq!(&sample.samples[23998..], &[-0.25, 0.375]);
    let rows = &s.document().manifest()["tracks"];
    let voice = &rows[1]["instrument"]["voiceSamples"][0];
    assert_eq!(voice["voice"], 5);
    let slot = &rows[3]["sessionSlots"][0];
    assert_eq!(slot["scene"], 2);
    for row in [voice, &slot["audio"]] {
        let path = s
            .document()
            .resolve_sample(row["sample"].as_str().unwrap())
            .unwrap();
        let audio = Audio::read(&path).unwrap();
        assert_eq!(audio.frames.len(), 12000);
        assert!(
            audio
                .frames
                .iter()
                .flatten()
                .copied()
                .eq(sample.samples.iter().copied())
        );
    }
}

#[test]
fn f0897_cancelled_and_stale_drags_leave_no_sample_or_clip_move() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let clip = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 15.,
    );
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
                // The fourth row must be visible immediately after hovering Session.
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1320., 980.))),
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
            .map(|drag| (drag.id, drag.placement.edge().is_some())),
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

#[test]
fn audio_copy_drag_never_hands_a_sample_to_a_device_and_preserves_the_trim() {
    let ctx = Context::default();
    let (_temp, mut app) = project(&ctx);
    let start = pos2(
        8. + HEADER + 1.5 * 28.,
        8. + OVERVIEW + sections::HEIGHT + RULER + 15.,
    );
    let sampler = start + vec2(18., ROW);
    let other = start + vec2(0., ROW * 3.);
    frame(&mut app, &ctx, 0., Vec::new());
    frame(
        &mut app,
        &ctx,
        0.01,
        vec![
            Event::PointerMoved(start),
            Event::PointerButton {
                pos: start,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::COMMAND,
            },
        ],
    );
    frame(&mut app, &ctx, 0.05, vec![Event::PointerMoved(sampler)]);
    frame(&mut app, &ctx, 0.6, Vec::new());
    assert!(!egui::DragAndDrop::has_payload_of_type::<ClipSample>(&ctx));
    assert!(!app.devices_detail_visible);
    frame(&mut app, &ctx, 0.7, vec![Event::PointerMoved(other)]);
    frame(&mut app, &ctx, 0.8, vec![pointer(other, false)]);
    let tracks = &session(&app).document().manifest()["tracks"];
    assert_eq!(tracks[0]["audioClips"].as_array().unwrap().len(), 2);
    assert_eq!(tracks[3]["audioClips"][0], tracks[0]["audioClips"][0]);
    assert!(app.card_job.is_none());
    app.dispatch(Action::Undo, &ctx);
    assert!(session(&app).document().manifest()["tracks"][3]["audioClips"][0].is_null());
}
