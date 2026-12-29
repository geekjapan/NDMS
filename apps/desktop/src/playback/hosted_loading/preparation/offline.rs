// SPDX-License-Identifier: AGPL-3.0-only

//! Pinned Nota renders in process, so a slow plug-in only makes an export or a freeze slower
//! (AudioExporter.cs:148, TrackFreezer.cs:22).

use super::*;
use crate::files::{ExportJob, ExportMode};
use crate::freeze::Edit;
use ndms_export::{ExportError, ExportFormat, ExportOptions};
use ndms_media::Audio;
use std::path::{Path, PathBuf};

const GAIN: PluginId = PluginId::Vst2(42);
const CLIP: usize = 24_000;

fn ramp(frame: usize) -> f32 {
    (frame % 512 + 1) as f32 / 1024.0
}

/// One beat of audio through each `strips` entry, a run of approved gains that save 0.25.
fn song(ctx: &Context, binary: &ApprovedBinary, strips: &[usize]) -> Desktop {
    let folder = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let project = folder.keep().join("Song.nota");
    fs::create_dir_all(project.join("samples")).unwrap();
    fs::create_dir_all(project.join("plugin-states")).unwrap();
    Audio {
        sample_rate: 48_000,
        frames: (0..CLIP).map(|frame| [ramp(frame), -ramp(frame)]).collect(),
    }
    .write_wav(&project.join("samples/ramp.wav"))
    .unwrap();
    fs::write(project.join("plugin-states/gain.bin"), [64]).unwrap();
    let tracks: Vec<_> = strips
        .iter()
        .map(|&count| {
            let gain = json!({"builtinKind":-1,"pluginId":GAIN,"pluginName":"Synthetic gain",
                "state":"plugin-states/gain.bin","bypassed":false});
            json!({"type":0,"volume":1.0,"devices":vec![gain; count],
                "audioClips":[{"startBeat":0,"sample":"samples/ramp.wav"}]})
        })
        .collect();
    let manifest = json!({"formatVersion":39,"transport":{"bpm":120},"tracks":tracks});
    fs::write(project.join("project.json"), manifest.to_string()).unwrap();
    let mut app = Desktop::empty(None, Vec::new());
    let document = ProjectDocument::open(&project).unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    load(&mut app);
    let session = &app.workspace.as_ref().unwrap().session;
    for (track, &count) in strips.iter().enumerate() {
        let track = session.track_id(track).unwrap();
        for slot in 0..count {
            let device = session.device_id(track, DeviceKind::Audio, slot).unwrap();
            let approval = HostedApproval {
                stamp: session.stamp(),
                track,
                device,
                plugin_id: GAIN,
                binary: Some(binary.clone()),
            };
            app.playback.approve_hosted(session, approval).unwrap();
        }
    }
    app
}

/// Take the samples that the assets read in the background, as each frame does.
fn load(app: &mut Desktop) {
    let workspace = app.workspace.as_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while workspace.assets.validation.is_none() {
        workspace.assets.poll();
        assert!(Instant::now() < deadline, "the arrangement did not load");
        thread::sleep(Duration::from_millis(1));
    }
    workspace.refresh();
}

fn export(app: &Desktop, ctx: &Context, name: &str) -> (ExportJob, PathBuf) {
    let session = &app.workspace.as_ref().unwrap().session;
    let path = std::env::current_dir().unwrap().join(name);
    let options = ExportOptions {
        format: ExportFormat::F32le,
        ..Default::default()
    };
    let plan = app.playback.hosted_plan(session).unwrap();
    assert!(plan.is_active());
    let job = ExportJob::start(
        ctx,
        session.document(),
        path.clone(),
        ExportMode::Mix,
        options,
        Some(plan),
    )
    .unwrap();
    (job, path)
}

