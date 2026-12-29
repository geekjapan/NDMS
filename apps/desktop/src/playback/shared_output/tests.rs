// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
#[cfg(target_os = "linux")]
use crate::playback::sample_rate_tests::write_config;
use crate::{
    Action, Desktop,
    playback::asio::startup_tests::{
        Launches,
        host::{self, script},
        notice, play,
    },
};

const SAVED: &str = "test:interface";
const LOST: [OutputProblem; 3] = [
    OutputProblem::DeviceUnavailable,
    OutputProblem::DeviceChanged,
    OutputProblem::StreamInvalidated,
];

fn saved() -> OutputSettings {
    OutputSettings {
        device_id: Some(SAVED.into()),
        sample_rate: Some(96_000),
        buffer_frames: Some(128),
        ..Default::default()
    }
}

/// The default with the saved rate and buffer, which replaces a device that is gone.
fn saved_format() -> OutputSettings {
    OutputSettings {
        device_id: None,
        ..saved()
    }
}

/// A profile whose shared output was connected in Settings, with nothing opened since.
fn with_saved_output() -> Launches {
    let mut launches = Launches::new();
    let mut app = launches.start();
    app.playback.preferred = device_settings::Preference::native(&saved().into());
    launches.close(app);
    script(|script| script.shared_opened.clear());
    launches
}

fn opened() -> Vec<OutputSettings> {
    script(|script| std::mem::take(&mut script.shared_opened))
}

fn lose(problem: OutputProblem) {
    script(|script| script.shared_problem = Some(problem));
}

fn frame(app: &mut Desktop, ctx: &Context, recording: bool) {
    let workspace = app.workspace.as_mut().unwrap();
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        128.0,
        RecordingActivity {
            transport: recording,
            ..Default::default()
        },
        |_| {},
    );
}

/// Draw one frame, and return how long the window may then rest.
fn rest(app: &mut Desktop, ctx: &Context) -> Duration {
    let output = ctx.run(Default::default(), |ctx| frame(app, ctx, false));
    output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

#[track_caller]
fn frames_until(app: &mut Desktop, ctx: &Context, done: impl Fn(&Playback, Duration) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let delay = rest(app, ctx);
        if done(&app.playback, delay) {
            return;
        }
        let playback = &app.playback;
        assert!(
            Instant::now() < deadline,
            "{delay:?} {:?} {:?} {:?}",
            playback.mixer_master_level,
            playback.mixer_levels,
            playback.snapshot
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

// MeterBar.cs:52-54 repaints only when a reading moved, so that an idle window stays idle.
#[test]
fn f0033_open_output_lets_the_window_rest_until_it_is_heard() {
    let launches = with_saved_output();
    let mut app = launches.start();
    let ctx = &launches.ctx;
    let slow = Duration::from_secs(1);
    for mixer in [false, true] {
        app.playback.show_mixer_meters(mixer);
        frames_until(&mut app, ctx, |_, delay| delay > slow);
    }
    let master = |playback: &Playback| playback.mixer_master_level.map(|(_, level)| level.peak);
    assert_eq!(master(&app.playback).unwrap_or_default(), [0.0; 2]);

    let (wake, woken) = mpsc::channel();
    ctx.set_request_repaint_callback(move |info| {
        if info.delay.is_zero() {
            let _ = wake.send(());
        }
    });
    let graph = stamp(&app.workspace.as_ref().unwrap().session);
    let note = |app: &mut Desktop, kind| {
        let output = app.playback.output.as_mut().unwrap();
        let event = ndms_engine::LiveMidiEvent::new(ndms_midi::MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        });
        output.control().enqueue_live_midi(graph, &[event]).unwrap();
    };
    let (note_id, pitch) = (1, 60);
    note(
        &mut app,
        ndms_midi::MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 1.0,
        },
    );
    // No frame runs here, so only the watch can ask for one.
    woken.recv_timeout(Duration::from_secs(20)).unwrap();
    frames_until(&mut app, ctx, |playback, delay| {
        delay < slow && master(playback).is_some_and(|peak| peak[0] > 0.01)
    });
    assert!(!app.playback.playing);

    note(
        &mut app,
        ndms_midi::MidiEventKind::NoteOff {
            note_id,
            pitch,
            velocity: 0,
        },
    );
    frames_until(&mut app, ctx, |_, delay| delay > slow);
    assert!(master(&app.playback).unwrap_or_default()[0] < 1e-5);

    play(&mut app, ctx).unwrap();
    assert!(app.playback.playing);
    assert!(rest(&mut app, ctx) < slow);
    app.playback
        .pause(&app.workspace.as_ref().unwrap().song.tempo);
    frames_until(&mut app, ctx, |_, delay| delay > slow);

    // An edit publishes a new graph. Its meters are read before they rest.
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    let change = ndms_session::Command::SetVolume { track, value: 0.5 };
    app.dispatch(Action::Commands(vec![change]), ctx);
    let edited = stamp(&app.workspace.as_ref().unwrap().session);
    assert_ne!(edited, graph);
    launches.settle(&mut app);
    frames_until(&mut app, ctx, |playback, delay| {
        delay > slow
            && playback
                .rest
                .as_ref()
                .is_some_and(|rest| rest.graph == edited)
    });
}

// AudioSessionManager.cpp:67-111 opens the saved device whenever the app or a project starts.
#[test]
fn f0033_f0035_f0038_launch_and_new_projects_open_the_saved_shared_output() {
    let mut launches = with_saved_output();
    let mut app = launches.start();
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.output.is_some() && !app.playback.playing);
    assert_eq!(notice(&app), "");
    assert!(!app.dirty() && !app.workspace.as_ref().unwrap().session.can_undo());
    script(|script| {
        assert!(script.exclusive_opened.is_empty() && script.opened.is_empty());
    });

    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.output.is_some());
    launches.close(app);

    // Automated runs leave the devices alone until the user presses Play.
    script(|script| script.shared = host::Shared::Missing);
    let mut app = launches.start();
    assert!(app.playback.output.is_none());
    script(|script| script.shared = host::Shared::Scripted);
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.playing);
}

