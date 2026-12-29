// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Context, Event, FullOutput, Modifiers, PointerButton, RawInput, accesskit,
};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_racks::read_state;
use ndms_session::{AudioAnalysisReceipt, Command, ProjectSession};
use serde_json::json;

use crate::{Desktop, Workspace};

use super::*;

const RATE: u32 = 8000;
const TRIM: usize = 4000;

fn fixture(signal: impl Fn(usize) -> f32) -> (tempfile::TempDir, ProjectSession) {
    clip_fixture(RATE as usize, signal)
}

fn clip_fixture(
    length: usize,
    signal: impl Fn(usize) -> f32,
) -> (tempfile::TempDir, ProjectSession) {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("input.wav");
    Audio {
        sample_rate: RATE,
        frames: (0..2 * TRIM + length)
            .map(|frame| {
                if (TRIM..TRIM + length).contains(&frame) {
                    let x = signal(frame - TRIM);
                    [x, x * 0.5]
                } else {
                    [0.97, 0.97]
                }
            })
            .collect(),
    }
    .write_wav(&path)
    .unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 0,
        "name": "Source",
        "audioClips": [{
            "sample": sample, "name": "Test audio", "startBeat": 2.0,
            "sourceOffsetFrames": TRIM, "lengthFrames": length, "active": true,
        }],
    }]);
    manifest["master"]["automation"] = json!([{
        "target": 6,
        "points": [
            {"beat": 0, "value": 60}, {"beat": 2.5, "value": 60},
            {"beat": 2.5, "value": 120},
        ],
    }]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (scratch, session)
}

fn percussion(frame: usize) -> f32 {
    for (attack, frequency, gain) in [
        (1600, 50.0, 0.45),
        (3200, 500.0, 0.65),
        (4800, 1800.0, 0.55),
        (6400, 50.0, 0.8),
    ] {
        if (attack..attack + 520).contains(&frame) {
            let phase = (frame - attack) as f64 / f64::from(RATE);
            return (phase * frequency * std::f64::consts::TAU).cos() as f32 * gain;
        }
    }
    0.0
}

fn convert(
    session: &ProjectSession,
    mode: DrumMidiMode,
    cancellation: &Cancellation,
) -> Result<AudioAnalysisEdit, AnalysisError> {
    convert_drums_or_slices(
        session
            .prepare_audio_clip_analysis(session.stamp(), session.track_id(0).unwrap(), 0)
            .unwrap(),
        session.playback_tempo().unwrap(),
        mode,
        &mut Job {
            cancellation,
            progress: &mut |_| {},
        },
    )
}

fn rack(document: &ProjectDocument) -> RackState {
    let instrument = &document.manifest()["tracks"][1]["instrument"];
    assert_eq!(instrument["kind"], 4);
    read_state(document, RackKind::Drum, instrument["state"].as_str()).unwrap()
}

fn render_kit(document: &ProjectDocument) -> Audio {
    let mut isolated = document.manifest().clone();
    isolated["tracks"][0]["audioClips"][0]["active"] = json!(false);
    let isolated = document.with_manifest(isolated).unwrap();
    Audio {
        sample_rate: RATE,
        frames: Renderer::prepare(&isolated, RATE)
            .unwrap()
            .render(26_000, 127)
            .unwrap()
            .frames,
    }
}

