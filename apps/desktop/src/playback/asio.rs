// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
#[cfg(all(windows, target_pointer_width = "64"))]
use crate::Action;
#[cfg(all(windows, target_pointer_width = "64"))]
use ndms_io::OutputStatus;
use ndms_io::{AsioDriver, IoError, OutputProblem};

mod saved;
pub(super) use saved::{Driver, Preference, Resets, StartGuard};

#[cfg(not(test))]
mod host;
#[cfg(test)]
mod startup_tests;
#[cfg(test)]
use startup_tests::host;

const RECONNECT: &str = "Connect the ASIO driver again in Audio and MIDI devices.";

#[derive(Clone)]
pub(crate) struct Selection {
    driver: AsioDriver,
    input_pair: u16,
    output_pair: u16,
}

pub(super) struct Fallback {
    reason: String,
    pub(super) silent: bool,
    reported: bool,
}

pub(super) struct Failure {
    problem: Option<OutputProblem>,
    rate_changed: bool,
}

#[cfg(all(windows, target_pointer_width = "64"))]
impl Failure {
    pub(super) fn detect(
        output: &Output,
        status: OutputStatus,
        snapshot: Snapshot,
    ) -> Option<Self> {
        output.asio()?;
        let rate_changed = output.driver_sample_rate_changed();
        (status.needs_reconnect
            || snapshot.faulted
            || snapshot.closed
            || snapshot.render_faulted
            || rate_changed)
            .then_some(Self {
                problem: status.problem,
                rate_changed,
            })
    }
}

impl Playback {
    pub(crate) fn connect_asio(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        selection: Selection,
    ) -> Result<(), String> {
        let saved = Driver::from(&selection);
        self.output_pairs.entry(saved.device_id()).or_default().main = saved.settings().pair;
        self.preferred.asio = Some(saved.clone());
        // The user chose this driver, so an unwritable record does not refuse it.
        let _ = self.asio_start.begin(&saved.id);
        self.start_asio(ctx, session, &saved, selection, None)
    }

    /// Open the saved driver for a new launch, a new project or Play. A driver that cannot
    /// start leaves the default output in use until the next launch or connection.
    pub(super) fn resume_asio(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        let saved = self.preferred.asio.clone().ok_or(RECONNECT)?;
        let driver = host::drivers().and_then(|installed| {
            let driver = AsioDriver::find(&installed, &saved.id, "")
                .ok_or_else(|| start_error("The driver is not installed"))?;
            self.asio_start.resume(&driver.id)?;
            Ok(driver.clone())
        });
        match driver {
            Ok(driver) => self.start_asio(ctx, session, &saved, saved.select(driver), start_at),
            Err(error) => {
                self.release_output();
                self.fallback_from_asio(ctx, session, saved.label(), error, start_at)
            }
        }
    }

    fn start_asio(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        saved: &Driver,
        selection: Selection,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        self.asio_fallback = None;
        self.asio_recovery = None;
        self.asio_resets = Resets::default();
        self.release_output();
        let mut settings = saved.settings();
        if let Some(pairs) = self.output_pairs.get(&saved.device_id()) {
            pairs.available(u16::MAX).write(&mut settings);
        }
        self.route = settings.clone().into();
        self.open_asio(ctx, session, &selection, settings, start_at)?;
        if self.asio_fallback.is_none() {
            self.asio_recovery = Some(selection);
        }
        Ok(())
    }

