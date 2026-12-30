// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, settings::Preferences, startup};

/// Scripted drivers and outputs. No test reaches a registry, driver or sound card.
pub(in crate::playback) mod host {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    pub(in crate::playback) struct Script {
        pub(in crate::playback) installed: Vec<AsioDriver>,
        pub(super) start_failure: Option<&'static str>,
        pub(super) default_missing: bool,
        /// Driver ID, input pair and requested settings of every attempt.
        pub(in crate::playback) opened: Vec<(String, u16, OutputSettings)>,
        pub(super) defaults_opened: usize,
        /// What the open driver reports on the next frame.
        pub(super) problem: Option<OutputProblem>,
        /// The driver opened but has not asked for audio.
        pub(super) not_run: bool,
        pub(in crate::playback) devices: Vec<AudioDeviceInfo>,
        pub(in crate::playback) exclusive_failure: Option<fn() -> IoError>,
        /// Requested settings of every exclusive and shared attempt.
        pub(in crate::playback) exclusive_opened: Vec<OutputSettings>,
        pub(in crate::playback) shared_opened: Vec<OutputSettings>,
        /// How many of the next shared attempts fail.
        pub(in crate::playback) shared_failures: usize,
        /// Shared devices that are not connected.
        pub(in crate::playback) unplugged: Vec<String>,
        pub(in crate::playback) shared: Shared,
        /// What the open shared output reports on the next frame.
        pub(in crate::playback) shared_problem: Option<OutputProblem>,
    }

    /// Where shared outputs come from. Most tests have none, so a silent clock plays.
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    pub(in crate::playback) enum Shared {
        #[default]
        Missing,
        /// Every device opens, and the shared output also opens at launch.
        Scripted,
        /// The virtual ALSA devices of an isolated child process.
        Native,
    }

    thread_local! {
        static SCRIPT: RefCell<Script> = RefCell::default();
    }

    pub(in crate::playback) fn script<T>(edit: impl FnOnce(&mut Script) -> T) -> T {
        SCRIPT.with_borrow_mut(edit)
    }

    #[cfg(target_os = "linux")]
    pub(in crate::playback) fn use_virtual_devices() {
        script(|script| script.shared = Shared::Native);
    }

    pub(in crate::playback) fn driver_state(
        _: &Output,
        status: OutputStatus,
    ) -> Option<(OutputStatus, bool)> {
        let problem = script(|script| script.problem.take())?;
        let status = OutputStatus {
            needs_reconnect: true,
            problem: Some(problem),
            ..status
        };
        Some((status, false))
    }

    pub(in crate::playback) fn opens_at_launch() -> bool {
        script(|script| script.shared != Shared::Missing)
    }

    pub(in crate::playback) fn status(output: &Output) -> OutputStatus {
        let mut status = output.status();
        if let Some(problem) = script(|script| script.shared_problem.take()) {
            status.needs_reconnect = true;
            status.problem = Some(problem);
        }
        status
    }

    pub(in crate::playback) fn has_run(output: &Output) -> bool {
        !script(|script| script.not_run) && output.status().callback_count > 0
    }

    pub(in crate::playback) fn drivers() -> Result<Vec<AsioDriver>, IoError> {
        Ok(script(|script| script.installed.clone()))
    }

    pub(in crate::playback) fn open(
        driver: &str,
        input_pair: u16,
        settings: &mut OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        script(|script| {
            script
                .opened
                .push((driver.into(), input_pair, settings.clone()));
            match script.start_failure {
                Some(detail) => Err(start_error(detail)),
                None => Ok(Output::negotiate_silent()),
            }
        })
    }

    pub(in crate::playback) fn devices() -> Result<Vec<AudioDeviceInfo>, IoError> {
        Ok(script(|script| script.devices.clone()))
    }

