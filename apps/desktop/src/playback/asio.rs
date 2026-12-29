// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Action;
use ndms_io::{IoError, OutputProblem, OutputStatus, asio::DriverInfo};

#[derive(Clone)]
pub(crate) struct Selection {
    driver: DriverInfo,
    sample_rate: Option<u32>,
    input_pair: u16,
    output_pair: u16,
}

impl Selection {
    fn settings(&self) -> OutputSettings {
        OutputSettings {
            device_id: Some(format!("asio:{}", self.driver.id)),
            pair: ChannelPair {
                left: self.output_pair,
                right: self.output_pair + 1,
            },
            ..Default::default()
        }
    }
}

pub(super) struct Fallback {
    pub(super) reason: String,
    pub(super) silent: bool,
}

pub(super) struct Failure {
    problem: Option<OutputProblem>,
    rate_changed: bool,
}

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
        let resume = self.playing.then_some(self.beat);
        self.asio_fallback = None;
        self.asio_recovery = None;
        self.release_output_to_reopen();
        self.preferred.asio = Some(device_settings::Driver {
            id: selection.driver.id.clone(),
            input_pair: selection.input_pair,
            output_pair: selection.output_pair,
        });
        self.preferred.sample_rate = selection.sample_rate;
        let mut settings = selection.settings();
        settings.sample_rate = self.preferred.sample_rate;
        let id = settings.device_id.as_ref().unwrap().clone();
        let saved = self.output_pairs.entry(id).or_default();
        if saved.main.left == settings.pair.left && saved.main.left == saved.main.right {
            settings.pair = saved.main;
        }
        saved.main = settings.pair;
        settings.cue_pair = saved.available(u16::MAX).cue;
        self.route = settings.clone().into();
        self.open_asio(ctx, session, &selection, settings, resume)
            .inspect_err(|_| self.retire_unconnected_loads())?;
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
        let cue = settings.cue_pair.take();
        let mut negotiation =
            match Output::negotiate_asio(&selection.driver.id, selection.input_pair, &settings) {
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
        if let Some(cue) = cue
            && negotiation.restore_asio_cue(cue)
        {
            settings.cue_pair = negotiation.config().cue_pair;
        }
        if settings
            .sample_rate
            .is_some_and(|rate| rate != negotiation.config().sample_rate)
        {
            self.preferred.sample_rate = None;
            settings.sample_rate = None;
        }
        settings.pair = negotiation.config().pair;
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
        // A driver may reset again after its panel reopens the buffers.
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
        self.release_output_to_reopen();
        if failure.rate_changed {
            self.route.settings.sample_rate = None;
            self.preferred.sample_rate = None;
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
                self.open_asio(
                    ctx,
                    session,
                    &selection,
                    self.route.settings.clone(),
                    start_at,
                )
            }
            _ => Err(
                "ASIO output stopped. Reconnect the ASIO driver in Audio and MIDI devices.".into(),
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
        self.asio_recovery = None;
        self.asio_fallback = Some(Fallback {
            reason: format!("Selected ASIO driver {driver} failed. {error}"),
            silent: false,
        });
        let mut route = OutputRoute::default();
        let pairs_device = self.restore_output_pairs(&mut route);
        let negotiation = match Output::negotiate(&route.settings) {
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
            .push_str(&format!(" WASAPI default output failed. {error}"));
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

pub(super) fn can_fallback(error: &IoError) -> bool {
    matches!(
        error,
        IoError::AudioBackend {
            operation: "start ASIO" | "start ASIO callbacks",
            ..
        }
    )
}

#[derive(Default)]
pub(super) struct Devices {
    inventory: Option<Result<Vec<DriverInfo>, String>>,
    driver_id: Option<String>,
    input_pair: u16,
    output_pair: u16,
}

impl Devices {
    pub(super) fn restore(&mut self, driver: &device_settings::Driver, first: u16) {
        self.driver_id = Some(driver.id.clone());
        self.input_pair = driver.input_pair;
        self.output_pair = first;
    }

    pub(super) fn refresh(&mut self) {
        self.inventory = Some(ndms_io::asio::drivers().map_err(|error| error.to_string()));
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        playback: &Playback,
        has_project: bool,
        capture_active: bool,
        requested_rate: Option<u32>,
    ) -> Option<Action> {
        ui.label(strong(crate::settings::loc("ASIO"), 16.0));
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
                ui.label(secondary(crate::settings::loc(
                    "Refresh devices to list ASIO drivers.",
                )));
            }
            Some(Err(error)) => {
                ui.label(RichText::new(error).color(DANGER));
            }
            Some(Ok(drivers)) if drivers.is_empty() => {
                ui.label(secondary(crate::settings::loc("No ASIO drivers found.")));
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
            let live = output_routing::asio_pair_fields(
                ui,
                connected.map(|(_, channels)| (channels.supported_outputs.as_slice(), pairs.cue)),
                &mut self.input_pair,
                &mut self.output_pair,
            );
            if let Some((_, channels)) = connected {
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
                    click.picker(ui, pairs.cue.is_some());
                });
                if pairs != before {
                    action = Some(Action::SetOutputPairs(id, pairs));
                } else if click != before_click {
                    action = Some(Action::SetClickOutput(id, click));
                }
            }
            ui.label(secondary(crate::settings::loc(
                "Pairs use adjacent channels. Drivers may buffer all available inputs.",
            )));
        }
        // A saved driver that is currently missing can be retried by its exact id.
        // Never let a blank id make negotiation select the first installed driver.
        let saved = playback
            .preferred
            .asio
            .as_ref()
            .filter(|d| !d.id.is_empty() && self.driver_id.as_ref() == Some(&d.id));
        let retry = saved.is_some() && (playback.asio_fallback.is_some() || driver.is_none());
        let selected = driver.cloned().or_else(|| {
            saved.map(|d| DriverInfo {
                id: d.id.clone(),
                name: "saved driver".into(),
            })
        });
        if ui
            .add_enabled(
                selected.is_some() && has_project && !playback.preparing && !capture_active,
                primary_button(if retry { "Try again" } else { "Connect ASIO" }),
            )
            .clicked()
            && let Some(driver) = selected
        {
            action = Some(Action::ConnectAsio(Selection {
                driver,
                sample_rate: requested_rate,
                input_pair: self.input_pair,
                output_pair: self.output_pair,
            }));
        }
        if let Some(active) = playback.active_asio() {
            if ui
                .add_enabled(
                    !active.panel_open() && !capture_active,
                    quiet_button(crate::settings::loc("ASIO control panel")),
                )
                .clicked()
            {
                action = Some(Action::AsioControlPanel);
            }
            let info = active.config();
            if info.rate_refused {
                ui.label(
                    RichText::new(format!(
                        "ASIO declined the sample rate. Using {}.",
                        sample_rate(info.sample_rate)
                    ))
                    .color(WARNING),
                );
            }
            ui.label(secondary(crate::settings::loc(
                "Set the ASIO buffer size in the driver control panel.",
            )));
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
            let connected = playback
                .output
                .as_ref()
                .is_some_and(|output| !output.status().needs_reconnect);
            let status = match (fallback.silent, playback.preparing, connected) {
                (false, true, _) => "Connecting the WASAPI default output.",
                (true, true, _) => "Starting the silent playback clock.",
                (false, false, true) => "Using the WASAPI default output.",
                (true, false, true) => "Playback is silent. Connect an audio output to hear it.",
                (_, false, false) => "The fallback output is disconnected.",
            };
            ui.label(secondary(status));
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
            sample_rate: Some(48_000),
            driver: DriverInfo {
                id: "synthetic".into(),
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

impl super::Devices {
    pub(crate) fn driver_inputs(
        &mut self,
        ui: &mut Ui,
        playback: &Playback,
        busy: bool,
    ) -> Option<Action> {
        let active = playback.active_asio()?.config();
        let selection = playback.asio_recovery.as_ref()?;
        if self.asio.driver_id.as_ref() != Some(&selection.driver.id) {
            return None;
        }
        ui.label(secondary(&active.driver_name));
        if active.input_channels.is_empty() {
            ui.label(secondary(crate::settings::loc("No inputs on this driver.")));
            return None;
        }
        let mut first = self.asio.input_pair;
        let reconnect = ui
            .add_enabled_ui(
                !busy && !playback.preparing && !playback.active_asio()?.panel_open(),
                |ui| {
                    device_settings::asio_input_picker(
                        ui,
                        &active.input_channels,
                        &active.supported_inputs,
                        &mut first,
                    );
                    ui.add_enabled(
                        first != selection.input_pair,
                        primary_button("Apply ASIO input pair"),
                    )
                    .clicked()
                },
            )
            .inner;
        self.asio.input_pair = first;
        if !reconnect {
            return None;
        }
        let mut request = selection.clone();
        request.sample_rate = playback.preferred.sample_rate;
        request.input_pair = first;
        request.output_pair = playback
            .output_pairs
            .get(&format!("asio:{}", request.driver.id))
            .map_or(request.output_pair, |pairs| pairs.main.left);
        Some(Action::ConnectAsio(request))
    }
}
