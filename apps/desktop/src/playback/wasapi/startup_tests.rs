// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{
    Action, Desktop,
    playback::asio::startup_tests::{Launches, host::script, notice, play},
};
use ndms_io::AudioDeviceInfo;
use serde_json::json;

const DEVICE: &str = "wasapi:synthetic";
/// Scripted outputs run on the silent clock, which reports this device.
const OPENED: &str = "ndms:silent";

fn request(device: Option<&str>) -> OutputSettings {
    OutputSettings {
        device_id: device.map(str::to_owned),
        sample_rate: Some(88_200),
        buffer_frames: Some(256),
        ..Default::default()
    }
}

fn connect(launches: &Launches, app: &mut Desktop, settings: OutputSettings, mode: OutputMode) {
    app.dispatch(
        Action::Connect(OutputRoute {
            settings,
            mode,
            attempt: None,
        }),
        &launches.ctx,
    );
    launches.settle(app);
}

/// A profile that connected an exclusive output in Settings, with nothing opened since.
fn with_saved_exclusive(device: Option<&str>) -> Launches {
    let mut launches = Launches::new();
    set_default_device(OPENED);
    let mut app = launches.start();
    let mode = OutputMode::WasapiExclusive;
    connect(&launches, &mut app, request(device), mode);
    launches.close(app);
    forget_attempts();
    launches
}

fn set_default_device(id: &str) {
    let device = |id: &str, is_default_output| AudioDeviceInfo {
        id: id.into(),
        name: "Synthetic".into(),
        is_default_output,
        is_default_input: false,
        input_channels: None,
        output_channels: Some(2),
        sample_rate: Some(48_000),
        buffer_frames: None,
    };
    script(|script| script.devices = vec![device(DEVICE, false), device(id, true)]);
}

fn forget_attempts() {
    script(|script| {
        script.exclusive_opened.clear();
        script.shared_opened.clear();
    });
}

fn exclusive() -> Vec<OutputSettings> {
    script(|script| script.exclusive_opened.clone())
}

fn shared() -> Vec<OutputSettings> {
    script(|script| script.shared_opened.clone())
}

fn is_exclusive(app: &Desktop) -> bool {
    app.playback.route.mode.is_exclusive()
}

#[test]
fn f0035_saved_exclusive_output_reopens_at_launch_with_a_new_project_and_on_play() {
    let launches = with_saved_exclusive(Some(DEVICE));
    let mut app = launches.start();
    let settings = request(Some(DEVICE));
    assert_eq!(exclusive(), std::slice::from_ref(&settings));
    assert!(is_exclusive(&app) && app.playback.output.is_some());
    assert!(!app.playback.playing && app.playback.mapped_output.is_none());
    assert_eq!(notice(&app), "");
    assert!(!app.workspace.as_ref().unwrap().session.can_undo() && !app.dirty());

    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(exclusive().len(), 2);

    app.playback.release_output();
    app.playback.beat = 3.0;
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert_eq!(exclusive(), vec![settings; 3]);
    assert!(is_exclusive(&app) && app.playback.playing);
    assert!(app.playback.beat >= 3.0, "{}", app.playback.beat);
    assert!(shared().is_empty());
}

#[test]
fn f0035_only_an_exclusive_connection_from_settings_opens_one_later() {
    let mut launches = Launches::new();
    set_default_device(OPENED);
    let mut app = launches.start();
    let project = crate::project_template::new();
    let mut manifest = project.manifest().clone();
    manifest["audio"] = json!({"wasapiExclusive": true, "exclusive": true});
    app.replace(project.with_manifest(manifest).unwrap(), &launches.ctx);
    launches.settle(&mut app);
    // Every launch and project opens the shared default (MainWindowViewModel.cs:142).
    assert!(app.playback.output.is_some() && !is_exclusive(&app));
    launches.close(app);
    let app = launches.start();
    assert!(app.playback.output.is_some() && !is_exclusive(&app));
    launches.close(app);
    assert!(exclusive().is_empty());
    assert_eq!(shared(), vec![OutputSettings::default(); 3]);

    // A later shared request replaces an exclusive one, even while the old route remains.
    let launches = with_saved_exclusive(Some(DEVICE));
    let mut app = launches.start();
    app.playback.release_output();
    app.playback.preferred.exclusive = false;
    let error = play(&mut app, &launches.ctx).unwrap_err();
    assert_eq!(
        error,
        "Reconnect WASAPI exclusive output in Audio and MIDI devices."
    );
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(exclusive().len(), 1);
}