    pub(in crate::playback) fn exclusive(
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        script(|script| {
            script.exclusive_opened.push(settings.clone());
            script
                .exclusive_failure
                .map_or_else(|| Ok(Output::negotiate_silent()), |error| Err(error()))
        })
    }

    pub(in crate::playback) fn set_exclusive_pairs(
        _: &mut OutputNegotiation,
        _: OutputPairs,
    ) -> Result<(), IoError> {
        Ok(())
    }

    pub(in crate::playback) fn shared(
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        match script(|script| script.shared) {
            Shared::Missing => return Err(IoError::NoDefaultOutput),
            Shared::Native => return Output::negotiate_saved(settings),
            Shared::Scripted => {}
        }
        script(|script| {
            script.shared_opened.push(settings.clone());
            if let Some(id) = &settings.device_id
                && script.unplugged.contains(id)
            {
                return Err(IoError::AudioDeviceUnavailable(id.clone()));
            }
            match script.shared_failures.checked_sub(1) {
                Some(left) => {
                    script.shared_failures = left;
                    Err(IoError::NoDefaultOutput)
                }
                None => Ok(Output::negotiate_silent()),
            }
        })
    }

    pub(in crate::playback) fn default_output(
        _: &Playback,
        _: &mut OutputRoute,
    ) -> (Option<String>, Result<OutputNegotiation, IoError>) {
        let negotiation = script(|script| {
            script.defaults_opened += 1;
            if script.default_missing {
                Err(IoError::NoDefaultOutput)
            } else {
                Ok(Output::negotiate_silent())
            }
        });
        (None, negotiation)
    }
}

use host::script;

#[derive(Clone, Default)]
struct Profile(BTreeMap<String, String>);

impl eframe::Storage for Profile {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

const ID: &str = "{0A5D0000-0000-0000-0000-000000000001}";
const DEVICE: &str = "asio:{0A5D0000-0000-0000-0000-000000000001}";

fn driver(id: &str, key: &str) -> AsioDriver {
    AsioDriver {
        id: id.into(),
        key: key.into(),
        name: format!("{key} ASIO"),
    }
}

fn synthetic() -> AsioDriver {
    driver(ID, "Synthetic")
}

fn selection() -> Selection {
    Selection {
        driver: synthetic(),
        sample_rate: None,
        input_pair: 2,
        output_pair: 4,
    }
}

/// One user's profile across several launches.
pub(in crate::playback) struct Launches {
    pub(in crate::playback) ctx: Context,
    root: tempfile::TempDir,
    storage: Profile,
}

impl Launches {
    pub(in crate::playback) fn new() -> Self {
        script(|script| {
            *script = host::Script {
                installed: vec![synthetic()],
                shared: host::Shared::Scripted,
                ..Default::default()
            }
        });
        Self {
            ctx: Context::default(),
            root: tempfile::tempdir().unwrap(),
            storage: Profile::default(),
        }
    }

    /// A profile that saved the synthetic driver, with nothing opened since.
    fn with_saved_driver() -> Self {
        let mut launches = Self::new();
        let mut app = launches.start();
        launches.connect(&mut app);
        launches.close(app);
        script(|script| script.opened.clear());
        launches
    }

    pub(in crate::playback) fn start(&self) -> Desktop {
        self.start_with(Preferences::default())
    }

    fn start_with(&self, preferences: Preferences) -> Desktop {
        let mut app = self.launch(preferences);
        self.settle(&mut app);
        app
    }

    /// Start the app without drawing its first frame.
    pub(in crate::playback) fn launch(&self, preferences: Preferences) -> Desktop {
        let mut app = Desktop::initialize_preferences(
            &self.ctx,
            Some(self.root.path()),
            preferences,
            Some(&self.storage),
        );
        // Scripted outputs run on the silent clock. Play would look for a real one again.
        app.playback.test_silent_route = true;
        app.finish_startup(
            startup::Prepared::read(vec![], None, None),
            Some(self.root.path().into()),
            &self.ctx,
        );
        app
    }