#[test]
fn f0033_f0035_f0038_missing_saved_device_plays_on_the_default_and_is_tried_again() {
    const DEFAULT: &str = "The saved audio output failed: audio device test:interface is unavailable. Using the system default output.";
    const SILENCE: &str = "The saved audio output failed: audio device test:interface is unavailable. Playback is silent. Connect an audio output to hear it.";
    let mut launches = with_saved_output();
    script(|script| script.unplugged = vec![SAVED.into()]);
    let mut app = launches.start();
    assert_eq!(opened(), [saved(), saved_format()]);
    assert_eq!(notice(&app), DEFAULT);
    assert_eq!(app.playback.route.settings, saved());
    assert_eq!(*app.playback.route.in_use(), saved_format());

    // The same fallback is not reported again, and Play keeps using it.
    app.notice = None;
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [saved(), saved_format()]);
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert!(opened().is_empty() && app.playback.playing);
    assert_eq!(notice(&app), "");
    launches.close(app);

    // A machine without any output runs a silent clock.
    script(|script| script.unplugged.push("unused".into()));
    let mut app = launches.launch(Default::default());
    script(|script| script.shared_failures = usize::MAX);
    launches.settle(&mut app);
    assert_eq!(opened().last(), Some(&OutputSettings::default()));
    assert_eq!(notice(&app), SILENCE);
    assert!(app.playback.silent_output_message().is_some());

    // Play looks again, because connecting a device does not end the silence by itself.
    script(|script| (script.shared_failures, script.unplugged) = (0, vec![]));
    app.playback.test_silent_route = false;
    play(&mut app, &launches.ctx).unwrap();
    app.playback.test_silent_route = true;
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.playing && app.playback.route.attempt.is_none());
    launches.close(app);

    let app = launches.start();
    assert_eq!(opened(), [saved()]);
    assert_eq!(notice(&app), "");
}

// MainWindowViewModel.cs:187-207
#[test]
fn f0033_lost_output_reopens_and_continues_from_the_same_beat() {
    for problem in LOST {
        let launches = with_saved_output();
        let mut app = launches.start();
        app.playback.beat = 3.0;
        play(&mut app, &launches.ctx).unwrap();
        launches.settle(&mut app);
        opened();
        script(|script| script.unplugged = vec![SAVED.into()]);
        let (before, started) = (app.playback.beat, Instant::now());
        lose(problem);
        app.tick(&launches.ctx);
        launches.settle(&mut app);
        assert_eq!(opened(), [saved(), saved_format()]);
        assert!(app.playback.playing, "{problem:?}");
        assert_eq!(app.playback.error, None);
        frame(&mut app, &launches.ctx, false);
        let after = app.playback.beat;
        // 120 BPM moves two beats a second.
        let latest = before + started.elapsed().as_secs_f64() * 2.0 + 0.5;
        assert!((before..=latest).contains(&after), "{before} {after}");

        // A stopped transport stays where it is.
        app.playback.pause(&TempoMap::constant(120.0).unwrap());
        launches.settle(&mut app);
        let beat = app.playback.beat;
        lose(problem);
        app.tick(&launches.ctx);
        launches.settle(&mut app);
        assert_eq!(opened(), [saved(), saved_format()]);
        assert!(!app.playback.playing && app.playback.output.is_some());
        assert_eq!(app.playback.beat, beat);
    }
}

