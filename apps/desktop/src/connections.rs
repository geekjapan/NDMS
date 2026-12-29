// SPDX-License-Identifier: AGPL-3.0-only

mod assistant;
mod remote;

pub(crate) use assistant::{AssistantAction, AssistantPanel, manual as assistant_manual};
pub(crate) use remote::{
    LoadedParameter, LoadedPlugin, RemoteAction, RemotePanel, RemoteSessionPresentation,
};
