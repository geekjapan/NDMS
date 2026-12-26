// SPDX-License-Identifier: AGPL-3.0-only
// Tool contract follows Nota DAW at ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::BTreeMap, io};

use ndms_session::Stamp;
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilePreviewAction {
    Play { reference: String, name: String },
    Stop,
}

impl FilePreviewAction {
    pub(crate) fn parse(
        name: &str,
        args: &Value,
        published: &crate::host_request::HostPublications,
    ) -> Result<Self, String> {
        if name == "stop_preview" {
            return Ok(Self::Stop);
        }
        let reference = args["path"]
            .as_str()
            .ok_or("Specify an approved sample reference")?;
        let name = published
            .file_preview
            .as_ref()
            .and_then(|view| view.names.get(reference))
            .ok_or("Unknown approved sample reference")?;
        Ok(Self::Play {
            reference: reference.into(),
            name: name.clone(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FilePreviewAssets {
    pub(crate) generation: u64,
    pub(crate) names: BTreeMap<String, String>,
}

pub(crate) fn check_fonts(names: Option<&[String]>) -> io::Result<()> {
    if names.is_some_and(|names| {
        names.len() > 16384
            || names.iter().any(|name| {
                name.trim().is_empty() || name.len() > 512 || name.chars().any(char::is_control)
            })
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid font family inventory",
        ));
    }
    Ok(())
}

impl HostRequest {
    /// Commit a confirmed audition against the current project and publication.
    pub fn commit_file_preview(
        self,
        stamp: Stamp,
        apply: impl FnOnce(&FilePreviewAction) -> Result<(), HostRequestError>,
    ) -> Result<(), HostRequestError> {
        let HostAction::FilePreview(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        let catalogs = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let outcome = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || catalogs.host.version != self.version
            || !catalogs.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected)
        } else {
            apply(action)
        };
        let response = outcome
            .map(|()| json!(null))
            .map_err(|error| error.message().to_owned());
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, response, Some(stamp)));
        outcome
    }
}
