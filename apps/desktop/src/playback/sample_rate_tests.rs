// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

const NULL_DEVICE: &str = "pcm.!default { type null }\n";
const NO_DEVICE: &str = "# The virtual device is unavailable\n";

/// ALSA rereads its configuration only when the modification second changes.
pub(super) fn write_config(path: &std::path::Path, text: &str, second: u64) {
    fs::write(path, text).unwrap();
    fs::File::open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(second))
        .unwrap();
}

/// Rerun the current test in a child whose only audio output is the ALSA null device.
fn isolated(fixtures: &[&str]) -> bool {
    const CHILD: &str = "NDMS_RATE_TEST";
    if std::env::var_os(CHILD).is_some() {
        let config = std::env::current_dir().unwrap().join("alsa.conf");
        assert_eq!(
            std::env::var_os("ALSA_CONFIG_PATH").unwrap(),
            config.as_os_str()
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), NULL_DEVICE);
        asio::startup_tests::host::use_virtual_devices();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("alsa.conf");
    write_config(&config, NULL_DEVICE, 1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .envs(fixtures.iter().map(|name| {
            (
                name,
                std::env::var_os(name).expect("self-built fixture path"),
            )
        }))
        .env(CHILD, "1")
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("ALSA_CONFIG_PATH", config)
        .env("PULSE_SERVER", "unix:/nonexistent/ndms-no-pulse")
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--include-ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && log.contains("1 passed"),
        "{log} {}",
        String::from_utf8_lossy(&child.stderr)
    );
    false
}