    fn connect(&self, app: &mut Desktop) {
        let workspace = app.workspace.as_ref().unwrap();
        app.playback
            .connect_asio(&self.ctx, &workspace.session, selection())
            .unwrap();
        self.settle(app);
    }

    /// Run frames until no output is opening and the current one has produced audio.
    pub(in crate::playback) fn settle(&self, app: &mut Desktop) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            app.tick(&self.ctx);
            if !app.playback.preparing && !app.playback.asio_start.starting() {
                return;
            }
            assert!(Instant::now() < deadline, "the output did not settle");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    pub(in crate::playback) fn close(&mut self, mut app: Desktop) {
        eframe::App::save(&mut app, &mut self.storage);
    }

    fn record(&self) -> std::path::PathBuf {
        self.root.path().join("asio-start")
    }
}

fn opened() -> Vec<String> {
    script(|script| script.opened.iter().map(|open| open.0.clone()).collect())
}

fn route(app: &Desktop) -> Option<&str> {
    app.playback.route.settings.device_id.as_deref()
}

pub(in crate::playback) fn notice(app: &Desktop) -> &str {
    app.notice
        .as_ref()
        .map_or("", |notice| notice.message.as_str())
}

pub(in crate::playback) fn play(app: &mut Desktop, ctx: &Context) -> Result<(), String> {
    let session = &app.workspace.as_ref().unwrap().session;
    let tempo = session.playback_tempo().unwrap();
    app.playback.play(ctx, session, &tempo, 0.0)
}

fn fail(app: &mut Desktop, ctx: &Context, problem: OutputProblem, recording: bool) {
    let session = &app.workspace.as_ref().unwrap().session;
    let tempo = session.playback_tempo().unwrap();
    let snapshot = app.playback.output.as_mut().unwrap().snapshot();
    app.playback.handle_asio_failure(
        ctx,
        session,
        &tempo,
        Failure {
            problem: Some(problem),
            rate_changed: false,
        },
        snapshot,
        recording,
    );
}

#[test]
fn f0035_launch_reopens_the_saved_driver_with_its_pairs() {
    let mut launches = Launches::new();
    let mut app = launches.start();
    launches.connect(&mut app);
    let cue = ChannelPair { left: 6, right: 7 };
    let pairs = OutputPairs {
        main: ChannelPair { left: 8, right: 9 },
        cue: Some(cue),
    };
    app.playback.output_pairs.insert(DEVICE.into(), pairs);
    launches.close(app);
    script(|script| script.opened.clear());

    let app = launches.start();
    script(|script| {
        let settings = OutputSettings {
            device_id: Some(DEVICE.into()),
            pair: ChannelPair { left: 8, right: 9 },
            cue_pair: Some(cue),
            ..Default::default()
        };
        assert_eq!(script.opened, [(ID.into(), 2, settings)]);
        assert_eq!(script.defaults_opened, 0);
    });
    assert_eq!(route(&app), Some(DEVICE));
    assert!(app.playback.output.is_some());
    assert!(!app.playback.playing);
    assert!(app.playback.asio_recovery.is_some());
    assert_eq!(notice(&app), "");
    let workspace = app.workspace.as_ref().unwrap();
    assert!(!workspace.session.can_undo());
    assert!(!app.dirty());
}

#[test]
fn f0035_profile_without_a_driver_opens_nothing_at_launch() {
    // Only the shared default opens, as in Nota (MainWindowViewModel.cs:142), and no driver does.
    let default_output = |app: &Desktop| {
        assert!(app.playback.output.is_some());
        assert_eq!(route(app), None);
        assert!(app.playback.asio_fallback.is_none());
        assert_eq!(notice(app), "");
        let shared = script(|script| std::mem::take(&mut script.shared_opened));
        assert_eq!(shared, [OutputSettings::default()]);
    };
    let mut launches = Launches::new();
    let app = launches.start();
    default_output(&app);
    launches.close(app);

    // An older profile has pairs for a driver but never recorded a choice of device.
    let mut app = launches.start();
    app.playback
        .output_pairs
        .insert(DEVICE.into(), OutputPairs::default());
    script(|script| script.shared_opened.clear());
    launches.close(app);
    let app = launches.start();
    default_output(&app);
    drop(app);

    // A saved request without an ID would open whichever driver is listed first.
    let empty = r#"(asio:Some((id:"",name:"",input_pair:0,output_pair:0)))"#;
    launches
        .storage
        .0
        .insert("audio_output_device".into(), empty.into());
    let app = launches.start();
    default_output(&app);
    assert!(!launches.record().exists());
    script(|script| assert_eq!((script.opened.len(), script.defaults_opened), (0, 0)));
}

#[test]
fn f0035_driver_that_cannot_start_is_tried_once_per_launch() {
    let mut launches = Launches::with_saved_driver();
    script(|script| script.start_failure = Some("Synthetic refusal"));
    let mut app = launches.start();
    assert_eq!(opened(), [ID]);
    assert_eq!(route(&app), None);
    assert!(app.playback.output.is_some());
    assert!(notice(&app).contains("Synthetic ASIO"), "{}", notice(&app));
    assert!(notice(&app).ends_with("Synthetic refusal. Using the WASAPI default output."));

    // Playing, new frames and another project stay on the default output.
    app.notice = None;
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [ID]);
    assert_eq!(notice(&app), "");
    launches.close(app);