#[test]
fn f0840_drum_conversion_classifies_and_reopens_a_playable_strongest_hit_kit() {
    let (scratch, mut session) = fixture(percussion);
    let original = session.document().manifest().clone();
    let source_path = scratch.path().join("input.wav");
    let original_audio = fs::read(&source_path).unwrap();
    let edit = convert(
        &session,
        DrumMidiMode::PlaybackDrums,
        &Cancellation::default(),
    )
    .unwrap();
    let AudioAnalysisReceipt::Midi { track, notes } = edit.receipt() else {
        panic!("expected a MIDI clip");
    };
    edit.commit(&mut session).unwrap();
    let after = session.document().manifest().clone();
    assert_eq!(notes, 4);
    assert_eq!(session.track_id(1), Some(track));
    assert_eq!(after["tracks"][0], original["tracks"][0]);
    let output = &after["tracks"][1]["midiClips"][0];
    assert_eq!(output["startBeat"], 2.0);
    assert_eq!(output["lengthBeats"], 1.5);
    let notes = output["notes"].as_array().unwrap();
    for (note, (pitch, start, velocity)) in notes.iter().zip([
        (36, 0.185, 0.53625),
        (38, 0.385, 0.64125),
        (42, 0.67, 0.58875),
        (36, 1.07, 0.72),
    ]) {
        assert_eq!(note["pitch"], pitch);
        assert!((note["start"].as_f64().unwrap() - start).abs() < 1e-9);
        assert!((note["length"].as_f64().unwrap() - 0.1).abs() < 1e-9);
        assert!((note["velocity"].as_f64().unwrap() - velocity).abs() < 1e-6);
    }

    let state = rack(session.document());
    assert_eq!(state.chains.len(), 3);
    for (chain, (pitch, name)) in state.chains.iter().zip(DRUM_PADS) {
        let sample = chain.sampler.as_ref().unwrap();
        assert_eq!(
            (chain.trigger, chain.name.as_str()),
            (i32::from(pitch), name)
        );
        assert_eq!(
            (sample.root, sample.channels, sample.frames),
            (i32::from(pitch), 1, 1600)
        );
        assert_eq!(sample.sample_rate, f64::from(RATE));
    }
    let kick = state.chains[0].sampler.as_ref().unwrap();
    assert!((kick.samples[120] - 0.6).abs() < 1e-6);

    assert_eq!(fs::read(&source_path).unwrap(), original_audio);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &after);
    let destination = scratch.path().join("Converted.nota");
    ndms_storage::save_as(session.document(), &destination).unwrap();
    drop(session);
    fs::remove_file(source_path).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(rack(&reopened), state);
    let render = render_kit(&reopened);
    assert!(
        render.frames[..16_000]
            .iter()
            .all(|frame| *frame == [0.0; 2])
    );
    for attack in [17_600, 19_200, 20_800, 22_400] {
        assert!(
            render.frames[attack..attack + 500]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.05)
        );
    }
}

#[test]
fn f0840_slice_grid_uses_the_trimmed_range_and_live_tempo() {
    let (scratch, mut session) = fixture(|frame| 0.20 + frame as f32 / 80_000.0);
    let edit = convert(
        &session,
        DrumMidiMode::PlaybackSlice,
        &Cancellation::default(),
    )
    .unwrap();
    edit.commit(&mut session).unwrap();
    let output = &session.document().manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(output["startBeat"], 2.0);
    assert_eq!(output["lengthBeats"], 1.5);
    let notes = output["notes"].as_array().unwrap();
    let state = rack(session.document());
    assert_eq!(notes.len(), 16);
    assert_eq!(state.chains.len(), 16);
    for (index, (note, pad)) in notes.iter().zip(&state.chains).enumerate() {
        let (start, length) = if index < 8 {
            (index as f64 / 16.0, 0.0625)
        } else {
            (0.5 + (index - 8) as f64 / 8.0, 0.125)
        };
        assert_eq!(note["pitch"], 36 + index);
        assert_eq!(note["start"], start);
        assert_eq!(note["length"], length);
        assert_eq!(note["velocity"], 0.9);
        assert_eq!(pad.trigger, 36 + index as i32);
        let sample = pad.sampler.as_ref().unwrap();
        assert_eq!(sample.frames, 500);
        let first = 0.75 * (0.20 + (index * 500) as f32 / 80_000.0);
        assert!((sample.samples[0] - first).abs() < 1e-6);
    }
    let destination = scratch.path().join("Sliced.nota");
    ndms_storage::save_as(session.document(), &destination).unwrap();
    drop(session);
    fs::remove_file(scratch.path().join("input.wav")).unwrap();
    let reopened = ProjectDocument::open(&destination).unwrap();
    assert_eq!(rack(&reopened), state);
    let render = render_kit(&reopened);
    for index in 0..16 {
        let interior = 16_050 + index * 500;
        assert!(
            render.frames[interior..interior + 300]
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.04)
        );
    }
}