fn finish(job: &ExportJob, limit: Duration) -> Result<ndms_export::ExportReport, ExportError> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(result) = job.poll() {
            return result;
        }
        assert!(Instant::now() < deadline, "events: {}", events());
        thread::sleep(Duration::from_millis(2));
    }
}

fn waits_for(request: &str) {
    with_host(|ctx, binary| {
        let app = song(ctx, binary, &[1]);
        let (job, reference) = export(&app, ctx, "reference.f32");
        finish(&job, Duration::from_secs(20)).unwrap();
        let reference = fs::read(reference).unwrap();
        assert!(reference.iter().any(|&byte| byte != 0));

        let slow = HOST_WAIT + Duration::from_millis(300);
        fs::write(format!("delay-{request}"), slow.as_secs_f64().to_string()).unwrap();
        let started = Instant::now();
        let (job, path) = export(&app, ctx, "slow.f32");
        finish(&job, Duration::from_secs(20)).unwrap();
        assert!(started.elapsed() >= slow && events().contains(&format!("delay {request}")));
        assert!(fs::read(path).unwrap() == reference);
    });
}

#[test]
fn f1858_export_waits_for_a_plugin_that_opens_slowly() {
    waits_for("open_binary");
}

#[test]
fn f1858_export_waits_for_a_plugin_that_restores_its_state_slowly() {
    waits_for("restore_state");
}

#[test]
fn f1858_export_waits_for_a_plugin_that_renders_a_block_slowly() {
    waits_for("process");
}

/// The process that stopped answering the named request.
fn stalled(request: &str) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let log = events();
        let line = log
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix(&format!("hang {request} ")));
        if let Some(pid) = line {
            return Path::new("/proc").join(pid);
        }
        assert!(Instant::now() < deadline, "events: {log}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn f1858_cancelling_an_export_ends_a_plugin_that_stopped_answering() {
    with_host(|ctx, binary| {
        let app = song(ctx, binary, &[1]);
        for request in ["open_binary", "restore_state", "process"] {
            let hang = format!("hang-{request}");
            fs::write(&hang, []).unwrap();
            let (job, path) = export(&app, ctx, "cancelled.f32");
            let process = stalled(request);
            assert!(process.exists());
            job.cancel();
            let result = finish(&job, Duration::from_secs(2));
            assert!(
                matches!(result, Err(ExportError::Cancelled)),
                "{request}: {result:?}"
            );
            assert!(!process.exists(), "{request} left its worker running");
            assert!(!path.exists());
            fs::remove_file(hang).unwrap();
        }
    });
}

fn run_freeze(app: &mut Desktop, ctx: &Context, limit: Duration) {
    let deadline = Instant::now() + limit;
    while app.freeze.is_some() {
        app.tick_freeze(ctx);
        assert!(Instant::now() < deadline, "events: {}", events());
        thread::sleep(Duration::from_millis(2));
    }
}

fn freeze(app: &mut Desktop, ctx: &Context, edit: Edit, track: TrackId) {
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    app.dispatch(DesktopAction::TrackFreeze(stamp, edit, vec![track]), ctx);
}

#[test]
fn f1858_cancelling_a_freeze_ends_a_plugin_that_stopped_answering() {
    with_host(|ctx, binary| {
        let mut app = song(ctx, binary, &[1]);
        let session = &app.workspace.as_ref().unwrap().session;
        let (track, before) = (session.track_id(0).unwrap(), session.stamp());
        for edit in [Edit::Freeze, Edit::LiveFreeze] {
            fs::write("hang-process", []).unwrap();
            freeze(&mut app, ctx, edit, track);
            assert!(app.freeze.is_some(), "{}", message(&app));
            let process = stalled("process");
            app.cancel_freeze();
            run_freeze(&mut app, ctx, Duration::from_secs(2));
            assert!(!process.exists(), "the freeze left its worker running");
            let session = &app.workspace.as_ref().unwrap().session;
            assert_eq!(session.stamp(), before);
            let notice = app.notice.as_ref().unwrap();
            assert!(!notice.error, "{}", notice.message);
            fs::write("events", []).unwrap();
        }
    });
}

