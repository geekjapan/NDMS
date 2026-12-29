// SPDX-License-Identifier: AGPL-3.0-only

use std::io::Read;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{AssistantError, Cancellation, ToolDescriptor};

mod conversation;
pub use conversation::LocalConversation;

const MAX_PROMPT_BYTES: usize = 4096;
const MAX_REPLY_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_DISCOVERED_MODELS: usize = 64;
const MAX_QUANTIZATION_BYTES: usize = 32;

/// Explicit opt-in to an already running model service on numeric loopback.
pub enum ModelReply {
    Text(String),
    ToolCall {
        id: Option<String>,
        name: String,
        arguments: Value,
    },
}

impl ToolDescriptor {
    /// The same function definition is shown before consent and sent to the server.
    pub fn function(&self) -> Value {
        json!({"type":"function","function":{"name":self.name,"description":self.description,"parameters":self.schema}})
    }
}

/// The adapter sends only the supplied prompt and explicitly offered function definitions.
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

/// One model and optional metadata from a local server.
pub struct LocalModelInfo {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub quantization: Option<String>,
    pub context_tokens: Option<u64>,
}

impl LocalModelProtocol {
    /// Fetch model names from an explicitly requested server. Run this off the UI thread.
    pub fn discover(
        self,
        address: SocketAddr,
        cancel: &Cancellation,
    ) -> Result<Vec<String>, AssistantError> {
        self.discover_info(address, cancel)
            .map(|models| models.into_iter().map(|model| model.name).collect())
    }

    /// Fetch model names and the metadata already included in the list response.
    /// Run this off the UI thread.
    pub fn discover_info(
        self,
        address: SocketAddr,
        cancel: &Cancellation,
    ) -> Result<Vec<LocalModelInfo>, AssistantError> {
        cancel.check()?;
        validate_address(address)?;
        let path = match self {
            Self::OpenAi => "/v1/models",
            Self::Ollama => "/api/tags",
        };
        let response = local_agent().get(format!("http://{address}{path}")).call();
        cancel.check()?;
        let body = read_response(response)?;
        cancel.check()?;
        self.parse_discovery(&body)
    }

    /// Explicitly request additional metadata for a listed model. Run off the UI thread.
    pub fn describe_info(
        self,
        address: SocketAddr,
        name: &str,
        cancel: &Cancellation,
    ) -> Result<LocalModelInfo, AssistantError> {
        cancel.check()?;
        validate_address(address)?;
        if !valid_name(name) {
            return Err(AssistantError::InvalidModel);
        }

        let agent = local_agent();
        let response = match self {
            Self::OpenAi => agent.get(format!("http://{address}/api/v0/models")).call(),
            Self::Ollama => agent
                .post(format!("http://{address}/api/show"))
                .send_json(json!({"model": name})),
        };
        cancel.check()?;
        let body = read_response(response)?;
        cancel.check()?;
        let payload: Value =
            serde_json::from_slice(&body).map_err(|_| AssistantError::InvalidModelResponse)?;
        match self {
            Self::OpenAi => payload["data"]
                .as_array()
                .and_then(|entries| {
                    entries.iter().find(|entry| {
                        entry["id"].as_str() == Some(name)
                            && entry["type"].as_str() != Some("embeddings")
                    })
                })
                .map(|entry| self.list_info(name, entry))
                .ok_or(AssistantError::InvalidModelResponse),
            Self::Ollama => {
                let mut info = self.list_info(name, &payload);
                info.context_tokens = payload["model_info"].as_object().and_then(|metadata| {
                    metadata.iter().find_map(|(key, value)| {
                        key.ends_with(".context_length")
                            .then(|| positive_integer(value))
                            .flatten()
                    })
                });
                Ok(info)
            }
        }
    }

    fn parse_discovery(self, body: &[u8]) -> Result<Vec<LocalModelInfo>, AssistantError> {
        let payload: Value =
            serde_json::from_slice(body).map_err(|_| AssistantError::InvalidModelResponse)?;
        let list_key = match self {
            Self::OpenAi => "data",
            Self::Ollama => "models",
        };
        let entries = payload[list_key]
            .as_array()
            .ok_or(AssistantError::InvalidModelResponse)?;
        let mut models: Vec<LocalModelInfo> = Vec::new();
        for entry in entries {
            let name = match self {
                Self::OpenAi => entry["id"].as_str(),
                Self::Ollama => entry["name"].as_str().or_else(|| entry["model"].as_str()),
            };
            if let Some(name) = name.filter(|name| valid_name(name))
                && !models.iter().any(|model| model.name == name)
            {
                models.push(self.list_info(name, entry));
                if models.len() == MAX_DISCOVERED_MODELS {
                    break;
                }
            }
        }
        Ok(models)
    }