#[test]
fn f0840_slice_grid_follows_the_reversed_warp_play_window() {
    let (_scratch, original) = fixture(|frame| 0.20 + frame as f32 / 80_000.0);
    let mut manifest = original.document().manifest().clone();
    let clip = &mut manifest["tracks"][0]["audioClips"][0];
    clip["warpEnabled"] = json!(1);
    clip["warpPlayStart"] = json!(0.25);
    clip["warpPlayEnd"] = json!(1.25);
    clip["reversed"] = json!(true);
    clip["warpMarkers"] = json!([
        {"src": 4000, "beat": 0}, {"src": 8000, "beat": 0.5},
        {"src": 12000, "beat": 2},
    ]);
    let mut session = ProjectSession::new(original.document().with_manifest(manifest).unwrap());
    convert(
        &session,
        DrumMidiMode::PlaybackSlice,
        &Cancellation::default(),
    )
    .unwrap()
    .commit(&mut session)
    .unwrap();
    let document = session.document();
    let output = &document.manifest()["tracks"][1]["midiClips"][0];
    assert_eq!(output["startBeat"], 2.0);
    assert_eq!(output["lengthBeats"], 1.0);
    let notes = output["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 16);
    assert_eq!(notes[1]["start"], 0.09375);
    assert_eq!(notes[8]["start"], 0.75);
    assert_eq!(notes[9]["start"], 0.78125);
    let state = rack(document);
    let first = state.chains[0].sampler.as_ref().unwrap();
    let last = state.chains[15].sampler.as_ref().unwrap();
    assert_eq!(first.frames, 250);
    assert!((first.samples[0] - 0.75 * (0.20 + 5999.0 / 80_000.0)).abs() < 1e-6);
    assert!((last.samples[249] - 0.75 * (0.20 + 2000.0 / 80_000.0)).abs() < 1e-6);
}

#[test]
fn f0840_silent_cancelled_and_stale_jobs_leave_no_partial_conversion() {
    let (_scratch, mut session) = fixture(|_| 0.0);
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let cancellation = Cancellation::default();
    assert!(matches!(
        convert(&session, DrumMidiMode::Drums, &cancellation),
        Err(AnalysisError::Audio("no drum hits found in the audio clip"))
    ));
    cancellation.cancel();
    assert!(matches!(
        convert(&session, DrumMidiMode::Slice, &cancellation),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());

    let edit = convert(&session, DrumMidiMode::Slice, &Cancellation::default()).unwrap();
    session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track: session.track_id(0).unwrap(),
                name: "Renamed".into(),
            }],
        )
        .unwrap();
    let renamed = session.document().manifest().clone();
    let revision = session.stamp();
    assert!(matches!(
        edit.commit(&mut session),
        Err(ndms_session::SessionError::Stale { .. })
    ));
    assert_eq!(session.document().manifest(), &renamed);
    assert_eq!(session.stamp(), revision);
    session.undo(revision).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

fn frame(app: &mut Desktop, ctx: &Context, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 900.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
}

fn node(output: &FullOutput, label: &str) -> (accesskit::NodeId, accesskit::Rect) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then(|| (*id, node.bounds().unwrap())))
        .unwrap_or_else(|| panic!("missing control: {label}"))
}

fn click_at(app: &mut Desktop, ctx: &Context, bounds: accesskit::Rect, button: PointerButton) {
    let position = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0).min(bounds.x0 + 40.) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    let event = |pressed| Event::PointerButton {
        pos: position,
        button,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(app, ctx, vec![Event::PointerMoved(position), event(true)]);
    frame(app, ctx, vec![event(false)]);
}

#[test]
fn f0840_audio_clip_menu_runs_both_model_free_workers() {
    let (scratch, seed) = fixture(percussion);
    let path = scratch.path().join("input.wav");
    let original = fs::read(&path).unwrap();
    for (label, notes) in [("Convert Drums", 4), ("Slice to New MIDI Track", 5)] {
        let mut workspace = from_menu(&seed, None, "Convert ⏵", label);
        let session = &mut workspace.session;
        let after = session.document().manifest().clone();
        assert_eq!(after["tracks"][0], seed.document().manifest()["tracks"][0]);
        let result = &after["tracks"][1]["midiClips"][0];
        assert_eq!(result["notes"].as_array().unwrap().len(), notes);
        let state = rack(session.document());
        if notes == 5 {
            assert_eq!(state.chains.len(), notes);
            assert_eq!(state.chains[0].sampler.as_ref().unwrap().frames, 1480);
        } else {
            assert_eq!(state.chains.len(), 3);
            for (n, pitch) in result["notes"]
                .as_array()
                .unwrap()
                .iter()
                .zip([36, 38, 42, 36])
            {
                assert_eq!(n["pitch"], pitch);
            }
            let kick = state.chains[0].sampler.as_ref().unwrap();
            assert!((kick.samples[120] - 0.6).abs() < 1e-6);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), seed.document().manifest());
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let destination = scratch.path().join(format!("rack-{notes}.nota"));
        ndms_storage::save_as(session.document(), &destination).unwrap();
        let reopened = ProjectDocument::open(&destination).unwrap();
        assert_eq!(rack(&reopened), state);
        assert_eq!(reopened.manifest()["tracks"][1]["midiClips"][0], *result);
        assert!(
            render_kit(&reopened)
                .frames
                .iter()
                .flatten()
                .any(|x| x.abs() > 0.05)
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

fn open_menu(
    seed: &ProjectSession,
    models: Option<crate::analysis::Assets>,
    menu_name: &str,
) -> (Desktop, Context, FullOutput) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(seed.document().clone(), &ctx, false));
    app.analysis.assets = models;
    let submenu = clip_menu(&mut app, &ctx, menu_name);
    (app, ctx, submenu)
}

