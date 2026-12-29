// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

#[test]
fn f0981_explicit_rate_requires_a_real_match_and_preserves_the_last_working_stream() {
    const CHILD: &str = "NDMS_RATE_TEST";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("alsa.conf");
        fs::write(&config, "pcm.!default { type null }\n").unwrap();
        fs::File::open(&config)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env_clear()
            .env(CHILD, "1")
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("ALSA_CONFIG_PATH", config)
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
        return;
    }
    let config = std::env::current_dir().unwrap().join("alsa.conf");
    assert_eq!(
        std::env::var_os("ALSA_CONFIG_PATH").unwrap(),
        config.as_os_str()
    );
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        "pcm.!default { type null }\n"
    );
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
    let route = |rate| {
        OutputRoute::from(OutputSettings {
            sample_rate: Some(rate),
            buffer_frames: Some(256),
            ..Default::default()
        })
    };
    let mut playback = Playback::default();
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
    }
    let name = playback.output.as_ref().unwrap().config().device_id.clone();
    fs::write(config, "# The virtual device is unavailable\n").unwrap();
    assert!(Output::negotiate(&route(96_000).settings).is_err());
    assert!(playback.connect(&ctx, &session, route(96_000)).is_err());
    assert!(!playback.preparing);
    assert!(playback.route == route(48_000));
    let output = playback.output.as_ref().unwrap();
    assert_eq!(output.config().device_id, name);
    assert_eq!(output.sample_rate(), 48_000);
    assert_eq!(output.config().buffer_frames, Some(256));
    assert_eq!(session.document().manifest(), &edited);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &edited);
}
