// SPDX-License-Identifier: AGPL-3.0-only

//! Opens the saved shared output at launch, for a new project, on Play and after its device is
//! lost. As in Nota, a failed output is replaced by the system default and then by a silent
//! clock (MiniaudioDriver.cpp:104-133). The saved choice stays, so the next start tries it again.

use super::*;
use ndms_io::{IoError, OutputProblem, OutputStatus};

#[cfg(test)]
mod tests;

const SILENT: &str = "Playback is silent. Connect an audio output to hear it.";
const STOPPED: &str = "Audio output stopped. Press Play to continue, or connect another output in Audio and MIDI devices.";
const UNSTABLE: &str = "The audio output keeps stopping. Connect another output in Audio and MIDI devices, or press Play to try again.";

/// The output being opened for a route, or the one in use instead of the route's own settings.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Attempt {
    settings: OutputSettings,
    silent: bool,
    /// Why the route's own settings are not in use.
    problem: Option<String>,
}

impl Attempt {
    fn first(route: &OutputRoute) -> Self {
        Self {
            settings: route.settings.clone(),
            ..Self::default()
        }
    }

    /// What replaces this output after it failed. None if another output would fail too.
    fn after(self, error: &IoError) -> Option<Self> {
        if self.silent || !error.is_output_failure() {
            return None;
        }
        // Saved channel pairs return on every attempt, so equal settings do not end the search.
        let plain = OutputSettings {
            pair: self.settings.pair,
            cue_pair: self.settings.cue_pair,
            ..Default::default()
        };
        let next = (self.settings != plain)
            .then(|| self.settings.after_failure(error))
            .flatten();
        Some(Self {
            silent: next.is_none(),
            settings: next.unwrap_or_default(),
            problem: self.problem.or_else(|| Some(error.to_string())),
        })
    }
}

impl OutputRoute {
    /// The settings of the running output, which differ from the saved ones after a fallback.
    pub(super) fn in_use(&self) -> &OutputSettings {
        self.attempt
            .as_ref()
            .filter(|attempt| !attempt.silent)
            .map_or(&self.settings, |attempt| &attempt.settings)
    }

    pub(super) fn in_use_mut(&mut self) -> &mut OutputSettings {
        match &mut self.attempt {
            Some(attempt) if !attempt.silent => &mut attempt.settings,
            _ => &mut self.settings,
        }
    }

    pub(super) fn set_buffer_frames(&mut self, frames: Option<u32>) {
        self.settings.buffer_frames = frames;
        if let Some(attempt) = &mut self.attempt {
            attempt.settings.buffer_frames = frames;
        }
    }

    /// Record the output that opened. A route that opened as requested needs no attempt.
    fn opened(mut self) -> Self {
        if let Some(attempt) = self.attempt.take_if(|attempt| attempt.problem.is_none()) {
            self.settings = attempt.settings;
        }
        self
    }

    /// Why the chosen output is not in use, and which one is.
    pub(super) fn fallback_notice(&self) -> Option<String> {
        let attempt = self.attempt.as_ref();
        let silent = attempt.is_some_and(|attempt| attempt.silent);
        let kept = attempt.is_none_or(|attempt| attempt.settings.device_id.is_some());
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if let OutputMode::WasapiSharedFallback(reason) = &self.mode {
            let status = match attempt {
                _ if silent => SILENT,
                _ if kept => "Using WASAPI shared output.",
                _ => "Using the WASAPI default output.",
            };
            return Some(format!("{}. {status}", reason.trim_end_matches('.')));
        }
        let problem = attempt?.problem.as_ref()?.trim_end_matches('.');
        let (chosen, status) = match (&self.settings, silent) {
            (_, false) if kept => ("saved audio", "Using it at its own sample rate."),
            (_, false) => ("saved audio", "Using the system default output."),
            (settings, true) if settings.device_id.is_some() => ("saved audio", SILENT),
            (_, true) => ("system default", SILENT),
        };
        Some(format!("The {chosen} output failed: {problem}. {status}"))
    }
}

/// Bounds the reopenings of an output that stops whenever it starts.
#[derive(Default)]
pub(in crate::playback) struct Resets {
    last: Option<Instant>,
    in_a_row: u8,
}