/// A null device that takes the next 64 frames only after a pause, where the null device alone
/// returns at once. A plug-in process answers for each 64 frames, and has the pause to do so on a
/// busy machine.
fn paced_device() -> String {
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    use std::io::Read;

    // A pipe lets its writer go on only when a whole page is free, so 64 frames fill one page.
    const CHANNELS: usize = 16;
    const PAGE: usize = 64 * CHANNELS * size_of::<i32>();
    let path = std::env::current_dir().unwrap().join("output.pcm");
    mknodat(CWD, &path, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
    // It is also open for writing here, so it outlasts each stream.
    let mut output = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    std::thread::spawn(move || {
        while output.read_exact(&mut [0; PAGE]).is_ok() {
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let path = path.display();
    format!(
        "pcm.!default {{ type plug ttable {{ 0.0 1 1.1 1 }} slave {{ format S32_LE \
         channels {CHANNELS} pcm {{ type file slave.pcm {{ type null }} file \"{path}\" \
         format raw }} }} }}\n"
    )
}

fn route(rate: u32) -> OutputRoute {
    OutputSettings {
        sample_rate: Some(rate),
        buffer_frames: Some(256),
        ..Default::default()
    }
    .into()
}

#[test]
fn f0981_explicit_rate_requires_a_real_match_and_preserves_the_last_working_stream() {
    if !isolated(&[]) {
        return;
    }
    let config = std::env::current_dir().unwrap().join("alsa.conf");
    // The null device alone plays several beats while this thread waits for its turn.
    write_config(&config, &paced_device(), 2);
    let ctx = Context::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let original = session.document().manifest().clone();
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetMasterVolume { volume: 0.375 }],
        )
        .unwrap();
    let edited = session.document().manifest().clone();
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback::default();
    let beat = |playback: &Playback| {
        let snapshot = playback.output.as_ref().unwrap().snapshot();
        (snapshot.playing && snapshot.position > 0)
            .then(|| tempo.frame_to_beat(snapshot.position, snapshot.sample_rate))
    };
    let reach = |playback: &Playback, target: f64| {
        let until = Instant::now() + Duration::from_secs(20);
        while beat(playback).is_none_or(|beat| beat < target) {
            assert!(Instant::now() < until, "playback did not reach {target}");
            std::thread::yield_now();
        }
    };
    for rate in [44_100, 48_000] {
        playback.connect(&ctx, &session, route(rate)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while playback.preparing {
            playback.poll_graph(&ctx, &session, &tempo, false);
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        assert_eq!(playback.error, None);
        let output = playback.output.as_ref().unwrap();
        assert!(!output.config().is_silent());
        assert_eq!(output.sample_rate(), rate);
        assert_eq!(output.config().buffer_frames, Some(256));
        assert!(playback.route == route(rate));
        if rate == 44_100 {
            assert!(!playback.playing);
            playback.seek(2.0);
            playback.play(&ctx, &session, &tempo, 0.0).unwrap();
        }
        // Applying another rate continues from the same musical position.
        assert!(playback.playing);
        reach(&playback, 2.05);
        assert!(beat(&playback).unwrap() < 4.0);
    }
    let name = playback.output.as_ref().unwrap().config().device_id.clone();
    write_config(&config, NO_DEVICE, 3);
    assert!(Output::negotiate(&route(96_000).settings).is_err());
    assert!(playback.connect(&ctx, &session, route(96_000)).is_err());
    assert!(!playback.preparing);
    assert!(playback.route == route(48_000));
    let output = playback.output.as_ref().unwrap();
    assert_eq!(output.config().device_id, name);
    assert_eq!(output.sample_rate(), 48_000);
    assert_eq!(output.config().buffer_frames, Some(256));
    assert!(playback.playing);
    reach(&playback, beat(&playback).unwrap() + 0.05);
    assert_eq!(session.document().manifest(), &edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
}

/// IAudioOutputStream.h 30: PulseAudio and ALSA streams report no dropouts.
#[cfg(target_os = "linux")]
#[test]
fn f1977_linux_output_never_shows_a_dropout_count() {
    if !isolated(&[]) {
        return;
    }
    let ctx = Context::default();
    let session = ProjectSession::new(ProjectDocument::new());
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback::default();
    playback.connect(&ctx, &session, route(48_000)).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while playback.preparing {
        playback.poll_graph(&ctx, &session, &tempo, false);
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    let output = playback.output.as_ref().unwrap();
    assert!(!output.config().is_silent());
    assert!(output.xrun_selftest());
    let audio = playback.audio_status();
    assert_eq!(
        playback.dropout_notice(&audio, crate::settings::Language::English),
        None
    );
}

/// Nota ea4778c2 leaves the transport and the slots alone when a device opens again
/// (io/AudioSessionManager.cpp 60-143).
#[test]
fn a_playing_slot_survives_a_new_rate_and_a_device_that_closes_first() {
    if !isolated(&[]) {
        return;
    }
    let ctx = Context::default();
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "sceneCount": 2, "transport": {"bpm": 120},
                "session": {"launchQuant": 0},
                "tracks": [{"type": 1, "sessionSlots": [
                    {"scene": 1, "lengthBeats": 100_000, "loop": true,
                        "notes": [{"pitch": 60, "start": 0, "length": 0.5}]}
                ]}]
            }))
            .unwrap(),
    );
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback::default();
    let slot = |playback: &Playback| {
        (playback.slots.get(&0))
            .filter(|slot| slot.active == Some(1))
            .and_then(|slot| slot.position_millibeats)
    };
    let until = |playback: &mut Playback,
                 session: &mut ProjectSession,
                 ready: &dyn Fn(&Playback) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready(playback) {
            playback.tick(&ctx, session, &tempo, 0.0, Default::default(), |_| {});
            assert_eq!(playback.error, None);
            assert!(Instant::now() < deadline, "the slot did not play on");
            std::thread::yield_now();
        }
    };
    playback.connect(&ctx, &session, route(48_000)).unwrap();
    until(&mut playback, &mut session, &|playback| !playback.preparing);
    playback
        .studio_action(&session, StudioPlayback::LaunchScene(1))
        .unwrap();
    until(&mut playback, &mut session, &|playback| {
        slot(playback) > Some(100)
    });
    for (rate, closes_first) in [(96_000, false), (44_100, false), (48_000, true)] {
        let before = slot(&playback).unwrap();
        if closes_first {
            // WASAPI exclusive mode releases the device before it opens the next stream.
            playback.route.mode = OutputMode::WasapiExclusive;
        }
        playback.connect(&ctx, &session, route(rate)).unwrap();
        until(&mut playback, &mut session, &|playback| {
            !playback.preparing && slot(playback) > Some(before)
        });
        assert_eq!(playback.output.as_ref().unwrap().sample_rate(), rate);
        assert!(playback.playing, "{rate}");
    }
}

/// Two warped clips of a 440 Hz tone, the second slowed to half speed.
fn warped_project(dir: &std::path::Path) -> ProjectDocument {
    const RATE: u32 = 44_100;
    fs::create_dir_all(dir.join("samples")).unwrap();
    let frames = (0..2 * RATE)
        .map(|n| {
            let phase = f64::from(n) * 440.0 / f64::from(RATE);
            [(0.4 * (std::f64::consts::TAU * phase).sin()) as f32; 2]
        })
        .collect();
    ndms_media::Audio {
        sample_rate: RATE,
        frames,
    }
    .write_wav(&dir.join("samples/tone.wav"))
    .unwrap();
    let clip = |start: f64, beats: f64| {
        serde_json::json!({
            "sample": "samples/tone.wav", "startBeat": start, "lengthFrames": 2 * RATE,
            "warpEnabled": 1, "warpMode": 3, "warpBeats": beats,
        })
    };
    fs::write(
        dir.join("project.json"),
        serde_json::json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{"type": 0, "audioClips": [clip(0.0, 4.0), clip(4.0, 8.0)]}],
        })
        .to_string(),
    )
    .unwrap();
    ProjectDocument::open(dir).unwrap()
}