#[test]
fn f0033_output_lost_during_a_take_reopens_when_the_take_ends() {
    let launches = with_saved_output();
    let mut app = launches.start();
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    opened();
    lose(OutputProblem::DeviceUnavailable);
    for _ in 0..3 {
        frame(&mut app, &launches.ctx, true);
        assert!(app.playback.output.is_none() && !app.playback.connecting_output());
        assert!(!app.playback.playing);
        assert_eq!(app.playback.error.as_deref(), Some(STOPPED));
    }
    app.tick(&launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.output.is_some() && !app.playback.playing);
    assert_eq!(app.playback.error, None);
}

#[test]
fn f0033_output_that_keeps_stopping_waits_for_play() {
    let launches = with_saved_output();
    let mut app = launches.start();
    opened();
    while app.playback.output_resets.allow(Instant::now()) {}
    lose(OutputProblem::DeviceUnavailable);
    app.tick(&launches.ctx);
    launches.settle(&mut app);
    assert!(app.playback.output.is_none() && opened().is_empty());
    assert_eq!(app.playback.error.as_deref(), Some(UNSTABLE));
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.playing);
}

#[test]
fn f0033_other_output_problems_still_ask_for_a_reconnection() {
    for problem in [OutputProblem::PermissionDenied, OutputProblem::Backend] {
        let launches = with_saved_output();
        let mut app = launches.start();
        opened();
        lose(problem);
        app.tick(&launches.ctx);
        assert!(opened().is_empty() && !app.playback.connecting_output());
        assert!(app.playback.error.is_some(), "{problem:?}");
    }
}

// The reason why exclusive mode is not in use outlives the device that replaced it.
#[test]
fn f0035_lost_shared_fallback_keeps_the_exclusive_reason() {
    let mut launches = Launches::new();
    let mut app = launches.start();
    let route = OutputRoute {
        settings: saved(),
        mode: OutputMode::WasapiExclusive,
        attempt: None,
    };
    app.dispatch(Action::Connect(route), &launches.ctx);
    launches.settle(&mut app);
    launches.close(app);
    script(|script| script.exclusive_failure = Some(|| IoError::UnsupportedOutputConfig));
    let mut app = launches.start();
    let reason =
        "WASAPI exclusive output failed. audio device has no supported PCM output configuration.";
    assert_eq!(
        notice(&app),
        format!("{reason} Using WASAPI shared output.")
    );
    app.notice = None;
    opened();
    script(|script| script.unplugged = vec![SAVED.into()]);
    lose(OutputProblem::DeviceUnavailable);
    app.tick(&launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [saved(), saved_format()]);
    assert_eq!(script(|script| script.exclusive_opened.len()), 2);
    assert_eq!(
        notice(&app),
        format!("{reason} Using the WASAPI default output.")
    );
}

/// Channel pairs and buffer changes reach the device in use, not the saved one it replaces.
#[test]
fn f0035_fallback_edits_leave_the_saved_device_alone() {
    let pair = |left| ChannelPair {
        left,
        right: left + 1,
    };
    let mut route = OutputRoute::from(OutputSettings {
        pair: pair(4),
        ..saved()
    });
    route.attempt = Attempt::first(&route).after(&IoError::AudioDeviceUnavailable(SAVED.into()));
    route.in_use_mut().pair = pair(2);
    route.set_buffer_frames(Some(512));
    assert_eq!(route.settings.pair, pair(4));
    assert_eq!(route.in_use().device_id, None);
    assert_eq!(route.in_use().pair, pair(2));
    assert_eq!(route.in_use().buffer_frames, Some(512));
    assert_eq!(route.settings.buffer_frames, Some(512));

    // A device without the saved rate stays in use.
    route.attempt = Attempt::first(&route).after(&IoError::UnsupportedOutputConfig);
    assert_eq!(route.in_use().device_id.as_deref(), Some(SAVED));
    assert_eq!(route.in_use().sample_rate, None);
    assert_eq!(
        route.fallback_notice().unwrap(),
        "The saved audio output failed: audio device has no supported PCM output configuration. Using it at its own sample rate."
    );

    // Invalid settings would fail on every device, so they end the search.
    assert!(
        Attempt::first(&route)
            .after(&IoError::OverlappingCue)
            .is_none()
    );
}