    fn list_info(self, name: &str, entry: &Value) -> LocalModelInfo {
        let (size, quantization) = match self {
            Self::OpenAi => (&entry["size_bytes"], &entry["quantization"]),
            Self::Ollama => (&entry["size"], &entry["details"]["quantization_level"]),
        };
        let context_tokens = match self {
            Self::OpenAi => positive_integer(&entry["max_context_length"])
                .or_else(|| positive_integer(&entry["context_length"])),
            Self::Ollama => positive_integer(&entry["context_length"]),
        };
        LocalModelInfo {
            name: name.to_owned(),
            size_bytes: positive_integer(size),
            quantization: quantization
                .as_str()
                .filter(|label| valid_quantization(label))
                .map(str::to_owned),
            context_tokens,
        }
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
        match self.reply_with_tools(prompt, &[], cancel)? {
            ModelReply::Text(text) => Ok(text),
            ModelReply::ToolCall { .. } => Err(AssistantError::InvalidModelResponse),
        }
    }

    /// A tool call is a proposal. This adapter never executes it.
    pub fn reply_with_tools(
        &self,
        prompt: &str,
        tools: &[ToolDescriptor],
        cancel: &Cancellation,
    ) -> Result<ModelReply, AssistantError> {
        cancel.check()?;
        self.conversation(prompt)?.reply(tools, cancel)
    }

