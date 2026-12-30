// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, thread, time::Instant};

use ndms_analysis::Cancellation;
use ndms_mcp::{McpServer, Toolsets, TransportView};
use ndms_project::ProjectDocument;
use ndms_session::Command;
use serde_json::{Value, json};

use super::*;
use crate::analysis::tests::{mcp_request_at, tone};

#[test]
#[ignore = "requires approved local ONNX model and runtime files"]
fn reviewed_audio_analysis_runs_pinned_models_and_commits_one_edit() {
    let approved = std::env::var_os("NDMS_TEST_ANALYSIS_ASSETS")
        .expect("set the approved asset folder for this test");
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("project-source.wav");
    let mut pcm = tone(&path, 440.0, 32.1);
    for (index, frame) in pcm.frames.iter_mut().enumerate().skip(44100 * 29) {
        let time = index as f64 / 44100.;
        let extra = (0.36 * (time * 659.25 * std::f64::consts::TAU).sin()) as f32;
        *frame = frame.map(|sample| sample + extra);
    }
    fs::remove_file(&path).unwrap();
    pcm.write_wav(&path).unwrap();
    let original = fs::read(&path).unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, path) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 3, "name": "Parent"},
        {"type": 0, "name": "Test tone", "groupId": 0, "audioClips": [{
            "sample": path, "startBeat": 3.25, "sourceOffsetFrames": 441,
            "lengthFrames": pcm.frames.len() - 882, "active": true
        }]},
        {"type": 0, "name": "Untouched"}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let source = session.track_id(1).unwrap();
    let mut panel = AnalysisPanel::default();
    panel.assets = Some(
        jobs::checked_assets(
            approved.into(),
            &mut Job {
                cancellation: &Cancellation::default(),
                progress: &mut |_| {},
            },
        )
        .unwrap(),
    );
    let mut server = McpServer::start_with_toolsets(0, Toolsets::parse("ai").unwrap()).unwrap();
    panel.share_models(&mut server).unwrap();
    panel.sharing.analysis_requests = true;

    let convert = run(
        &mut panel,
        &mut server,
        &mut session,
        "convert_audio_to_midi",
        json!({"trackId": source, "clipIndex": 0, "mode": "melody"}),
        |_, _| {},
    );
    assert_eq!(convert["result"]["isError"], false, "{convert}");
    let receipt = receipt_value(&convert);
    assert_eq!(receipt["trackId"], json!(session.track_id(3).unwrap()));
    assert_eq!(receipt["clipIndex"], 0);
    let project = session.document().manifest();
    let clip = &project["tracks"][3]["midiClips"][0];
    assert_eq!(project["tracks"][3]["instrument"]["kind"], 6);
    assert_eq!(clip["startBeat"], 3.25);
    assert!(
        clip["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["pitch"] == 69)
    );
    assert_eq!(receipt["notes"], clip["notes"].as_array().unwrap().len());
    assert_eq!(project["tracks"][1]["audioClips"][0]["active"], true);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    let harmony = run(
        &mut panel,
        &mut server,
        &mut session,
        "convert_audio_to_midi",
        json!({"trackId": source, "clipIndex": 0, "mode": "harmony"}),
        |_, _| {},
    );
    assert_eq!(harmony["result"]["isError"], false, "{harmony}");
    let track = &session.document().manifest()["tracks"][3];
    let notes = track["midiClips"][0]["notes"].as_array().unwrap();
    assert_eq!(receipt_value(&harmony)["notes"], notes.len());
    for key in [69, 76] {
        assert!(
            notes.iter().any(|note| note["pitch"] == key
                && note["start"].as_f64().unwrap() + note["length"].as_f64().unwrap() > 60.),
            "{notes:?}"
        );
    }
    let snapshot = track.clone();
    session.undo(session.stamp()).unwrap();
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest()["tracks"][3], snapshot);
    session.undo(session.stamp()).unwrap();

    // The original transcribes into the project as it is when the model finishes (AiTools.cs:91-98).
    let edited = run(
        &mut panel,
        &mut server,
        &mut session,
        "convert_audio_to_midi",
        json!({"trackId": source, "clipIndex": 0}),
        |session, _| {
            session
                .apply(
                    session.stamp(),
                    &[Command::RenameTrack {
                        track: source,
                        name: "Changed".into(),
                    }],
                )
                .unwrap();
        },
    );
    assert_eq!(edited["result"]["isError"], false, "{edited}");
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!((tracks.len(), &tracks[1]["name"]), (4, &json!("Changed")));
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }

    let cancelled = run(
        &mut panel,
        &mut server,
        &mut session,
        "separate_stems",
        json!({"trackId": source, "clipIndex": 0}),
        |_, panel| panel.cancel_mcp_analysis(),
    );
    assert_eq!(cancelled["result"]["isError"], true, "{cancelled}");
    assert_eq!(
        session.document().manifest()["tracks"][1]["audioClips"][0]["active"],
        true
    );

    let separation = run(
        &mut panel,
        &mut server,
        &mut session,
        "separate_stems",
        json!({"trackId": source, "clipIndex": 0}),
        |_, _| {},
    );
    assert_eq!(separation["result"]["isError"], false, "{separation}");
    let stems = receipt_value(&separation);
    assert_eq!(stems["groupTrackId"], json!(session.track_id(2).unwrap()));
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks[1]["audioClips"][0]["active"], false);
    assert_eq!(tracks[2]["groupId"], 0);
    assert_eq!(tracks[7]["name"], "Untouched");
    for (index, name) in ["Drums", "Bass", "Other", "Vocals"].into_iter().enumerate() {
        let track = &tracks[index + 3];
        assert_eq!(
            stems["stemTrackIds"][index],
            json!(session.track_id(index + 3).unwrap())
        );
        assert_eq!(track["name"], name);
        assert_eq!(track["groupId"], 2);
        let clip = &track["audioClips"][0];
        assert_eq!(clip["startBeat"], 3.25);
        assert_eq!(clip["sourceOffsetFrames"], 441.0);
        assert_eq!(clip["active"], true);
        let audio = Audio::read(
            &session
                .document()
                .resolve_sample(clip["sample"].as_str().unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(audio.frames.len(), pcm.frames.len());
        assert_eq!(audio.sample_rate, pcm.sample_rate);
        assert!(
            audio.frames[44100 * 31..]
                .iter()
                .flatten()
                .any(|s| s.abs() > 1e-6)
        );
        assert!(
            audio
                .frames
                .iter()
                .flatten()
                .all(|sample| sample.is_finite())
        );
    }
    session.undo(session.stamp()).unwrap();
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[1]["audioClips"][0]["active"], true);
    session.redo(session.stamp()).unwrap();
    let bundle = scratch.path().join("separated.nota");
    ndms_storage::save_as(session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    for index in 3..7 {
        let clip = &reopened.manifest()["tracks"][index]["audioClips"][0];
        assert_eq!(clip["sourceOffsetFrames"], 441.0);
        let saved = reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        assert_eq!(
            WavReader::open(fs::File::open(saved).unwrap())
                .unwrap()
                .len(),
            pcm.frames.len()
        );
    }
    assert_eq!(fs::read(path).unwrap(), original);
}

/// ClipAi.cs:154-162 and AiTools.cs:91-93: only an edit of the clip itself, or another project,
/// makes a finished result useless.
#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn f2262_unrelated_edits_do_not_discard_a_running_analysis() {
    use ndms_session::ClipKind;

    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("tone.wav");
    let pcm = tone(&path, 440.0, 1.0);
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    let clip = json!({"sample":sample,"startBeat":3.25,"lengthFrames":pcm.frames.len()});
    let mut later = clip.clone();
    later["startBeat"] = json!(20);
    manifest["tracks"] = json!([
        {"type":0,"name":"Source","audioClips":[clip, later]},
        {"type":0,"name":"Other"}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let [source, other] = [0, 1].map(|index| session.track_id(index).unwrap());
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("ai,project").unwrap()).unwrap();
    let mut panel = AnalysisPanel::default();
    panel.share_script_fixture_models(&mut server);
    let mut start = |session: &mut ProjectSession, tool: &str, edit: &[Command]| {
        let args = json!({"trackId":source,"clipIndex":1});
        run(
            &mut panel,
            &mut server,
            session,
            tool,
            args,
            |session, _| {
                session.apply(session.stamp(), edit).unwrap();
            },
        )
    };
    let rename = |track, name: &str| Command::RenameTrack {
        track,
        name: name.into(),
    };
    let first = session.clip_id(source, ClipKind::Audio, 0).unwrap();
    let analysed = session.clip_id(source, ClipKind::Audio, 1).unwrap();

    let reply = start(
        &mut session,
        "convert_audio_to_midi",
        &[
            rename(other, "Edited"),
            Command::DeleteClip { clip: analysed },
        ],
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks[1]["name"], "Edited");
    assert_eq!(tracks[0]["audioClips"].as_array().unwrap().len(), 1);
    // The notes start where the clip was read.
    assert_eq!(tracks[2]["midiClips"][0]["startBeat"], 20.);
    assert_eq!(receipt_value(&reply)["trackId"], json!(session.track_id(2)));
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }

    // The clip keeps its identity when an earlier clip of its track goes away.
    let reply = start(
        &mut session,
        "separate_stems",
        &[rename(source, "Voice"), Command::DeleteClip { clip: first }],
    );
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    let tracks = &session.document().manifest()["tracks"];
    assert_eq!(tracks.as_array().unwrap().len(), 7);
    assert_eq!(tracks[0]["audioClips"][0]["active"], false);
    assert_eq!(tracks[1]["name"], "Voice Stems");
    assert_eq!(tracks[2]["audioClips"][0]["startBeat"], 20);
    assert_eq!(
        receipt_value(&reply)["groupTrackId"],
        json!(session.track_id(1))
    );
    for _ in 0..2 {
        session.undo(session.stamp()).unwrap();
    }

    let before = session.document().manifest()["tracks"]
        .as_array()
        .unwrap()
        .len();
    for edit in [
        Command::DeleteClip { clip: analysed },
        Command::SetClipGain {
            clip: analysed,
            gain: 0.5,
        },
    ] {
        let reply = start(&mut session, "separate_stems", &[edit]);
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        assert!(reply.to_string().contains("The clip changed"), "{reply}");
        let tracks = session.document().manifest()["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), before);
        session.undo(session.stamp()).unwrap();
    }
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn f2262_a_transcription_without_notes_keeps_its_reason_after_an_edit() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("silence.wav");
    let silence = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.0; 2]; 4_800],
    };
    silence.write_wav_with_channels(&path, 1).unwrap();
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    let clip = json!({"sample":sample,"startBeat":0,"lengthFrames":4_800});
    manifest["tracks"] = json!([{"type":0,"name":"Source","audioClips":[clip]}]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(0).unwrap();
    let mut server =
        McpServer::start_with_toolsets(0, Toolsets::parse("ai,project").unwrap()).unwrap();
    let mut panel = AnalysisPanel::default();
    panel.share_script_fixture_models(&mut server);
    let reply = run(
        &mut panel,
        &mut server,
        &mut session,
        "convert_audio_to_midi",
        json!({"trackId":track,"clipIndex":0}),
        |session, _| {
            let name = "Edited".into();
            let edit = [Command::RenameTrack { track, name }];
            session.apply(session.stamp(), &edit).unwrap();
        },
    );
    assert!(reply.to_string().contains("No notes were found"), "{reply}");
    let tracks = session.document().manifest()["tracks"].as_array().unwrap();
    assert_eq!((tracks.len(), &tracks[0]["name"]), (1, &json!("Edited")));
}