    script(|script| script.start_failure = None);
    let app = launches.start();
    assert_eq!(opened(), [ID, ID]);
    assert_eq!(route(&app), Some(DEVICE));
}

#[test]
fn f0035_project_opened_during_the_fallback_does_not_retry_the_driver() {
    let launches = Launches::with_saved_driver();
    script(|script| script.start_failure = Some("Synthetic refusal"));
    let mut app = launches.launch(Preferences::default());
    app.tick(&launches.ctx);
    assert_eq!(opened(), [ID]);
    assert!(app.playback.connecting_output());
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [ID]);
    assert_eq!(route(&app), None);
    assert!(app.playback.preferred.asio.is_some());
}

#[test]
fn f0035_missing_driver_keeps_the_choice_and_can_end_in_silence() {
    let mut launches = Launches::with_saved_driver();
    script(|script| {
        script.installed = vec![driver("{OTHER}", "Other")];
        script.default_missing = true;
    });
    let app = launches.start();
    assert!(opened().is_empty());
    assert!(app.playback.output.as_ref().unwrap().config().is_silent());
    assert!(app.playback.asio_fallback.as_ref().unwrap().silent);
    assert!(
        notice(&app).contains("Synthetic failed"),
        "{}",
        notice(&app)
    );
    assert!(notice(&app).contains("The driver is not installed"));
    assert!(notice(&app).contains("Playback is silent."));
    launches.close(app);

    script(|script| script.installed = vec![synthetic()]);
    let app = launches.start();
    assert_eq!(route(&app), Some(DEVICE));
    assert_eq!(opened(), [ID]);
}

#[test]
fn f0035_start_that_ended_the_process_waits_for_an_explicit_connection() {
    let mut launches = Launches::with_saved_driver();
    assert_eq!(std::fs::read(launches.record()).unwrap(), b"");
    std::fs::write(launches.record(), ID).unwrap();

    for _ in 0..2 {
        let app = launches.start();
        assert!(opened().is_empty());
        assert_eq!(route(&app), None);
        assert!(notice(&app).contains("NDMS stopped while starting it"));
        launches.close(app);
        assert_eq!(std::fs::read_to_string(launches.record()).unwrap(), ID);
    }

    let mut app = launches.start();
    launches.connect(&mut app);
    assert_eq!(route(&app), Some(DEVICE));
    launches.close(app);
    assert_eq!(std::fs::read(launches.record()).unwrap(), b"");
    let app = launches.start();
    assert_eq!(route(&app), Some(DEVICE));
    assert_eq!(opened(), [ID, ID]);
}

