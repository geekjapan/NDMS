// SPDX-License-Identifier: AGPL-3.0-only

use ndms_mcp::{HostAction, HostOutcome, ScriptDraft};
use ndms_session::ProjectSession;

use crate::{devices_editor::DeviceEditor, scripting::ScriptPanel};

mod javascript;
pub(super) use javascript::JavaScriptChecks;

pub(super) fn stage(
    scripts: &mut ScriptPanel,
    devices: &mut DeviceEditor,
    session: &ProjectSession,
    action: &HostAction,
) -> HostOutcome {
    let HostAction::ScriptDraft(draft) = action else {
        unreachable!("script draft dispatch")
    };
    let result = match draft {
        ScriptDraft::JavaScript { .. } => unreachable!("JavaScript drafts need a syntax check"),
        ScriptDraft::ToolPatch { id, patch, request } => scripts
            .stage_mcp_patch(session, id.as_deref(), patch, request)
            .map(HostOutcome::ToolPatchDrafted),
        ScriptDraft::Device {
            track,
            slot,
            source,
            request,
        } => devices
            .stage_mcp_device_draft(session, *track, *slot, source, request)
            .map(|()| HostOutcome::DeviceDrafted),
    };
    result.unwrap_or_else(rejected)
}

fn rejected(mut error: String) -> HostOutcome {
    error.truncate(error.floor_char_boundary(512));
    HostOutcome::ScriptDraftRejected(error)
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use serde_json::json;

    use super::*;

    #[test]
    fn script_tools_mcp_dsp_proposal_checks_target_and_stays_inert() {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0,"devices":[{"builtinKind":28},{"builtinKind":1}]}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let mut scripts = ScriptPanel::default();
        let mut devices = DeviceEditor::default();
        let mut submit = |session: &ProjectSession, slot, source: &str| {
            stage(
                &mut scripts,
                &mut devices,
                session,
                &HostAction::ScriptDraft(ScriptDraft::Device {
                    track,
                    slot,
                    source: source.into(),
                    request: "Synthetic".into(),
                }),
            )
        };
        let before = session.stamp();
        let dsp = "export default device({process(l, r) { return [l * 0.5, r * 0.5]; }});";
        assert!(matches!(
            submit(&session, 1, dsp),
            HostOutcome::ScriptDraftRejected(_)
        ));
        assert!(matches!(submit(&session, 0, "export invalid"),
            HostOutcome::ScriptDraftRejected(message) if message.contains("line 1")));
        assert_eq!(submit(&session, 0, dsp), HostOutcome::DeviceDrafted);
        assert!(matches!(
            submit(&session, 0, dsp),
            HostOutcome::ScriptDraftRejected(_)
        ));
        assert_eq!(session.stamp(), before);
        assert!(session.document().manifest()["scripting"].is_null());
        assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
        session
            .apply(before, &[ndms_session::Command::SetTempo { bpm: 121. }])
            .unwrap();
        assert_eq!(submit(&session, 0, dsp), HostOutcome::DeviceDrafted);
    }
}
