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
const MAX_DISCOVERED_MODELS: usize = 64;

/// Explicit opt-in to an already running model service on numeric loopback.
/// The adapter sends only the supplied prompt. It has no project, tool or credential access.
#[derive(Clone)]
pub struct LocalModel {
    address: SocketAddr,
    protocol: LocalModelProtocol,
    name: String,
    active: Arc<AtomicBool>,
}

/// Wire protocol of an already running local server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalModelProtocol {
    #[default]
    OpenAi,
    Ollama,
}

impl LocalModelProtocol {
    /// Fetch model names from an explicitly requested server. Run this off the UI thread.
    pub fn discover(
        self,
        address: SocketAddr,
        cancel: &Cancellation,
    ) -> Result<Vec<String>, AssistantError> {
        cancel.check()?;
        validate_address(address)?;
        let (path, list_key) = match self {
            Self::OpenAi => ("/v1/models", "data"),
            Self::Ollama => ("/api/tags", "models"),
        };
        let response = local_agent().get(format!("http://{address}{path}")).call();
        cancel.check()?;
        let body = read_response(response)?;
        cancel.check()?;
        let payload: serde_json::Value =
            serde_json::from_slice(&body).map_err(|_| AssistantError::InvalidModelResponse)?;
        let entries = payload[list_key]
            .as_array()
            .ok_or(AssistantError::InvalidModelResponse)?;
        let mut names = Vec::new();
        for entry in entries {
            let name = match self {
                Self::OpenAi => entry["id"].as_str(),
                Self::Ollama => entry["name"].as_str().or_else(|| entry["model"].as_str()),
            };
            if let Some(name) = name.filter(|name| valid_name(name))
                && !names.iter().any(|existing| existing == name)
            {
                names.push(name.to_owned());
                if names.len() == MAX_DISCOVERED_MODELS {
                    break;
                }
            }
        }
        Ok(names)
    }

    /// Configure a named model. Configuration makes no network request.
    pub fn model(self, address: SocketAddr, name: &str) -> Result<LocalModel, AssistantError> {
        validate_address(address)?;
        if !valid_name(name) {
            return Err(AssistantError::InvalidModel);
        }
        Ok(LocalModel {
            address,
            protocol: self,
            name: name.to_owned(),
            active: Arc::default(),
        })
    }
}

impl LocalModel {
    /// Configure the adapter. Configuration makes no network request.
    pub fn ollama(address: SocketAddr, name: &str) -> Result<Self, AssistantError> {
        LocalModelProtocol::Ollama.model(address, name)
    }

    /// Configure a local OpenAI-compatible chat endpoint without making a request.
    pub fn openai_compatible(address: SocketAddr, name: &str) -> Result<Self, AssistantError> {
        LocalModelProtocol::OpenAi.model(address, name)
    }

    /// Whether a request is still using this connection, including after local cancellation.
    pub fn is_busy(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Validate the message shown for consent before sending it.
    pub fn validate_prompt(prompt: &str) -> Result<(), AssistantError> {
        if prompt.trim().is_empty() {
            return Err(AssistantError::Empty);
        }
        if prompt.len() > MAX_PROMPT_BYTES {
            return Err(AssistantError::Limit("local model prompt bytes"));
        }
        Ok(())
    }

    /// Ask the service for text. Run this off the UI thread. Cancellation discards the reply;
    /// a new request can start after the outstanding HTTP request finishes or reaches its deadline.
    pub fn reply(&self, prompt: &str, cancel: &Cancellation) -> Result<String, AssistantError> {
        cancel.check()?;
        Self::validate_prompt(prompt)?;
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
        let mut request = json!({
            "model": self.name,
            "messages": [{"role": "user", "content": prompt}],
            "stream": false,
        });
        let path = match self.protocol {
            LocalModelProtocol::Ollama => {
                request["options"] = json!({"num_predict": 1024});
                "/api/chat"
            }
            LocalModelProtocol::OpenAi => {
                request["max_tokens"] = json!(48);
                request["temperature"] = json!(0);
                "/v1/chat/completions"
            }
        };
        let bytes = read_response(
            local_agent()
                .post(format!("http://{}{path}", self.address))
                .send_json(&request),
        )?;
        let content = match self.protocol {
            LocalModelProtocol::Ollama => serde_json::from_slice::<Reply>(&bytes)
                .ok()
                .map(|reply| reply.message.content),
            LocalModelProtocol::OpenAi => serde_json::from_slice::<OpenAiReply>(&bytes)
                .ok()
                .and_then(|reply| reply.choices.into_iter().next())
                .map(|choice| choice.message)
                .filter(|message| {
                    message.tool_calls.as_ref().is_none_or(Vec::is_empty)
                        && message.function_call.is_none()
                })
                .and_then(|message| message.content),
        }
        .ok_or(AssistantError::InvalidModelResponse)?;
        if content.len() > MAX_REPLY_BYTES {
            return Err(AssistantError::Limit("local model reply bytes"));
        }
        if content.trim().is_empty() {
            return Err(AssistantError::InvalidModelResponse);
        }
        Ok(content)
    }
}

fn validate_address(address: SocketAddr) -> Result<(), AssistantError> {
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(AssistantError::InvalidModel);
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
}

fn local_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(1)))
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into()
}

fn read_response(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Vec<u8>, AssistantError> {
    let mut response = response.map_err(|_| AssistantError::ModelUnavailable)?;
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
    Ok(bytes)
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

#[derive(Deserialize)]
struct OpenAiReply {
    choices: Vec<OpenAiChoice>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: OpenAiMessage,
}

#[derive(Deserialize)]
struct OpenAiMessage {
    content: Option<String>,
    tool_calls: Option<Vec<serde_json::Value>>,
    function_call: Option<serde_json::Value>,
}
