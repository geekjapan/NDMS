// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::{
    io::{Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Child, Stdio},
};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Process as Child;

use crate::{
    ApprovedBinary, AudioBlock, EditorInfo, EditorKeyEvent, EditorMoves, MAX_EDITOR_KEYS,
    MidiEvent, ParameterEvent, ParameterTiming, PluginDescriptor, PluginError, PluginId,
    PluginInfo, PluginState, ProcessingObserver, ProcessingStatus, RegisteredUnit,
    authority::Launch,
    wire::{
        self, MAX_EDITOR_MOVES, MAX_EVENTS, MAX_LISTED_UNITS, MAX_MIDI_EVENTS, OpenReply, Reply,
        Request, Response, WORKER_ARGUMENT,
    },
};

/// Runs discovery in the scanner worker for the approved set only.
pub fn scan(worker: &Path, timeout: Duration) -> Result<Vec<PluginDescriptor>, PluginError> {
    let mut process = Worker::spawn(worker, Wait::limited(timeout))?;
    let Reply::Catalog(catalog) = process.request(&Request::Scan)? else {
        return Err(PluginError::Protocol("expected a catalog"));
    };
    process.finish()?;
    Ok(catalog)
}

/// Reads the Audio Units that macOS lists. This loads none of them.
pub fn registered_units(
    worker: &Path,
    timeout: Duration,
) -> Result<Vec<RegisteredUnit>, PluginError> {
    let mut units = Vec::new();
    loop {
        let mut process = Worker::spawn(worker, Wait::limited(timeout))?;
        let request = Request::ListRegistered { skip: units.len() };
        let Reply::Registered(page) = process.request(&request)? else {
            return Err(PluginError::Protocol("expected the Audio Unit list"));
        };
        process.finish()?;
        let more = page.len() == MAX_LISTED_UNITS;
        units.extend(page);
        if !more {
            return Ok(units);
        }
    }
}

/// Opens the selected plugin in the separate scanner worker at 48 kHz to inspect it.
pub fn probe(worker: &Path, id: PluginId, timeout: Duration) -> Result<PluginInfo, PluginError> {
    if id.binary_format().is_some() {
        return Err(PluginError::InvalidRequest(
            "binary plugins require explicit approval",
        ));
    }
    let mut process = Worker::spawn(worker, Wait::limited(timeout))?;
    let Reply::Info(info) = process.request(&Request::Probe { id })? else {
        return Err(PluginError::Protocol("expected plugin information"));
    };
    process.finish()?;
    Ok(info)
}

/// Scans one explicitly approved artifact in the scanner worker.
pub fn scan_binary(
    worker: &Path,
    approval: &ApprovedBinary,
    timeout: Duration,
) -> Result<Vec<PluginDescriptor>, PluginError> {
    scan_approved_binary(worker, approval, timeout, None)
}

/// Scans an existing approval with a fresh cancellation handle for this operation.
pub fn scan_binary_cancellable(
    worker: &Path,
    approval: &ApprovedBinary,
    timeout: Duration,
    cancellation: &OpenCancellation,
) -> Result<Vec<PluginDescriptor>, PluginError> {
    scan_approved_binary(worker, approval, timeout, Some(cancellation))
}

fn scan_approved_binary(
    worker: &Path,
    approval: &ApprovedBinary,
    timeout: Duration,
    cancellation: Option<&OpenCancellation>,
) -> Result<Vec<PluginDescriptor>, PluginError> {
    if let Some(cancellation) = cancellation {
        cancellation.check()?;
    }
    let format = approval.format();
    let (mut process, launch) =
        Worker::spawn_binary(worker, approval, Wait::limited(timeout), false)?;
    if let Some(cancellation) = cancellation {
        // Register before sending the only request that loads the approved binary.
        cancellation.register(&process)?;
    }
    let catalog = match (process.request(&launch.scan())?, approval.unit()) {
        (Reply::Catalog(catalog), None) => catalog,
        (Reply::Info(info), Some(unit)) if matches_id(&info, unit.descriptor.id) => {
            vec![info.descriptor]
        }
        _ => return Err(PluginError::Protocol("expected a catalog")),
    };
    let mut ids = std::collections::HashSet::new();
    if catalog.iter().any(|entry| {
        entry.id.binary_format() != Some(format)
            || !entry.id.supports_role(entry.instrument)
            || !ids.insert(entry.id)
    }) {
        return Err(PluginError::Protocol(
            "unexpected or duplicate class in scanner reply",
        ));
    }
    process.finish()?;
    Ok(catalog)
}