fn clip_menu(app: &mut Desktop, ctx: &Context, menu_name: &str) -> FullOutput {
    let view = frame(app, ctx, vec![]);
    click_at(
        app,
        ctx,
        node(&view, "Test audio").1,
        PointerButton::Secondary,
    );
    let menu = frame(app, ctx, vec![]);
    click_at(app, ctx, node(&menu, menu_name).1, PointerButton::Primary);
    frame(app, ctx, vec![])
}

fn choose(app: &mut Desktop, ctx: &Context, menu: &FullOutput, label: &str) {
    frame(
        app,
        ctx,
        vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
            target: node(menu, label).0,
            action: accesskit::Action::Click,
            data: None,
        })],
    );
}

fn finish(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while app.analysis.converting() {
        app.tick_clip_analysis(ctx);
        assert!(Instant::now() < deadline, "analysis worker did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn from_menu(
    seed: &ProjectSession,
    models: Option<crate::analysis::Assets>,
    menu_name: &str,
    label: &str,
) -> Workspace {
    let (mut app, ctx, menu) = open_menu(seed, models, menu_name);
    choose(&mut app, &ctx, &menu, label);
    finish(&mut app, &ctx);
    if let Some(notice) = app.notice.as_ref().filter(|notice| notice.error) {
        panic!("{}", notice.message);
    }
    assert!(!app.analysis_visible);
    let details = frame(&mut app, &ctx, vec![]);
    assert!(
        details
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, n)| {
                n.label() == Some("Devices") && n.toggled() == Some(accesskit::Toggled::True)
            }),
        "the new instrument should be visible after {label}"
    );
    let workspace = app.workspace.take().unwrap();
    assert_eq!(workspace.selected_track(), workspace.session.track_id(1));
    assert_eq!(workspace.arrangement.selection.unwrap().clip, Some(0));
    workspace
}

fn has_text(frame: &FullOutput, text: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| [node.label(), node.value()].contains(&Some(text)))
}

