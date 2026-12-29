// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    BATCH_TOOLS, Command, ProjectSession, Toolsets, TrackId, TransportView, Value, catalog, json,
    project_command, query,
};
use ndms_assistant::ToolDescriptor;

impl Toolsets {
    /// Only bundled references, the project overview and the existing single-track edit scope.
    pub fn assistant_tools(&self) -> Vec<ToolDescriptor> {
        catalog(self)
            .filter(|tool| {
                BATCH_TOOLS.contains(&tool.name)
                    || matches!(
                        tool.name,
                        "get_overview"
                            | "search_skills"
                            | "get_skill"
                            | "list_skills"
                            | "search_manual"
                            | "list_device_kinds"
                            | "list_midi_fx_kinds"
                            | "list_instrument_kinds"
                    )
            })
            .map(|tool| ToolDescriptor {
                name: tool.name.into(),
                group: tool.groups[0].into(),
                description: tool.description.into(),
                schema: tool.definition(self)["inputSchema"].take(),
                read_only: !BATCH_TOOLS.contains(&tool.name),
            })
            .collect()
    }

    pub fn assistant_overview(
        &self,
        mut args: Value,
        session: &ProjectSession,
        transport: TransportView,
    ) -> Result<Value, String> {
        let tool = catalog(self)
            .find(|tool| tool.name == "get_overview")
            .ok_or("Overview disabled")?;
        tool.bind(&mut args)?;
        query(
            tool.name,
            &args,
            session,
            transport,
            false,
            &Default::default(),
        )
    }

    /// Return an unapplied command for the assistant's normal preview and approval path.
    pub fn assistant_control(
        &self,
        name: &str,
        mut args: Value,
        selected: TrackId,
    ) -> Result<Command, String> {
        let tool = catalog(self)
            .find(|tool| tool.name == name && BATCH_TOOLS.contains(&name))
            .ok_or("This edit is unavailable")?;
        tool.bind(&mut args)?;
        if name != "set_tempo" && args["trackId"] != json!(selected) {
            return Err("Select the requested track before editing it.".into());
        }
        project_command(name, &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn assistant_contract_never_executes_or_broadens_the_track_selection() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0},{"type":0}]}))
            .unwrap();
        let session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let tools = Toolsets::default();
        let args = json!({"trackId":track,"name":"A"});
        assert!(
            tools
                .assistant_control("rename_track", args.clone(), track)
                .is_ok()
        );
        assert!(
            tools
                .assistant_control("rename_track", args.clone(), session.track_id(1).unwrap())
                .is_err()
        );
        assert!(tools.assistant_control("undo", json!({}), track).is_err());
        assert!(
            Toolsets::parse("skills")
                .unwrap()
                .assistant_control("rename_track", args, track)
                .is_err()
        );
        assert!(
            tools
                .assistant_overview(json!({"trackId":track}), &session, TransportView::default())
                .is_err()
        );
        let overview = tools
            .assistant_overview(
                json!({}),
                &session,
                TransportView {
                    playing: true,
                    position_beats: 4.,
                },
            )
            .unwrap();
        assert_eq!(overview["playing"], true);
        assert_eq!(overview["tracks"][0]["name"], "");
        assert!(!session.can_undo());
    }
}