/// Instantiates one class from a specifically approved native artifact in the scanner worker.
pub fn probe_binary(
    worker: &Path,
    id: PluginId,
    approval: &ApprovedBinary,
    timeout: Duration,
) -> Result<PluginInfo, PluginError> {
    check_format(id, approval)?;
    let (mut process, launch) =
        Worker::spawn_binary(worker, approval, Wait::limited(timeout), false)?;
    let Reply::Info(info) = process.request(&launch.probe(id))? else {
        return Err(PluginError::Protocol("expected plugin information"));
    };
    if !matches_id(&info, id) {
        return Err(PluginError::Protocol("worker probed a different plugin"));
    }
    process.finish()?;
    Ok(info)
}

fn matches_id(info: &PluginInfo, id: PluginId) -> bool {
    info.descriptor.id == id
        && id.supports_role(info.instrument)
        && id.supports_role(info.descriptor.instrument)
}

fn check_format(id: PluginId, approval: &ApprovedBinary) -> Result<(), PluginError> {
    if id.binary_format() != Some(approval.format()) {
        return Err(PluginError::InvalidRequest(
            "plugin ID and approved binary format do not match",
        ));
    }
    if approval.unit().is_some_and(|unit| unit.descriptor.id != id) {
        return Err(PluginError::InvalidRequest(
            "this Audio Unit was not approved",
        ));
    }
    Ok(())
}

/// The longest that closing live playback waits for a worker to detach or close.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(40);
/// How often a request without a time limit looks for a cancelled render.
const CANCEL_POLL: Duration = Duration::from_millis(20);
/// The longest that an offline render waits for the exit of a worker that already hung up.
const EXIT_GRACE: Duration = Duration::from_secs(3);

/// A single in-progress control open. Cancellation interrupts a blocked worker
/// without borrowing its IPC stream or retaining the process after it exits.
#[derive(Default)]
pub struct OpenCancellation {
    state: Mutex<Opening>,
    wait_for_shutdown: AtomicBool,
}

#[derive(Default)]
enum Opening {
    #[default]
    Idle,
    Running(Weak<Mutex<Child>>),
    Cancelled,
    Finished(Weak<Mutex<Child>>),
}

impl OpenCancellation {
    /// How long shutdown may wait for this worker's answer before it ends the process.
    /// A test that reads what the worker recorded waits as long as the request itself may take.
    pub(crate) fn shutdown_grace(&self) -> Duration {
        if self.wait_for_shutdown.load(Ordering::Acquire) {
            Duration::MAX
        } else {
            SHUTDOWN_GRACE
        }
    }

    pub(crate) fn wait_for_shutdown(&self) {
        self.wait_for_shutdown.store(true, Ordering::Release);
    }

    fn check(&self) -> Result<(), PluginError> {
        if matches!(
            *self.state.lock().unwrap_or_else(|e| e.into_inner()),
            Opening::Idle
        ) {
            Ok(())
        } else {
            Err(PluginError::InvalidRequest(
                "plugin open cancelled or reused",
            ))
        }
    }

    fn register(&self, process: &Worker) -> Result<(), PluginError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*state, Opening::Idle) {
            return Err(PluginError::InvalidRequest(
                "plugin open cancelled or reused",
            ));
        }
        *state = Opening::Running(Arc::downgrade(&process.child));
        Ok(())
    }

    pub fn cancel(&self) {
        self.interrupt(false);
    }

    /// Stop a host that is still preparing, including after the initial open reply.
    pub fn cancel_preparation(&self) {
        self.interrupt(true);
    }

    pub(crate) fn interrupt(&self, include_open_host: bool) {
        if let Some(child) = self.take_child(include_open_host) {
            let _ = child.lock().unwrap_or_else(|e| e.into_inner()).kill();
        }
    }

    #[cfg(unix)]
    pub(crate) fn terminate_stalled_au(&self) {
        if let Some(child) = self.take_child(true) {
            let mut child = child.lock().unwrap_or_else(|e| e.into_inner());
            if child.kill().is_ok() {
                let _ = child.wait();
            }
        }
    }

    fn take_child(&self, include_open_host: bool) -> Option<Arc<Mutex<Child>>> {
        let state = std::mem::replace(
            &mut *self.state.lock().unwrap_or_else(|e| e.into_inner()),
            Opening::Cancelled,
        );
        let child = match state {
            Opening::Running(child) => child,
            Opening::Finished(child) if include_open_host => child,
            _ => return None,
        };
        child.upgrade()
    }
}

/// An isolated plugin instance. Methods block and allocate, so use a control or offline thread.
pub struct PluginHost {
    process: Worker,
    info: PluginInfo,
    #[cfg(unix)]
    pub(crate) supports_au_workgroup: bool,
    offline: bool,
    processing_observer: Option<ProcessingObserver>,
}

impl PluginHost {
    pub fn parameter_text(&mut self, id: u32) -> Result<String, PluginError> {
        match self.process.request(&Request::ParameterText { id })? {
            Reply::ParameterText(text) => Ok(text),
            _ => Err(PluginError::Protocol("expected parameter text")),
        }
    }