#[test]
fn f0840_convert_offers_setup_instead_of_pitch_actions_until_both_assets_are_verified() {
    use ndms_analysis::AssetStatus::{Missing, Verified};
    let (scratch, seed) = fixture(percussion);
    for pair in [None, Some((Verified, Missing)), Some((Missing, Verified))] {
        let models = pair.map(|(pitch, runtime)| crate::analysis::Assets {
            folder: scratch.path().into(),
            pitch,
            runtime: Some(runtime),
            demucs: Verified,
            lilt: None,
        });
        let (mut app, ctx, menu) = open_menu(&seed, models, "Convert ⏵");
        for absent in [
            "Melody to new MIDI track",
            "Harmony to new MIDI track",
            "Estimate melody (YIN)",
            "Estimate harmony (spectral)",
        ] {
            assert!(!has_text(&menu, absent), "{absent}");
        }
        node(&menu, "Convert Drums");
        node(&menu, "Slice to New MIDI Track");
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        choose(&mut app, &ctx, &menu, "Set up Basic Pitch…");
        let screen = frame(&mut app, &ctx, vec![]);
        assert!(app.analysis_visible);
        node(&screen, "Install Basic Pitch…");
        assert!(!app.analysis.converting());
        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn f0840_setup_opens_the_pitch_confirmation_before_any_download() {
    if !ndms_analysis::ONNX_ENABLED || ndms_analysis::runtime_pin().is_none() {
        return;
    }
    let (scratch, seed) = fixture(percussion);
    let storage = scratch.path().join("storage");
    let (mut app, ctx, menu) = open_menu(&seed, None, "Convert ⏵");
    app.analysis = crate::analysis::AnalysisPanel::new(Some(&storage));
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    choose(&mut app, &ctx, &menu, "Set up Basic Pitch…");
    let screen = frame(&mut app, &ctx, vec![]);
    node(&screen, "Download and install");
    assert!(has_text(&screen, "Spotify · Apache-2.0 · v0.4.0"));
    assert!(has_text(&screen, "ONNX Runtime 1.23.2 · Microsoft · MIT"));
    assert!(app.analysis.worker.is_none());
    choose(&mut app, &ctx, &screen, "Cancel download");
    node(&frame(&mut app, &ctx, vec![]), "Install Basic Pitch…");
    assert!(app.analysis.worker.is_none());
    assert!(!storage.exists());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn verified_pitch_menu_never_switches_to_local_when_assets_disappear() {
    use ndms_analysis::AssetStatus::{Missing, Verified};
    if ndms_analysis::runtime_pin().is_none() {
        return;
    }
    let (scratch, seed) =
        fixture(|i| (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin() * 0.2);
    let models = crate::analysis::Assets {
        folder: scratch.path().into(),
        pitch: Verified,
        runtime: Some(Verified),
        demucs: Missing,
        lilt: None,
    };
    let (mut app, ctx, menu) = open_menu(&seed, Some(models), "Convert ⏵");
    assert!(has_text(&menu, "Melody and harmony · Basic Pitch"));
    assert!(!has_text(&menu, "Set up Basic Pitch…"));
    node(&menu, "Harmony to new MIDI track");
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    choose(&mut app, &ctx, &menu, "Melody to new MIDI track");
    finish(&mut app, &ctx);
    assert!(!app.analysis.can_transcribe());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn f0840_local_estimates_are_explicit_and_independent_of_model_availability() {
    for (label, frequencies, pitches, start, end) in [
        ("Estimate melody (YIN)", &[440.0][..], &[69][..], 0.17, 3.10),
        (
            "Estimate harmony (spectral)",
            &[261.625565, 329.6275569, 391.99543598][..],
            &[60, 64, 67][..],
            0.0,
            2.444,
        ),
    ] {
        let (scratch, seed) = clip_fixture(16000, |i| {
            let t = i as f64 / f64::from(RATE);
            if !(0.18..1.8).contains(&t) {
                return 0.0;
            }
            frequencies
                .iter()
                .map(|hz| (std::f64::consts::TAU * hz * t).sin() * 0.12)
                .sum::<f64>() as f32
        });
        // A stale inventory would make a model inference fail. Local estimates must still run.
        let listed = crate::analysis::Assets {
            folder: scratch.path().into(),
            pitch: ndms_analysis::AssetStatus::Verified,
            runtime: Some(ndms_analysis::AssetStatus::Verified),
            demucs: ndms_analysis::AssetStatus::Missing,
            lilt: None,
        };
        for models in [None, Some(listed)] {
            let mut workspace = from_menu(&seed, models, "Estimate MIDI (local DSP) ⏵", label);
            let session = &mut workspace.session;
            let tracks = &session.document().manifest()["tracks"];
            assert_eq!(tracks[0], seed.document().manifest()["tracks"][0]);
            assert_eq!(tracks[1]["instrument"]["kind"], 6);
            let clip = &tracks[1]["midiClips"][0];
            assert_eq!(clip["startBeat"], 2.0);
            assert_eq!(clip["lengthBeats"], 3.5);
            let notes = clip["notes"].as_array().unwrap();
            assert_eq!(notes.len(), pitches.len());
            for (note, &pitch) in notes.iter().zip(pitches) {
                assert_eq!(note["pitch"], pitch);
                let at = note["start"].as_f64().unwrap();
                assert!((at - start).abs() < 1e-9);
                assert!((at + note["length"].as_f64().unwrap() - end).abs() < 1e-9);
            }
            let path = scratch
                .path()
                .join(format!("{label}-{}.nota", session.stamp().generation));
            ndms_storage::save_as(session.document(), &path).unwrap();
            let reopened = ProjectDocument::open(&path).unwrap();
            assert_eq!(reopened.manifest()["tracks"][1]["midiClips"][0], *clip);
            let converted = clip.clone();
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), seed.document().manifest());
            assert!(!session.can_undo());
            session.redo(session.stamp()).unwrap();
            assert_eq!(
                session.document().manifest()["tracks"][1]["midiClips"][0],
                converted
            );
        }
    }
}

#[test]
#[ignore = "requires the approved local Basic Pitch model and runtime"]
fn f0840_pinned_pitch_menu_converts_a_long_trimmed_chord_and_reopens_the_volt_track() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS").unwrap();
    let (scratch, seed) = clip_fixture(32 * RATE as usize, |frame| {
        let t = frame as f64 / f64::from(RATE);
        let tone = |hz: f64| (t * std::f64::consts::TAU * hz).sin() as f32;
        if (0.4..1.6).contains(&t) {
            0.16 * tone(440.)
        } else if (30.3..31.7).contains(&t) {
            0.55 * tone(440.) + 0.24 * tone(659.25)
        } else {
            0.
        }
    });
    let mut manifest = seed.document().manifest().clone();
    let source = &mut manifest["tracks"][0]["audioClips"][0];
    source["reversed"] = json!(true);
    source["warpEnabled"] = json!(1);
    source["warpBeats"] = json!(16.);
    let seed = ProjectSession::new(seed.document().with_manifest(manifest).unwrap());
    let path = scratch.path().join("input.wav");
    let original = fs::read(&path).unwrap();
    for (mode, label) in [
        ("harmony", "Harmony to new MIDI track"),
        ("melody", "Melody to new MIDI track"),
    ] {
        let models = crate::analysis::jobs::checked_assets(
            approved.clone().into(),
            &mut Job {
                cancellation: &Cancellation::default(),
                progress: &mut |_| {},
            },
        )
        .unwrap();
        let mut workspace = from_menu(&seed, Some(models), "Convert ⏵", label);
        let session = &mut workspace.session;
        let tracks = &session.document().manifest()["tracks"];
        assert_eq!(tracks[0], seed.document().manifest()["tracks"][0]);
        assert_eq!(tracks[1]["instrument"]["kind"], 6);
        let clip = &tracks[1]["midiClips"][0];
        assert_eq!(clip["startBeat"], 2.);
        assert_eq!(clip["lengthBeats"], 16.);
        let notes = clip["notes"].as_array().unwrap();
        let expected: &[(u8, f64, f64, i64)] = if mode == "harmony" {
            &[
                (69, 0.2, 0.60, 79),
                (69, 15.15, 0.70, 61),
                (76, 15.15, 0.70, 78),
            ]
        } else {
            &[(69, 0.2, 0.60, 79), (76, 15.15, 0.70, 78)]
        };
        assert_eq!(notes.len(), expected.len(), "{mode} {notes:?}");
        for (n, &(pitch, start, length, velocity)) in notes.iter().zip(expected) {
            let beat = n["start"].as_f64().unwrap();
            let gate = n["length"].as_f64().unwrap();
            let level = (127. * n["velocity"].as_f64().unwrap()).round() as i64;
            eprintln!("{mode} key {pitch} beat {beat:.5} length {gate:.5} velocity {level}");
            assert_eq!(n["pitch"], pitch);
            assert!((beat - start).abs() < 0.025 && (gate - length).abs() < 0.04);
            assert!((level - velocity).abs() <= 1);
        }
        let after = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), seed.document().manifest());
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        let destination = scratch.path().join(format!("{mode}.nota"));
        ndms_storage::save_as(session.document(), &destination).unwrap();
        let reopened = ProjectDocument::open(&destination).unwrap();
        assert_eq!(reopened.manifest()["tracks"][1], after["tracks"][1]);
        assert_eq!(fs::read(&path).unwrap(), original);
    }
}