#[test]
fn f0035_start_is_recorded_until_audio_runs() {
    let launches = Launches::with_saved_driver();
    let mut app = launches.launch(Preferences::default());
    assert!(opened().is_empty());
    app.tick(&launches.ctx);
    assert_eq!(opened(), [ID]);
    // Windows refuses to read a locked file, so this checks only its length.
    let length = || std::fs::metadata(launches.record()).unwrap().len();
    assert_eq!(length(), ID.len() as u64);

    // A second window does not start a driver while this one is starting it.
    let mut second = StartGuard::new(launches.root.path());
    let error = second.resume(ID).unwrap_err().to_string();
    assert!(error.contains("Another NDMS window"), "{error}");
    launches.settle(&mut app);
    assert_eq!(length(), 0);
    second.resume(ID).unwrap();
}

#[test]
fn f0035_unwritable_record_stops_only_the_automatic_start() {
    let launches = Launches::with_saved_driver();
    std::fs::remove_file(launches.record()).unwrap();
    std::fs::create_dir(launches.record()).unwrap();
    let mut app = launches.start();
    assert!(opened().is_empty());
    assert_eq!(route(&app), None);
    launches.connect(&mut app);
    assert_eq!(opened(), [ID]);
    assert_eq!(route(&app), Some(DEVICE));
}

#[test]
fn f0035_updated_driver_keeps_its_settings_under_the_new_class_id() {
    let mut launches = Launches::with_saved_driver();
    let mut app = launches.start();
    let pairs = OutputPairs {
        main: ChannelPair { left: 8, right: 9 },
        cue: None,
    };
    app.playback.output_pairs.insert(DEVICE.into(), pairs);
    app.playback
        .set_click_output(DEVICE.into(), ClickOutput::default());
    launches.close(app);
    script(|script| {
        script.opened.clear();
        script.installed = vec![driver("{NEW}", "Synthetic")];
    });
    let mut preferences = Preferences::default();
    preferences
        .audio_input_setups
        .insert(DEVICE.into(), Default::default());

    let app = launches.start_with(preferences);
    assert_eq!(opened(), ["{NEW}"]);
    assert_eq!(route(&app), Some("asio:{NEW}"));
    let keys = |device: &str| {
        (
            app.playback.output_pairs.contains_key(device),
            app.playback.output_click.contains_key(device),
            app.settings.current.audio_input_setups.contains_key(device),
        )
    };
    assert_eq!(keys(DEVICE), (false, false, false));
    assert_eq!(keys("asio:{NEW}"), (true, true, true));
    assert_eq!(app.playback.output_pairs["asio:{NEW}"], pairs);
}

#[test]
fn f0035_project_replacement_and_play_reopen_the_driver() {
    let launches = Launches::with_saved_driver();
    let mut app = launches.start();
    app.replace(crate::project_template::new(), &launches.ctx);
    launches.settle(&mut app);
    assert_eq!(opened(), [ID, ID]);
    assert_eq!(route(&app), Some(DEVICE));

    app.playback.disconnect_output();
    app.playback.beat = 3.0;
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert_eq!(opened(), [ID, ID, ID]);
    assert_eq!(route(&app), Some(DEVICE));
    assert!(app.playback.playing);
    assert!(app.playback.beat >= 3.0, "{}", app.playback.beat);
}