/// Pinned live freeze writes the captured frames to the new track as they are, whatever the
/// plug-in's latency is (MainWindow.LiveFreeze.cs:256-258, MainWindow.Freeze.cs:331-344).
/// NDMS holds each block for its isolated worker, and that wait must not reach the clip.
#[test]
fn f1858_live_freeze_and_done_print_a_track_with_plugin_latency() {
    with_host(|ctx, binary| {
        for latency in [0, 16] {
            for count in [1, 2] {
                fs::write("latency", latency.to_string()).unwrap();
                let mut app = song(ctx, binary, &[count]);
                let source = track(&app, 0);
                let level = 0.25f32.powi(count as i32);
                let dry = dry_print(&app);
                let printed = |app: &Desktop, bounce: TrackId| {
                    let document = app.workspace.as_ref().unwrap().session.document();
                    let index = app
                        .workspace
                        .as_ref()
                        .unwrap()
                        .session
                        .track_index(bounce)
                        .unwrap();
                    let clip = &document.manifest()["tracks"][index]["audioClips"][0];
                    let sample = clip["sample"].as_str().unwrap();
                    Audio::read(&document.resolve_sample(sample).unwrap()).unwrap()
                };
                let check = |audio: Audio| {
                    let delay = latency * count;
                    assert_eq!(audio.frames.len(), CLIP + 2 * 48_000);
                    for (index, frame) in audio.frames.iter().enumerate() {
                        let expected = index
                            .checked_sub(delay)
                            .map_or([0.0; 2], |frame| dry[frame].map(|sample| sample * level));
                        assert_eq!(
                            *frame, expected,
                            "latency {latency}, {count} inserts, frame {index}"
                        );
                    }
                };
                freeze(&mut app, ctx, Edit::LiveFreeze, source);
                assert!(app.freeze.is_some(), "{}", message(&app));
                run_freeze(&mut app, ctx, Duration::from_secs(30));
                let notice = app.notice.as_ref().unwrap();
                assert!(!notice.error, "{}", notice.message);
                let link = app
                    .workspace
                    .as_ref()
                    .unwrap()
                    .session
                    .live_freeze_link(source)
                    .unwrap();
                let first = printed(&app, link.bounce);
                check(first);

                load(&mut app);
                freeze(&mut app, ctx, Edit::BeginSource, link.bounce);
                load(&mut app);
                freeze(&mut app, ctx, Edit::Done, link.bounce);
                assert!(app.freeze.is_some(), "{}", message(&app));
                run_freeze(&mut app, ctx, Duration::from_secs(30));
                let notice = app.notice.as_ref().unwrap();
                assert!(!notice.error, "{}", notice.message);
                let session = &app.workspace.as_ref().unwrap().session;
                let link = session.live_freeze_link(source).unwrap();
                assert!(!link.editing);
                check(printed(&app, link.bounce));
            }
        }
    });
}

/// The first track without its inserts, over the range that a freeze prints.
fn dry_print(app: &Desktop) -> Vec<[f32; 2]> {
    let document = app.workspace.as_ref().unwrap().session.document();
    let mut manifest = document.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([]);
    let document = document.with_manifest(manifest).unwrap();
    let print =
        ndms_export::freeze_track(&document, 0, CLIP as u64, 48_000, &Default::default()).unwrap();
    assert_eq!(
        print.audio().frames[CLIP / 2],
        [ramp(CLIP / 2), -ramp(CLIP / 2)]
    );
    print.audio().frames.clone()
}

fn message(app: &Desktop) -> &str {
    &app.notice.as_ref().unwrap().message
}

fn track(app: &Desktop, index: usize) -> TrackId {
    let session = &app.workspace.as_ref().unwrap().session;
    session.track_id(index).unwrap()
}