fn receipt_value(reply: &Value) -> Value {
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn run(
    panel: &mut AnalysisPanel,
    server: &mut McpServer,
    session: &mut ProjectSession,
    name: &str,
    args: Value,
    after_approval: impl FnOnce(&mut ProjectSession, &mut AnalysisPanel),
) -> Value {
    let ctx = Context::default();
    let timeout = Duration::from_secs(240);
    let deadline = Instant::now() + timeout;
    let stamp = session.stamp();
    panel.sync_analysis_requests(server, stamp);
    let address = server.local_addr();
    let mut after_approval = Some(after_approval);
    thread::scope(|scope| {
        let caller = scope.spawn(move || {
            mcp_request_at(
                address,
                "tools/call",
                json!({
                    "name": name, "arguments": args, "_meta": {"ndms.dev/expectedStamp": stamp},
                }),
                timeout,
            )
        });
        while (!caller.is_finished() || panel.worker.is_some()) && Instant::now() < deadline {
            server.poll_with_host_requests(
                session,
                TransportView::default(),
                |_, _| unreachable!(),
                |_, _| unreachable!(),
                |session, request| panel.submit_mcp_analysis(request, session),
            );
            if let Some(request) = panel.mcp.pending.take() {
                let HostAction::Analysis(action) = *request.action() else {
                    unreachable!()
                };
                let clip = session
                    .prepare_audio_clip_analysis(stamp, action.track, action.clip_index)
                    .unwrap();
                panel.start_mcp_analysis(&ctx, request, clip, action.kind);
                after_approval.take().unwrap()(session, panel);
            }
            panel.sync_mcp(server).unwrap();
            // The owner shares the project history, whose view follows every revision.
            if server.has_toolset("project") {
                let view = ndms_mcp::ProjectHistoryView {
                    stamp: session.stamp(),
                    saved: false,
                    saves_in_place: false,
                    history_enabled: true,
                    allow_requests: true,
                    allow_annotation: false,
                    versions: Vec::new().into(),
                };
                server.set_project_history(Some(view)).unwrap();
            }
            panel.tick_mcp_analysis(&ctx, session, false);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(after_approval.is_none());
        caller.join().unwrap()
    })
}

#[test]
fn transcription_reads_thirty_million_source_frames_and_keeps_the_clip_duration() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("sparse.wav");
    let mut file = fs::File::create(&path).unwrap();
    Audio::write_wav_header(&mut file, 48_000, 30_000_200, 2).unwrap();
    file.set_len(44 + 30_000_200 * 8).unwrap();
    drop(file);
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample": sample, "startBeat": 0, "sourceOffsetFrames":100, "lengthFrames":30_000_001
    }]}]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let clip = session
        .prepare_audio_clip_analysis(session.stamp(), session.track_id(0).unwrap(), 0)
        .unwrap();
    let (_, range, beats) = read_clip(
        &clip,
        &mut Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        },
    )
    .unwrap();
    assert_eq!(range, 100..30_000_100);
    assert!((beats - 30_000_001. * 2. / 48_000.).abs() < 1e-9);
}

