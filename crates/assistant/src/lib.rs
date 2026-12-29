// SPDX-License-Identifier: AGPL-3.0-only

mod act;
mod manual;
mod model;
mod model_act;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub use act::{ActProposal, Decision, Mode, propose_act};
pub use manual::{
    ManualHit, ManualStep, ManualTopic, ToolDescriptor, ToolSelector, manual_home, manual_passages,
    manual_query_prefix, manual_topic, search_manual, search_manual_in_language,
    search_manual_with_vectors, search_manual_with_vectors_in_language,
};
pub use model::{LocalConversation, LocalModel, LocalModelInfo, LocalModelProtocol, ModelReply};
pub use model_act::{act_prompt, preview_model_act};

#[derive(Debug, thiserror::Error)]
pub enum AssistantError {
    #[error("assistant request cancelled")]
    Cancelled,
    #[error("assistant request exceeds its limit: {0}")]
    Limit(&'static str),
    #[error("assistant request is empty")]
    Empty,
    #[error("Ask mode cannot edit the project")]
    ReadOnly,
    #[error("operation is outside the assistant editing scope")]
    DisallowedEdit,
    #[error("local model requires a numeric loopback socket and a valid model name")]
    InvalidModel,
    #[error("local model unavailable")]
    ModelUnavailable,
    #[error("invalid response from local model")]
    InvalidModelResponse,
    #[error("the project rejected the proposed edit")]
    ProjectValidation,
    #[error(transparent)]
    Session(ndms_session::SessionError),
}

impl From<ndms_session::SessionError> for AssistantError {
    fn from(error: ndms_session::SessionError) -> Self {
        match error {
            ndms_session::SessionError::Project(_) => Self::ProjectValidation,
            error => Self::Session(error),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn check(&self) -> Result<(), AssistantError> {
        if self.is_cancelled() {
            Err(AssistantError::Cancelled)
        } else {
            Ok(())
        }
    }
}
