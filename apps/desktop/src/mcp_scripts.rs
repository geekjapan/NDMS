// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_mcp::{
    ApprovedUserToolSource, McpServer, PendingUserTool, UserTool, UserToolDraft, UserToolInvocation,
};
use ndms_scripts::{Cancellation, ScriptError, ScriptTransport, StagedRun, ToolAccess};
use ndms_session::{ProjectSession, Stamp};
use serde_json::json;

use crate::scripting::{ScriptPanel, ScriptPublication, SourceShare};

const REVIEW_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct McpScripts {
    published: Vec<Arc<ScriptPublication>>,
    verify_at: Option<(Stamp, Instant)>,
    source_view: Option<SourceView>,
    drafts: Vec<PendingUserTool>,
    run: Option<Pending>,
    pub(crate) session_runtime: Option<ndms_mcp::SessionRuntimeView>,
}

struct SourceView {
    stamp: Stamp,
    id: String,
    fingerprint: ndms_scripts::Fingerprint,
    draft: Option<UserToolDraft>,
    verify_at: Instant,
}

pub(crate) fn public_script_error(error: ScriptError) -> String {
    match error {
        ScriptError::Session(_) => "The project could not apply the requested changes.".into(),
        ScriptError::Host(_) | ScriptError::Protocol(_) => "User tool worker failed.".into(),
        ScriptError::Rejected(_) | ScriptError::Source(_) => {
            "The script rejected the request.".into()
        }
        ScriptError::Unapproved(_) | ScriptError::Revoked(_) => "Script approval required.".into(),
        ScriptError::Cancelled | ScriptError::Timeout | ScriptError::Input(_) => error.to_string(),
    }
}

type ToolResult = mpsc::Receiver<Result<StagedRun, ScriptError>>;