#[test]
fn f0035_driver_resets_reopen_until_they_repeat_without_pause() {
    let launches = Launches::with_saved_driver();
    let mut app = launches.start();
    for reset in 1..=8 {
        fail(&mut app, &launches.ctx, OutputProblem::DeviceChanged, false);
        launches.settle(&mut app);
        assert_eq!(opened().len(), 1 + reset);
        assert_eq!(route(&app), Some(DEVICE));
        assert_eq!(notice(&app), RESET);
        assert!(!app.notice.take().unwrap().error);
    }

    let start = Instant::now();
    let mut resets = Resets::default();
    assert!((0..8).all(|n| resets.allow(start + Duration::from_millis(n * 100))));
    assert!(!resets.allow(start + Duration::from_millis(800)));
    assert!(resets.allow(start + Duration::from_secs(4)));

    while app.playback.asio_resets.allow(Instant::now()) {}
    fail(&mut app, &launches.ctx, OutputProblem::DeviceChanged, false);
    launches.settle(&mut app);
    assert_eq!(opened().len(), 9);
    assert_eq!(route(&app), None);
    assert!(notice(&app).contains("keeps asking for a reset"));
    assert!(app.playback.preferred.asio.is_some());
}

/// Make the open driver report a problem on the next frame.
fn report(problem: OutputProblem) {
    script(|script| script.problem = Some(problem));
}

/// One playback frame while a take holds the transport.
fn tick_during_a_take(app: &mut Desktop, ctx: &Context) {
    let workspace = app.workspace.as_mut().unwrap();
    let recording = RecordingActivity {
        transport: true,
        ..Default::default()
    };
    app.playback.tick(
        ctx,
        &mut workspace.session,
        &workspace.song.tempo,
        128.0,
        recording,
        |_| {},
    );
}

fn defaults_opened() -> usize {
    script(|script| script.defaults_opened)
}

const RESET: &str = "The ASIO driver settings changed. The buffer is 512 frames.";
const STOPPED: &str = "Selected ASIO driver Synthetic ASIO failed. The driver stopped sending audio. Using the WASAPI default output.";

#[test]
fn f0035_driver_that_stops_sending_audio_leaves_playback_on_the_default_output() {
    let mut launches = Launches::with_saved_driver();
    let mut app = launches.start();
    app.playback.beat = 3.0;
    play(&mut app, &launches.ctx).unwrap();
    report(OutputProblem::DeviceUnavailable);
    app.tick(&launches.ctx);
    launches.settle(&mut app);
    assert_eq!((opened().len(), defaults_opened()), (1, 1));
    assert_eq!(route(&app), None);
    assert!(app.playback.playing);
    assert!(app.playback.beat >= 3.0, "{}", app.playback.beat);
    assert_eq!(notice(&app), STOPPED);
    launches.close(app);

    let app = launches.start();
    assert_eq!(opened(), [ID, ID]);
    assert_eq!(route(&app), Some(DEVICE));
}

#[test]
fn f0035_driver_failure_during_a_take_reopens_an_output_after_the_take() {
    for (problem, drivers, defaults, device, message) in [
        (OutputProblem::DeviceUnavailable, 1, 1, None, STOPPED),
        (OutputProblem::DeviceChanged, 2, 0, Some(DEVICE), RESET),
    ] {
        let launches = Launches::with_saved_driver();
        let mut app = launches.start();
        play(&mut app, &launches.ctx).unwrap();
        report(problem);
        for _ in 0..3 {
            tick_during_a_take(&mut app, &launches.ctx);
            assert!(!app.playback.playing);
            assert!(app.playback.output.is_none() && !app.playback.connecting_output());
            assert!(app.playback.error.is_some(), "the take needs a reason");
        }

        app.tick(&launches.ctx);
        launches.settle(&mut app);
        assert_eq!((opened().len(), defaults_opened()), (drivers, defaults));
        assert_eq!(route(&app), device);
        assert!(app.playback.output.is_some());
        assert!(!app.playback.playing);
        assert_eq!(notice(&app), message);
    }
}