#[test]
fn f0840_convert_uses_the_forward_source_span_and_linear_display_beats_for_long_drums() {
    let (_scratch, seed) = clip_fixture(32 * RATE as usize, |frame| {
        if frame >= 31 * RATE as usize {
            percussion(frame - 31 * RATE as usize)
        } else {
            0.
        }
    });
    let mut manifest = seed.document().manifest().clone();
    let clip = &mut manifest["tracks"][0]["audioClips"][0];
    clip["reversed"] = json!(true);
    clip["warpEnabled"] = json!(1);
    clip["warpBeats"] = json!(16.);
    let seed = ProjectSession::new(seed.document().with_manifest(manifest).unwrap());
    for (label, count) in [("Convert Drums", 4), ("Slice to New MIDI Track", 5)] {
        let workspace = from_menu(&seed, None, "Convert ⏵", label);
        let document = workspace.session.document();
        let clip = &document.manifest()["tracks"][1]["midiClips"][0];
        assert_eq!(clip["lengthBeats"], 16.);
        let notes = clip["notes"].as_array().unwrap();
        assert_eq!(notes.len(), count);
        for (n, at) in notes[count - 4..]
            .iter()
            .zip([31.185, 31.385, 31.585, 31.785])
        {
            assert!((n["start"].as_f64().unwrap() - at / 2.).abs() < 1e-9);
        }
    }
}

