// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_instruments::factory_kits::factory_kits;
use ndms_session::{
    FactoryKitDestination, FactoryKitPreview, FactoryKitWork, ProjectSession, Stamp,
    rendered_factory_kit,
};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol, tools};

#[derive(Clone, Debug, PartialEq)]
pub struct FactoryKitRequest {
    pub kit_id: String,
    pub name: String,
    pub destination: FactoryKitDestination,
}

pub struct FactoryKitLoad {
    request: HostRequest,
    work: FactoryKitWork,
}

pub struct PreparedFactoryKitLoad {
    request: HostRequest,
    preview: FactoryKitPreview,
}

pub(crate) fn listing() -> Value {
    let cached = rendered_factory_kit();
    json!(
        factory_kits()
            .iter()
            .map(|kit| json!({
                "id":kit.id,
                "name":kit.name,
                "description":kit.blurb,
                "pads":kit.pads.len(),
                "rendered":cached == Some(kit.id.as_str()),
            }))
            .collect::<Vec<_>>()
    )
}

pub(crate) fn is_edit(name: &str) -> bool {
    matches!(
        name,
        "add_drum_kit_track" | "add_rhythm_kit_track" | "load_drum_kit"
    )
}

pub(crate) fn parse(name: &str, args: &Value) -> Result<FactoryKitRequest, String> {
    let kit = args["kitId"]
        .as_str()
        .and_then(|id| factory_kits().iter().find(|kit| kit.id == id))
        .ok_or("Unknown factory drum kit")?;
    let destination = match name {
        "add_drum_kit_track" => FactoryKitDestination::NewDrumRack,
        "add_rhythm_kit_track" => FactoryKitDestination::NewRhythm,
        "load_drum_kit" => FactoryKitDestination::Existing(tools::track_id(args)?),
        _ => return Err("Unknown factory kit operation".into()),
    };
    Ok(FactoryKitRequest {
        kit_id: kit.id.clone(),
        name: kit.name.clone(),
        destination,
    })
}

impl HostRequest {
    pub fn prepare_factory_kit(
        self,
        session: &ProjectSession,
    ) -> Result<FactoryKitLoad, HostRequestError> {
        let stamp = session.stamp();
        let HostAction::FactoryKit(action) = self.action() else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        if self.is_cancelled() || self.expected_stamp() != stamp {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return Err(HostRequestError::Disconnected);
        }
        match session.prepare_factory_kit(stamp, action.destination) {
            Ok(work) => Ok(FactoryKitLoad {
                request: self,
                work,
            }),
            Err(error) => {
                let _ = self.reply.send(protocol::tool_response(
                    self.rpc_id,
                    Err(tools::session_error(error)),
                    Some(stamp),
                ));
                Err(HostRequestError::Failed)
            }
        }
    }
}

impl FactoryKitLoad {
    pub fn prepare(self) -> Result<PreparedFactoryKitLoad, HostRequestError> {
        let request = self.request;
        let HostAction::FactoryKit(action) = request.action() else {
            unreachable!("factory kit authorization")
        };
        match self.work.prepare(&action.kit_id, || request.is_cancelled()) {
            Ok(preview) => Ok(PreparedFactoryKitLoad { request, preview }),
            Err(error) => {
                let cancelled = request.is_cancelled();
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err(if cancelled {
                        HostRequestError::Disconnected.message().into()
                    } else {
                        tools::session_error(error)
                    }),
                    Some(request.stamp),
                ));
                Err(if cancelled {
                    HostRequestError::Disconnected
                } else {
                    HostRequestError::Failed
                })
            }
        }
    }
}

impl PreparedFactoryKitLoad {
    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        let request = self.request;
        let current = session.stamp();
        let catalogs = request.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = request.owner_stamp.lock().expect("MCP stamp lock");
        let response = json!({"trackId":self.preview.track,"pads":self.preview.pads,"warning":""});
        let outcome = if current != request.stamp
            || *owner_stamp != Some(current)
            || request.reply.is_closed()
            || catalogs.host.version != request.version
            || !catalogs.host.enabled(request.tool)
        {
            Err(HostRequestError::Disconnected)
        } else {
            self.preview
                .commit(session)
                .map_err(|_| HostRequestError::Failed)
        };
        *owner_stamp = Some(session.stamp());
        let _ = request.reply.send(protocol::tool_response(
            request.rpc_id,
            outcome
                .map(|_| response)
                .map_err(|error| error.message().to_owned()),
            Some(session.stamp()),
        ));
        outcome
    }
}
