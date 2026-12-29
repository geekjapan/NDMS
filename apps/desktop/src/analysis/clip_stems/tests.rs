// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Context, Event, FullOutput, Modifiers, PointerButton, RawInput, accesskit,
};
use ndms_analysis::{AssetStatus, Cancellation, Stem, Stems, fit_stem};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use ndms_session::{AudioAnalysisReceipt, Command, ProjectSession};
use serde_json::{Value, json};

use crate::{
    Action, Desktop, Workspace,
    analysis::{
        ClipAnalysis, Completed, Task,
        jobs::{Assets, Operation},
    },
};

use super::*;

const MODEL_RATE: u32 = 44_100;
const STEM_NAMES: [&str; 4] = ["Drums", "Bass", "Other", "Vocals"];
const FRACTIONS: [f32; 4] = [0.0625, 0.1875, 0.25, 0.5];

fn fixture(
    sample_rate: u32,
    edit: impl FnOnce(&mut Value),
) -> (tempfile::TempDir, ProjectSession, Audio) {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("mix.wav");
    let audio = Audio {
        sample_rate,
        frames: (0..sample_rate * 5)
            .map(|frame| {
                let seconds = frame as f32 / sample_rate as f32;
                [
                    (seconds * 73.0).sin() * seconds * 0.08,
                    (seconds * 91.0).cos() * (5.0 - seconds) * 0.07,
                ]
            })
            .collect(),
    };
    audio.write_wav(&path).unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut clip = json!({
        "sample": sample, "name": "Mix", "startBeat": 2.25,
        "sourceOffsetFrames": f64::from(sample_rate) * 2.25 + 0.25,
        "lengthFrames": sample_rate / 2, "active": true, "reversed": true,
        "pitchSemitones": 3.0, "gain": 0.7,
        "adsr": {"attack": 0.12, "decay": 0.2, "sustain": 0.8, "release": 0.1, "attackCurve": 0.2},
        "volumeEnvelope": [{"beat": 0.0, "value": 0.4}, {"beat": 0.2, "value": 0.8}],
        "panEnvelope": [{"beat": 0.0, "value": -0.5}, {"beat": 0.3, "value": 0.3}],
    });
    edit(&mut clip);
    let mut manifest = document.manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([
        {"type": 3, "name": "Parent"},
        {"type": 0, "name": "Input", "groupId": 0, "audioClips": [clip]},
        {"type": 1, "name": "Following", "midiClips": [
            {"name": "Midi clip", "startBeat": 2.25, "lengthBeats": 1}
        ]},
    ]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    (scratch, session, audio)
}

fn source(session: &ProjectSession) -> AudioClipAnalysis {
    session
        .prepare_audio_clip_analysis(session.stamp(), session.track_id(1).unwrap(), 0)
        .unwrap()
}

pub(in crate::analysis) fn synthetic_stems(input: &Audio) -> Stems {
    let rate = input.sample_rate as f64 / f64::from(MODEL_RATE);
    let frames = (input.frames.len() as f64 / rate).round_ties_even() as usize;
    Stems {
        source_frames: input.frames.len(),
        source_sample_rate: input.sample_rate,
        tracks: FRACTIONS.map(|gain| Audio {
            sample_rate: MODEL_RATE,
            frames: (0..frames)
                .map(|i| {
                    let position = i as f64 * rate;
                    let a = input.frames[position as usize];
                    let b = input
                        .frames
                        .get(position as usize + 1)
                        .copied()
                        .unwrap_or(a);
                    let phase = position.fract() as f32;
                    std::array::from_fn(|channel| {
                        (a[channel] + (b[channel] - a[channel]) * phase) * gain
                    })
                })
                .collect(),
        }),
    }
}

pub(super) fn prepare_clip_stems(
    source: AudioClipAnalysis,
    job: &mut Job<'_>,
    model: impl FnOnce(&Audio, &mut Job<'_>) -> Result<Stems, AnalysisError>,
) -> Result<AudioAnalysisEdit, ClipError> {
    use std::io::{Seek, SeekFrom};
    process_region(source, job, |reader, range, job| {
        let audio = crate::analysis::mcp::read_clip_frames(reader, range.clone(), job)?;
        let stems = model(&audio, job)?;
        let mut assets = Vec::new();
        for stem in Stem::ALL {
            let block = fit_stem(&stems, stem, job.cancellation)
                .map_err(|_| AnalysisError::Audio("invalid stem result"))?;
            let asset = StreamedAudio::stage_wav_with(|file| -> Result<_, OutputError> {
                Audio::write_wav_header(&mut *file, audio.sample_rate, reader.len(), 2)?;
                file.set_len(44 + reader.len() as u64 * 8)?;
                file.seek(SeekFrom::Start(44 + range.start as u64 * 8))?;
                block.write_wav_pcm(file, 2)?;
                Ok(())
            })
            .unwrap();
            assets.push(asset);
        }
        Ok(assets.try_into().unwrap())
    })
}

fn edit(
    source: AudioClipAnalysis,
    cancellation: &Cancellation,
    model: impl FnOnce(&Audio) -> Stems,
) -> AudioAnalysisEdit {
    prepare_clip_stems(
        source,
        &mut Job {
            cancellation,
            progress: &mut |_| {},
        },
        |audio, _| Ok(model(audio)),
    )
    .unwrap()
}

fn render(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 8000)
        .unwrap()
        .render(32_000, 127)
        .unwrap()
        .frames
}

fn assert_pcm_matches(actual: &[[f32; 2]], expected: &[[f32; 2]], tolerance: f32) {
    assert_eq!(actual.len(), expected.len());
    assert!(expected.iter().flatten().any(|sample| sample.abs() > 0.015));
    assert_eq!(
        actual.iter().position(|f| f[0].abs() > 0.015),
        expected.iter().position(|f| f[0].abs() > 0.015)
    );
    assert_eq!(
        actual.iter().rposition(|f| f[0].abs() > 0.015),
        expected.iter().rposition(|f| f[0].abs() > 0.015)
    );
    let peak_error = actual
        .iter()
        .flatten()
        .zip(expected.iter().flatten())
        .map(|(actual, expected)| (actual - expected).abs())
        .fold(0.0, f32::max);
    assert!(
        peak_error < tolerance,
        "peak error {peak_error} exceeded {tolerance}"
    );
}

#[test]
fn f0938_trimmed_reversed_stems_match_playback_and_survive_undo_redo_and_reopen() {
    let (scratch, seed, audio) = fixture(MODEL_RATE, |_| {});
    let (mut app, ctx) = desktop(&seed);
    let session = &app.workspace.as_ref().unwrap().session;
    let manifest = session.document().manifest().clone();
    let original_mix = render(session.document());
    let sample_file = scratch.path().join("mix.wav");
    let original_bytes = fs::read(&sample_file).unwrap();
    let expected_input = 55_125..165_375;
    let prepared = edit(source(session), &Cancellation::default(), |input| {
        assert_eq!(input.sample_rate, MODEL_RATE);
        assert_eq!(input.frames, audio.frames[expected_input.clone()]);
        synthetic_stems(input)
    });
    let AudioAnalysisReceipt::Stems {
        group,
        tracks: stem_ids,
    } = prepared.receipt()
    else {
        panic!("expected four stem tracks")
    };
    app.analysis
        .start(&ctx, Task::Clip(ClipAnalysis::Stems), move |_| {
            Ok(Completed::Clip(Box::new(prepared)))
        });
    wait_for_clip(&mut app, &ctx);
    let workspace = app.workspace.take().unwrap();
    assert_eq!(workspace.selected_track(), Some(group));
    let mut session = workspace.session;
    let placements = session.document().manifest().clone();
    assert_eq!(session.track_id(2), Some(group));
    let tracks = placements["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 8);
    let mut muted = manifest["tracks"][1]["audioClips"][0].clone();
    muted["active"] = json!(false);
    assert_eq!(tracks[1]["audioClips"][0], muted);
    assert_eq!(tracks[2]["name"], "Mix Stems");
    assert_eq!(tracks[2]["groupId"], 0);
    assert_eq!(tracks[7], manifest["tracks"][2]);
    let mut staged = Vec::new();
    for (index, (name, gain)) in STEM_NAMES.into_iter().zip(FRACTIONS).enumerate() {
        assert_eq!(session.track_id(index + 3), Some(stem_ids[index]));
        let track = &tracks[index + 3];
        assert_eq!(track["name"], name);
        assert_eq!(track["groupId"], 2);
        let clip = &track["audioClips"][0];
        let mut expected = manifest["tracks"][1]["audioClips"][0].clone();
        expected["name"] = json!(format!("Mix {name}"));
        expected["sample"] = clip["sample"].clone();
        assert_eq!(*clip, expected);
        let path = session
            .document()
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        assert_ne!(path, sample_file);
        let stem = Audio::read(&path).unwrap();
        staged.push(path);
        assert_eq!(stem.sample_rate, MODEL_RATE);
        assert_eq!(stem.frames.len(), audio.frames.len());
        assert!(
            stem.frames[..expected_input.start]
                .iter()
                .all(|frame| *frame == [0.0; 2])
        );
        assert!(
            stem.frames[expected_input.end..]
                .iter()
                .all(|frame| *frame == [0.0; 2])
        );
        for (actual, source) in stem.frames[expected_input.clone()]
            .iter()
            .flatten()
            .zip(audio.frames[expected_input.clone()].iter().flatten())
        {
            assert!((actual - source * gain).abs() < 3e-7);
        }
    }
    assert_pcm_matches(&render(session.document()), &original_mix, 8e-7);
    assert_eq!(fs::read(&sample_file).unwrap(), original_bytes);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &placements);
    let path = scratch.path().join("stems.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    drop(session);
    assert!(staged.iter().all(|path| !path.exists()));
    fs::remove_file(&sample_file).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][1]["audioClips"][0]["active"],
        false
    );
    let saved_root = path.canonicalize().unwrap();
    for index in 3..7 {
        let clip = &reopened.manifest()["tracks"][index]["audioClips"][0];
        assert_eq!(clip["sourceOffsetFrames"], 99_225.25);
        assert!(
            reopened
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap()
                .canonicalize()
                .unwrap()
                .starts_with(&saved_root)
        );
    }
    assert_pcm_matches(&render(&reopened), &original_mix, 8e-7);
}