#[test]
fn f0981_warped_clips_build_once_and_keep_their_length_and_pitch_at_each_rate() {
    use ndms_engine::warp_preparation::{ClipError, WarpCache, WarpRequest};

    #[derive(Default)]
    struct Builds(Vec<(ndms_engine::WarpClipId, u64)>);
    impl ndms_engine::WarpCacheProvider for Builds {
        fn cache(
            &mut self,
            id: ndms_engine::WarpClipId,
            _: &std::path::Path,
            request: WarpRequest,
        ) -> Result<Option<WarpCache>, ClipError> {
            self.0.push((id, request.frames()));
            let cache = WarpCache::new(None, None);
            let mut work = request.start()?;
            work.step(usize::MAX)?;
            cache.install(work.finish().unwrap());
            Ok(Some(cache))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let document = warped_project(dir.path());
    for rate in [44_100_u32, 48_000, 96_000] {
        let mut builds = Builds::default();
        let mut renderer = Renderer::prepare_with_warp(
            &document,
            rate,
            [],
            &Default::default(),
            StreamingPolicy::Memory,
            &BTreeMap::new(),
            &mut builds,
        )
        .unwrap();
        let clip = |clip| ndms_engine::WarpClipId::Arrangement { track: 0, clip };
        // At 120 BPM four beats last two seconds, and eight beats last four.
        assert_eq!(
            builds.0,
            [
                (clip(0), u64::from(rate) * 2),
                (clip(1), u64::from(rate) * 4)
            ]
        );
        assert_eq!(renderer.duration_frames(), u64::from(rate) * 6);
        let audio = renderer.render(rate as usize * 6, 128).unwrap();
        for start in [0.5, 3.0] {
            let first = (start * f64::from(rate)) as usize;
            let second = &audio.frames[first..first + rate as usize];
            let cycles = second
                .windows(2)
                .filter(|pair| pair[0][0] <= 0.0 && pair[1][0] > 0.0)
                .count();
            assert!((439..=441).contains(&cycles), "{rate} Hz: {cycles}");
            assert!(second.iter().any(|frame| frame[0] > 0.2));
        }
    }
}

#[test]
#[ignore = "requires the self-built VST2 gain fixture and sibling ndms-plugin-host"]
fn f0981_rate_changes_prepare_one_graph_and_carry_live_plugin_settings() {
    use ndms_plugins::{BinaryFormat, StagedBinary};
    use ndms_session::{Command, DeviceKind};

    const FIXTURE: &str = "NDMS_TEST_VST2_FIXTURE";
    if !isolated(&[FIXTURE]) {
        return;
    }
    // One block for each callback. A larger one waits for the plug-in's answers within itself.
    let route = |rate| -> OutputRoute {
        OutputSettings {
            buffer_frames: Some(64),
            ..route(rate).settings
        }
        .into()
    };
    let config = std::env::current_dir().unwrap().join("alsa.conf");
    let paced = paced_device();
    write_config(&config, &paced, 2);
    let path = std::path::PathBuf::from(std::env::var_os(FIXTURE).unwrap());
    let binary = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let plugin_id: PluginId = "vst2:4e444732".parse().unwrap();
    let ctx = Context::default();
    let mut session = ProjectSession::new(warped_project(&std::env::current_dir().unwrap()));
    let tempo = session.playback_tempo().unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertHostedPlugin {
                track,
                index: 0,
                plugin_id,
            }],
        )
        .unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut playback = Playback::default();
    playback
        .approve_hosted(
            &session,
            crate::devices_editor::HostedApproval {
                stamp: session.stamp(),
                track,
                device,
                plugin_id,
                binary: Some(binary),
            },
        )
        .unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceBypass {
                device,
                bypassed: false,
            }],
        )
        .unwrap();
    let saved = session.document().manifest().clone();

    // Every graph job prepares each warped clip once, so jobs count complete rebuilds.
    let settle = |playback: &mut Playback, session: &mut ProjectSession| {
        let mut jobs: Vec<Arc<AtomicBool>> = Vec::new();
        let mut without_plugin = 0;
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(job) = &playback.pending
                && !jobs.iter().any(|seen| Arc::ptr_eq(seen, &job._cancel.0))
            {
                jobs.push(job._cancel.0.clone());
            }
            if playback.pending.is_none() && playback.hosted_graph_ready(session) {
                return (jobs.len(), without_plugin);
            }
            playback.tick(&ctx, session, &tempo, 12.0, Default::default(), |_| {});
            // A busy machine may still hold the worker for longer than a block.
            if let Some(error) = &playback.error {
                assert_eq!(error, "A hosted plug-in missed its audio deadline.");
            }
            without_plugin +=
                usize::from(playback.output.is_some() && playback.hosted_workers.is_empty());
            assert!(Instant::now() < until, "playback did not settle");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let state = |playback: &Playback| {
        capture_host_state(&playback.hosted_workers[0].control, &AtomicBool::new(false))
            .unwrap()
            .as_bytes()
            .to_vec()
    };

    playback.connect(&ctx, &session, route(44_100)).unwrap();
    settle(&mut playback, &mut session);
    let default = state(&playback);
    // A knob turned in the plug-in's own window has not reached the project.
    playback.hosted_workers[0]
        .control
        .lock()
        .unwrap()
        .try_command(ndms_plugins::PluginCommand::SetParameter { id: 0, value: 0.25 })
        .unwrap();
    let turned = state(&playback);
    assert_ne!(turned, default);
    playback.play(&ctx, &session, &tempo, 12.0).unwrap();
    let reopen = |playback: &mut Playback, session: &ProjectSession, rate| {
        // ASIO and WASAPI exclusive mode close the device before negotiating the next rate.
        let resume = playback.playing.then_some(playback.beat);
        playback.release_output_to_reopen();
        assert!(playback.output.is_none());
        let plan = playback.hosted_plan(session).unwrap();
        let negotiation = Output::negotiate(&route(rate).settings).unwrap();
        playback
            .prepare_open(&ctx, session, plan, negotiation, route(rate), resume)
            .unwrap();
    };
    for (rate, close_first) in [
        (48_000, false),
        (96_000, false),
        (44_100, true),
        (48_000, true),
    ] {
        playback.seek(1.0);
        if close_first {
            reopen(&mut playback, &session, rate);
        } else {
            playback.connect(&ctx, &session, route(rate)).unwrap();
        }
        assert_eq!(settle(&mut playback, &mut session), (1, 0), "{rate} Hz");
        assert_eq!(playback.output.as_ref().unwrap().sample_rate(), rate);
        assert_eq!(state(&playback), turned);
        assert!(playback.playing);
        assert!((1.0..5.0).contains(&playback.beat), "{}", playback.beat);
        let mut peaks: Vec<[f32; 2]> = Vec::new();
        while peaks.len() < 8 {
            std::thread::sleep(Duration::from_millis(40));
            playback.tick(&ctx, &mut session, &tempo, 12.0, Default::default(), |_| {});
            peaks.extend(playback.remote_levels.first().filter(|peak| peak[0] > 0.0));
        }
        // The tone peaks at 0.4 with -3 dB centre pan. A missed block passes through dry at
        // 0.283, the live gain gives 0.071, and a plug-in back at its default gives 0.141.
        let near = |level: f32| {
            peaks
                .iter()
                .any(|peak| peak.iter().any(|channel| (channel - level).abs() < 0.004))
        };
        assert!(near(0.0707), "{rate} Hz: {peaks:?}");
        assert!(!near(0.1414), "{rate} Hz: {peaks:?}");
        assert_eq!(session.document().manifest(), &saved);
    }

    // Pausing the old stream during preparation also stops the new one from starting.
    playback.seek(1.0);
    playback.connect(&ctx, &session, route(44_100)).unwrap();
    assert!(playback.preparing && playback.playing);
    playback.pause(&tempo);
    let paused = playback.beat;
    assert_eq!(settle(&mut playback, &mut session), (1, 0));
    assert_eq!(playback.output.as_ref().unwrap().sample_rate(), 44_100);
    assert!(!playback.playing);
    assert_eq!(playback.beat, paused);

    // A failed reopen or a withdrawn approval leaves no plug-in process behind.
    write_config(&config, NO_DEVICE, 3);
    playback.release_output_to_reopen();
    assert_eq!(playback.hosted_workers.len(), 1);
    assert!(playback.connect(&ctx, &session, route(96_000)).is_err());
    assert!(playback.hosted_workers.is_empty());
    write_config(&config, &paced, 4);
    playback.connect(&ctx, &session, route(48_000)).unwrap();
    settle(&mut playback, &mut session);
    reopen(&mut playback, &session, 44_100);
    assert_eq!(playback.hosted_workers.len(), 1);
    assert!(playback.revoke_hosted_owner(&session, HostedOwner::Track { track, device }));
    assert!(playback.hosted_workers.is_empty());
    assert!(playback.pending.is_none());
}
