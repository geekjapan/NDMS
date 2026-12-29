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
    let pcm = tone(&path, 440.0, 1.1);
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

    let stale = run(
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
    assert_eq!(stale["result"]["isError"], true, "{stale}");
    assert_eq!(
        session.document().manifest()["tracks"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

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
    assert_eq!(fs::read(path).unwrap(), original);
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
    let timeout = Duration::from_secs(90);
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
            panel.tick_mcp_analysis(&ctx, session, false);
            thread::sleep(Duration::from_millis(2));
        }
        assert!(after_approval.is_none());
        caller.join().unwrap()
    })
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
        let (audio, beats) = read_clip(&clip, &mut job).ok().unwrap();
        assert_eq!(beats, expected);
        let shown = &song.tracks[0].clips[index];
        assert_eq!(shown.end - shown.start, expected);
        assert_eq!(audio.frames.len(), pcm.frames.len());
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

pub(in crate::analysis) fn synthetic_output(model: Model, audio: &Audio) -> Output {
    match model {
        Model::HtDemucs => {
            Output::Stems(crate::analysis::clip_stems::tests::synthetic_stems(audio))
        }
        Model::BasicPitch => {
            let notes = if audio.frames.iter().any(|frame| frame[0] != 0.) {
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
            };
            Output::Midi(notes)
        }
    }
}
