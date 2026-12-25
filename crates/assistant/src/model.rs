// SPDX-License-Identifier: AGPL-3.0-only

use std::io::Read;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::{AssistantError, Cancellation};

const MAX_PROMPT_BYTES: usize = 4096;
const MAX_REPLY_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// Explicit opt-in to an already running Ollama-compatible service on numeric loopback.
/// The adapter sends only the supplied prompt. It has no project, tool or credential access.
#[derive(Clone)]
pub struct LocalModel {
    address: SocketAddr,
    name: String,
    active: Arc<AtomicBool>,
}

impl LocalModel {
    /// Configure the adapter. Configuration makes no network request.
    pub fn ollama(address: SocketAddr, name: &str) -> Result<Self, AssistantError> {
        if !address.ip().is_loopback()
            || address.port() == 0
            || name.is_empty()
            || name.len() > 128
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
        {
            return Err(AssistantError::InvalidModel);
        }
        Ok(Self {
            address,
            name: name.to_owned(),
            active: Arc::default(),
        })
    }

    /// Ask the service for text. Run this off the UI thread. Cancellation discards the reply;
    /// a new request can start after the outstanding HTTP request finishes or reaches its deadline.
    pub fn reply(&self, prompt: &str, cancel: &Cancellation) -> Result<String, AssistantError> {
        cancel.check()?;
        if prompt.trim().is_empty() {
            return Err(AssistantError::Empty);
        }
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err(AssistantError::Limit("local model prompt bytes"));
        }
        if self.active.swap(true, Ordering::AcqRel) {
            return Err(AssistantError::ModelUnavailable);
        }
        let ticket = ActiveCall(self.active.clone());
        let model = self.clone();
        let prompt = prompt.to_owned();
        let cancelled = cancel.clone();
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("ndms-local-model".into())
            .spawn(move || {
                let result = cancelled.check().and_then(|()| model.request(&prompt));
                drop(ticket);
                let _ = send.send(result);
            })
            .map_err(|_| AssistantError::ModelUnavailable)?;
        loop {
            cancel.check()?;
            match receive.recv_timeout(Duration::from_millis(25)) {
                Ok(result) => {
                    cancel.check()?;
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(AssistantError::ModelUnavailable);
                }
            }
        }
    }

    fn request(&self, prompt: &str) -> Result<String, AssistantError> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(1)))
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let request = json!({"model": self.name, "messages": [{"role": "user", "content": prompt}],
            "stream": false, "options": {"num_predict": 1024}});
        let mut response = agent
            .post(format!("http://{}/api/chat", self.address))
            .send_json(&request)
            .map_err(|_| AssistantError::ModelUnavailable)?;
        if !response.status().is_success() {
            return Err(AssistantError::ModelUnavailable);
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_RESPONSE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| AssistantError::InvalidModelResponse)?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(AssistantError::Limit("local model response bytes"));
        }
        let response: Reply =
            serde_json::from_slice(&bytes).map_err(|_| AssistantError::InvalidModelResponse)?;
        if response.message.content.len() > MAX_REPLY_BYTES {
            return Err(AssistantError::Limit("local model reply bytes"));
        }
        if response.message.content.trim().is_empty() {
            return Err(AssistantError::InvalidModelResponse);
        }
        Ok(response.message.content)
    }
}

struct ActiveCall(Arc<AtomicBool>);

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Deserialize)]
struct Reply {
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    content: String,
}