#[test]
fn f0938_warped_stems_keep_source_frames_and_authored_play_window() {
    let (scratch, mut session, original) = fixture(8000, |clip| {
        clip["warpEnabled"] = json!(1);
        clip["warpMode"] = json!(5);
        clip["warpPlayStart"] = json!(1.5);
        clip["warpPlayEnd"] = json!(3.0);
        clip["warpMarkers"] = json!([
            {"src": 18000, "beat": 0.5}, {"src": 20000, "beat": 2.0}, {"src": 22000, "beat": 4.0}
        ]);
    });
    let expected = render(session.document());
    let shape = source(&session).clip().clone();
    let prepared = edit(source(&session), &Cancellation::default(), |input| {
        assert_eq!(input.sample_rate, 8000);
        assert_eq!(input.frames, original.frames);
        synthetic_stems(input)
    });
    prepared.commit(&mut session).unwrap();
    for track in &session.document().manifest()["tracks"].as_array().unwrap()[3..7] {
        let clip = &track["audioClips"][0];
        let mut shape = shape.clone();
        shape["name"] = clip["name"].clone();
        shape["sample"] = clip["sample"].clone();
        assert_eq!(*clip, shape);
        let path = session
            .document()
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let stem = Audio::read(&path).unwrap();
        assert_eq!(stem.sample_rate, 8000);
        assert_eq!(stem.frames.len(), original.frames.len());
    }
    assert_pcm_matches(&render(session.document()), &expected, 0.00015);
    let path = scratch.path().join("warped.nota");
    let saved = ndms_storage::save_as(session.document(), &path).unwrap();
    drop(session);
    assert_pcm_matches(&render(&saved), &expected, 0.00015);
}

