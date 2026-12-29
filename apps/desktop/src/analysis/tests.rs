// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_analysis::{AnalysisError, AssetStatus, Cancellation, Job, Model, Stage, runtime_pin};
use ndms_media::Audio;

use super::jobs::{self, Operation, Output};

pub(super) mod workflow;

pub(super) fn tone(path: &Path, frequency: f64, length: f64) -> Audio {
    let sample_rate = 44_100;
    let frames = (0..(length * f64::from(sample_rate)) as usize)
        .map(|index| {
            let seconds = index as f64 / f64::from(sample_rate);
            let envelope = ((seconds - 0.15) * 80.0)
                .min((length - seconds) * 70.0)
                .clamp(0.0, 1.0);
            let phase = seconds * frequency * std::f64::consts::TAU;
            let value = (envelope * 0.5 * (phase.sin() + 0.18 * (2.0 * phase).sin())) as f32;
            [value; 2]
        })
        .collect();
    let audio = Audio {
        sample_rate,
        frames,
    };
    audio.write_wav(path).unwrap();
    audio
}

#[test]
fn similarity_ranks_selected_calibration_and_preserves_inputs() {
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.wav");
    let nearby = scratch.path().join("nearby.wav");
    let distant = scratch.path().join("distant.wav");
    let broken = scratch.path().join("broken.wav");
    tone(&source, 440.0, 1.0);
    tone(&nearby, 442.0, 1.0);
    tone(&distant, 4000.0, 1.0);
    fs::write(&broken, b"not audio").unwrap();
    let pristine = fs::read(&source).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let output = jobs::run(
        Operation::Similarity,
        &source,
        &[distant, source.clone(), nearby, broken],
        None,
        &mut job,
    )
    .unwrap();
    let Output::Matches { rows, skipped, .. } = output else {
        panic!("expected similarity results")
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "nearby.wav");
    assert_eq!(rows[1].name, "distant.wav");
    assert!(rows[0].distance < rows[1].distance);
    assert_eq!(skipped, 2);
    assert_eq!(fs::read(source).unwrap(), pristine);
}

#[test]
fn compressed_calibration_uses_the_same_analysis_input() {
    let pulse_flac = include_bytes!("../../../../crates/import/tests/fixtures/impulses.flac");
    let pulse_mp3 = include_bytes!("../../../../crates/import/tests/fixtures/impulses.mp3");
    let scratch = tempfile::tempdir().unwrap();
    let flac = scratch.path().join("pulse.flac");
    let mp3 = scratch.path().join("pulse.mp3");
    fs::write(&flac, pulse_flac).unwrap();
    fs::write(&mp3, pulse_mp3).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let result = jobs::run(Operation::Similarity, &flac, &[mp3], None, &mut job).unwrap();
    let Output::Matches { rows, skipped, .. } = result else {
        panic!("expected similarity results")
    };
    assert_eq!(skipped, 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "pulse.mp3");
    assert!(rows[0].distance.is_finite());
}

#[test]
fn standalone_stems_use_the_same_duration_limit_before_model_loading() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("standalone.wav");
    for frames in [4_799, 48_000 * 600, 48_000 * 600 + 1] {
        let mut file = fs::File::create(&path).unwrap();
        Audio::write_wav_header(&mut file, 48_000, frames, 2).unwrap();
        file.set_len(44 + frames as u64 * 8).unwrap();
        drop(file);
        let cancel = Cancellation::default();
        let result = jobs::run(
            Operation::Separation,
            &path,
            &[],
            Some(scratch.path()),
            &mut Job {
                cancellation: &cancel,
                progress: &mut |p| {
                    if p.completed > 0 && frames >= 48_000 * 600 {
                        cancel.cancel();
                    }
                },
            },
        );
        match frames {
            4_799 => assert!(
                matches!(result, Err(AnalysisError::Audio(message)) if message.contains("short"))
            ),
            28_800_000 => assert!(matches!(result, Err(AnalysisError::Cancelled))),
            _ => assert!(
                matches!(result,Err(AnalysisError::Audio(message)) if message.contains("10 minutes"))
            ),
        }
    }
}

