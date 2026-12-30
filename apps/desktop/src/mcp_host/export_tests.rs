// SPDX-License-Identifier: AGPL-3.0-only

use std::{fs, path::Path};

use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

use super::{appearance::http_tests, *};
use crate::files::TEST_DESTINATION;

fn project(root: &Path, ctx: &Context) -> Desktop {
    let bundle = root.join("example.nota");
    fs::create_dir(&bundle).unwrap();
    let mut frames = vec![[0.; 2]; 12_000];
    frames[257] = [0.25, -0.5];
    Audio {
        sample_rate: 48_000,
        frames,
    }
    .write_wav(&bundle.join("pulse.wav"))
    .unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([
        {"type":0, "name":"Pulse", "volume":1.0, "audioClips":[{"sample":"pulse.wav", "startBeat":0.25, "active":true}]},
        {"type":0, "name":"Silent", "volume":1.0}
    ]);
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let mut app = http_tests::start(ctx, root, "export", ProjectDocument::open(&bundle).unwrap());
    app.mcp.host.allow_export = true;
    app
}

fn export(
    app: &mut Desktop,
    ctx: &Context,
    args: Value,
    target: Option<&Path>,
    cancel: bool,
) -> (Value, Vec<String>) {
    let tool = if args.get("folder").is_some() {
        "export_stems"
    } else {
        "export_master"
    };
    let mut labels = vec![];
    ctx.enable_accesskit();
    let response = http_tests::call(app, ctx, tool, args, |app| {
        if app.mcp.host.pending.is_some() {
            let frame = ctx.run(Default::default(), |ctx| app.mcp_reviews(ctx));
            for (_, node) in frame.platform_output.accesskit_update.unwrap().nodes {
                if let Some(text) = node.label().or(node.value()) {
                    labels.push(text.to_owned());
                }
            }
            assert!(app.export.is_none());
            if let Some(path) = target {
                TEST_DESTINATION.set(Some(path.to_owned()));
                http_tests::click_review(app, ctx, "Choose destination…");
                assert!(TEST_DESTINATION.take().is_none());
                if cancel {
                    app.cancel_export(None);
                }
            } else {
                http_tests::click_review(app, ctx, "Decline");
            }
        }
        app.tick_export(ctx);
    });
    assert!(app.export.is_none());
    (response, labels)
}

#[test]
fn f2259_offer_the_requested_name_but_write_only_the_owner_selection() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = project(temp.path(), &ctx);
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    let parent = temp.path().join("private-location");
    fs::create_dir(&parent).unwrap();
    let args =
        json!({"path":"Take 1.WAV", "startBeat":0.25, "totalBeats":0.25, "bitDepth":"pcm16"});
    let (declined, labels) = export(&mut app, &ctx, args.clone(), None, false);
    http_tests::assert_declined(&declined);
    assert!(
        labels.iter().any(|s| s == "Suggested file · Take 1.wav"),
        "{labels:?}"
    );
    let mix = parent.join("owner.wav");
    let (accepted, _) = export(&mut app, &ctx, args, Some(&mix), false);
    assert_eq!(http_tests::result(&accepted), "export-1");
    assert!(!accepted.to_string().contains("private-location"));
    let audio = Audio::read(&mix).unwrap();
    assert_eq!(audio.frames.len(), 6000);
    assert_eq!(audio.sample_rate, 48_000);
    assert!(audio.frames[257][0] > 0. && audio.frames[257][1] < 0.);
    assert!(!temp.path().join("Take 1.wav").exists());
    let stems = parent.join("chosen-stems");
    let (reply, labels) = export(
        &mut app,
        &ctx,
        json!({
            "folder":"Take stems", "startBeat":0.25, "totalBeats":0.25, "bitDepth":"pcm16"
        }),
        Some(&stems),
        false,
    );
    assert_eq!(http_tests::result(&reply), 2);
    assert!(
        labels.iter().any(|s| s.contains("“Take stems”")),
        "{labels:?}"
    );
    assert!(!reply.to_string().contains("private-location"));
    let files = fs::read_dir(&stems)
        .unwrap()
        .map(|f| Audio::read(&f.unwrap().path()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|a| a.frames == audio.frames));
    assert!(files.iter().any(|a| a.frames == vec![[0.; 2]; 6000]));
    assert!(!temp.path().join("Take stems").exists());
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

