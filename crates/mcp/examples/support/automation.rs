// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ApprovedHostedAutomation, McpServer};
use ndms_session::{HostedEffect, PluginId, ProjectSession};

pub const PLUGIN: PluginId = PluginId::Vst2(5);

pub fn publish(server: &mut McpServer, session: &ProjectSession) {
    let fixture = ApprovedHostedAutomation::new(
        HostedEffect::Master(0),
        PLUGIN,
        "Fixture effect".into(),
        48_000,
        true,
        vec![(41, "Gain".into())],
    )
    .expect("synthetic hosted metadata");
    server.set_automation_tools(session.stamp(), true, vec![fixture]);
}
