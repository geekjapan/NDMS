// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{ApprovedPlugin, McpServer, PluginPermissions};
use ndms_session::{PluginId, ProjectSession};

pub fn publish(server: &mut McpServer, session: &ProjectSession) {
    if server.has_toolset("plugins") {
        server.set_plugin_catalog(
            session.stamp().generation,
            Some(vec![
                ApprovedPlugin::new(
                    PluginId::Vst3([0x41; 16]),
                    "Fixture instrument".into(),
                    true,
                    0,
                )
                .expect("synthetic instrument metadata"),
                ApprovedPlugin::new(PluginId::Vst2(5), "Fixture effect".into(), false, 0)
                    .expect("synthetic effect metadata"),
            ]),
            PluginPermissions {
                edit_project: true,
                saved_state: true,
                editors: true,
            },
        );
    }
}