#[test]
fn f0938_bad_model_result_and_stale_preview_leave_source_and_history_unchanged() {
    let (scratch, mut session, _) = fixture(8000, |_| {});
    let sample = scratch.path().join("mix.wav");
    let bytes = fs::read(&sample).unwrap();
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let token = Cancellation::default();
    let failed = prepare_clip_stems(
        source(&session),
        &mut Job {
            cancellation: &token,
            progress: &mut |_| {},
        },
        |audio, _| {
            let mut stems = synthetic_stems(audio);
            stems.tracks[2].frames.pop();
            Ok(stems)
        },
    );
    assert!(failed.is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());

    let stale = edit(source(&session), &token, synthetic_stems);
    session
        .apply(
            stamp,
            &[Command::RenameTrack {
                track: session.track_id(1).unwrap(),
                name: "Changed".into(),
            }],
        )
        .unwrap();
    let after = session.stamp();
    assert!(matches!(
        stale.commit(&mut session),
        Err(ndms_session::SessionError::Stale { .. })
    ));
    assert_eq!(session.stamp(), after);
    let mut renamed = before.clone();
    renamed["tracks"][1]["name"] = json!("Changed");
    assert_eq!(session.document().manifest(), &renamed);
    session.undo(after).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert!(!session.can_undo());
    assert_eq!(fs::read(&sample).unwrap(), bytes);
}