#[test]
fn f2259_picker_reuses_only_the_current_projects_last_successful_parent() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = project(temp.path(), &ctx);
    let parent = temp.path().join("private");
    fs::create_dir(&parent).unwrap();
    let probe = |app: &mut Desktop, expected: Option<&Path>| {
        let reply = http_tests::call(
            app,
            &ctx,
            "export_master",
            json!({"path":"Next", "totalBeats":1}),
            |app| {
                if let Some(request) = app.mcp.host.pending.as_ref() {
                    assert_eq!(app.mcp.host.export_parent(request), expected);
                    http_tests::click_review(app, &ctx, "Decline");
                }
            },
        );
        http_tests::assert_declined(&reply);
        assert!(!reply.to_string().contains("private"));
    };
    probe(&mut app, None);
    let args = json!({"path":"Take.wav", "format":"flac", "totalBeats":0.25, "startBeat":0.25});
    let file = parent.join("owner.flac");
    let (reply, labels) = export(&mut app, &ctx, args, Some(&file), false);
    assert_eq!(http_tests::result(&reply), "export-1");
    assert!(labels.iter().any(|s| s == "Suggested file · Take.flac"));
    assert!(labels.iter().any(|s| s.contains("Flac24")));
    let decoded = ndms_import::decode_with_metadata(&file).unwrap();
    assert_eq!(decoded.metadata.format, ndms_import::InputFormat::Flac);
    assert_eq!(decoded.audio.frames.len(), 6000);
    let stream = fs::read(&file).unwrap();
    let format = u64::from_be_bytes(stream[18..26].try_into().unwrap());
    assert_eq!((format >> 36 & 31) + 1, 24);
    probe(&mut app, Some(&parent));
    let other = temp.path().join("second");
    fs::create_dir(&other).unwrap();
    let args = json!({"folder":"Stems", "format":"mp3", "bitrateKbps":192, "totalBeats":0.25});
    let stems = other.join("stem-files");
    let (reply, labels) = export(&mut app, &ctx, args, Some(&stems), false);
    assert_eq!(http_tests::result(&reply), 2);
    assert!(labels.iter().any(|s| s == "192 kbps"));
    for entry in fs::read_dir(&stems).unwrap() {
        let file = entry.unwrap().path();
        assert_eq!(file.extension().unwrap(), "mp3");
        let decoded = ndms_import::decode_with_metadata(&file).unwrap();
        assert_eq!(decoded.metadata.format, ndms_import::InputFormat::Mp3);
        assert_eq!(decoded.metadata.sample_rate, 48_000);
        assert_eq!(decoded.audio.frames.len(), 6000);
    }
    probe(&mut app, Some(&other));
    fs::rename(&other, temp.path().join("moved")).unwrap();
    fs::create_dir(&other).unwrap();
    probe(&mut app, None);
    let args = json!({"path":"Take", "totalBeats":0.25});
    let (reply, _) = export(&mut app, &ctx, args, Some(&parent.join("other.wav")), false);
    assert_eq!(http_tests::result(&reply), "export-2");
    probe(&mut app, Some(&parent));
    app.mcp.host.allow_export = false;
    assert!(!http_tests::publishes(&mut app, "export_master"));
    app.mcp.host.allow_export = true;
    probe(&mut app, None);
    let (reply, _) = export(
        &mut app,
        &ctx,
        json!({"path":"Last", "totalBeats":0.25}),
        Some(&parent.join("last.wav")),
        false,
    );
    assert_eq!(http_tests::result(&reply), "export-3");
    probe(&mut app, Some(&parent));
    app.workspace
        .as_mut()
        .unwrap()
        .session
        .replace(ProjectDocument::new());
    probe(&mut app, None);
}

#[test]
fn f2259_a_song_of_returns_writes_no_stems_without_a_review() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = project(temp.path(), &ctx);
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":2, "name":"Echo", "volume":1.0}]);
    let song = ProjectDocument::new().with_manifest(manifest).unwrap();
    app.workspace.as_mut().unwrap().session.replace(song);
    app.mcp.host.allow_export = true;
    let args = json!({"folder":"Stems", "totalBeats":1});
    let reply = http_tests::call(&mut app, &ctx, "export_stems", args, |app| {
        assert!(app.mcp.host.pending.is_none());
    });
    assert_eq!(http_tests::result(&reply), 0);
}

#[test]
fn f2259_render_rate_follows_the_output_and_mp3_supported_rates() {
    let mut spec = ExportRequest {
        kind: ExportKind::Master,
        suggested_name: "Pulse".into(),
        start_beat: 0.,
        total_beats: 1.,
        format: RequestedFormat::Wav,
        depth: ExportDepth::Float32,
        bitrate_kbps: 192,
    };
    for format in [
        RequestedFormat::Wav,
        RequestedFormat::Flac,
        RequestedFormat::Mp3,
    ] {
        spec.format = format;
        for (rate, expected) in [
            (None, 48_000),
            (Some(0), 48_000),
            (Some(44_100), 44_100),
            (
                Some(96_000),
                if format == RequestedFormat::Mp3 {
                    48_000
                } else {
                    96_000
                },
            ),
        ] {
            assert_eq!(export_draft(&spec, rate).options.sample_rate, expected);
        }
    }
}

#[test]
fn f2259_reject_paths_and_ambiguous_suggestions_before_review() {
    let temp = tempfile::tempdir().unwrap();
    let ctx = Context::default();
    let mut app = project(temp.path(), &ctx);
    for field in ["path", "folder"] {
        for value in [
            "/elsewhere",
            "../escape",
            r"C:\escape",
            "a/b",
            "a\nb",
            ".",
            " hi",
            "bad.",
            "NUL.wav",
            "a\u{202e}b",
        ] {
            let (reply, labels) = export(
                &mut app,
                &ctx,
                json!({(field):value,"totalBeats":1}),
                None,
                false,
            );
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert!(labels.is_empty(), "{value:?} reached review");
        }
    }
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[test]
fn f2259_cancel_and_collisions_preserve_files_and_stem_directories() {
    for field in ["path", "folder"] {
        let temp = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = project(temp.path(), &ctx);
        let folder = temp.path().join("exports");
        fs::create_dir(&folder).unwrap();
        let target = folder.join("owner.wav");
        let args = json!({(field):"Take", "totalBeats":2048});
        let (cancelled, _) = export(&mut app, &ctx, args, Some(&target), true);
        http_tests::assert_declined(&cancelled);
        assert!(!target.exists());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        let sentinel = if field == "folder" {
            fs::create_dir(&target).unwrap();
            target.join("sentinel")
        } else {
            target.clone()
        };
        fs::write(&sentinel, b"keep").unwrap();
        let (failure, _) = export(
            &mut app,
            &ctx,
            json!({(field):"Take", "totalBeats":1}),
            Some(&target),
            false,
        );
        assert_eq!(failure["result"]["isError"], true);
        assert!(!failure.to_string().contains("owner.wav"));
        assert_eq!(fs::read(sentinel).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }
}