    pub fn take_last_touched(&mut self) -> Result<Option<u32>, PluginError> {
        match self.process.request(&Request::TakeLastTouched)? {
            Reply::LastTouched(id) => Ok(id),
            _ => Err(PluginError::Protocol("expected editor gesture")),
        }
    }

    pub fn set_automatic_sleep(&mut self, automatic: bool) -> Result<(), PluginError> {
        self.process
            .expect_done(&Request::SetSleepMode { automatic })
    }

    pub fn open(
        worker: &Path,
        id: PluginId,
        sample_rate: impl Into<f64>,
        timeout: Duration,
    ) -> Result<Self, PluginError> {
        Self::open_approved(
            worker,
            id,
            None,
            sample_rate.into(),
            Wait::limited(timeout),
            false,
            None,
        )
    }

    /// Open an instance that belongs to one offline render. The render waits for it as long
    /// as it needs, as in-process hosting does. Setting `cancelled` ends any pending request
    /// with [`PluginError::Cancelled`] and leaves no worker behind.
    pub fn open_for_render(
        worker: &Path,
        id: PluginId,
        approval: Option<&ApprovedBinary>,
        sample_rate: impl Into<f64>,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self, PluginError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(PluginError::Cancelled);
        }
        Self::open_approved(
            worker,
            id,
            approval,
            sample_rate.into(),
            Wait::until(cancelled),
            false,
            None,
        )
    }

    pub fn open_binary(
        worker: &Path,
        id: PluginId,
        approval: &ApprovedBinary,
        sample_rate: impl Into<f64>,
        timeout: Duration,
    ) -> Result<Self, PluginError> {
        Self::open_approved(
            worker,
            id,
            Some(approval),
            sample_rate.into(),
            Wait::limited(timeout),
            false,
            None,
        )
    }

    /// Use only for an explicitly requested editor. On Linux this grants X11 access.
    pub fn open_binary_for_editor(
        worker: &Path,
        id: PluginId,
        approval: &ApprovedBinary,
        sample_rate: impl Into<f64>,
        timeout: Duration,
    ) -> Result<Self, PluginError> {
        Self::open_approved(
            worker,
            id,
            Some(approval),
            sample_rate.into(),
            Wait::limited(timeout),
            true,
            None,
        )
    }

    pub fn open_cancellable(
        worker: &Path,
        id: PluginId,
        approval: Option<&ApprovedBinary>,
        sample_rate: impl Into<f64>,
        timeout: Duration,
        cancellation: &OpenCancellation,
    ) -> Result<Self, PluginError> {
        Self::open_approved(
            worker,
            id,
            approval,
            sample_rate.into(),
            Wait::limited(timeout),
            false,
            Some(cancellation),
        )
    }

    /// Open for an explicit native-editor request, allowing the preparing host to be cancelled.
    pub fn open_editor_cancellable(
        worker: &Path,
        id: PluginId,
        approval: &ApprovedBinary,
        sample_rate: impl Into<f64>,
        timeout: Duration,
        cancellation: &OpenCancellation,
    ) -> Result<Self, PluginError> {
        Self::open_approved(
            worker,
            id,
            Some(approval),
            sample_rate.into(),
            Wait::limited(timeout),
            true,
            Some(cancellation),
        )
    }

    pub fn set_request_timeout(&mut self, timeout: Duration) -> Result<(), PluginError> {
        let wait = Wait::limited(timeout);
        wait.validate()?;
        self.process.wait = wait;
        Ok(())
    }

    fn open_approved(
        worker: &Path,
        id: PluginId,
        approval: Option<&ApprovedBinary>,
        sample_rate: f64,
        wait: Wait,
        editor: bool,
        cancellation: Option<&OpenCancellation>,
    ) -> Result<Self, PluginError> {
        if !wire::sample_rate::valid(sample_rate) {
            return Err(PluginError::InvalidRequest("invalid sample rate"));
        }
        if let Some(cancellation) = cancellation {
            cancellation.check()?;
        }
        let (mut process, request) = if let Some(approval) = approval {
            check_format(id, approval)?;
            let (process, launch) = Worker::spawn_binary(worker, approval, wait, editor)?;
            (process, launch.open(id, sample_rate))
        } else {
            if id.binary_format().is_some() {
                return Err(PluginError::InvalidRequest(
                    "binary plugins require explicit approval",
                ));
            }
            (
                Worker::spawn(worker, wait)?,
                Request::Open { id, sample_rate },
            )
        };
        // The worker does not load third-party code until it receives this request.
        if let Some(cancellation) = cancellation {
            cancellation.register(&process)?;
        }
        let OpenReply::Info(opened) = process.request_with_limit(&request, None)? else {
            return Err(PluginError::Protocol("expected plugin information"));
        };
        let info = opened.info;
        if let Some(cancellation) = cancellation {
            let mut state = cancellation.state.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(*state, Opening::Running(_)) {
                return Err(PluginError::InvalidRequest("plugin open cancelled"));
            }
            *state = Opening::Finished(Arc::downgrade(&process.child));
        }
        if !matches_id(&info, id) || info.sample_rate != sample_rate {
            return Err(PluginError::Protocol(
                "worker opened a different plugin or sample rate",
            ));
        }
        Ok(Self {
            process,
            info,
            #[cfg(unix)]
            supports_au_workgroup: opened.supports_au_workgroup,
            offline: false,
            processing_observer: None,
        })
    }

    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    pub fn sample_rate(&self) -> f64 {
        self.info.sample_rate
    }

    pub fn process(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
    ) -> Result<AudioBlock, PluginError> {
        self.process_with_midi(input, events, &[])
    }

    pub fn process_with_midi(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
    ) -> Result<AudioBlock, PluginError> {
        self.process_block(input, events, midi, None)
    }

    pub fn process_block(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
        transport: Option<crate::PluginTransport>,
    ) -> Result<AudioBlock, PluginError> {
        self.process_block_with_sidechain(input, None, events, midi, transport)
    }

    pub fn process_block_with_sidechain(
        &mut self,
        input: &AudioBlock,
        sidechain: Option<&AudioBlock>,
        events: &[ParameterEvent],
        midi: &[MidiEvent],
        transport: Option<crate::PluginTransport>,
    ) -> Result<AudioBlock, PluginError> {
        let sidechain = sidechain.filter(|_| self.info.descriptor.sidechain.is_some());
        if let Some(position) = transport {
            position.validate()?;
        }
        if (!self.info.instrument && !midi.is_empty())
            || midi.len() > MAX_MIDI_EVENTS
            || midi.iter().any(|event| !event.is_valid())
            || midi
                .windows(2)
                .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
        {
            return Err(PluginError::InvalidRequest("invalid instrument MIDI block"));
        }
        if self.info.parameter_timing == ParameterTiming::BlockStart
            && events.iter().any(|event| event.frame_offset != 0)
        {
            return Err(PluginError::InvalidRequest(
                "parameter changes require a block boundary",
            ));
        }
        if events.len() > MAX_EVENTS
            || events.iter().any(|event| {
                !event.value.is_finite() || event.frame_offset >= crate::BLOCK_FRAMES as u32
            })
            || events
                .windows(2)
                .any(|pair| pair[0].frame_offset > pair[1].frame_offset)
            || input
                .iter()
                .chain(sidechain.into_iter().flatten())
                .flatten()
                .any(|sample| !sample.is_finite())
        {
            return Err(PluginError::InvalidRequest(
                "invalid audio or parameter events",
            ));
        }
        if let Some(observer) = &self.processing_observer {
            let held = observer.requested_hold();
            if held != observer.status().held_by_editor {
                self.set_editor_hold(held)?;
            }
        }
        let Reply::Audio(output) = self.process.request(&Request::Process {
            input: input.to_vec(),
            sidechain: sidechain.map(|key| key.to_vec()),
            events: events.to_vec(),
            midi: midi.to_vec(),
            transport,
        })?
        else {
            return Err(PluginError::Protocol("expected rendered audio"));
        };
        if output.iter().flatten().any(|sample| !sample.is_finite()) {
            return Err(PluginError::Protocol("worker returned non-finite audio"));
        }
        let output = output
            .try_into()
            .map_err(|_| PluginError::Protocol("invalid output block size"))?;
        if let Some(observer) = self.processing_observer.clone() {
            observer.publish(self.processing_status()?);
        }
        Ok(output)
    }

    pub fn parameter(&mut self, id: u32) -> Result<f32, PluginError> {
        let Reply::Parameter(value) = self.process.request(&Request::GetParameter { id })? else {
            return Err(PluginError::Protocol("expected a parameter value"));
        };
        Ok(value)
    }

    pub fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError> {
        if !self
            .info
            .parameters
            .iter()
            .any(|parameter| parameter.id == id && (parameter.min..=parameter.max).contains(&value))
        {
            return Err(PluginError::InvalidRequest(
                "unknown parameter or value outside its range",
            ));
        }
        self.process
            .expect_done(&Request::SetParameter { id, value })
    }

    pub fn save_state(&mut self) -> Result<PluginState, PluginError> {
        let Reply::State(state) = self.process.request(&Request::SaveState)? else {
            return Err(PluginError::Protocol("expected plugin state"));
        };
        state.validate_for(self.info.descriptor.id)?;
        Ok(state)
    }

    pub fn restore_state(&mut self, state: &PluginState) -> Result<(), PluginError> {
        state.validate_for(self.info.descriptor.id)?;
        self.process
            .expect_done(&Request::RestoreState(state.clone()))?;
        if !self.info.supports_offline_info {
            return Ok(());
        }
        // Reuse the negotiated info reply without changing the selected processing mode.
        match self.set_offline(self.offline) {
            Err(PluginError::Rejected(_)) => {
                self.process.terminate();
                Err(PluginError::Protocol(
                    "worker did not report latency after state restore",
                ))
            }
            result => result,
        }
    }

    pub fn reset(&mut self) -> Result<(), PluginError> {
        self.process.expect_done(&Request::Reset)
    }

    #[cfg(unix)]
    pub(crate) fn set_audio_workgroup(
        &mut self,
        device_uid: Option<String>,
    ) -> Result<(), PluginError> {
        self.process
            .expect_done(&Request::SetAudioWorkgroup { device_uid })
    }

    pub fn set_offline(&mut self, offline: bool) -> Result<(), PluginError> {
        let return_info = self.info.supports_offline_info;
        let request = Request::SetOffline {
            offline,
            return_info,
        };
        if !return_info {
            return self.process.expect_done(&request);
        }
        match self.process.request(&request)? {
            Reply::Info(info)
                if info.descriptor.id == self.info.descriptor.id
                    && info.sample_rate == self.info.sample_rate
                    && info.supports_offline_info =>
            {
                self.info = info;
                self.offline = offline;
                Ok(())
            }
            _ => {
                self.process.terminate();
                Err(PluginError::Protocol(
                    "expected updated information for the same plugin and sample rate",
                ))
            }
        }
    }

    pub fn open_editor(&mut self) -> Result<EditorInfo, PluginError> {
        self.editor(&Request::OpenEditor)?
            .ok_or(PluginError::Protocol("editor did not open"))
    }

    pub fn editor_status(&mut self) -> Result<Option<EditorInfo>, PluginError> {
        self.editor(&Request::EditorStatus)
    }

    /// Services the owned window on the control thread and drains its key queue.
    pub fn service_editor(
        &mut self,
        claimed: &[i32],
    ) -> Result<(Option<EditorInfo>, Vec<EditorKeyEvent>), PluginError> {
        if claimed.len() > MAX_EDITOR_KEYS {
            return Err(PluginError::InvalidRequest("too many editor key claims"));
        }
        let Reply::EditorEvents { window, events } = self.process.request_with_limit(
            &Request::ServiceEditor {
                claimed: claimed.to_vec(),
            },
            // A visible AppKit window can spend the first turn negotiating its size.
            // Keep the control deadline bounded by both two seconds and the caller's limit.
            Some(Duration::from_secs(2)),
        )?
        else {
            return Err(PluginError::Protocol("expected native editor events"));
        };
        if events.len() > MAX_EDITOR_KEYS {
            return Err(PluginError::Protocol("too many native editor events"));
        }
        Ok((self.check_editor(window)?, events))
    }

    /// Read what changed in the plug-in since the last call. The first call after a window opens
    /// or a state is restored reports only later changes.
    pub fn take_editor_moves(&mut self) -> Result<EditorMoves, PluginError> {
        let Reply::EditorMoves(moves) = self.process.request(&Request::TakeEditorMoves)? else {
            return Err(PluginError::Protocol("expected plug-in editor moves"));
        };
        let known = |id: u32| self.info.parameters.iter().any(|info| info.id == id);
        if moves.values.len() > MAX_EDITOR_MOVES
            || moves.gestures.len() > MAX_EDITOR_MOVES
            || (moves.values.iter()).any(|&(id, value)| !value.is_finite() || !known(id))
            || moves.gestures.iter().any(|&(id, _)| !known(id))
        {
            return Err(PluginError::Protocol("invalid plug-in editor moves"));
        }
        Ok(moves)
    }

    /// Keep an isolated render instance active on behalf of its real editor.
    pub fn set_editor_hold(&mut self, held: bool) -> Result<(), PluginError> {
        self.process.expect_done(&Request::SetEditorHold { held })
    }

    /// Enable processing readback for an isolated synchronous diagnostic graph.
    /// Each observed block makes an extra control request to the worker.
    pub fn observe_processing(&mut self) -> Result<ProcessingObserver, PluginError> {
        if let Some(observer) = &self.processing_observer {
            return Ok(observer.clone());
        }
        let observer = ProcessingObserver::new(self.processing_status()?);
        self.processing_observer = Some(observer.clone());
        Ok(observer)
    }

    pub fn processing_status(&mut self) -> Result<ProcessingStatus, PluginError> {
        let Reply::ProcessingStatus(status) = self.process.request(&Request::ProcessingStatus)?
        else {
            return Err(PluginError::Protocol("expected native processing status"));
        };
        Ok(status)
    }

    /// Opt the open editor (or the next editor to open) into one preview on close.
    /// Disabling also discards any pending preview bytes.
    pub fn set_editor_preview_capture(&mut self, enabled: bool) -> Result<(), PluginError> {
        self.process
            .expect_done(&Request::SetEditorPreviewCapture { enabled })
    }

    /// Take the JPEG from the last editor close, while the host is still alive.
    /// Returns no preview on unsupported platforms or if rendering failed.
    pub fn take_editor_preview(&mut self) -> Result<Option<Vec<u8>>, PluginError> {
        let Reply::EditorPreview(preview) = self.process.request(&Request::TakeEditorPreview)?
        else {
            return Err(PluginError::Protocol("expected native editor preview"));
        };
        if preview
            .as_ref()
            .is_some_and(|bytes| bytes.len() > wire::MAX_EDITOR_PREVIEW_BYTES)
        {
            return Err(PluginError::Protocol("native editor preview is too large"));
        }
        Ok(preview)
    }

    pub fn close_editor(&mut self) -> Result<(), PluginError> {
        self.process.expect_done(&Request::CloseEditor)
    }

    fn editor(&mut self, request: &Request) -> Result<Option<EditorInfo>, PluginError> {
        let Reply::Editor(editor) = self.process.request(request)? else {
            return Err(PluginError::Protocol("expected native editor status"));
        };
        self.check_editor(editor)
    }

    fn check_editor(&self, editor: Option<EditorInfo>) -> Result<Option<EditorInfo>, PluginError> {
        if editor
            .as_ref()
            .is_some_and(|info| info.worker_pid != self.process.child().id())
        {
            return Err(PluginError::Protocol(
                "editor belongs to a different process",
            ));
        }
        Ok(editor)
    }

    pub fn close(mut self) -> Result<(), PluginError> {
        self.process.expect_done(&Request::Close)?;
        self.process.finish()
    }
}