    fn open_asio(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        selection: &Selection,
        mut settings: OutputSettings,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        if let Some(pairs) = settings
            .device_id
            .as_ref()
            .and_then(|id| self.output_pairs.get(id))
        {
            pairs.write(&mut settings);
        }
        let negotiation =
            match host::open(&selection.driver.id, selection.input_pair, &mut settings) {
                Ok(negotiation) => negotiation,
                Err(error) if can_fallback(&error) => {
                    return self.fallback_from_asio(
                        ctx,
                        session,
                        &selection.driver.name,
                        error,
                        start_at,
                    );
                }
                Err(error) => return Err(error.to_string()),
            };
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, settings.into(), start_at)
    }

    pub(super) fn handle_asio_failure(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        failure: Failure,
        snapshot: Snapshot,
        recording: bool,
    ) {
        let start_at = if self.playing && !recording {
            if snapshot.playing && snapshot.sample_rate != 0.0 {
                self.beat = if snapshot.active_scene.is_some()
                    || snapshot.pending_scene.is_some()
                    || self
                        .slots
                        .values()
                        .any(|slot| slot.active.is_some() || slot.pending.is_some())
                    || !self.studio_requests.is_empty()
                {
                    snapshot.session_beat
                } else {
                    tempo.frame_to_beat(snapshot.position, snapshot.sample_rate)
                };
            }
            Some(self.beat)
        } else {
            None
        };
        // A driver can reset again later, for example at every buffer change in its panel.
        let selection = if recording {
            self.asio_recovery = None;
            None
        } else {
            self.asio_recovery.clone()
        };
        let pending_open = if self.connecting_output() {
            self.pending.take()
        } else {
            None
        };
        self.release_output();
        if failure.rate_changed {
            self.route.settings.sample_rate = None;
        }
        if let Some(pending) = pending_open {
            self.pending = Some(pending);
            self.graph_target = Some(stamp(session));
            self.preparing = true;
            return;
        }

        let result = match (selection, failure.problem) {
            (Some(selection), Some(OutputProblem::DeviceUnavailable)) if !recording => self
                .fallback_from_asio(
                    ctx,
                    session,
                    &selection.driver.name,
                    IoError::AudioDeviceUnavailable(selection.driver.id),
                    start_at,
                ),
            (Some(selection), problem)
                if !recording
                    && (failure.rate_changed
                        || matches!(problem, Some(OutputProblem::DeviceChanged))) =>
            {
                if self.asio_resets.allow(Instant::now()) {
                    let _ = self.asio_start.begin(&selection.driver.id);
                    let settings = self.route.settings.clone();
                    self.open_asio(ctx, session, &selection, settings, start_at)
                } else {
                    self.fallback_from_asio(
                        ctx,
                        session,
                        &selection.driver.name,
                        start_error("The driver keeps asking for a reset"),
                        start_at,
                    )
                }
            }
            _ => Err(
                "ASIO output stopped. Press Play to try it again, or connect another output in Audio and MIDI devices."
                    .into(),
            ),
        };
        if let Err(error) = result {
            self.setup_failed(error);
        }
    }

    pub(super) fn fallback_from_asio(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        driver: &str,
        error: IoError,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        self.asio_start.finish();
        self.asio_recovery = None;
        self.asio_fallback = Some(Fallback {
            reason: format!("Selected ASIO driver {driver} failed. {error}"),
            silent: false,
            reported: false,
        });
        // Only a new launch or connection tries the driver again.
        self.route = OutputRoute::default();
        let mut route = OutputRoute::default();
        let (pairs_device, negotiation) = host::default_output(self, &mut route);
        let negotiation = match negotiation {
            Ok(negotiation) => negotiation,
            Err(error) => return self.fallback_to_silent(ctx, session, error, start_at),
        };
        Self::verify_pairs_device(pairs_device.as_deref(), &negotiation)?;
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, start_at)
    }

    pub(super) fn fallback_to_silent(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        error: IoError,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        let fallback = self
            .asio_fallback
            .as_mut()
            .expect("ASIO fallback requested");
        fallback
            .reason
            .push_str(&format!(". WASAPI default output failed. {error}"));
        fallback.silent = true;
        let plan = self.hosted_plan(session)?;
        self.prepare_open(
            ctx,
            session,
            plan,
            Output::negotiate_silent(),
            OutputRoute::default(),
            start_at,
        )
    }

    /// Reopen the driver for the project that replaced the last one.
    pub(crate) fn schedule_asio_resume(&mut self, ctx: &Context) {
        self.asio_resume = asio_id(&self.route.settings).is_some();
        if self.asio_resume {
            ctx.request_repaint();
        }
    }

    pub(super) fn poll_asio_start(&mut self, ctx: &Context, session: &ProjectSession) {
        if std::mem::take(&mut self.asio_resume)
            && self.output.is_none()
            && !self.connecting_output()
            && let Err(error) = self.resume_asio(ctx, session, None)
        {
            self.setup_failed(error);
        }
        if !self.asio_start.starting() {
            return;
        }
        if !self.connecting_output()
            && self
                .output
                .as_ref()
                .is_none_or(|output| output.status().callback_count > 0)
        {
            self.asio_start.finish();
        } else {
            // An idle window draws no frames, and the record must not outlive a good start.
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    /// Record driver starts in the profile, and follow a saved driver that an update registered
    /// under a new class ID. Returns the old and new device IDs so other settings can move too.
    pub(crate) fn restore_asio(&mut self, state_root: &std::path::Path) -> Option<[String; 2]> {
        self.asio_start = StartGuard::new(state_root);
        let saved = self.preferred.asio.as_mut()?;
        let installed = host::drivers().ok()?;
        let driver = AsioDriver::find(&installed, &saved.id, &saved.name)?;
        if driver.id == saved.id {
            return None;
        }
        let old = saved.device_id();
        saved.id.clone_from(&driver.id);
        let new = saved.device_id();
        if let Some(pairs) = self.output_pairs.remove(&old) {
            self.output_pairs.entry(new.clone()).or_insert(pairs);
        }
        if let Some(click) = self.output_click.remove(&old) {
            self.output_click.entry(new.clone()).or_insert(click);
        }
        self.route.settings.device_id = Some(new.clone());
        Some([old, new])
    }

    fn fallback_status(&self) -> Option<&'static str> {
        let fallback = self.asio_fallback.as_ref()?;
        let connected = self
            .output
            .as_ref()
            .is_some_and(|output| !output.status().needs_reconnect);
        Some(match (fallback.silent, self.preparing, connected) {
            (false, true, _) => "Connecting the WASAPI default output.",
            (true, true, _) => "Starting the silent playback clock.",
            (false, false, true) => "Using the WASAPI default output.",
            (true, false, true) => "Playback is silent. Connect an audio output to hear it.",
            (_, false, false) => "The fallback output is disconnected.",
        })
    }

    /// Tell the main window once why the chosen driver is not in use.
    pub(crate) fn take_asio_notice(&mut self) -> Option<String> {
        if self.preparing {
            return None;
        }
        let status = self.fallback_status()?;
        let fallback = self.asio_fallback.as_mut()?;
        (!std::mem::replace(&mut fallback.reported, true))
            .then(|| format!("{}. {status}", fallback.reason))
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
impl Playback {
    pub(super) fn active_asio(&self) -> Option<&ndms_io::asio::Active> {
        self.output
            .as_ref()
            .filter(|output| !output.status().needs_reconnect)?
            .asio()
    }

    pub(crate) fn open_asio_panel(&mut self) -> Result<(), String> {
        let active = self.active_asio().ok_or("Connect the ASIO driver first.")?;
        active.control_panel().map_err(|error| error.to_string())
    }
}

fn start_error(detail: impl Into<String>) -> IoError {
    IoError::AudioBackend {
        operation: "start ASIO",
        detail: detail.into(),
    }
}

pub(super) fn can_fallback(error: &IoError) -> bool {
    matches!(
        error,
        IoError::AudioBackend {
            operation: "start ASIO" | "start ASIO callbacks",
            ..
        }
    )
}

#[cfg(all(windows, target_pointer_width = "64"))]
#[derive(Default)]
pub(super) struct Devices {
    inventory: Option<Result<Vec<AsioDriver>, String>>,
    driver_id: Option<String>,
    input_pair: u16,
    output_pair: u16,
}

#[cfg(all(windows, target_pointer_width = "64"))]
impl Devices {
    pub(super) fn refresh(&mut self) {
        self.inventory = Some(host::drivers().map_err(|error| error.to_string()));
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        playback: &Playback,
        has_project: bool,
        capture_active: bool,
    ) -> Option<Action> {
        ui.label(strong("ASIO", 16.0));
        if self.driver_id.is_none()
            && let Some(saved) = &playback.preferred.asio
        {
            self.input_pair = saved.input_pair;
            self.output_pair = playback
                .output_pairs
                .get(&saved.device_id())
                .map_or(saved.output_pair, |pairs| pairs.main.left.min(1023));
            self.driver_id = Some(saved.id.clone());
        }
        let drivers = self
            .inventory
            .as_ref()
            .and_then(|drivers| drivers.as_deref().ok())
            .unwrap_or_default();
        let name = |id: Option<&str>| {
            drivers
                .iter()
                .find(|driver| Some(driver.id.as_str()) == id)
                .map(|driver| driver.name.as_str())
        };
        let previous = self.driver_id.clone();
        egui::ComboBox::from_id_salt("asio-driver")
            .selected_text(name(previous.as_deref()).unwrap_or(if previous.is_some() {
                "Selected driver unavailable"
            } else {
                "Select an ASIO driver"
            }))
            .width(370.0)
            .show_ui(ui, |ui| {
                for driver in drivers {
                    ui.selectable_value(&mut self.driver_id, Some(driver.id.clone()), &driver.name);
                }
            });
        if previous != self.driver_id {
            self.input_pair = 0;
            self.output_pair = self
                .driver_id
                .as_ref()
                .and_then(|id| playback.output_pairs.get(&format!("asio:{id}")))
                .map_or(0, |pairs| pairs.main.left.min(1023));
        }
        let driver = drivers
            .iter()
            .find(|driver| self.driver_id.as_ref() == Some(&driver.id));
        match &self.inventory {
            None => {
                ui.label(secondary("Refresh devices to list ASIO drivers."));
            }
            Some(Err(error)) => {
                ui.label(RichText::new(error).color(DANGER));
            }
            Some(Ok(drivers)) if drivers.is_empty() => {
                ui.label(secondary("No ASIO drivers found."));
            }
            _ => {}
        }
        let mut action = None;
        if let Some(driver) = driver {
            let id = format!("asio:{}", driver.id);
            let connected = playback
                .output
                .as_ref()
                .filter(|output| output.config().device_id == id)
                .and_then(|output| {
                    playback
                        .active_asio()
                        .map(|active| (output.config(), active.config()))
                });
            let saved = playback.output_pairs.get(&id).copied().unwrap_or_else(|| {
                connected.map_or_else(OutputPairs::default, |(output, _)| OutputPairs {
                    main: output.pair,
                    cue: output.cue_pair,
                })
            });
            let mut pairs = saved;
            if let Some((output, _)) = connected
                && output.pair.left == output.pair.right
            {
                pairs.main = output.pair;
            }
            let live = output_routing::asio_pair_fields(
                ui,
                connected.map(|(_, channels)| (channels.supported_outputs.as_slice(), pairs.cue)),
                &mut self.input_pair,
                &mut self.output_pair,
            );
            if let Some((output, channels)) = connected {
                if live {
                    self.output_pair = saved.main.left.min(1023);
                }
                let before = pairs;
                let mut click = playback.output_click.get(&id).copied().unwrap_or_default();
                let before_click = click;
                ui.add_enabled_ui(!capture_active && !playback.preparing, |ui| {
                    output_routing::asio_output_pairs(
                        ui,
                        &channels.output_channels,
                        &channels.supported_outputs,
                        &mut pairs,
                    );
                    click.picker(ui, output.cue_pair.is_some());
                });
                if pairs != before {
                    action = Some(Action::SetOutputPairs(id, pairs));
                } else if click != before_click {
                    action = Some(Action::SetClickOutput(id, click));
                }
            }
            ui.label(secondary(
                "Pairs use adjacent channels. Drivers may buffer all available inputs.",
            ));
        }
        if ui
            .add_enabled(
                driver.is_some() && has_project && !playback.preparing,
                primary_button("Connect ASIO"),
            )
            .clicked()
            && let Some(driver) = driver
        {
            action = Some(Action::ConnectAsio(Selection {
                driver: driver.clone(),
                input_pair: self.input_pair,
                output_pair: self.output_pair,
            }));
        }
        if let Some(active) = playback.active_asio() {
            if ui
                .add_enabled(!active.panel_open(), quiet_button("ASIO control panel"))
                .clicked()
            {
                action = Some(Action::AsioControlPanel);
            }
            let info = active.config();
            let channels = info
                .input_channels
                .iter()
                .zip(&info.active_inputs)
                .enumerate()
                .filter(|(_, (_, available))| **available)
                .map(|(index, (name, _))| format!("{} {name}", index + 1))
                .collect::<Vec<_>>()
                .join(", ");
            if !channels.is_empty() {
                ui.label(secondary(format!("Active ASIO inputs · {channels}")));
            }
        }
        if let Some(fallback) = &playback.asio_fallback {
            ui.label(RichText::new(&fallback.reason).color(WARNING));
            if let Some(status) = playback.fallback_status() {
                ui.label(secondary(status));
            }
        }
        action
    }
}

#[test]
fn fallback_is_reserved_for_driver_open_and_start_failures() {
    for operation in ["start ASIO", "start ASIO callbacks", "route ASIO cue"] {
        let error = IoError::AudioBackend {
            operation,
            detail: "Synthetic driver error".into(),
        };
        assert_eq!(can_fallback(&error), operation != "route ASIO cue");
    }
    assert!(!can_fallback(&IoError::DuplicateChannels));
    assert!(!can_fallback(&IoError::RendererRateMismatch {
        renderer_rate: 48_000.0,
        output_rate: 44_100,
    }));
}

#[test]
fn edits_keep_the_pending_explicit_asio_negotiation_until_project_replacement() {
    let ctx = Context::default();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut playback = Playback::default();
    let settings = OutputSettings {
        device_id: Some("asio:synthetic".into()),
        ..Default::default()
    };
    let negotiation = Output::negotiate_silent();
    playback
        .prepare_open(
            &ctx,
            &session,
            playback.hosted_plan(&session).unwrap(),
            negotiation,
            settings.clone().into(),
            Some(2.0),
        )
        .unwrap();

    let before = stamp(&session);
    session
        .apply(
            session.stamp(),
            &[ndms_session::Command::SetTempo { bpm: 121.0 }],
        )
        .unwrap();
    playback.update_graph(&ctx, &session);
    let job = playback
        .pending
        .as_ref()
        .expect("edited graph is still opening");
    assert!(matches!(&job.destination, GraphDestination::Open {
        route, negotiation, start_at: Some(2.0),
    } if route.settings == settings && negotiation.config().device_id == "ndms:silent"));
    let (prepared, result) = job.result.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(result.is_ok());
    assert_eq!(prepared, stamp(&session));
    assert_ne!(prepared, before);
    assert!(playback.output.is_none());

    playback.replace_project();
    playback.update_graph(&ctx, &session);
    assert!(!playback.connecting_output());
    assert!(playback.output.is_none());
}

#[test]
fn driver_rate_change_during_a_take_leaves_explicit_reconnect() {
    let ctx = Context::default();
    let session = ProjectSession::new(ProjectDocument::new());
    let renderer = Renderer::prepare(session.document(), 48_000).unwrap();
    let (control, _endpoint) = ndms_realtime::connect(renderer, stamp(&session));
    let settings = OutputSettings {
        device_id: Some("asio:synthetic".into()),
        sample_rate: Some(48_000),
        ..Default::default()
    };
    let mut playback = Playback {
        route: settings.into(),
        asio_recovery: Some(Selection {
            driver: AsioDriver {
                id: "synthetic".into(),
                key: "Synthetic".into(),
                name: "Synthetic ASIO".into(),
            },
            input_pair: 0,
            output_pair: 0,
        }),
        playing: true,
        ..Playback::default()
    };
    playback.handle_asio_failure(
        &ctx,
        &session,
        &session.playback_tempo().unwrap(),
        Failure {
            problem: Some(OutputProblem::DeviceChanged),
            rate_changed: true,
        },
        control.snapshot(),
        true,
    );
    assert_eq!(
        playback.route.settings.device_id.as_deref(),
        Some("asio:synthetic")
    );
    assert_eq!(playback.route.settings.sample_rate, None);
    assert!(!playback.playing);
    assert!(!playback.connecting_output());
    assert!(playback.asio_fallback.is_none());
    assert!(
        playback
            .play(&ctx, &session, &session.playback_tempo().unwrap(), 0.0)
            .is_err()
    );
}