#[test]
fn f0035_refused_exclusive_output_is_tried_once_per_launch() {
    let mut launches = with_saved_exclusive(Some(DEVICE));
    script(|script| script.exclusive_failure = Some(|| IoError::UnsupportedOutputConfig));
    let mut app = launches.start();
    let settings = request(Some(DEVICE));
    assert_eq!((exclusive().len(), shared()), (1, vec![settings.clone()]));
    assert!(!is_exclusive(&app) && app.playback.output.is_some());
    assert_eq!(
        notice(&app),
        "WASAPI exclusive output failed. audio device has no supported PCM output configuration. Using WASAPI shared output."
    );

    // Playing, new frames and another project stay in shared mode.
    app.notice = None;
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(exclusive().len(), 1);
    assert_eq!(notice(&app), "");
    launches.close(app);

    script(|script| script.exclusive_failure = None);
    let app = launches.start();
    assert_eq!(exclusive(), [settings.clone(), settings]);
    assert!(is_exclusive(&app));
}

#[test]
fn f0035_project_opened_during_the_shared_fallback_does_not_retry_exclusive_mode() {
    let launches = with_saved_exclusive(Some(DEVICE));
    script(|script| script.exclusive_failure = Some(|| IoError::UnsupportedOutputConfig));
    let mut app = launches.launch(Default::default());
    app.tick(&launches.ctx);
    assert!(app.playback.connecting_output());
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    // The new project opens the shared output again, because the first one had not started.
    assert_eq!((exclusive().len(), shared().len()), (1, 2));
    assert!(app.playback.output.is_some() && !is_exclusive(&app));
    assert!(notice(&app).ends_with("Using WASAPI shared output."));
    assert!(app.playback.preferred.exclusive);
}

#[test]
fn f0035_missing_exclusive_device_plays_shared_on_the_default_and_then_silently() {
    let mut launches = with_saved_exclusive(Some(DEVICE));
    for (failures, status) in [
        (1, "Using the WASAPI default output."),
        (2, "Playback is silent. Connect an audio output to hear it."),
    ] {
        forget_attempts();
        script(|script| {
            script.exclusive_failure = Some(|| IoError::AudioDeviceUnavailable(DEVICE.into()));
            script.shared_failures = failures;
        });
        let app = launches.start();
        let settings = request(Some(DEVICE));
        assert_eq!(exclusive(), std::slice::from_ref(&settings));
        assert_eq!(shared(), [settings, OutputSettings::default()]);
        assert!(app.playback.output.is_some());
        assert_eq!(
            notice(&app),
            format!(
                "WASAPI exclusive output failed. audio device {DEVICE} is unavailable. {status}"
            )
        );
        launches.close(app);
    }

    script(|script| script.exclusive_failure = None);
    let app = launches.start();
    assert!(is_exclusive(&app));
}

#[test]
fn f0035_exclusive_default_output_does_not_take_over_another_device() {
    let mut launches = with_saved_exclusive(None);
    let mut app = launches.start();
    assert_eq!(exclusive(), [request(None)]);

    set_default_device("wasapi:other");
    app.playback.release_output();
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    let changed = "WASAPI exclusive output failed. The system default output changed. Using WASAPI shared output.";
    assert_eq!((exclusive().len(), shared()), (1, vec![request(None)]));
    assert!(!is_exclusive(&app) && app.playback.playing);
    assert_eq!(notice(&app), changed);
    launches.close(app);

    let app = launches.start();
    assert_eq!((exclusive().len(), shared().len()), (1, 2));
    assert_eq!(notice(&app), changed);
    launches.close(app);

    set_default_device(OPENED);
    let app = launches.start();
    assert_eq!(exclusive().len(), 2);
    assert!(is_exclusive(&app));
}