/// How long a caller waits for its worker.
#[derive(Clone)]
struct Wait {
    /// The limit of one request. An offline render has none.
    limit: Option<Duration>,
    cancelled: Option<Arc<AtomicBool>>,
}

impl Wait {
    fn limited(limit: Duration) -> Self {
        Self {
            limit: Some(limit),
            cancelled: None,
        }
    }

    fn until(cancelled: Arc<AtomicBool>) -> Self {
        Self {
            limit: None,
            cancelled: Some(cancelled),
        }
    }

    fn validate(&self) -> Result<(), PluginError> {
        if self
            .limit
            .is_some_and(|limit| limit.is_zero() || Instant::now().checked_add(limit).is_none())
        {
            return Err(PluginError::InvalidRequest("invalid worker timeout"));
        }
        Ok(())
    }

    fn cancelled(&self) -> bool {
        self.cancelled
            .as_ref()
            .is_some_and(|cancelled| cancelled.load(Ordering::Acquire))
    }

    fn deadline(&self, limit: Option<Duration>) -> Deadline<'_> {
        let limit = [self.limit, limit].into_iter().flatten().min();
        Deadline {
            at: limit.map(|limit| Instant::now() + limit),
            cancelled: self.cancelled.as_deref(),
        }
    }
}

#[derive(Clone, Copy)]
struct Deadline<'a> {
    at: Option<Instant>,
    cancelled: Option<&'a AtomicBool>,
}