struct Pending {
    publication: Arc<ScriptPublication>,
    invocation: Option<UserToolInvocation>,
    cancel: Cancellation,
    result: ToolResult,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl McpScripts {
    pub(crate) fn withdraw(&mut self, server: &mut McpServer) -> Result<(), String> {
        self.run = None;
        self.verify_at = None;
        if !self.published.is_empty() {
            self.published.clear();
            server
                .publish_user_tools(Vec::new())
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn withdraw_source(&mut self, server: &mut McpServer) -> Result<(), String> {
        if self.source_view.take().is_some() {
            server
                .publish_script_source(None)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn sync_source(
        &mut self,
        server: &mut McpServer,
        session: &ProjectSession,
        share: Option<SourceShare<'_>>,
    ) -> Result<(), String> {
        let Some(SourceShare {
            bundle,
            declaration,
            id,
            draft,
        }) = share
        else {
            return self.withdraw_source(server);
        };
        let now = Instant::now();
        let same = self.source_view.as_ref().is_some_and(|view| {
            view.stamp == session.stamp()
                && view.id == id
                && view.fingerprint == bundle.fingerprint()
                && view
                    .draft
                    .as_ref()
                    .map(|draft| (draft.source.as_str(), draft.request.as_str()))
                    == draft
        });
        if same
            && self
                .source_view
                .as_ref()
                .is_some_and(|view| view.verify_at > now)
        {
            return Ok(());
        }
        bundle
            .verify_session(session)
            .map_err(|error| error.to_string())?;
        if same {
            self.source_view
                .as_mut()
                .expect("current source view")
                .verify_at = now + REVIEW_INTERVAL;
            return Ok(());
        }
        let declaration_json = json!({
            "name": declaration.name, "description": declaration.description,
            "can": declaration.can, "schema": declaration.input_schema(),
        })
        .to_string();
        let operation = declaration.mcp_name();
        let draft = draft.map(|(source, request)| UserToolDraft {
            source: source.to_owned(),
            request: request.to_owned(),
        });
        server
            .publish_script_source(Some(ApprovedUserToolSource {
                stamp: session.stamp(),
                id: id.to_owned(),
                name: bundle.name().to_owned(),
                slug: operation["user_".len()..].to_owned(),
                patch: bundle.kind() == ndms_scripts::BundleScriptKind::ToolPatch,
                draft: draft.clone(),
                read_only: declaration.can == ToolAccess::Read,
                source: bundle.source().to_owned(),
                declaration_json,
            }))
            .map_err(|error| error.to_string())?;
        self.source_view = Some(SourceView {
            stamp: session.stamp(),
            id: id.to_owned(),
            fingerprint: bundle.fingerprint(),
            draft,
            verify_at: now + REVIEW_INTERVAL,
        });
        Ok(())
    }

    /// Clients may read back what they proposed. They never see a source that nobody shared.
    pub(crate) fn sync_drafts(
        &mut self,
        server: &mut McpServer,
        panel: &ScriptPanel,
    ) -> std::io::Result<()> {
        if panel
            .mcp_proposals()
            .map(|item| (&item.id, &item.source, &item.request))
            .eq(self
                .drafts
                .iter()
                .map(|item| (&item.id, &item.draft.source, &item.draft.request)))
        {
            return Ok(());
        }
        let drafts: Vec<_> = panel
            .mcp_proposals()
            .map(|item| PendingUserTool {
                id: item.id.clone(),
                name: item.name.clone(),
                patch: item.kind == ndms_session::ScriptAssetKind::ToolPatch,
                new: item.new,
                draft: UserToolDraft {
                    source: item.source.clone(),
                    request: item.request.clone(),
                },
            })
            .collect();
        server.publish_script_drafts(drafts.clone())?;
        self.drafts = drafts;
        Ok(())
    }

    pub(crate) fn cancel_run(&mut self) {
        self.run = None;
    }

    pub(crate) fn sync(
        &mut self,
        server: &mut McpServer,
        panel: &mut ScriptPanel,
        session: &ProjectSession,
    ) -> Result<(), String> {
        let now = Instant::now();
        let same = |panel: &ScriptPanel| {
            self.published
                .iter()
                .map(Arc::as_ptr)
                .eq(panel.mcp_publications().map(Arc::as_ptr))
        };
        if same(panel)
            && (self.published.is_empty()
                || self
                    .verify_at
                    .is_some_and(|(stamp, next)| stamp == session.stamp() && now < next))
        {
            return Ok(());
        }
        let status = panel.verify_publications(session);
        if !same(panel) {
            let publications: Vec<_> = panel.mcp_publications().cloned().collect();
            let retained = publications
                .iter()
                .filter(|p| self.published.iter().any(|old| Arc::ptr_eq(old, p)))
                .map(|p| p.declaration.mcp_name())
                .collect::<Vec<_>>();
            let tools = publications
                .iter()
                .map(|p| p.descriptor())
                .collect::<Result<_, _>>();
            if let Err(error) = tools.and_then(|tools| {
                server
                    .update_user_tools(tools, &retained)
                    .map_err(|error| error.to_string())
            }) {
                self.withdraw(server)?;
                return Err(error);
            }
            if let Some(run) = &self.run
                && !publications
                    .iter()
                    .any(|p| Arc::ptr_eq(p, &run.publication))
            {
                self.run = None;
            }
            self.published = publications;
        }
        self.verify_at = Some((session.stamp(), now + REVIEW_INTERVAL));
        status
    }

    pub(crate) fn submit(
        &mut self,
        session: &ProjectSession,
        invocation: UserToolInvocation,
        ctx: &Context,
        panel: &ScriptPanel,
    ) {
        let Some(publication) = self
            .published
            .iter()
            .find(|p| p.declaration.mcp_name() == invocation.name())
        else {
            invocation.finish(
                Err("This user tool is no longer published.".into()),
                session.stamp(),
            );
            return;
        };
        match self.start(session, publication, &invocation, ctx, panel) {
            Ok((cancel, result)) => {
                self.run = Some(Pending {
                    publication: Arc::clone(publication),
                    invocation: Some(invocation),
                    cancel,
                    result,
                });
            }
            Err(error) => invocation.finish(Err(error), session.stamp()),
        }
    }

    fn start(
        &self,
        session: &ProjectSession,
        publication: &ScriptPublication,
        invocation: &UserToolInvocation,
        ctx: &Context,
        panel: &ScriptPanel,
    ) -> Result<(Cancellation, ToolResult), String> {
        if invocation.is_cancelled() || invocation.expected_stamp() != session.stamp() {
            return Err("This user tool request is no longer current.".into());
        }
        if self.run.is_some() {
            return Err("Another user tool is running.".into());
        }
        let host = publication.host.clone();
        let (transport, loop_record_replace) = invocation.transport();
        let script = host
            .prepare_published_tool_with_tools(
                session,
                &publication.bundle,
                &publication.declaration,
                invocation.arguments().clone(),
                &panel.tools_for(&publication.bundle),
            )
            .and_then(|run| {
                let run =
                    crate::scripting::with_runtime(run, self.session_runtime.as_ref(), session)?;
                run.with_transport(
                    session,
                    ScriptTransport {
                        playing: transport.playing,
                        position_beats: transport.position_beats,
                        loop_record_replace,
                        session_selection: None,
                    },
                )
            })
            .map_err(public_script_error)?;
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (send, result) = mpsc::channel();
        let wake = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-mcp-user-tool".into())
            .spawn(move || {
                let _ = send.send(host.execute(script, &worker_cancel));
                wake.request_repaint();
            })
            .map_err(|_| "Could not start the user tool worker.".to_owned())?;
        Ok((cancel, result))
    }

    pub(crate) fn finish(&mut self, session: &mut ProjectSession) {
        let Some(pending) = &mut self.run else {
            return;
        };
        let invocation = pending.invocation.as_ref().expect("pending user tool");
        let received = if invocation.is_cancelled()
            || invocation.expected_stamp() != session.stamp()
        {
            Err("This user tool request is no longer current.".into())
        } else {
            match pending.result.try_recv() {
                Ok(result) => result.map_err(public_script_error),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err("User tool worker stopped.".into()),
            }
        };
        let result = received.and_then(|staged| {
            pending
                .publication
                .host
                .commit(session, staged, &pending.cancel)
                .map(|outcome| match outcome.result {
                    serde_json::Value::Null => json!("ok"),
                    value => value,
                })
                .map_err(public_script_error)
        });
        if let Some(invocation) = pending.invocation.take() {
            invocation.finish(result, session.stamp());
        }
        self.run = None;
    }
}

impl ScriptPublication {
    pub(crate) fn descriptor(&self) -> Result<UserTool, String> {
        let declaration = &self.declaration;
        if declaration.can == ToolAccess::Destroy {
            return Err("Scripts with destructive access cannot be published.".into());
        }
        Ok(UserTool {
            name: declaration.mcp_name(),
            description: declaration.published_description(),
            input_schema: declaration.input_schema(),
            read_only: declaration.can == ToolAccess::Read,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_errors_omit_local_paths_and_untrusted_diagnostics() {
        let path = "/fixture/private/project.nota";
        let io = || std::io::Error::other(path);
        for error in [
            ScriptError::Host(io()),
            ScriptError::Session(ndms_session::SessionError::Io(io())),
            ScriptError::Rejected(path.into()),
            ScriptError::Protocol(serde_json::Error::io(io())),
        ] {
            assert!(!public_script_error(error).contains(path));
        }
        assert_eq!(
            public_script_error(ScriptError::Timeout),
            ScriptError::Timeout.to_string()
        );
    }
}