    fn reply_to(
        &self,
        messages: &[Value],
        tools: &[ToolDescriptor],
        cancel: &Cancellation,
    ) -> Result<ModelReply, AssistantError> {
        cancel.check()?;
        let tools = tools.to_vec();
        if self.active.swap(true, Ordering::AcqRel) {
            return Err(AssistantError::ModelUnavailable);
        }
        let ticket = ActiveCall(self.active.clone());
        let model = self.clone();
        let messages = messages.to_vec();
        let cancelled = cancel.clone();
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("ndms-local-model".into())
            .spawn(move || {
                let result = cancelled
                    .check()
                    .and_then(|()| model.request(&messages, &tools));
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

    fn request(
        &self,
        messages: &[Value],
        tools: &[ToolDescriptor],
    ) -> Result<ModelReply, AssistantError> {
        let mut request = json!({
            "model": self.name,
            "messages": messages,
            "stream": false,
        });
        if !tools.is_empty() {
            request["tools"] = Value::Array(tools.iter().map(ToolDescriptor::function).collect());
        }
        let path = match self.protocol {
            LocalModelProtocol::Ollama => {
                request["options"] = json!({"num_predict": 1024});
                "/api/chat"
            }
            LocalModelProtocol::OpenAi => {
                request["max_tokens"] = json!(if tools.is_empty() { 48 } else { 1024 });
                request["temperature"] = json!(0);
                "/v1/chat/completions"
            }
        };
        let bytes = read_response(
            local_agent()
                .post(format!("http://{}{path}", self.address))
                .send_json(&request),
        )?;
        let message = match self.protocol {
            LocalModelProtocol::Ollama => serde_json::from_slice::<Reply>(&bytes)
                .ok()
                .map(|reply| reply.message),
            LocalModelProtocol::OpenAi => serde_json::from_slice::<OpenAiReply>(&bytes)
                .ok()
                .and_then(|reply| reply.choices.into_iter().next())
                .map(|choice| choice.message),
        }
        .ok_or(AssistantError::InvalidModelResponse)?;
        if !tools.is_empty() || self.protocol == LocalModelProtocol::OpenAi {
            if message.function_call.is_some() {
                return Err(AssistantError::InvalidModelResponse);
            }
            match message.tool_calls.as_deref().unwrap_or_default() {
                [] => {}
                [call] => return parse_call(call, tools),
                _ => return Err(AssistantError::InvalidModelResponse),
            }
        }
        let content = message
            .content
            .ok_or(AssistantError::InvalidModelResponse)?;
        if content.len() > MAX_REPLY_BYTES {
            return Err(AssistantError::Limit("local model reply bytes"));
        }
        if content.trim().is_empty() {
            return Err(AssistantError::InvalidModelResponse);
        }
        Ok(ModelReply::Text(content))
    }
}

fn parse_call(call: &Value, tools: &[ToolDescriptor]) -> Result<ModelReply, AssistantError> {
    if call.get("type").is_some_and(|kind| kind != "function") {
        return Err(AssistantError::InvalidModelResponse);
    }
    let function = &call["function"];
    let name = function["name"]
        .as_str()
        .filter(|name| tools.iter().any(|tool| tool.name == *name))
        .ok_or(AssistantError::InvalidModelResponse)?;
    let arguments: Value = match &function["arguments"] {
        Value::String(text) => {
            serde_json::from_str(text).map_err(|_| AssistantError::InvalidModelResponse)?
        }
        value => value.clone(),
    };
    if !arguments.is_object() || arguments.to_string().len() > MAX_REPLY_BYTES {
        return Err(AssistantError::InvalidModelResponse);
    }
    let id = match &call["id"] {
        Value::Null => None,
        Value::String(id)
            if !id.trim().is_empty() && id.len() <= 128 && !id.chars().any(char::is_control) =>
        {
            Some(id.clone())
        }
        _ => return Err(AssistantError::InvalidModelResponse),
    };
    Ok(ModelReply::ToolCall {
        id,
        name: name.to_owned(),
        arguments,
    })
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

fn positive_integer(value: &Value) -> Option<u64> {
    value.as_u64().filter(|&value| value > 0)
}

fn valid_quantization(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= MAX_QUANTIZATION_BYTES
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        && label.bytes().any(|byte| byte.is_ascii_alphanumeric())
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
struct OpenAiReply {
    choices: Vec<OpenAiChoice>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: Message,
}

#[derive(Deserialize)]
struct Message {
    content: Option<String>,
    tool_calls: Option<Vec<serde_json::Value>>,
    function_call: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_discovery_reads_only_metadata_present_in_the_list() {
        let models = LocalModelProtocol::Ollama
            .parse_discovery(
                br#"{"models":[
                    {"name":"demo:4b","size":4294967296,"details":{"quantization_level":"Q4_K_M"}},
                    {"model":"demo:8b","size":8589934592,"context_length":131072,
                     "details":{"quantization_level":"Q8_0"}},
                    {"name":"demo:4b","context_length":32},
                    {"name":"manual:1b","size":"4096","context_length":-1,
                     "details":{"quantization_level":"/synthetic/private/path"}},
                    {"name":"broken","size":0,"details":[],"context_length":1.5},
                    null, {"name":"not a valid model"}
                ]}"#,
            )
            .unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.name.as_str())
                .collect::<Vec<_>>(),
            ["demo:4b", "demo:8b", "manual:1b", "broken"]
        );
        assert_eq!(models[0].size_bytes, Some(4_294_967_296));
        assert_eq!(models[0].quantization.as_deref(), Some("Q4_K_M"));
        assert_eq!(models[0].context_tokens, None);
        assert_eq!(models[1].context_tokens, Some(131_072));
        for model in &models[2..] {
            assert!(model.size_bytes.is_none());
            assert!(model.quantization.is_none());
            assert!(model.context_tokens.is_none());
        }
    }

    #[test]
    fn openai_discovery_keeps_names_when_metadata_is_absent_or_invalid() {
        let longest_name = "a".repeat(128);
        let payload = json!({"data": [
            {"id": "org/model-q4", "size_bytes": 1024, "quantization": "int4",
             "max_context_length": 32768, "context_length": 4096},
            {"id": longest_name, "size_bytes": {}, "quantization": "q".repeat(33),
             "max_context_length": 0, "context_length": 4096},
            {"id": "a".repeat(129), "size_bytes": 64},
            {"id": "named-only", "owned_by": "/synthetic/private/path"},
            {"id": "malformed", "size_bytes": -1, "quantization": "Q4\nBAD",
             "max_context_length": "12345"}
        ]});
        let models = LocalModelProtocol::OpenAi
            .parse_discovery(payload.to_string().as_bytes())
            .unwrap();
        assert_eq!(models.len(), 4);
        assert_eq!(models[0].name, "org/model-q4");
        assert_eq!(models[0].size_bytes, Some(1024));
        assert_eq!(models[0].quantization.as_deref(), Some("int4"));
        assert_eq!(models[0].context_tokens, Some(32_768));
        assert_eq!(models[1].name, longest_name);
        assert_eq!(models[1].context_tokens, Some(4096));
        assert!(models[1].size_bytes.is_none());
        assert!(models[1].quantization.is_none());
        assert_eq!(models[2].name, "named-only");
        for model in &models[2..] {
            assert!(model.size_bytes.is_none());
            assert!(model.quantization.is_none());
            assert!(model.context_tokens.is_none());
        }
        assert!(matches!(
            LocalModelProtocol::OpenAi.parse_discovery(br#"{"data":"synthetic private data"}"#),
            Err(AssistantError::InvalidModelResponse)
        ));
    }
}