impl Deadline<'_> {
    /// The time to wait before asking again, or an error once the wait is over.
    fn remaining(&self) -> io::Result<Duration> {
        let mut remaining = self.at.map_or(Duration::MAX, |at| {
            at.saturating_duration_since(Instant::now())
        });
        if let Some(cancelled) = self.cancelled {
            if cancelled.load(Ordering::Acquire) {
                remaining = Duration::ZERO;
            }
            remaining = remaining.min(CANCEL_POLL);
        }
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(remaining)
    }
}

struct Worker {
    #[cfg(unix)]
    socket: UnixStream,
    #[cfg(windows)]
    socket: windows::Pipe,
    #[cfg(windows)]
    artifact_lock: Option<crate::approval::LaunchLock>,
    child: Arc<Mutex<Child>>,
    wait: Wait,
    _approval: Option<ApprovedBinary>,
}

impl Worker {
    fn child(&self) -> MutexGuard<'_, Child> {
        self.child.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn spawn(executable: &Path, wait: Wait) -> Result<Self, PluginError> {
        #[cfg(unix)]
        let executable = executable.canonicalize()?;
        #[cfg(windows)]
        let pinned = crate::WorkerExecutable::new(&std::path::absolute(executable)?)?;
        #[cfg(windows)]
        let executable = pinned.path();
        Self::launch(Command::new(executable).arg(WORKER_ARGUMENT), wait, false)
    }

