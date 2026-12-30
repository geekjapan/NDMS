// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;
use ndms_effects::{TruePeakCoeffs, TruePeakMeter};
use ndms_engine::{HardwareMonitorRoute, MixerLevel};
use ndms_io::{Input, InputPort};

// The saved track choice never grants access to a device.
#[derive(PartialEq)]
pub(super) struct Scope {
    project: u64,
    pub(super) device: String,
    channels: Vec<bool>,
    destination: (u64, u32),
}

struct Grant {
    scope: Scope,
    pending: Option<mpsc::Receiver<Result<(), ndms_io::IoError>>>,
}

struct Source {
    owner: Input,
    port: InputPort,
}

struct Tap {
    input: Input,
    routes: Vec<HardwareMonitorRoute>,
    meters: Vec<ArmedMeter>,
}

// Armed tracks in Auto keep their clips and effects. Their inputs go only to this reader.
struct ArmedMeter {
    index: usize,
    output: ndms_io::OutputMonitor,
    history: [TruePeakMeter; 2],
    level: Option<MixerLevel>,
}

impl ArmedMeter {
    fn read(&mut self) -> Option<MixerLevel> {
        static COEFFICIENTS: std::sync::LazyLock<TruePeakCoeffs> =
            std::sync::LazyLock::new(ndms_effects::true_peak_coeffs);
        let mut samples = [[0.0; 2]; 4096];
        let count = self
            .output
            .sink
            .mix(self.output.generation, &mut samples, 1.0);
        if count == 0 {
            return None;
        }
        let mut level = MixerLevel::default();
        let mut squares = [0.0_f64; 2];
        for frame in &samples[..count] {
            for (i, &sample) in frame.iter().enumerate() {
                level.peak[i] = level.peak[i].max(sample.abs());
                squares[i] += f64::from(sample).powi(2);
                level.true_peak[i] =
                    level.true_peak[i].max(self.history[i].detect(sample, &COEFFICIENTS));
            }
        }
        level.rms = squares.map(|sum| (sum / count as f64).sqrt() as f32);
        Some(level)
    }
}

#[derive(Default)]
pub(super) struct Monitoring {
    grant: Option<Grant>,
    approval: u64,
    source: Option<Source>,
    tap: Option<Tap>,
    applied: Option<Stamp>,
}

impl Monitoring {
    pub(super) fn port(&self) -> Option<InputPort> {
        self.source.as_ref().map(|source| source.port.clone())
    }

    pub(super) fn enabled(&self) -> bool {
        self.grant.is_some()
    }

    pub(super) fn pending(&self) -> bool {
        self.grant
            .as_ref()
            .is_some_and(|grant| grant.pending.is_some())
    }

    fn detach(&mut self, playback: &mut Playback) {
        if self
            .tap
            .take()
            .is_some_and(|tap| tap.routes.len() > tap.meters.len())
        {
            // The producer is already closed even if the command queue is full.
            let _ = playback.set_record_monitor(None);
        }
    }

    fn revoke(&mut self, playback: &mut Playback) {
        self.grant = None;
        self.applied = None;
        self.detach(playback);
        self.release_idle_input();
    }

    fn release_idle_input(&mut self) {
        if self.tap.is_none()
            && (self.applied.is_some() || self.grant.is_none())
            && self.source.as_ref().is_some_and(|s| !s.port.recording())
        {
            self.source = None;
        }
    }
}

impl RecordingState {
    pub(super) fn monitor_scope(
        &self,
        project: u64,
        playback: &Playback,
        preferences: &Preferences,
    ) -> Option<Scope> {
        let selected = self.audio_device()?;
        let layout = self.input_layout(playback.asio_input(), preferences)?;
        let destination = self.monitor_destination(playback)?;
        let channels: Vec<_> = (0..layout.channels).map(|i| layout.allows(i, 1)).collect();
        channels.contains(&true).then(|| Scope {
            project,
            device: selected.to_owned(),
            channels,
            destination,
        })
    }

    fn monitor_destination(&self, playback: &Playback) -> Option<(u64, u32)> {
        #[cfg(test)]
        let synthetic = self.settings.test_device.is_some();
        #[cfg(not(test))]
        let synthetic = false;
        playback.monitor_destination(synthetic)
    }

