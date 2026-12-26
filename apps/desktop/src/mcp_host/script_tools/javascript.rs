// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;

use eframe::egui::Context;
use ndms_mcp::{HostAction, HostOutcome, HostRequest, HostRequestError, ScriptDraft};
use ndms_scripts::{Cancellation, CheckedJavaScript, ScriptError, ScriptHost};
use ndms_session::{ProjectSession, Stamp};

use crate::scripting::{ScriptPanel, installed_worker};

#[derive(Default)]
pub(in crate::mcp_host) struct JavaScriptChecks {
    pending: Option<Pending>,
}

struct Pending {
    request: Option<HostRequest>,
    cancel: Cancellation,
    result: mpsc::Receiver<Result<CheckedJavaScript, ScriptError>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl JavaScriptChecks {
    pub(in crate::mcp_host) fn submit(
        &mut self,
        request: HostRequest,
        stamp: Stamp,
        ctx: &Context,
    ) {
        let HostAction::ScriptDraft(ScriptDraft::JavaScript { source, .. }) = request.action()
        else {
            unreachable!("JavaScript draft dispatch");
        };
        if self.pending.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        let host = installed_worker().and_then(|path| {
            ScriptHost::new(&path).map_err(|_| "The installed script host is unavailable.".into())
        });
        let host = match host {
            Ok(host) => host,
            Err(error) => {
                request.finish(Ok(super::rejected(error)), stamp);
                return;
            }
        };
        let source = source.clone();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (sender, result) = mpsc::channel();
        let wake = ctx.clone();
        let started = std::thread::Builder::new()
            .name("ndms-mcp-javascript-check".into())
            .spawn(move || {
                let _ = sender.send(host.check_javascript(source, &worker_cancel));
                wake.request_repaint();
            });
        if started.is_err() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return;
        }
        self.pending = Some(Pending {
            request: Some(request),
            cancel,
            result,
        });
    }

    pub(in crate::mcp_host) fn sync(
        &mut self,
        permitted: bool,
        scripts: &mut ScriptPanel,
        session: &ProjectSession,
    ) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        let request = pending.request.as_ref().unwrap();
        let stamp = session.stamp();
        let result = if !permitted || request.expected_stamp() != stamp || request.is_cancelled() {
            Err(HostRequestError::Disconnected)
        } else {
            match pending.result.try_recv() {
                Ok(Ok(source)) => {
                    let HostAction::ScriptDraft(ScriptDraft::JavaScript { id, request, .. }) =
                        request.action()
                    else {
                        unreachable!("JavaScript draft dispatch");
                    };
                    Ok(scripts
                        .stage_mcp_javascript(session, id.as_deref(), source, request)
                        .map(HostOutcome::UserToolDrafted)
                        .unwrap_or_else(super::rejected))
                }
                Ok(Err(ScriptError::Rejected(error))) => Ok(super::rejected(error)),
                Ok(Err(ScriptError::Timeout)) => {
                    Ok(super::rejected("JavaScript syntax check timed out.".into()))
                }
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    Err(HostRequestError::Unavailable)
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
        };
        pending.request.take().unwrap().finish(result, stamp);
        self.pending = None;
    }
}

#[cfg(test)]
mod tests;