    fn spawn_binary(
        executable: &Path,
        approval: &ApprovedBinary,
        wait: Wait,
        editor: bool,
    ) -> Result<(Self, Launch), PluginError> {
        #[cfg(unix)]
        let executable = executable.canonicalize()?;
        #[cfg(windows)]
        let pinned = crate::WorkerExecutable::new(&std::path::absolute(executable)?)?;
        #[cfg(windows)]
        let executable = pinned.path();
        #[cfg(unix)]
        let launch = approval.launch()?;
        #[cfg(windows)]
        let (launch, artifact_lock) = approval.launch()?;
        let mut worker = Self::launch(Command::new(executable).arg(WORKER_ARGUMENT), wait, editor)?;
        #[cfg(windows)]
        {
            worker.artifact_lock = artifact_lock;
        }
        worker._approval = Some(approval.clone());
        Ok((worker, launch))
    }

    fn launch(command: &mut Command, wait: Wait, _editor: bool) -> Result<Self, PluginError> {
        wait.validate()?;
        #[cfg(unix)]
        let (socket, child) = launch_unix(command, _editor)?;
        #[cfg(windows)]
        let (socket, child) = windows::Pipe::launch(command)?;
        Ok(Self {
            socket,
            child: Arc::new(Mutex::new(child)),
            wait,
            #[cfg(windows)]
            artifact_lock: None,
            _approval: None,
        })
    }