fn extend_wav(path: &Path, frames: usize) {
    use std::io::{Seek, SeekFrom, Write};
    let mut file = fs::OpenOptions::new().write(true).open(path).unwrap();
    let data_bytes = u32::try_from(frames * 8).unwrap();
    file.seek(SeekFrom::Start(4)).unwrap();
    file.write_all(&(data_bytes + 36).to_le_bytes()).unwrap();
    file.seek(SeekFrom::Start(40)).unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();
    file.set_len(u64::from(data_bytes) + 44).unwrap();
}

#[test]
fn f0938_uses_the_processed_range_including_context_for_the_ten_minute_limit() {
    const RATE: usize = 44100;
    for (seconds, start, length, warp, accepted) in [
        (30, 0, 0, false, true),
        (31, 0, 0, false, true),
        (600, 0, 0, false, true),
        (601, 0, 0, false, false),
        (700, 50, 598 * RATE, false, true),
        (700, 50, 598 * RATE + 1, false, false),
        (700, 50, RATE, true, false),
    ] {
        let (scratch, session, _) = fixture(RATE as u32, |clip| {
            clip["sourceOffsetFrames"] = json!(start * RATE);
            clip["lengthFrames"] = json!(length);
            if warp {
                clip["warpEnabled"] = json!(1);
                clip["warpBeats"] = json!(10);
            }
        });
        extend_wav(&scratch.path().join("mix.wav"), seconds * RATE);
        let cancellation = Cancellation::default();
        let mut requested = None;
        let result = prepare_clip_stems(
            source(&session),
            &mut Job {
                cancellation: &cancellation,
                progress: &mut |p| {
                    requested = Some(p.total);
                    cancellation.cancel();
                },
            },
            |_, _| panic!("cancelled before model loading"),
        );
        if accepted {
            assert_eq!(
                requested,
                Some((seconds.min(600) * RATE) as u64),
                "{seconds}s"
            );
            assert!(matches!(
                result,
                Err(ClipError::Analysis(AnalysisError::Cancelled))
            ));
        } else {
            assert!(requested.is_none());
            assert!(matches!(result, Err(ClipError::InvalidInput(_))));
        }
        assert!(!session.can_undo());
    }
}

