// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_mcp::{ApprovedUserToolSource, McpServer, UserTool, UserToolInvocation};
use ndms_scripts::{Cancellation, ScriptError, ScriptTransport, StagedRun, ToolAccess};
use ndms_session::{ProjectSession, Stamp};
use serde_json::json;

use crate::scripting::{ScriptPublication, SourceShare};

const REVIEW_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct McpScripts {
    published: Option<Arc<ScriptPublication>>,
    verify_at: Option<Instant>,
    source_view: Option<SourceView>,
    run: Option<Pending>,
}

struct SourceView {
    stamp: Stamp,
    id: String,
    fingerprint: ndms_scripts::Fingerprint,
    has_draft: bool,
    verify_at: Instant,
}

type ToolResult = mpsc::Receiver<Result<StagedRun, ScriptError>>;

struct Pending {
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
        if self.published.take().is_some() {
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
            has_draft,
        }) = share
        else {
            return self.withdraw_source(server);
        };
        let now = Instant::now();
        let same = self.source_view.as_ref().is_some_and(|view| {
            view.stamp == session.stamp()
                && view.id == id
                && view.fingerprint == bundle.fingerprint()
                && view.has_draft == has_draft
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
        server
            .publish_script_source(Some(ApprovedUserToolSource {
                stamp: session.stamp(),
                id: id.to_owned(),
                name: bundle.name().to_owned(),
                slug: operation["user_".len()..].to_owned(),
                patch: bundle.kind() == ndms_scripts::BundleScriptKind::ToolPatch,
                has_draft,
                read_only: declaration.can == ToolAccess::Read,
                source: bundle.source().to_owned(),
                declaration_json,
            }))
            .map_err(|error| error.to_string())?;
        self.source_view = Some(SourceView {
            stamp: session.stamp(),
            id: id.to_owned(),
            fingerprint: bundle.fingerprint(),
            has_draft,
            verify_at: now + REVIEW_INTERVAL,
        });
        Ok(())
    }

    pub(crate) fn cancel_run(&mut self) {
        self.run = None;
    }

    pub(crate) fn sync(
        &mut self,
        server: &mut McpServer,
        publication: Option<Arc<ScriptPublication>>,
        session: &ProjectSession,
    ) -> Result<(), String> {
        let Some(publication) = publication else {
            return self.withdraw(server);
        };
        let same_publication = self
            .published
            .as_ref()
            .is_some_and(|published| Arc::ptr_eq(published, &publication));
        let now = Instant::now();
        if same_publication && self.verify_at.is_some_and(|next| now < next) {
            return Ok(());
        }
        let result = publication.bundle.verify_session(session);
        if let Err(error) = result {
            self.withdraw(server)?;
            return Err(error.to_string());
        }
        self.verify_at = Some(now + REVIEW_INTERVAL);
        if same_publication {
            return Ok(());
        }
        self.withdraw(server)?;
        let declaration = &publication.declaration;
        if declaration.can == ToolAccess::Destroy {
            return Err("Scripts with destructive access cannot be published.".into());
        }
        let description = declaration.description.trim();
        let description = if description.is_empty() {
            format!(
                "Runs the approved {} project tool.",
                declaration.name.trim()
            )
        } else {
            description[..description.floor_char_boundary(1024)].to_owned()
        };
        let tool = UserTool {
            name: declaration.mcp_name(),
            description,
            input_schema: declaration.input_schema(),
            read_only: declaration.can == ToolAccess::Read,
        };
        server
            .publish_user_tools(vec![tool])
            .map_err(|error| error.to_string())?;
        self.published = Some(publication);
        self.verify_at = Some(now + REVIEW_INTERVAL);
        Ok(())
    }

    pub(crate) fn submit(
        &mut self,
        session: &ProjectSession,
        invocation: UserToolInvocation,
        ctx: &Context,
    ) {
        let pending = self.start(session, &invocation, ctx);
        match pending {
            Ok((cancel, result)) => {
                self.run = Some(Pending {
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
        invocation: &UserToolInvocation,
        ctx: &Context,
    ) -> Result<(Cancellation, ToolResult), String> {
        let publication = self.published.as_ref().ok_or("No user tool published.")?;
        if invocation.is_cancelled()
            || invocation.expected_stamp() != session.stamp()
            || invocation.name() != publication.declaration.mcp_name()
        {
            return Err("This user tool request is no longer current.".into());
        }
        if self.run.is_some() {
            return Err("Another user tool is running.".into());
        }
        let host = publication.host.clone();
        let (transport, loop_record_replace) = invocation.transport();
        let script = host
            .prepare_published_tool(
                session,
                &publication.bundle,
                &publication.declaration,
                invocation.arguments().clone(),
            )
            .and_then(|run| {
                run.with_transport(
                    session,
                    ScriptTransport {
                        playing: transport.playing,
                        position_beats: transport.position_beats,
                        loop_record_replace,
                    },
                )
            })
            .map_err(|error| error.to_string())?;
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
            .map_err(|error| error.to_string())?;
        Ok((cancel, result))
    }

    pub(crate) fn finish(&mut self, session: &mut ProjectSession) {
        let (Some(pending), Some(publication)) = (&mut self.run, &self.published) else {
            return;
        };
        let invocation = pending.invocation.as_ref().expect("pending user tool");
        let received = if invocation.is_cancelled()
            || invocation.expected_stamp() != session.stamp()
        {
            Err("This user tool request is no longer current.".into())
        } else {
            match pending.result.try_recv() {
                Ok(result) => result.map_err(|error| error.to_string()),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err("User tool worker stopped.".into()),
            }
        };
        let result = received.and_then(|staged| {
            publication
                .host
                .commit(session, staged, &pending.cancel)
                .map(|outcome| outcome.result)
                .map_err(|error| error.to_string())
        });
        if let Some(invocation) = pending.invocation.take() {
            invocation.finish(result, session.stamp());
        }
        self.run = None;
    }
}