#[test]
fn incomplete_assets_and_cancelled_audio_do_not_enable_inference() {
    let scratch = tempfile::tempdir().unwrap();
    fs::write(scratch.path().join(Model::BasicPitch.pin().name), b"broken").unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let assets = jobs::checked_assets(scratch.path().to_owned(), &mut job).unwrap();
    assert_eq!(assets.runtime, runtime_pin().map(|_| AssetStatus::Missing));
    assert!(matches!(
        assets.pitch,
        AssetStatus::LengthMismatch { actual: 6, .. }
    ));
    assert_eq!(assets.demucs, AssetStatus::Missing);
    assert!(!assets.ready(Model::BasicPitch) && !assets.ready(Model::HtDemucs));
    let source = scratch.path().join("source.wav");
    tone(&source, 440.0, 1.0);
    let before = fs::read(&source).unwrap();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |progress| {
            if progress.stage == Stage::PrepareAudio && progress.completed > 0 {
                cancellation.cancel();
            }
        },
    };
    assert!(matches!(
        jobs::run(
            Operation::Separation,
            &source,
            &[],
            Some(&assets.folder),
            &mut job
        ),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(fs::read(source).unwrap(), before);
}

#[test]
fn lilt_analysis_folder_rechecks_named_local_assets_before_loading() {
    let scratch = tempfile::tempdir().unwrap();
    let folder = scratch.path();
    let vibrato = folder.join("LILT_Vibrato_v1.onnx");
    let expression = folder.join("LILT_Expression_v2.onnx");
    fs::write(&vibrato, []).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let mut panel = super::AnalysisPanel::default();
    let assets = jobs::checked_assets(folder.to_owned(), &mut job).unwrap();
    let pins = ndms_analysis::lilt::decoder_pins();
    let pair = ndms_analysis::lilt::DecoderPair::configured();
    assert_eq!(
        assets.lilt,
        pins.map(|[vibrato, _]| [
            AssetStatus::LengthMismatch {
                expected: vibrato.bytes,
                actual: 0
            },
            AssetStatus::Missing,
        ])
    );
    panel.assets = Some(assets);
    assert!(panel.lilt_models().is_none());

    let Some(runtime) = runtime_pin() else {
        assert!(matches!(
            jobs::open_lilt(folder, pair.as_ref(), &mut job),
            Err(AnalysisError::Runtime)
        ));
        return;
    };
    fs::write(folder.join(runtime.library.name), []).unwrap();
    let Some([vibrato_pin, _]) = pins else {
        assert!(matches!(
            jobs::open_lilt(folder, pair.as_ref(), &mut job),
            Err(AnalysisError::Asset(AssetStatus::InvalidPin))
        ));
        return;
    };
    assert!(matches!(
        jobs::open_lilt(folder, pair.as_ref(), &mut job),
        Err(AnalysisError::Asset(AssetStatus::Missing))
    ));
    fs::create_dir(&expression).unwrap();
    assert!(matches!(
        jobs::open_lilt(folder, pair.as_ref(), &mut job),
        Err(AnalysisError::Asset(AssetStatus::NotAFile))
    ));
    fs::remove_dir(&expression).unwrap();
    fs::write(&expression, []).unwrap();
    assert!(matches!(
        jobs::open_lilt(folder, pair.as_ref(), &mut job),
        Err(AnalysisError::Asset(AssetStatus::LengthMismatch { expected, actual: 0 }))
            if expected == vibrato_pin.bytes
    ));
    // The offline configured build pins the two synthetic byte sequences below.
    if let Some([vibrato, expression]) = pins
        && vibrato.bytes == 3
        && vibrato.sha256.eq_ignore_ascii_case(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        )
        && expression.bytes == 5
        && expression.sha256.eq_ignore_ascii_case(
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        )
    {
        fs::write(folder.join(vibrato.name), b"abc").unwrap();
        fs::write(folder.join(expression.name), b"hello").unwrap();
        let assets = jobs::checked_assets(folder.to_owned(), &mut job).unwrap();
        assert_eq!(assets.lilt, Some([AssetStatus::Verified; 2]));
        panel.assets = Some(assets);
        assert!(panel.lilt_models().is_none());
        assert!(matches!(
            jobs::open_lilt(folder, pair.as_ref(), &mut job),
            Err(AnalysisError::Asset(AssetStatus::LengthMismatch { expected, actual: 0 }))
                if expected == runtime.library.bytes
        ));
    }
    cancellation.cancel();
    assert!(matches!(
        jobs::open_lilt(folder, pair.as_ref(), &mut job),
        Err(AnalysisError::Cancelled)
    ));
}

#[test]
#[ignore = "requires approved local ONNX model and runtime files"]
fn real_pinned_models_create_editable_projects_and_leave_originals_intact() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS")
        .expect("set the approved asset folder for this test");
    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("source.wav");
    let original_audio = tone(&source, 440.0, 1.1);
    let original_bytes = fs::read(&source).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    let assets = jobs::checked_assets(approved.into(), &mut job).unwrap();
    assert!(assets.ready(Model::BasicPitch));
    assert!(assets.ready(Model::HtDemucs));

    let transcription = jobs::run(
        Operation::Transcription,
        &source,
        &[],
        Some(&assets.folder),
        &mut job,
    )
    .unwrap();
    let Output::Midi(notes) = &transcription else {
        panic!("expected transcription")
    };
    assert!(notes.iter().any(|note| note.midi == 69
        && (note.start_seconds - 0.15).abs() < 0.2
        && note.end_seconds > 0.65));
    let midi_project = scratch.path().join("midi.nota");
    jobs::save(&transcription, &midi_project, &cancellation).unwrap();
    let midi_document = ndms_project::ProjectDocument::open(&midi_project).unwrap();
    let midi_events = midi_document.manifest()["tracks"][0]["midiClips"][0]["notes"]
        .as_array()
        .unwrap();
    assert!(midi_events.iter().any(|note| note["pitch"] == 69));

    let separation = jobs::run(
        Operation::Separation,
        &source,
        &[],
        Some(&assets.folder),
        &mut job,
    )
    .unwrap();
    let Output::Stems(stems) = &separation else {
        panic!("expected stereo stems")
    };
    let mut audible = false;
    for asset in stems.iter() {
        let stem = Audio::read(asset.path()).unwrap();
        assert_eq!(stem.sample_rate, original_audio.sample_rate);
        assert_eq!(stem.frames.len(), original_audio.frames.len());
        assert!(stem.frames.iter().flatten().all(|s| s.is_finite()));
        audible |= stem.frames.iter().flatten().any(|s| s.abs() > 1e-4);
    }
    assert!(audible);
    let stem_project = scratch.path().join("stems.nota");
    jobs::save(&separation, &stem_project, &cancellation).unwrap();
    let stem_document = ndms_project::ProjectDocument::open(&stem_project).unwrap();
    let tracks = stem_document.manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    for (track, name) in tracks.iter().zip(["Drums", "Bass", "Other", "Vocals"]) {
        assert_eq!(track["name"], name);
        assert_eq!(
            track["audioClips"][0]["lengthFrames"],
            original_audio.frames.len()
        );
    }

    let marker = stem_project.join("existing-content");
    fs::write(&marker, b"keep this output").unwrap();
    assert!(jobs::save(&separation, &stem_project, &cancellation).is_err());
    let cancel_inference = Cancellation::default();
    let mut job = Job {
        cancellation: &cancel_inference,
        progress: &mut |progress| {
            if progress.stage == Stage::Inference {
                cancel_inference.cancel();
            }
        },
    };
    assert!(matches!(
        jobs::run(
            Operation::Separation,
            &source,
            &[],
            Some(&assets.folder),
            &mut job
        ),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(fs::read(marker).unwrap(), b"keep this output");
    assert_eq!(fs::read(source).unwrap(), original_bytes);

    let mut panel = super::AnalysisPanel::default();
    let _ = panel.assets.replace(assets);
    let mut server =
        ndms_mcp::McpServer::start_with_toolsets(0, ndms_mcp::Toolsets::parse("ai").unwrap())
            .unwrap();
    assert!(!has_tool(&server, "list_ai_models"));
    panel.share_models(&mut server).unwrap();
    let inventory = mcp_tool_value(&server, "list_ai_models", serde_json::json!({}));
    assert_eq!(inventory[0]["installed"], true);
    assert_eq!(inventory[1]["installed"], true);
    assert!(!inventory.to_string().contains("onnx"));
    panel.revoke_model_sharing();
    panel.sync_mcp(&mut server).unwrap();
    assert!(!has_tool(&server, "list_ai_models"));
    panel.share_models(&mut server).unwrap();
    drop(server);
    panel.clear_mcp();
    let mut restarted =
        ndms_mcp::McpServer::start_with_toolsets(0, ndms_mcp::Toolsets::parse("ai").unwrap())
            .unwrap();
    panel.sync_mcp(&mut restarted).unwrap();
    assert!(!has_tool(&restarted, "list_ai_models"));
    panel.share_models(&mut restarted).unwrap();
    panel.invalidate_model_sharing();
    panel.sync_mcp(&mut restarted).unwrap();
    assert!(!has_tool(&restarted, "list_ai_models"));
    assert!(panel.share_models(&mut restarted).is_err());
}

#[test]
fn mcp_sample_grant_shares_only_opaque_candidate_metadata_and_expires() {
    use crate::analysis::{AnalysisPanel, Completed, Task};
    use ndms_mcp::{McpServer, Toolsets};
    use serde_json::json;
    use std::time::{Duration, Instant};

    struct Storage<'a>(&'a Path);
    impl eframe::Storage for Storage<'_> {
        fn get_string(&self, key: &str) -> Option<String> {
            fs::read_to_string(self.0.join(key)).ok()
        }

        fn set_string(&mut self, key: &str, value: String) {
            fs::write(self.0.join(key), value).unwrap();
        }

        fn flush(&mut self) {}
    }

    const PRIVATE_DIR: &str = "ndms_p27_candidates_82179";
    let scratch = tempfile::tempdir().unwrap();
    let private = scratch.path().join(PRIVATE_DIR);
    fs::create_dir(&private).unwrap();
    let source = private.join("local_source.wav");
    let nearby = private.join("local_nearby.wav");
    let version = private.join("local_version.wav");
    let distant = private.join("local_distant.wav");
    tone(&source, 440.0, 1.0);
    tone(&nearby, 442.0, 1.1);
    tone(&version, 447.0, 1.2);
    tone(&distant, 4000.0, 1.3);

    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("library").unwrap()).unwrap();
    let mut analysis = AnalysisPanel::default();
    assert!(analysis.share_samples(&mut server).is_err());
    assert!(!has_tool(&server, "search_samples"));
    assert!(!has_tool(&server, "list_ai_models"));
    analysis.start(
        &eframe::egui::Context::default(),
        Task::Analyze,
        move |job| {
            jobs::run(
                Operation::Similarity,
                &source,
                &[nearby, version, distant],
                None,
                job,
            )
            .map(Completed::Analysis)
            .map_err(|err| err.to_string())
        },
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while analysis.worker.is_some() && Instant::now() < deadline {
        analysis.sync_mcp(&mut server).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(analysis.worker.is_none() && analysis.error.is_none());
    assert!(!has_tool(&server, "search_samples"));

    let mut core = McpServer::start_with_toolsets(0, Toolsets::parse("core").unwrap()).unwrap();
    assert_eq!(
        analysis.share_samples(&mut core).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(!has_tool(&core, "search_samples"));
    analysis.share_samples(&mut server).unwrap();
    let shared = mcp_tool_value(&server, "search_samples", json!({}));
    let samples = shared["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 3);
    let anchor = samples
        .iter()
        .find(|sample| sample["name"] == "Sample 1")
        .unwrap();
    let id = anchor["path"].as_str().unwrap();
    assert!(id.starts_with("ndms-sample:"));
    assert_eq!(anchor["durationSec"], 1.1);
    let payload = shared.to_string();
    assert!(!payload.contains("local_"));
    assert!(!payload.contains(".wav"));
    assert!(!payload.contains("timbre"));
    let ranking = mcp_tool_value(
        &server,
        "find_similar_samples",
        json!({"path":id, "count":2}),
    );
    assert_eq!(ranking[0]["name"], "Sample 2");
    assert_eq!(ranking[1]["name"], "Sample 3");
    assert_eq!(
        mcp_tool_value(&server, "get_sample_info", json!({"path":id})),
        *anchor
    );

    analysis.revoke_sample_sharing();
    analysis.sync_mcp(&mut server).unwrap();
    assert!(!has_tool(&server, "search_samples"));
    analysis.share_samples(&mut server).unwrap();
    let old_receipt = mcp_request(
        &server,
        "tools/call",
        json!({"name":"get_sample_info", "arguments":{"path":id}}),
    );
    assert_eq!(old_receipt["result"]["isError"], true);
    let mut app = crate::Desktop::empty(None, vec![]);
    app.analysis = analysis;
    app.mcp.server = Some(server);
    let settings = scratch.path().join("settings");
    fs::create_dir(&settings).unwrap();
    eframe::App::save(&mut app, &mut Storage(&settings));
    assert!(settings.join("preferences").is_file());
    for entry in fs::read_dir(&settings).unwrap() {
        let value = fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!value.contains(PRIVATE_DIR) && !value.contains("local_"));
        assert!(!value.contains("ndms-sample:") && !value.contains("Sample 1"));
    }

    app.analysis.invalidate_sample_sharing();
    let server = app.mcp.server.as_mut().unwrap();
    app.analysis.sync_mcp(server).unwrap();
    assert!(!has_tool(server, "search_samples"));
    assert!(app.analysis.share_samples(server).is_err());
}

fn has_tool(server: &ndms_mcp::McpServer, name: &str) -> bool {
    mcp_request(server, "tools/list", serde_json::json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == name)
}

fn mcp_tool_value(
    server: &ndms_mcp::McpServer,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let result = mcp_request(
        server,
        "tools/call",
        serde_json::json!({"name":name, "arguments":arguments}),
    );
    assert_eq!(result["result"]["isError"], false);
    serde_json::from_str(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn mcp_request(
    server: &ndms_mcp::McpServer,
    method: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    mcp_request_at(
        server.local_addr(),
        method,
        params,
        std::time::Duration::from_secs(5),
    )
}

pub(super) fn mcp_request_at(
    address: std::net::SocketAddr,
    method: &str,
    params: serde_json::Value,
    deadline: std::time::Duration,
) -> serde_json::Value {
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };

    let mut stream = TcpStream::connect_timeout(&address, deadline).unwrap();
    stream.set_read_timeout(Some(deadline)).unwrap();
    stream.set_write_timeout(Some(deadline)).unwrap();
    let payload =
        serde_json::json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}).to_string();
    write!(stream, "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2025-06-18\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{payload}", payload.len()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (header, json) = response.split_once("\r\n\r\n").unwrap();
    assert!(header.starts_with("HTTP/1.1 200 "));
    serde_json::from_str(json).unwrap()
}

#[test]
fn shutdown_cancels_analysis_but_waits_for_its_last_callback() {
    use eframe::egui::{Context, ViewportCommand, ViewportId};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let ctx = Context::default();
    let root = tempfile::tempdir().unwrap();
    let mut app = crate::Desktop::empty(Some(root.path()), vec![]);
    app.replace(ndms_project::ProjectDocument::new(), &ctx);
    let (release, wait) = mpsc::channel();
    let (finished, callback) = mpsc::channel();
    app.analysis.start(&ctx, super::Task::Analyze, move |job| {
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        finished.send(job.cancellation.is_cancelled()).unwrap();
        Err(AnalysisError::Cancelled.to_string())
    });
    app.request_transition(crate::Transition::Quit, &ctx);
    let mut closed = || {
        ctx.run(Default::default(), |ctx| app.poll_shutdown(ctx))
            .viewport_output[&ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Close)
    };
    assert!(!closed());
    release.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !closed() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(callback.try_recv().unwrap());
    assert!(fs::read_dir(root.path()).unwrap().all(|entry| {
        entry
            .unwrap()
            .path()
            .extension()
            .is_none_or(|ext| ext != "log")
    }));
}