    fn request(&mut self, request: &Request) -> Result<Reply, PluginError> {
        self.request_with_limit(request, None)
    }

    fn request_with_limit<I: serde::de::DeserializeOwned>(
        &mut self,
        request: &Request,
        limit: Option<Duration>,
    ) -> Result<Response<I>, PluginError> {
        let deadline = self.wait.deadline(limit);
        #[cfg(unix)]
        let mut socket = DeadlineSocket {
            io: &mut self.socket,
            deadline,
        };
        #[cfg(windows)]
        let mut socket = self.socket.deadline(deadline);
        let result = wire::write(&mut socket, request).and_then(|()| wire::read(&mut socket));
        match result {
            Ok(Some(Response::Error(message))) => {
                self.finish()?;
                Err(PluginError::Worker(message))
            }
            Ok(Some(Response::Rejected(message))) => Err(PluginError::Rejected(message)),
            Ok(Some(reply)) => Ok(reply),
            Err(PluginError::Io(ref error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                self.terminate();
                Err(self.timed_out())
            }
            Ok(None) => self.disconnected(PluginError::Protocol("worker closed the connection")),
            Err(error) => self.disconnected(error),
        }
    }

    fn expect_done(&mut self, request: &Request) -> Result<(), PluginError> {
        match self.request(request)? {
            Reply::Done => Ok(()),
            _ => Err(PluginError::Protocol("expected completion")),
        }
    }

    fn timed_out(&self) -> PluginError {
        if self.wait.cancelled() {
            PluginError::Cancelled
        } else {
            PluginError::Timeout
        }
    }

    fn finish(&mut self) -> Result<(), PluginError> {
        // The worker owes no more audio here, so even an unlimited render stops waiting.
        let wait = self.wait.clone();
        let deadline = wait.deadline(wait.limit.is_none().then_some(EXIT_GRACE));
        loop {
            if let Some(status) = self.child().try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(PluginError::WorkerExit(status))
                };
            }
            let Ok(remaining) = deadline.remaining() else {
                self.terminate();
                return Err(self.timed_out());
            };
            thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    }

    fn disconnected<T>(&mut self, error: PluginError) -> Result<T, PluginError> {
        // EOF may arrive before waitpid can observe the exit status.
        match self.finish() {
            Err(PluginError::WorkerExit(status)) => Err(PluginError::WorkerExit(status)),
            _ => Err(error),
        }
    }

