// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{PluginParameterHost, PluginParameterRequest, PreparedPluginParameters};

use super::*;

pub(in crate::devices_editor::plugins) struct Job {
    target: Target,
    request: HostRequest,
    worker: Worker,
}

struct Worker {
    cancel: Arc<OpenCancellation>,
    deadline: Instant,
    result: Receiver<Result<PreparedPluginParameters, String>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel_preparation();
    }
}

impl crate::devices_editor::DeviceEditor {
    pub(crate) fn share_mcp_parameters(
        &self,
        session: &ProjectSession,
        playback: &crate::playback::Playback,
        catalog: &mut [ApprovedPlugin],
    ) {
        let loaded = playback.rack_hosted_parameters(session);
        let mut share = |device, plugin, approved: Option<&ApprovedBinary>| {
            if let Some(entry) = catalog.iter_mut().find(|entry| entry.id() == plugin)
                && same_binary(approved, self.plugins.binaries.approved(plugin))
            {
                entry.share_parameters(device);
                if let Some(parameters) = loaded.get(&device) {
                    entry.share_parameter_count(device, parameters.len());
                }
            }
        };
        for ((_, device, plugin), approved) in playback.track_hosted_approvals(session) {
            share(device, plugin, approved.as_ref());
        }
        for (device, plugin, approved) in playback.master_hosted_approvals(session) {
            share(device, plugin, approved.as_ref());
        }
        let rack_approvals = playback.rack_hosted_approvals(session);
        if !rack_approvals.is_empty() {
            for (device, plugin) in session.activated_rack_plugins() {
                if let Some(approved) = rack_approvals.get(&device) {
                    share(device, plugin, approved.as_ref());
                }
            }
        }
    }

    pub(crate) fn pending_mcp_parameters(&self) -> bool {
        self.plugins.parameter_job.is_some()
    }

    pub(crate) fn cancel_mcp_parameters(&mut self) {
        self.plugins.parameter_job = None;
    }

    pub(crate) fn start_mcp_parameters(&mut self, request: HostRequest, session: &ProjectSession) {
        let stamp = session.stamp();
        let HostAction::PluginParameters(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        };
        let Some(target) = self.plugins.parameter_target(action, session) else {
            request.finish(Err(HostRequestError::Denied), stamp);
            return;
        };
        if self.plugins.parameter_job.is_some()
            || request.is_cancelled()
            || request.expected_stamp() != stamp
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let cancel = Arc::new(OpenCancellation::default());
        let (tx, result) = mpsc::sync_channel(1);
        let run = {
            let action = action.clone();
            let target = target.clone();
            let cancel = cancel.clone();
            let doc = session.document().clone();
            move || {
                let response = prepare(&action, &doc, &target, &cancel);
                let _ = tx.send(response);
            }
        };
        if std::thread::Builder::new()
            .name("ndms-mcp-plugin".into())
            .spawn(run)
            .is_err()
        {
            request.finish(Err(HostRequestError::Failed), stamp);
            return;
        }
        self.plugins.parameter_job = Some(Job {
            target,
            request,
            worker: Worker {
                cancel,
                deadline: Instant::now() + WORKER_TIMEOUT,
                result,
            },
        });
    }

    pub(crate) fn poll_mcp_parameters(&mut self, session: &mut ProjectSession, busy: bool) -> bool {
        let Some(job) = self.plugins.parameter_job.take() else {
            return false;
        };
        let stamp = session.stamp();
        if busy
            || job.request.is_cancelled()
            || job.request.expected_stamp() != stamp
            || !self.plugins.available_for_parameters(&job.target, session)
        {
            job.request
                .finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if Instant::now() >= job.worker.deadline {
            job.request.finish(Err(HostRequestError::Failed), stamp);
            return false;
        }
        match job.worker.result.try_recv() {
            Ok(result) => job.request.finish_plugin_parameters(session, result),
            Err(TryRecvError::Empty) => self.plugins.parameter_job = Some(job),
            Err(TryRecvError::Disconnected) => {
                job.request.finish(Err(HostRequestError::Failed), stamp)
            }
        }
        session.stamp() != stamp
    }
}

impl PluginInspector {
    fn available_for_parameters(&self, target: &Target, session: &ProjectSession) -> bool {
        self.editor
            .as_ref()
            .is_none_or(|e| e.target.device != target.device)
            && self
                .pending_open
                .as_ref()
                .is_none_or(|(t, _)| t.device != target.device)
            && !self.live.moved(target.device)
            && target.matches(session, &self.binaries, &self.rack_approved)
    }

    fn parameter_target(
        &self,
        action: &PluginParameterRequest,
        session: &ProjectSession,
    ) -> Option<Target> {
        let plugin = action.plugin;
        let track = action.track;
        let device = action.device;
        let saved = if let Some(rack) = action.rack {
            let leaf = session.hosted_rack_child(track, rack, device, plugin)?;
            SavedState::Rack {
                rack,
                bytes: leaf.state,
            }
        } else {
            let (_, node) = session.hosted_device(track, device, plugin)?;
            SavedState::Insert(state_reference(node).ok()?)
        };
        let target = Target {
            track,
            device,
            plugin,
            generation: session.stamp().generation,
            binary: self.rack_approval(plugin, action.instrument)?,
            saved,
        };
        self.available_for_parameters(&target, session)
            .then_some(target)
    }
}

fn prepare(
    action: &PluginParameterRequest,
    doc: &ProjectDocument,
    target: &Target,
    cancel: &OpenCancellation,
) -> Result<PreparedPluginParameters, String> {
    let failure = || HostRequestError::Failed.message().to_owned();
    let initial = target.initial_state(doc).map_err(|_| failure())?;
    let worker = editor_worker().map_err(|_| failure())?;
    let mut host = PluginHost::open_cancellable(
        &worker,
        target.plugin,
        target.binary.as_ref(),
        48_000,
        WORKER_TIMEOUT,
        cancel,
    )
    .map_err(|_| failure())?;
    if let Some(state) = initial {
        host.restore_state(&state).map_err(|_| failure())?;
    }
    if host.info().instrument != action.instrument || host.info().descriptor.id != target.plugin {
        return Err(failure());
    }
    let result = action.prepare(&mut Parameters(&mut host))?;
    host.close().map_err(|_| failure())?;
    if let Some(binary) = &target.binary {
        binary.validate_for_launch().map_err(|_| failure())?;
    }
    Ok(result)
}

struct Parameters<'a>(&'a mut PluginHost);

impl PluginParameterHost for Parameters<'_> {
    fn parameters(&self) -> impl Iterator<Item = (u32, &str, f32, f32)> {
        self.0
            .info()
            .parameters
            .iter()
            .map(|p| (p.id, p.name.as_str(), p.min, p.max))
    }
    fn read(&mut self, id: u32) -> Result<(f32, String), HostRequestError> {
        let value = self.0.parameter(id).map_err(|_| HostRequestError::Failed)?;
        let text = match self.0.parameter_text(id) {
            Ok(text) => text,
            Err(PluginError::Rejected(_)) => String::new(),
            Err(_) => return Err(HostRequestError::Failed),
        };
        Ok((value, text))
    }
    fn set(&mut self, id: u32, value: f32) -> Result<(), HostRequestError> {
        self.0
            .set_parameter(id, value)
            .map_err(|_| HostRequestError::Failed)
    }
    fn save(&mut self) -> Result<Vec<u8>, HostRequestError> {
        self.0
            .save_state()
            .map(|state| state.as_bytes().to_vec())
            .map_err(|_| HostRequestError::Failed)
    }
}