impl Resets {
    const STEADY: Duration = Duration::from_secs(2);
    const LIMIT: u8 = 8;

    pub(super) fn allow(&mut self, now: Instant) -> bool {
        let steady = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= Self::STEADY);
        self.last = Some(now);
        self.in_a_row = if steady {
            1
        } else {
            self.in_a_row.saturating_add(1)
        };
        self.in_a_row <= Self::LIMIT
    }
}

/// The device went away or changed, so opening an output again can continue playback.
pub(super) fn is_lost(status: &OutputStatus) -> bool {
    status.needs_reconnect
        && matches!(
            status.problem,
            Some(
                OutputProblem::DeviceUnavailable
                    | OutputProblem::DeviceChanged
                    | OutputProblem::StreamInvalidated
            )
        )
}

impl Playback {
    pub(super) fn uses_shared_output(&self) -> bool {
        !self.route.mode.is_exclusive() && asio_id(&self.route.settings).is_none()
    }

    pub(super) fn open_shared_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        route: OutputRoute,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        let attempt = Attempt::first(&route);
        let (attempt, negotiation) = self.negotiate_shared(attempt)?;
        self.open_attempt(ctx, session, route, attempt, negotiation, start_at)
    }

    /// Open what replaces an output that was negotiated but did not start. Its sample rate can
    /// differ, so the graph is prepared again. False leaves the failure to the caller, because
    /// no other output can help or the previous one still plays.
    pub(super) fn open_after_failed_start(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        route: &OutputRoute,
        error: &IoError,
        start_at: Option<f64>,
    ) -> Result<bool, String> {
        if self
            .output
            .as_ref()
            .is_some_and(|output| !output.config().is_silent() && !output.status().needs_reconnect)
        {
            return Ok(false);
        }
        let Some(attempt) = route.attempt.clone().and_then(|failed| failed.after(error)) else {
            return Ok(false);
        };
        let (attempt, negotiation) = self.negotiate_shared(attempt)?;
        self.open_attempt(ctx, session, route.clone(), attempt, negotiation, start_at)?;
        Ok(true)
    }

    fn open_attempt(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        mut route: OutputRoute,
        attempt: Attempt,
        negotiation: OutputNegotiation,
        start_at: Option<f64>,
    ) -> Result<(), String> {
        route.attempt = Some(attempt);
        let plan = self.hosted_plan(session)?;
        self.prepare_open(ctx, session, plan, negotiation, route, start_at)
    }

    /// Find the first output that can be prepared. Every device keeps its own channel pairs.
    fn negotiate_shared(
        &self,
        mut attempt: Attempt,
    ) -> Result<(Attempt, OutputNegotiation), String> {
        let devices = (!self.output_pairs.is_empty())
            .then(host::devices)
            .and_then(Result::ok)
            .unwrap_or_default();
        while !attempt.silent {
            let pairs_device = self.restore_device_pairs(&mut attempt.settings, &devices);
            match host::shared(&attempt.settings) {
                Ok(negotiation) => {
                    Self::verify_pairs_device(pairs_device, &negotiation)?;
                    return Ok((attempt, negotiation));
                }
                Err(error) => {
                    attempt = attempt.after(&error).ok_or_else(|| error.to_string())?;
                }
            }
        }
        Ok((attempt, Output::negotiate_silent()))
    }

    /// Stop ends playback without closing the shared output, so one that is opening still opens.
    pub(super) fn keep_opening_output(&mut self) -> bool {
        let Some(GraphRequest {
            destination: GraphDestination::Open {
                route, start_at, ..
            },
            ..
        }) = &mut self.pending
        else {
            return false;
        };
        if route.attempt.is_none() {
            return false;
        }
        *start_at = None;
        true
    }

    /// Play looks for a device that was connected while playback was silent.
    pub(super) fn leave_silent_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> Result<bool, String> {
        #[cfg(test)]
        if self.test_silent_route {
            return Ok(false);
        }
        if !self.uses_shared_output() {
            return Ok(false);
        }
        let route = self.route.clone();
        let Ok((attempt, negotiation)) = self.negotiate_shared(Attempt::first(&route)) else {
            return Ok(false);
        };
        if attempt.silent {
            return Ok(false);
        }
        self.open_attempt(ctx, session, route, attempt, negotiation, Some(self.beat))?;
        Ok(true)
    }

    /// Continue on another output after the device went away, from the same beat
    /// (MainWindowViewModel.cs:187). A take ends first and playback stays stopped.
    pub(super) fn recover_shared_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        snapshot: Snapshot,
        recording: bool,
    ) {
        let start_at = self.interrupted_beat(tempo, snapshot, recording);
        if self.release_failed_output(session) {
            return;
        }
        if recording {
            self.output_lost = true;
            self.setup_failed(STOPPED.into());
        } else if !self.output_resets.allow(Instant::now()) {
            self.setup_failed(UNSTABLE.into());
        } else {
            self.reopen_shared_output(ctx, session, start_at);
        }
    }

    fn reopen_shared_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        start_at: Option<f64>,
    ) {
        let route = self.route.clone();
        if let Err(error) = self.open_shared_output(ctx, session, route, start_at) {
            self.setup_failed(error);
        }
    }

    /// Where playback continues after its output failed. None if it was stopped or recording.
    pub(super) fn interrupted_beat(
        &mut self,
        tempo: &TempoMap,
        snapshot: Snapshot,
        recording: bool,
    ) -> Option<f64> {
        if !self.playing || recording {
            return None;
        }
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
    }

    /// Close a failed output. True if its replacement was already being prepared.
    pub(super) fn release_failed_output(&mut self, session: &ProjectSession) -> bool {
        let pending = if self.connecting_output() {
            self.pending.take()
        } else {
            None
        };
        self.release_output_to_reopen();
        let replacing = pending.is_some();
        if replacing {
            self.pending = pending;
            self.graph_target = Some(stamp(session));
            self.preparing = true;
        }
        replacing
    }

    /// Open the saved output for a launch, or for the project that replaced the last one.
    pub(crate) fn schedule_output_resume(&mut self, ctx: &Context) {
        self.output_lost = false;
        self.output_resume = if self.route.mode.is_exclusive() {
            self.preferred.exclusive
        } else {
            asio_id(&self.route.settings).is_some() || host::opens_at_launch()
        };
        if self.output_resume {
            ctx.request_repaint();
        }
    }

    fn resume_saved_output(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
    ) -> Result<(), String> {
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if self.route.mode.is_exclusive() {
            return self.resume_wasapi_exclusive(ctx, session, None);
        } else if asio_id(&self.route.settings).is_some() {
            return self.resume_asio(ctx, session, None);
        }
        self.open_shared_output(ctx, session, self.route.clone(), None)
    }

    pub(super) fn poll_output_start(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        recording: bool,
    ) {
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        self.poll_asio_recovery(ctx, session, recording);
        let closed = |playback: &Self| playback.output.is_none() && !playback.connecting_output();
        if !recording && std::mem::take(&mut self.output_lost) && closed(self) {
            self.reopen_shared_output(ctx, session, None);
        }
        if std::mem::take(&mut self.output_resume)
            && closed(self)
            && let Err(error) = self.resume_saved_output(ctx, session)
        {
            self.setup_failed(error);
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        self.poll_asio_start(ctx);
    }

    /// Tell the main window once why the chosen output is not in use, or that an ASIO driver
    /// changed its settings. True marks a problem.
    pub(crate) fn take_output_notice(&mut self) -> Option<(String, bool)> {
        if self.preparing {
            return None;
        }
        if let Some(notice) = self.output_notice.take() {
            return self.output.is_some().then_some((notice, true));
        }
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        return self.take_asio_notice();
        #[cfg(not(any(all(windows, target_pointer_width = "64"), test)))]
        None
    }

    /// Take over the route of an output that opened, and report a fallback unless the same one
    /// was in use before.
    pub(super) fn output_opened(&mut self, route: OutputRoute) -> OutputRoute {
        #[cfg(any(all(windows, target_pointer_width = "64"), test))]
        if let (Some(fallback), Some(attempt)) = (&mut self.asio_fallback, &route.attempt) {
            fallback.silent = attempt.silent;
        }
        let route = route.opened();
        let fallback = route.fallback_notice();
        if fallback != self.output_fallback {
            self.output_notice.clone_from(&fallback);
            self.output_fallback = fallback;
        }
        route
    }
}