#[test]
fn f0035_play_after_a_stopped_take_does_not_retry_the_driver() {
    let launches = Launches::with_saved_driver();
    let mut app = launches.start();
    report(OutputProblem::DeviceUnavailable);
    tick_during_a_take(&mut app, &launches.ctx);
    play(&mut app, &launches.ctx).unwrap();
    launches.settle(&mut app);
    assert_eq!((opened().len(), defaults_opened()), (1, 1));
    assert!(app.playback.playing);
    assert_eq!(notice(&app), STOPPED);
}

#[test]
fn f0035_take_is_kept_when_the_driver_stops() {
    let launches = Launches::with_saved_driver();
    let mut app = launches.start();
    let take = tempfile::tempdir().unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    app.recording.start_synthetic_take(take.path(), session);
    report(OutputProblem::DeviceUnavailable);
    for _ in 0..3 {
        app.tick(&launches.ctx);
        assert!(app.recording.capturing());
        assert!(app.playback.output.is_none() && !app.playback.connecting_output());
    }

    app.dispatch(crate::Action::Stop, &launches.ctx);
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.recording.capturing() {
        assert_eq!(defaults_opened(), 0);
        app.tick(&launches.ctx);
        assert!(Instant::now() < deadline, "the take did not finish");
        std::thread::sleep(Duration::from_millis(2));
    }
    app.tick(&launches.ctx);
    launches.settle(&mut app);
    assert_eq!((opened().len(), defaults_opened()), (1, 1));
    assert!(!app.playback.playing);
    let kept = app
        .recording
        .save_synthetic_take(&take.path().join("take.nota"));
    let track = &kept.manifest()["tracks"][0];
    assert_eq!(track["midiClips"][0]["notes"][0]["pitch"], 61);
}

#[test]
fn f0035_start_record_lasts_until_the_driver_asks_for_audio() {
    let launches = Launches::with_saved_driver();
    script(|script| script.not_run = true);
    let mut app = launches.launch(Preferences::default());
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.playback.output.is_none() {
        app.tick(&launches.ctx);
        assert!(Instant::now() < deadline, "the driver did not open");
        std::thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..3 {
        app.tick(&launches.ctx);
        let length = std::fs::metadata(launches.record()).unwrap().len();
        assert_eq!(length, ID.len() as u64);
    }
    script(|script| script.not_run = false);
    launches.settle(&mut app);
    assert_eq!(std::fs::metadata(launches.record()).unwrap().len(), 0);
}

#[test]
fn f0035_saved_choice_follows_explicit_connections_only() {
    let saved = |storage: &Profile| device_settings::Preference::load(Some(storage)).asio;
    let mut launches = Launches::with_saved_driver();
    assert_eq!(saved(&launches.storage), Some(Driver::from(&selection())));

    script(|script| script.start_failure = Some("Synthetic refusal"));
    let app = launches.start();
    launches.close(app);
    assert_eq!(saved(&launches.storage), Some(Driver::from(&selection())));

    let mut playback = Playback::default();
    playback.load_audio_settings(Some(&launches.storage), &mut Default::default());
    playback.preferred = device_settings::Preference::native(&OutputRoute::default());
    playback.save_audio_settings(&mut launches.storage);
    assert_eq!(saved(&launches.storage), None);

    // Earlier builds saved no registration name.
    let wide = r#"(device_id:None,sample_rate:Some(48000),buffer_frames:None,exclusive:false,asio:Some((id:"x",input_pair:65535,output_pair:65535)))"#;
    launches
        .storage
        .0
        .insert("audio_output_device".into(), wide.into());
    let wide = saved(&launches.storage).unwrap();
    assert_eq!((wide.input_pair, wide.output_pair), (1023, 1023));
    assert_eq!(wide.main().right, 1024);
}

#[test]
fn f0035_records_only_its_own_driver() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("asio-start");
    std::fs::write(&path, "{OTHER}").unwrap();
    let mut guard = StartGuard::new(root.path());
    guard.resume(ID).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), ID.len() as u64);
    drop(guard);
    assert_eq!(std::fs::read(&path).unwrap(), b"");
}