#[test]
fn f0938_six_minute_source_keeps_full_length_silent_edges_and_a_ten_second_trim() {
    const RATE: usize = 48_000;
    const TOTAL: usize = RATE * 360;
    let (scratch, mut session, _) = fixture(RATE as u32, |clip| {
        clip["sourceOffsetFrames"] = json!(2 * RATE);
        clip["lengthFrames"] = json!(10 * RATE);
    });
    let path = scratch.path().join("mix.wav");
    extend_wav(&path, TOTAL);
    let original = session.document().manifest().clone();
    let change = edit(source(&session), &Cancellation::default(), |input| {
        assert_eq!(input.frames.len(), 12 * RATE);
        synthetic_stems(input)
    });
    change.commit(&mut session).unwrap();
    let saved =
        ndms_storage::save_as(session.document(), &scratch.path().join("trim.nota")).unwrap();
    for doc in [session.document(), &saved] {
        for track in &doc.manifest()["tracks"].as_array().unwrap()[3..7] {
            let clip = &track["audioClips"][0];
            assert_eq!(clip["sourceOffsetFrames"], 2 * RATE);
            assert_eq!(clip["lengthFrames"], 10 * RATE);
            let file = doc
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap();
            if std::ptr::eq(doc, session.document()) {
                assert!(doc.streamed_sample(&file).is_some());
            }
            let mut reader = ndms_media::WavReader::open(fs::File::open(file).unwrap()).unwrap();
            assert_eq!(reader.sample_rate(), RATE as u32);
            assert_eq!(reader.len(), TOTAL);
            let mut block = [[0.0; 2]; 256];
            for position in [RATE - 256, 2 * RATE, 13 * RATE, TOTAL - 256] {
                assert_eq!(
                    reader.read_frames(position, &mut block).unwrap(),
                    block.len()
                );
                assert_eq!(block.iter().any(|f| *f != [0.0; 2]), position == 2 * RATE);
            }
        }
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(fs::metadata(path).unwrap().len(), (TOTAL * 8 + 44) as u64);
}

fn desktop(session: &ProjectSession) -> (Desktop, Context) {
    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.style_mut(|style| style.animation_time = 0.0);
    let mut app = Desktop::empty(None, Vec::new());
    app.workspace = Some(Workspace::new(session.document().clone(), &ctx, false));
    (app, ctx)
}

fn frame(app: &mut Desktop, ctx: &Context, events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 960.0),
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

fn node<'a>(
    output: &'a FullOutput,
    label: &str,
) -> Option<(accesskit::NodeId, &'a accesskit::Node)> {
    output
        .platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node)))
}

fn click(id: accesskit::NodeId) -> Event {
    Event::AccessKitActionRequest(accesskit::ActionRequest {
        target: id,
        action: accesskit::Action::Click,
        data: None,
    })
}

fn open_context(app: &mut Desktop, ctx: &Context, view: &FullOutput, label: &str) -> FullOutput {
    let bounds = node(view, label).unwrap().1.bounds().unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) / 2.0).min(bounds.x0 + 40.) as f32,
        ((bounds.y0 + bounds.y1) / 2.0) as f32,
    );
    let pointer = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(app, ctx, vec![Event::PointerMoved(pos), pointer(true)]);
    frame(app, ctx, vec![pointer(false)]);
    frame(app, ctx, vec![])
}

