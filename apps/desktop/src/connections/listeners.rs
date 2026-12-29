// SPDX-License-Identifier: AGPL-3.0-only

//! Brings back the loopback listeners the user left on, after a launch or a project change.

use std::{
    io,
    time::{Duration, Instant},
};

use eframe::egui::Context;

use crate::{Desktop, settings::McpListenerPreferences};

const RETRY: Duration = Duration::from_millis(250);

/// Attempts left for the open project. The previous project's listener, or an NDMS that is
/// still closing, can hold a port for a moment.
pub(crate) struct ListenerRestore {
    attempts: u8,
    next: Instant,
}

impl Default for ListenerRestore {
    fn default() -> Self {
        Self {
            attempts: 8,
            next: Instant::now(),
        }
    }
}

/// Names the port when another program holds it, the one start failure the user can fix.
pub(crate) fn port_in_use(port: u16, error: &io::Error) -> Option<String> {
    (error.kind() == io::ErrorKind::AddrInUse).then(|| {
        format!(
            "Port {port} is already in use. Close the app that is using it or choose another \
             port, then start again."
        )
    })
}

impl Desktop {
    pub(crate) fn restore_listeners(&mut self, ctx: &Context) {
        let Some(restore) = &mut self.listener_restore else {
            return;
        };
        let now = Instant::now();
        if now < restore.next {
            ctx.request_repaint_after(restore.next - now);
            return;
        }
        restore.attempts -= 1;
        restore.next = now + RETRY;
        let last = restore.attempts == 0;

        let failures: Vec<_> = [
            self.restore_mcp(ctx)
                .map_err(|error| format!("MCP · {error}")),
            self.remote
                .restore(self.settings.current.remote_listener)
                .map_err(|error| format!("Remote · {error}")),
        ]
        .into_iter()
        .filter_map(Result::err)
        .collect();
        if !failures.is_empty() && !last {
            ctx.request_repaint_after(RETRY);
            return;
        }
        self.listener_restore = None;
        // The settings page keeps showing the port. Leave an earlier error where it is.
        if !failures.is_empty() && !self.notice.as_ref().is_some_and(|notice| notice.error) {
            self.error("Could not restart local connections", failures.join(" "));
        }
    }

    fn restore_mcp(&mut self, ctx: &Context) -> Result<(), String> {
        let Some(McpListenerPreferences {
            port,
            toolsets,
            keep_on: Some(kept),
        }) = self.settings.current.mcp_listener.clone()
        else {
            return Ok(());
        };
        if self.mcp.server.is_some() {
            return Ok(());
        }
        self.listen_mcp(kept, &toolsets, ctx)?;
        self.mcp.port = port;
        self.mcp.toolsets = toolsets;
        Ok(())
    }
}