#[test]
fn warped_audio_analysis_uses_the_same_play_window_as_the_arrangement() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("warped-source.wav");
    let pcm = tone(&path, 440.0, 1.1);
    let document = ProjectDocument::new()
        .with_sample_file(scratch.path(), &path)
        .unwrap();
    let (_, sample) = document.sample_files().next().unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 0, "audioClips": [
            {"sample": sample, "startBeat": 2, "warpEnabled": 1, "warpBeats": 8,
             "warpMarkers": [{"src": 0, "beat": 0}, {"src": pcm.frames.len(), "beat": 5}],
             "warpPlayStart": 1.5, "warpPlayEnd": 4.5},
            {"sample": sample, "startBeat": 6, "warpEnabled": 1,
             "warpMarkers": [{"src": 0, "beat": 0}, {"src": pcm.frames.len(), "beat": 5}]}
        ]}
    ]);
    let session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let assets = crate::song::Assets::load(session.document(), &Context::default());
    let song = crate::song::Song::read(&session, &assets);
    let track = session.track_id(0).unwrap();
    let cancellation = Cancellation::default();
    let mut job = Job {
        cancellation: &cancellation,
        progress: &mut |_| {},
    };
    for (index, expected) in [3.0, 5.0].into_iter().enumerate() {
        let clip = session
            .prepare_audio_clip_analysis(session.stamp(), track, index)
            .unwrap();
        let (_, range, beats) = read_clip(&clip, &mut job).ok().unwrap();
        assert_eq!(beats, expected);
        let shown = &song.tracks[0].clips[index];
        assert_eq!(shown.end - shown.start, expected);
        assert_eq!(range, 0..pcm.frames.len());
    }
}

// NUL cannot name an actual asset folder. Only inference is replaced in this fixture.
pub(in crate::analysis) const SCRIPT_FIXTURE: &str = "\0script-analysis";

impl AnalysisPanel {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn share_script_fixture_models(&mut self, server: &mut McpServer) {
        use ndms_analysis::AssetStatus::Verified;
        self.assets = Some(jobs::Assets {
            folder: SCRIPT_FIXTURE.into(),
            runtime: Some(Verified),
            pitch: Verified,
            demucs: Verified,
            lilt: None,
        });
        self.share_models(server).unwrap();
        self.sharing.analysis_requests = true;
    }
}

pub(in crate::analysis) fn synthetic_notes(audio: &Audio) -> Vec<Note> {
    if audio.frames.iter().any(|frame| frame[0] != 0.) {
        vec![
            Note {
                start_seconds: 0.,
                end_seconds: 0.15,
                midi: 69,
                amplitude: 0.8,
            },
            Note {
                start_seconds: 0.04,
                end_seconds: 0.15,
                midi: 72,
                amplitude: 0.4,
            },
        ]
    } else {
        Vec::new()
    }
}
