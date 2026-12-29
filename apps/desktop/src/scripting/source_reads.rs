// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use ndms_scripts::{
    BundleScriptKind, ScriptError, ScriptRun, SharedCustomDeviceSource, SharedUserToolDeclaration,
    SharedUserToolDraft, SharedUserToolSource, ToolDeclaration,
};
use ndms_session::ProjectSession;
use serde_json::json;

use super::{Review, authoring, entries};

pub(super) fn selected_id<'a>(session: &'a ProjectSession, review: &Review) -> Option<&'a str> {
    selection(session, review).map(|(id, _)| id)
}

fn selection<'a, 'b>(
    session: &'a ProjectSession,
    review: &'b Review,
) -> Option<(&'a str, Option<&'b ToolDeclaration>)> {
    let entry = entries(session.document()).get(review.bundle.project_index()?)?;
    let inspection = review.inspection.as_ref()?;
    if !authoring::has_editable_id(entry)
        || !review.bundle.enabled()
        || inspection.stamp != session.stamp()
    {
        return None;
    }
    let declaration = match &inspection.tool {
        Some(_) => Some(review.shareable_declaration()?),
        None if review.bundle.kind() == BundleScriptKind::JavaScript
            && review
                .approval
                .as_ref()?
                .is_approved(review.bundle.fingerprint()) =>
        {
            None
        }
        None => return None,
    };
    Some((entry["id"].as_str()?, declaration))
}

pub(super) fn attach(
    run: ScriptRun,
    session: &ProjectSession,
    review: &Review,
    draft: Option<(&str, &str)>,
    device: Option<(SharedCustomDeviceSource, Weak<()>)>,
) -> Result<ScriptRun, ScriptError> {
    let tool = selection(session, review).map(|(id, declaration)| SharedUserToolSource {
        id: id.to_owned(),
        name: review.bundle.name().to_owned(),
        patch: review.bundle.kind() == BundleScriptKind::ToolPatch,
        draft: draft.map(|(source, request)| SharedUserToolDraft {
            source: source.to_owned(),
            request: request.to_owned(),
        }),
        source: review.bundle.source().to_owned(),
        declaration: declaration.map(|declaration| SharedUserToolDeclaration {
            slug: declaration.mcp_name()["user_".len()..].to_owned(),
            can: declaration.can,
            json: json!({
                "name": declaration.name, "description": declaration.description,
                "can": declaration.can, "schema": declaration.input_schema(),
            })
            .to_string(),
        }),
    });
    if tool.is_none() && device.is_none() {
        return Err(ScriptError::Input(
            "No reviewed sources are available for this run.",
        ));
    }
    let (devices, lease) = match device {
        Some((device, lease)) => (vec![device], Some(lease)),
        None => (Vec::new(), None),
    };
    run.with_shared_sources(session.stamp(), tool, devices, move || {
        lease.as_ref().is_none_or(|lease| lease.strong_count() > 0)
    })
}