    pub(crate) fn monitor_approval(
        &self,
        project: u64,
        playback: &Playback,
        preferences: &Preferences,
    ) -> Option<u64> {
        let grant = self.monitor.grant.as_ref()?;
        (grant.pending.is_none()
            && grant.scope == self.monitor_scope(project, playback, preferences)?)
        .then_some(self.monitor.approval)
    }

    pub(super) fn draw_armed_input_level(&self, ui: &mut Ui, index: usize, stamp: Stamp) {
        if self.monitor.applied == Some(stamp)
            && let Some(level) = self
                .monitor
                .tap
                .as_ref()
                .and_then(|tap| tap.meters.iter().find(|meter| meter.index == index))
                .and_then(|meter| meter.level)
        {
            let peak = level.peak[0].max(level.peak[1]);
            let text = if peak > 0.0 {
                format!("Input {:.1} dBFS", 20.0 * peak.log10())
            } else {
                "Input −∞ dBFS".into()
            };
            ui.add(
                egui::ProgressBar::new(peak.clamp(0.0, 1.0))
                    .desired_width(115.0)
                    .text(text),
            );
        }
    }

    pub(super) fn draw_monitoring(
        &self,
        ui: &mut Ui,
        workspace: Option<&Workspace>,
        playback: &Playback,
        preferences: &Preferences,
        actions: &mut Vec<Action>,
    ) {
        let mut enabled = self.monitor.grant.is_some();
        if !enabled && (self.busy() || !self.may_have_input()) {
            return;
        }
        let available = workspace.is_some_and(|w| {
            self.default_input_unknown() && self.monitor_destination(playback).is_some()
                || self
                    .monitor_scope(w.session.stamp().generation, playback, preferences)
                    .is_some()
        });
        if ui
            .add_enabled(
                enabled || available,
                egui::Checkbox::new(&mut enabled, "Allow live input monitoring"),
            )
            .on_disabled_hover_text(loc("Connect an output and select an enabled audio input."))
            .changed()
        {
            actions.push(Action::Recording(RecordingAction::SetMonitoring(enabled)));
        }
        ui.small(loc("Use headphones to avoid feedback. Even when stopped, monitored tracks play enabled inputs and armed tracks show input levels."));
        ui.small(loc(
            "Inputs play at full level. Turn your output down before you start.",
        ));
        if self.monitor.pending() {
            ui.label(loc("Waiting for input permission. Uncheck to cancel."));
        } else if let Some(tap) = &self.monitor.tap {
            let dropped = tap.input.status().monitor_dropped_frames;
            ui.label(secondary(format!(
                "Audible inputs {} · Meter only {}",
                tap.routes.len() - tap.meters.len(),
                tap.meters.len()
            )));
            if dropped > 0 {
                ui.label(format!("Monitor missed {dropped} frames."));
            }
        } else if enabled {
            ui.label(secondary(loc(
                "Turn on monitoring for an available audio input on a track.",
            )));
        }
        ui.separator();
    }
}

impl Desktop {
    pub(super) fn set_monitoring(&mut self, enable: bool, ctx: &Context) -> Result<(), String> {
        if !enable {
            self.recording.monitor.revoke(&mut self.playback);
        } else if self.recording.monitor.grant.is_none() {
            if self.recording.busy() {
                return Err("Finish recording before enabling live monitoring.".into());
            }
            let scope = self
                .workspace
                .as_ref()
                .and_then(|w| {
                    self.recording.monitor_scope(
                        w.session.stamp().generation,
                        &self.playback,
                        &self.settings.current,
                    )
                })
                .ok_or("Connect an output and select an enabled audio input.")?;
            let pending = Some(self.request_input_permission(ctx)?);
            self.recording.monitor.approval = self.recording.monitor.approval.wrapping_add(1);
            self.recording.monitor.grant = Some(Grant { scope, pending });
        }
        Ok(())
    }