#[test]
fn f0938_clip_context_requires_verified_demucs_instead_of_another_model() {
    let (scratch, session, _) = fixture(8000, |_| {});
    let (mut app, ctx) = desktop(&session);
    app.analysis.assets = Some(Assets {
        folder: scratch.path().to_owned(),
        runtime: Some(AssetStatus::Verified),
        pitch: AssetStatus::Verified,
        demucs: AssetStatus::Missing,
        lilt: None,
    });
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let view = frame(&mut app, &ctx, vec![]);
    let midi_menu = open_context(&mut app, &ctx, &view, "Midi clip");
    assert!(node(&midi_menu, "Copy clip").is_some());
    assert!(node(&midi_menu, "Separate Stems").is_none());
    let _ = ctx.run(RawInput::default(), egui::Popup::close_all);

    let view = frame(&mut app, &ctx, vec![]);
    let audio_menu = open_context(&mut app, &ctx, &view, "Mix");
    frame(
        &mut app,
        &ctx,
        vec![click(node(&audio_menu, "Separate Stems").unwrap().0)],
    );
    assert!(app.analysis_visible);
    assert_eq!(app.analysis.operation, Operation::Separation);
    assert!(!app.analysis.converting());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(!app.dirty());
}

fn wait_for_clip(app: &mut Desktop, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.analysis.converting() {
        app.tick_clip_analysis(ctx);
        assert!(Instant::now() < deadline, "analysis worker did not finish");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
#[ignore = "requires the approved local HTDemucs model and runtime"]
fn f0938_context_menu_cancels_then_separates_a_long_trim_from_a_longer_source() {
    const RATE: usize = MODEL_RATE as usize;
    let folder = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS").unwrap();
    let (scratch, seed, _) = fixture(MODEL_RATE, |clip| {
        clip["sourceOffsetFrames"] = json!(2 * RATE);
        clip["lengthFrames"] = json!(32 * RATE);
    });
    let path = scratch.path().join("mix.wav");
    fs::remove_file(&path).unwrap();
    crate::analysis::tests::tone(&path, 440., 36.);
    extend_wav(&path, 700 * RATE);
    let (mut app, ctx) = desktop(&seed);
    app.analysis.assets = Some(
        crate::analysis::jobs::checked_assets(
            folder.into(),
            &mut Job {
                cancellation: &Cancellation::default(),
                progress: &mut |_| {},
            },
        )
        .unwrap(),
    );

    for cancel in [true, false] {
        let view = frame(&mut app, &ctx, vec![]);
        let menu = open_context(&mut app, &ctx, &view, "Mix");
        frame(
            &mut app,
            &ctx,
            vec![click(node(&menu, "Separate Stems").unwrap().0)],
        );
        assert!(app.analysis.converting());
        let deadline = Instant::now() + Duration::from_secs(240);
        let mut cancelled = false;
        while app.analysis.converting() {
            assert!(Instant::now() < deadline, "stem analysis timed out");
            app.tick_clip_analysis(&ctx);
            if cancel
                && !cancelled
                && app.analysis.worker.as_ref().is_some_and(|worker| {
                    worker.progress.lock().unwrap().is_some_and(|p| {
                        p.stage == Stage::Inference && p.completed >= 1 && p.completed < p.total
                    })
                })
            {
                frame(&mut app, &ctx, vec![]);
                let modal = frame(&mut app, &ctx, vec![]);
                frame(
                    &mut app,
                    &ctx,
                    vec![click(node(&modal, "Cancel operation").unwrap().0)],
                );
                cancelled = true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let session = &mut app.workspace.as_mut().unwrap().session;
        if cancel {
            assert!(cancelled);
            assert_eq!(session.document().manifest(), seed.document().manifest());
            assert!(!session.can_undo());
            continue;
        }
        let manifest = session.document().manifest().clone();
        assert_eq!(manifest["tracks"][1]["audioClips"][0]["active"], false);
        for index in 3..7 {
            let clip = &manifest["tracks"][index]["audioClips"][0];
            assert_eq!(clip["sourceOffsetFrames"], 2 * RATE);
            assert_eq!(clip["lengthFrames"], 32 * RATE);
            assert_eq!(clip["startBeat"], 2.25);
            assert_eq!(clip["reversed"], true);
            let file = session
                .document()
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap();
            let mut reader = WavReader::open(fs::File::open(file).unwrap()).unwrap();
            assert_eq!(reader.len(), 700 * RATE);
            for (at, audible) in [
                (RATE - 4096, false),
                (33 * RATE, true),
                (35 * RATE, false),
                (700 * RATE - 4096, false),
            ] {
                let mut part = [[0.; 2]; 4096];
                assert_eq!(reader.read_frames(at, &mut part).unwrap(), part.len());
                assert_eq!(
                    part.iter().flatten().any(|sample| *sample != 0.),
                    audible,
                    "{index} at {at}"
                );
            }
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), seed.document().manifest());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &manifest);
    }
}

#[test]
fn f0938_progress_cancel_discards_late_stems_without_changing_existing_assets() {
    let (scratch, session, _) = fixture(8000, |_| {});
    let (mut app, ctx) = desktop(&session);
    let sample = scratch.path().join("mix.wav");
    let bytes = fs::read(&sample).unwrap();
    let existing = scratch.path().join("Existing.nota");
    fs::create_dir(&existing).unwrap();
    let existing_file = existing.join("untouched");
    fs::write(&existing_file, b"keep this export").unwrap();
    let source = source(&app.workspace.as_ref().unwrap().session);
    let (prepared, ready) = mpsc::channel();
    let (finish, pending) = mpsc::channel();
    app.analysis
        .start(&ctx, Task::Clip(ClipAnalysis::Stems), move |job| {
            let edit =
                prepare_clip_stems(source, job, |audio, _| Ok(synthetic_stems(audio))).unwrap();
            prepared.send(()).unwrap();
            pending
                .recv_timeout(Duration::from_secs(5))
                .map_err(|_| "test did not release the result".to_owned())?;
            Ok(Completed::Clip(Box::new(edit)))
        });
    ready.recv_timeout(Duration::from_secs(5)).unwrap();
    frame(&mut app, &ctx, vec![]);
    let modal = frame(&mut app, &ctx, vec![]);
    frame(
        &mut app,
        &ctx,
        vec![click(node(&modal, "Cancel operation").unwrap().0)],
    );
    assert!(app.analysis.converting());
    finish.send(()).unwrap();
    wait_for_clip(&mut app, &ctx);
    let notice = app.notice.as_ref().unwrap();
    assert!(notice.error && notice.message.contains("analysis was cancelled"));
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest(),
        session.document().manifest()
    );
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
    assert_eq!(fs::read(&sample).unwrap(), bytes);
    assert_eq!(fs::read(&existing_file).unwrap(), b"keep this export");
}

#[test]
fn f0938_folders_are_reverified_before_any_analysis_edit() {
    if ndms_analysis::runtime_pin().is_none() {
        return;
    }
    let (scratch, session, _) = fixture(8000, |_| {});
    let (mut app, ctx) = desktop(&session);
    app.analysis.assets = Some(Assets {
        folder: scratch.path().to_owned(),
        runtime: Some(AssetStatus::Verified),
        pitch: AssetStatus::Missing,
        demucs: AssetStatus::Verified,
        lilt: None,
    });
    let source = &app.workspace.as_ref().unwrap().session;
    app.dispatch(
        Action::AnalyzeAudioClip(
            source.stamp(),
            source.track_id(1).unwrap(),
            0,
            ClipAnalysis::Stems,
        ),
        &ctx,
    );
    assert!(app.analysis.converting());
    wait_for_clip(&mut app, &ctx);
    assert!(app.analysis.assets.is_none());
    assert!(
        app.notice
            .as_ref()
            .is_some_and(|notice| notice.error && notice.message.contains("asset unavailable"))
    );
    assert!(!app.dirty());
}
