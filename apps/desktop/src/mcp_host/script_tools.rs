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
            .stage_device_draft(
                session,
                *track,
                *slot,
                source,
                request,
                crate::scripting::DraftOrigin::Mcp,
            )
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
    use crate::mcp_host::appearance::http_tests;

    #[test]
    fn desktop_script_drafts_http_stage_and_revoke_without_editing_the_project() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = eframe::egui::Context::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":0,"name":"Synthetic","devices":[{"builtinKind":28}]}]
            }))
            .unwrap();
        let manifest = document.manifest().clone();
        let mut app = http_tests::start(&ctx, fixture.path(), "scripting", document);
        let session = &app.workspace.as_ref().unwrap().session;
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let patch = "draft_tool_patch";
        let device = "draft_custom_device";
        let patch_args = json!({
            "patch":json!({
                "format":"nota.patch","formatVersion":1,"kind":"tool",
                "blocks":[{"id":"run","type":"event.run"}],"wires":[]
            }).to_string()
        });
        let device_args = json!({
            "trackId":track,
            "deviceIndex":0,
            "source":"export default device({process(l, r) { return [l * 0.5, r * 0.5]; }});"
        });
        let request =
            |app: &mut crate::Desktop, name, args| http_tests::call(app, &ctx, name, args, |_| {});

        for (name, args) in [(patch, &patch_args), (device, &device_args)] {
            assert!(!http_tests::publishes(&mut app, name));
            http_tests::assert_disabled(&request(&mut app, name, args.clone()));
        }
        app.mcp.host.script_drafts = true;
        assert!(http_tests::publishes(&mut app, patch));
        assert!(http_tests::publishes(&mut app, device));
        let draft = http_tests::result(&request(&mut app, patch, patch_args.clone()));
        let id = draft.as_str().unwrap();
        assert!(app.scripts.has_mcp_draft(id));

        assert_eq!(
            http_tests::result(&request(&mut app, device, device_args.clone())),
            "Draft saved: the user reviews and applies it in the device's editor."
        );
        let duplicate = request(&mut app, device, device_args.clone());
        assert_eq!(duplicate["result"]["isError"], true, "{duplicate}");
        let second = http_tests::result(&request(&mut app, patch, patch_args.clone()));
        let second = second.as_str().unwrap();
        assert_ne!(second, id);
        // The client lists and reads back what it sent, and nothing that the owner keeps.
        let listed = http_tests::result(&request(&mut app, "list_user_tools", json!({})));
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), 2);
        for (entry, id) in listed.iter().zip([id, second]) {
            assert_eq!(entry["id"], id);
            assert_eq!(entry["hasDraft"], true);
            assert_eq!(entry["trust"], "untrusted");
        }
        let read = http_tests::result(&request(&mut app, "read_user_tool", json!({"id":second})));
        assert_eq!(read["draftSource"], patch_args["patch"]);
        assert_eq!(read["source"], "");

        app.mcp.host.script_drafts = false;
        assert!(!http_tests::publishes(&mut app, patch));
        assert!(!http_tests::publishes(&mut app, "read_user_tool"));
        http_tests::assert_disabled(&request(&mut app, device, device_args.clone()));
        assert!(!app.scripts.has_mcp_draft(id));
        assert!(!app.scripts.has_mcp_draft(second));
        app.mcp.host.script_drafts = true;
        http_tests::result(&request(&mut app, device, device_args));

        let session = &app.workspace.as_ref().unwrap().session;
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &manifest);
        assert!(!session.can_undo());
    }

    #[test]
    fn f2331_clients_never_see_drafts_from_the_project_or_from_local_scripts() {
        const SAVED: &str = "0d9a1c1e-7b1f-4e0f-9f43-6c5a4b8f2a10";
        const LOCAL: &str = "61be3228-b042-48c9-9238-e539a2f34e13";
        let patch = |name: &str| {
            json!({
                "format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":name},
                "blocks":[{"id":"run","type":"event.run"}],"wires":[]
            })
            .to_string()
        };
        let fixture = tempfile::tempdir().unwrap();
        let ctx = eframe::egui::Context::default();
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[],
                "scripting":{"items":[{
                    "id":SAVED, "file":format!("scripting/{SAVED}.json"), "kind":"toolPatch",
                    "name":"Owner's script",
                    "draft":{"source":patch("Saved draft"),"by":"Script","request":"Saved request"}
                }]}
            }))
            .unwrap();
        let mut app = http_tests::start(&ctx, fixture.path(), "scripting", document);
        app.mcp.host.script_drafts = true;
        let session = &app.workspace.as_ref().unwrap().session;
        app.scripts
            .stage_script_draft(
                session,
                ndms_scripts::ToolDraft {
                    id: LOCAL.into(),
                    new: true,
                    request: "Local request".into(),
                    content: ndms_scripts::DraftContent::ToolPatch(patch("Local draft")),
                },
            )
            .unwrap();
        for id in [SAVED, LOCAL] {
            assert!(app.scripts.has_mcp_draft(id), "{id}");
        }
        assert!(!http_tests::publishes(&mut app, "read_user_tool"));

        let mut call = |name, args| http_tests::call(&mut app, &ctx, name, args, |_| {});
        let sent = http_tests::result(&call("draft_tool_patch", json!({"patch":patch("Sent")})));
        let listed = call("list_user_tools", json!({}));
        let rows = http_tests::result(&listed);
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["id"], sent);
        let read = http_tests::result(&call("read_user_tool", json!({"id":sent})));
        assert_eq!(read["draftSource"], patch("Sent"));
        for args in [json!({"id":SAVED}), json!({"id":LOCAL}), json!({})] {
            let refused = call("read_user_tool", args.clone());
            assert_eq!(refused["result"]["isError"], true, "{args}");
            for private in ["Saved", "Local", "Owner"] {
                assert!(!refused.to_string().contains(private), "{args}: {private}");
                assert!(!listed.to_string().contains(private), "{private}");
            }
        }
    }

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