    pub(super) fn sync_live_monitor(&mut self, ctx: &Context) {
        let capturing = self.recording.capturing();
        if self.recording.monitor.grant.is_some() {
            if let Err(error) = self.refresh_monitor(capturing) {
                self.recording.monitor.revoke(&mut self.playback);
                self.recording.message = Some(format!("Live input monitoring stopped. {error}"));
            }
            let monitor = &mut self.recording.monitor;
            if let Some(tap) = &mut monitor.tap
                && !tap.meters.is_empty()
                && let Some(stamp) = monitor.applied
            {
                for meter in &mut tap.meters {
                    let level = meter.read();
                    if level.is_some() {
                        meter.level = level;
                    }
                    self.playback
                        .show_armed_input_level(stamp, meter.index, level);
                }
                ctx.request_repaint_after(Duration::from_millis(16));
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        self.recording.monitor.release_idle_input();
    }

    fn refresh_monitor(&mut self, capturing: bool) -> Result<(), String> {
        let changed = "Check the project and audio connections before enabling it again.";
        let session = &self.workspace.as_ref().ok_or(changed)?.session;
        let stamp = session.stamp();
        let scope = self
            .recording
            .monitor_scope(stamp.generation, &self.playback, &self.settings.current)
            .ok_or(changed)?;
        let monitor = &mut self.recording.monitor;
        let grant = monitor.grant.as_mut().ok_or(changed)?;
        if grant.scope != scope {
            return Err(changed.into());
        }
        if let Some(receiver) = &grant.pending {
            match receiver.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("Input permission was canceled.".into());
                }
                Ok(result) => result.map_err(|e| e.to_string())?,
            }
            grant.pending = None;
        }
        if let Some(problem) = monitor
            .source
            .as_ref()
            .and_then(|s| s.owner.status().problem)
        {
            monitor.source = None;
            return Err(format!("Input device failed ({problem:?})."));
        }
        if let Some(problem) = monitor
            .tap
            .as_ref()
            .and_then(|tap| tap.input.status().problem)
        {
            return Err(format!("Monitor input failed ({problem:?})."));
        }
        if monitor.applied == Some(stamp) {
            return Ok(());
        }
        let available = |(route, _): &(HardwareMonitorRoute, usize)| {
            let start = usize::from(route.first_channel);
            scope
                .channels
                .get(start..start + usize::from(route.width))
                .is_some_and(|lane| lane.iter().all(|enabled| *enabled))
        };
        let mut routes: Vec<_> = Playback::hardware_monitor_routes(session)
            .into_iter()
            .filter(available)
            .map(|(route, _)| route)
            .collect();
        let audible = routes.len();
        let meters: Vec<_> = Playback::armed_input_meters(session)
            .into_iter()
            .filter(available)
            .collect();
        routes.extend(meters.iter().map(|&(route, _)| route));
        monitor.applied = Some(stamp);
        if routes.is_empty() {
            monitor.detach(&mut self.playback);
            return Ok(());
        }
        if monitor.tap.as_ref().is_some_and(|tap| {
            tap.routes == routes
                && tap
                    .meters
                    .iter()
                    .map(|m| m.index)
                    .eq(meters.iter().map(|&(_, index)| index))
        }) {
            return Ok(());
        }
        if audible != 0 && !self.playback.monitor_ready() {
            monitor.tap = None;
            monitor.applied = None;
            return Ok(());
        }
        if monitor.source.is_none() {
            if capturing {
                return Err("Finish the take first.".into());
            }
            let device = self.recording.settings.input_device()?;
            if usize::from(device.config().channels) != scope.channels.len() {
                return Err("Refresh the input devices.".into());
            }
            let (owner, port) = device.start_shared().map_err(|e| e.to_string())?;
            monitor.source = Some(Source { owner, port });
        }
        // Only the monitor tap changes. A running take keeps its original clock and input.
        if audible == 0 {
            monitor.detach(&mut self.playback);
        } else {
            monitor.tap = None;
        }
        let port = &monitor.source.as_ref().unwrap().port;
        let (input, mut outputs) = port
            .device()
            .start_monitors(stamp.generation, &routes, scope.destination.1)
            .map_err(|e| e.to_string())?;
        let meters = meters
            .into_iter()
            .zip(outputs.drain(audible..))
            .map(|((_, index), output)| ArmedMeter {
                index,
                output,
                history: Default::default(),
                level: None,
            })
            .collect();
        if audible != 0 {
            self.playback.set_record_monitor(Some(outputs))?;
        }
        monitor.tap = Some(Tap {
            input,
            routes,
            meters,
        });
        Ok(())
    }
}