#[cfg(target_os = "linux")]
const DEFAULT_ONLY: &str = "pcm.!default { type null }";
#[cfg(target_os = "linux")]
const INTERFACE: &str =
    r#"pcm.ndms_interface { type null hint { show on description "Synthetic device" } }"#;

/// Run a test in a child process that sees only a default and an interface.
#[cfg(target_os = "linux")]
fn isolated() -> bool {
    const CHILD: &str = "NDMS_OUTPUT_FALLBACK_TEST";
    if std::env::var_os(CHILD).is_some() {
        host::use_virtual_devices();
        return true;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("alsa.conf");
    write_config(&path, &format!("{DEFAULT_ONLY}\n{INTERFACE}\n"), 1);
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .env_clear()
        .env(CHILD, "1")
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_RUNTIME_DIR", dir.path())
        .env("ALSA_CONFIG_PATH", path)
        .env("PULSE_SERVER", "unix:/nonexistent/ndms-no-pulse")
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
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

/// Unplug the saved interface after its format was accepted and before it starts.
#[cfg(target_os = "linux")]
fn play_while_the_interface_goes_away(left: &str) -> Playback {
    let ctx = Context::default();
    let session = ProjectSession::new(ProjectDocument::new());
    let tempo = session.playback_tempo().unwrap();
    let mut playback = Playback::default();
    playback.route.settings = OutputSettings {
        device_id: Some("alsa:ndms_interface".into()),
        sample_rate: Some(44_100),
        ..Default::default()
    };
    playback.play(&ctx, &session, &tempo, 0.0).unwrap();
    assert!(playback.connecting_output());
    write_config(&std::env::current_dir().unwrap().join("alsa.conf"), left, 2);
    let until = Instant::now() + Duration::from_secs(10);
    while playback.preparing || playback.output.is_none() {
        playback.poll_graph(&ctx, &session, &tempo, false);
        assert_eq!(playback.error, None);
        assert!(Instant::now() < until, "no output opened");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(playback.playing);
    playback
}

// MiniaudioDriver.cpp:114-118 drops the chosen rate with the device that did not start.
#[cfg(target_os = "linux")]
#[test]
fn f0038_device_that_does_not_start_is_replaced_by_the_default_in_its_own_format() {
    if !isolated() {
        return;
    }
    let playback = play_while_the_interface_goes_away(DEFAULT_ONLY);
    let output = playback.output.as_ref().unwrap().config();
    assert!(!output.is_silent());
    assert_ne!(output.device_id, "alsa:ndms_interface");
    assert_eq!(*playback.route.in_use(), OutputSettings::default());
    assert_eq!(playback.route.settings.sample_rate, Some(44_100));
    let notice = playback.output_notice.as_deref().unwrap();
    assert!(
        notice.starts_with("The saved audio output failed: "),
        "{notice}"
    );
    assert!(notice.ends_with(". Using the system default output."));
}

// MiniaudioDriver.cpp:119-133
#[cfg(target_os = "linux")]
#[test]
fn f0038_device_that_does_not_start_leaves_a_silent_clock_without_a_default() {
    if !isolated() {
        return;
    }
    let playback = play_while_the_interface_goes_away("# No PCM");
    assert!(playback.output.as_ref().unwrap().config().is_silent());
    assert!(playback.output_notice.unwrap().ends_with(SILENT));
}

/// Stop ends playback, and the output that is opening stays available.
#[test]
fn f0033_stop_keeps_an_output_that_is_opening() {
    let launches = with_saved_output();
    let mut app = launches.launch(Default::default());
    app.tick(&launches.ctx);
    assert!(app.playback.connecting_output());
    app.playback.stop();
    launches.settle(&mut app);
    assert_eq!(opened(), [saved()]);
    assert!(app.playback.output.is_some() && !app.playback.playing);

    app.playback.disconnect_output();
    play(&mut app, &launches.ctx).unwrap();
    assert!(app.playback.connecting_output());
    app.playback.stop();
    launches.settle(&mut app);
    assert!(app.playback.output.is_some() && !app.playback.playing);
}