    fn terminate(&mut self) {
        #[cfg(windows)]
        self.socket.terminate();
        #[cfg_attr(windows, allow(unused_mut))]
        let mut child = self.child();
        if matches!(child.try_wait(), Ok(None) | Err(_)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(unix)]
fn launch_unix(command: &mut Command, _editor: bool) -> io::Result<(UnixStream, Child)> {
    command.env_clear();
    #[cfg(target_os = "macos")]
    if crate::transparent_editor_probe() {
        command.env("NDMS_ABI_TRANSPARENT_EDITORS", "1");
    }
    #[cfg(target_os = "linux")]
    if _editor {
        for key in ["DISPLAY", "XAUTHORITY"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    let (socket, worker_socket) = UnixStream::pair()?;
    socket.set_nonblocking(true)?;
    let stdin = Stdio::from(OwnedFd::from(worker_socket.try_clone()?));
    let stdout = Stdio::from(OwnedFd::from(worker_socket));
    let child = command
        .current_dir("/")
        .stdin(stdin)
        .stdout(stdout)
        .stderr(Stdio::null())
        .spawn()?;
    // Command retains owned descriptors for future spawns.
    command.stdin(Stdio::null()).stdout(Stdio::null());
    Ok((socket, child))
}

#[cfg(unix)]
struct DeadlineSocket<'a> {
    io: &'a mut UnixStream,
    deadline: Deadline<'a>,
}

#[cfg(unix)]
impl DeadlineSocket<'_> {
    fn wait_ready(&self, events: libc::c_short) -> io::Result<()> {
        let mut fd = libc::pollfd {
            fd: self.io.as_raw_fd(),
            events,
            revents: 0,
        };
        loop {
            let millis = self.deadline.remaining()?.as_millis().saturating_add(1);
            let timeout = millis.min(i32::MAX as u128) as i32;
            // The borrowed socket keeps this single descriptor open for the poll call.
            let result = unsafe { libc::poll(&mut fd, 1, timeout) };
            if result > 0 {
                return Ok(());
            }
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

#[cfg(unix)]
impl Read for DeadlineSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.wait_ready(libc::POLLIN)?;
            match self.io.read(bytes) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                result => return result,
            }
        }
    }
}

#[cfg(unix)]
impl Write for DeadlineSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        loop {
            self.wait_ready(libc::POLLOUT)?;
            match self.io.write(bytes) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.io.flush()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn cancellation_prevents_launch_and_interrupts_a_pending_request() {
        let cancelled = OpenCancellation::default();
        cancelled.cancel();
        let result = PluginHost::open_cancellable(
            Path::new("/does/not/exist"),
            PluginId::AppleLowPass,
            None,
            48_000,
            Duration::from_secs(30),
            &cancelled,
        );
        assert!(matches!(result, Err(PluginError::InvalidRequest(_))));

        let opening = OpenCancellation::default();
        let mut worker = Worker::launch(
            Command::new("/bin/sleep").arg("30"),
            Wait::limited(Duration::from_secs(30)),
            false,
        )
        .unwrap();
        opening.register(&worker).unwrap();
        let started = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(20));
                opening.cancel();
            });
            assert!(worker.request(&Request::Scan).is_err());
        });
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!worker.child().try_wait().unwrap().unwrap().success());
        assert!(opening.register(&worker).is_err());
    }

    #[test]
    fn unresponsive_worker_is_terminated_and_reaped() {
        let mut sleeper = Command::new("/bin/sleep");
        let limit = Wait::limited(Duration::from_millis(120));
        let mut worker = Worker::launch(sleeper.arg("30"), limit, false).unwrap();
        assert!(matches!(
            worker.request(&Request::Scan),
            Err(PluginError::Timeout)
        ));
        assert!(!worker.child().try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn a_render_waits_for_its_worker_until_it_is_cancelled() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut worker = Worker::launch(
            Command::new("/bin/sleep").arg("30"),
            Wait::until(Arc::clone(&cancelled)),
            false,
        )
        .unwrap();
        let started = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                cancelled.store(true, Ordering::Release);
            });
            assert!(matches!(
                worker.request(&Request::Scan),
                Err(PluginError::Cancelled)
            ));
        });
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert!(!worker.child().try_wait().unwrap().unwrap().success());

        let refused = PluginHost::open_for_render(
            Path::new("/does/not/exist"),
            PluginId::AppleLowPass,
            None,
            48_000,
            cancelled,
        );
        assert!(matches!(refused, Err(PluginError::Cancelled)));
    }

    #[test]
    fn worker_reply_is_readable_after_the_peer_closes() {
        let (mut local, mut worker) = UnixStream::pair().unwrap();
        local.set_nonblocking(true).unwrap();
        wire::write(&mut worker, &Reply::Done).unwrap();
        drop(worker);

        let mut local = DeadlineSocket {
            io: &mut local,
            deadline: Deadline {
                at: Some(Instant::now() + Duration::from_secs(1)),
                cancelled: None,
            },
        };
        assert!(matches!(wire::read(&mut local).unwrap(), Some(Reply::Done)));
        assert!(wire::read::<Reply>(&mut local).unwrap().is_none());
    }

    #[test]
    fn worker_failure_is_reported() {
        let mut failure = Command::new("/bin/sh");
        let mut worker = Worker::launch(
            failure.args(["-c", "exit 17"]),
            Wait::limited(Duration::from_secs(1)),
            false,
        )
        .unwrap();
        assert!(matches!(
            worker.request(&Request::Scan),
            Err(PluginError::WorkerExit(status)) if status.code() == Some(17)
        ));
    }
}
