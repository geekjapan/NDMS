// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Weak;

use ndms_scripts::{
    BundleScriptKind, ScriptError, ScriptRun, SharedCustomDeviceSource, SharedUserToolSource,
    ToolAccess,
};
use ndms_session::ProjectSession;
use serde_json::json;

use super::{Review, authoring, entries};

pub(super) fn selected_id<'a>(session: &'a ProjectSession, review: &Review) -> Option<&'a str> {
    let entry = entries(session.document()).get(review.bundle.index())?;
    if !authoring::has_editable_id(entry)
        || !review.bundle.enabled()
        || review.inspection.as_ref()?.stamp != session.stamp()
    {
        return None;
    }
    review.shareable_declaration()?;
    entry["id"].as_str()
}

pub(super) fn attach(
    run: ScriptRun,
    session: &ProjectSession,
    review: &Review,
    has_draft: bool,
    device: Option<(SharedCustomDeviceSource, Weak<()>)>,
) -> Result<ScriptRun, ScriptError> {
    let selected = selected_id(session, review).zip(review.shareable_declaration());
    let tool = selected.map(|(id, declaration)| SharedUserToolSource {
        id: id.to_owned(),
        name: review.bundle.name().to_owned(),
        slug: declaration.mcp_name()["user_".len()..].to_owned(),
        patch: review.bundle.kind() == BundleScriptKind::ToolPatch,
        has_draft,
        read_only: declaration.can == ToolAccess::Read,
        source: review.bundle.source().to_owned(),
        declaration_json: json!({
            "name": declaration.name, "description": declaration.description,
            "can": declaration.can, "schema": declaration.input_schema(),
        })
        .to_string(),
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