#[test]
fn f0840_convert_grid_spans_the_displayed_length_and_local_drums_follow_tempo() {
    let (_scratch, seed) = fixture(|frame| 0.2 + frame as f32 / 80_000.);
    for (menu, action, second) in [
        ("Convert ⏵", "Slice to New MIDI Track", 1.5 / 16.),
        (
            "Estimate MIDI (local DSP) ⏵",
            "Slice at playback timing",
            1. / 16.,
        ),
    ] {
        let workspace = from_menu(&seed, None, menu, action);
        let doc = workspace.session.document();
        let notes = doc.manifest()["tracks"][1]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 16);
        assert_eq!(notes[1]["start"], second);
        assert_eq!(notes[15]["pitch"], 51);
        assert_eq!(rack(doc).chains.len(), 16);
    }
    let (_scratch, seed) = fixture(percussion);
    for (menu, action, first) in [
        ("Convert ⏵", "Convert Drums", 0.185 * 1.5),
        (
            "Estimate MIDI (local DSP) ⏵",
            "Drums at playback timing",
            0.185,
        ),
    ] {
        let workspace = from_menu(&seed, None, menu, action);
        let doc = workspace.session.document();
        let notes = doc.manifest()["tracks"][1]["midiClips"][0]["notes"]
            .as_array()
            .unwrap();
        assert!((notes[0]["start"].as_f64().unwrap() - first).abs() < 1e-9);
        assert_eq!(rack(doc).chains.len(), 3);
    }
}

#[test]
#[ignore = "requires the approved local Basic Pitch model and runtime"]
fn f0840_verifying_a_folder_refreshes_convert_and_cancel_preserves_the_project() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS").unwrap();
    let (_scratch, seed) = clip_fixture(24 * RATE as usize, |i| {
        (i as f64 * std::f64::consts::TAU * 440. / f64::from(RATE)).sin() as f32 * 0.2
    });
    let (mut app, ctx, menu) = open_menu(&seed, None, "Convert ⏵");
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    choose(&mut app, &ctx, &menu, "Set up Basic Pitch…");
    node(&frame(&mut app, &ctx, vec![]), "Install Basic Pitch…");
    // Supply only the folder picker result. Verification, menu refresh and inference run normally.
    app.analysis.open_dialog(
        &ctx,
        std::future::ready(Some(crate::analysis::Selection::Assets(approved.into()))),
    );
    frame(&mut app, &ctx, vec![]);
    let deadline = Instant::now() + Duration::from_secs(90);
    while app.analysis.worker.is_some() {
        assert!(Instant::now() < deadline, "asset verification timed out");
        app.analysis.poll_worker();
        std::thread::sleep(Duration::from_millis(5));
    }
    app.analysis_visible = false;
    let menu = clip_menu(&mut app, &ctx, "Convert ⏵");
    assert!(!has_text(&menu, "Set up Basic Pitch…"));
    node(&menu, "Harmony to new MIDI track");
    choose(&mut app, &ctx, &menu, "Melody to new MIDI track");
    assert!(app.analysis.converting());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let progress = *app
            .analysis
            .worker
            .as_ref()
            .unwrap()
            .progress
            .lock()
            .unwrap();
        if progress.is_some_and(|p| p.stage == Stage::Inference) {
            break;
        }
        app.tick_clip_analysis(&ctx);
        assert!(
            app.analysis.converting() && Instant::now() < deadline,
            "missing inference progress"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    frame(&mut app, &ctx, vec![]);
    let modal = frame(&mut app, &ctx, vec![]);
    choose(&mut app, &ctx, &modal, "Cancel operation");
    finish(&mut app, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), seed.document().manifest());
    assert!(!session.can_undo());
    assert!(
        app.notice
            .is_some_and(|notice| notice.message.contains("cancelled"))
    );
}
