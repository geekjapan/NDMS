// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelServers, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use ureq::http::Uri;
use ureq::tls::TlsConfig;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use super::{
    ChatModel, ModelAddress, ModelInfo, ModelProtocol, Network, Proxy, ToolSupport, valid_name,
};
use crate::{AssistantError, Cancellation};

const MAX_KEY_BYTES: usize = 1024;
const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
const MAX_ERROR_BYTES: u64 = 4 * 1024;
const MAX_MODELS: usize = 1024;
const MAX_QUANTIZATION_BYTES: usize = 32;
const DISCOVERY_LIMIT: Duration = Duration::from_secs(20);

/// An API key for one server. Its text never appears in debug output or errors.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(Arc<str>);

impl ApiKey {
    pub fn parse(text: &str) -> Result<Self, AssistantError> {
        let text = text.trim();
        if text.is_empty()
            || text.len() > MAX_KEY_BYTES
            || !text.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(AssistantError::InvalidKey);
        }
        Ok(Self(text.into()))
    }

    /// The end of a long key, enough to tell two keys apart.
    pub fn hint(&self) -> String {
        match self.0.len() {
            12.. => format!("••••{}", &self.0[self.0.len() - 4..]),
            _ => "••••".into(),
        }
    }

    /// The key itself, for the system's password store.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ApiKey(••••)")
    }
}

/// A model server the user chose. Building one makes no request.
#[derive(Clone, Debug)]
pub struct ModelServer {
    protocol: ModelProtocol,
    address: ModelAddress,
    key: Option<ApiKey>,
    network: Network,
}

impl ModelServer {
    /// A server on another computer needs `allowed`, the user's permission to contact that address
    /// through the proxy its [`Network`] names, if any.
    pub fn new(
        protocol: ModelProtocol,
        address: ModelAddress,
        key: Option<ApiKey>,
        allowed: bool,
    ) -> Result<Self, AssistantError> {
        if !allowed && !address.on_this_computer() {
            return Err(AssistantError::NotAllowed);
        }
        Ok(Self {
            protocol,
            address,
            key,
            network: Network::default(),
        })
    }

    pub fn with_network(self, network: Network) -> Self {
        Self { network, ..self }
    }

    pub fn protocol(&self) -> ModelProtocol {
        self.protocol
    }

    pub fn address(&self) -> &ModelAddress {
        &self.address
    }

    /// The proxy every request to this server goes through.
    pub fn proxy(&self) -> Option<Proxy> {
        self.network.proxy(&self.address)
    }

    /// Choose a model by name. This makes no request.
    pub fn model(&self, name: &str) -> Result<ChatModel, AssistantError> {
        ChatModel::new(self.clone(), name)
    }

    /// Fetch model names and the details in the list response. Run this off the UI thread.
    pub fn discover(&self, cancel: &Cancellation) -> Result<Vec<ModelInfo>, AssistantError> {
        cancel.check()?;
        let path = match self.protocol {
            ModelProtocol::OpenAi => "/v1/models",
            ModelProtocol::Ollama => "/api/tags",
        };
        let agent = self.agent(Some(DISCOVERY_LIMIT));
        let body = read_list(self.authorize(agent.get(self.address.url(path))).call())?;
        cancel.check()?;
        self.protocol.parse_discovery(&body)
    }

    /// Ask for one model's details. Run this off the UI thread.
    pub fn describe(&self, name: &str, cancel: &Cancellation) -> Result<ModelInfo, AssistantError> {
        cancel.check()?;
        if !valid_name(name) {
            return Err(AssistantError::InvalidModel);
        }
        let agent = self.agent(Some(DISCOVERY_LIMIT));
        let response = match self.protocol {
            ModelProtocol::OpenAi => self
                .authorize(agent.get(self.address.url("/api/v0/models")))
                .call(),
            ModelProtocol::Ollama => self
                .authorize(agent.post(self.address.url("/api/show")))
                .send_json(json!({"model": name})),
        };
        cancel.check()?;
        let body = read_list(response)?;
        cancel.check()?;
        let payload: Value =
            serde_json::from_slice(&body).map_err(|_| AssistantError::InvalidModelResponse)?;
        self.protocol.parse_details(name, &payload)
    }

    pub(super) fn authorize<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match &self.key {
            Some(key) => request.header("Authorization", format!("Bearer {}", key.expose())),
            None => request,
        }
    }

    /// No redirects: the request goes to the address the user saw, or nowhere. The certificate
    /// check always covers the server itself, also behind a proxy.
    pub(super) fn agent(&self, limit: Option<Duration>) -> ureq::Agent {
        let local = self.address.on_this_computer();
        let proxy = self.proxy();
        let mut tls = TlsConfig::builder();
        if self.address.secure() || proxy.is_some() {
            tls = tls.root_certs(self.network.roots());
        }
        let config = ureq::Agent::config_builder()
            .proxy(proxy.map(|proxy| proxy.connection()))
            .tls_config(tls.build())
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(5)))
            .timeout_connect(Some(Duration::from_secs(if local { 1 } else { 5 })))
            .timeout_global(limit)
            .build();
        ureq::Agent::with_parts(
            config,
            DefaultConnector::default(),
            Lookup {
                system: DefaultResolver::default(),
                local,
            },
        )
    }
}

/// Keeps a `localhost` name on this computer even if the system maps it elsewhere.
#[derive(Debug)]
struct Lookup {
    system: DefaultResolver,
    local: bool,
}

impl Resolver for Lookup {
    fn resolve(
        &self,
        uri: &Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let found = self.system.resolve(uri, config, timeout)?;
        if self.local && !found.iter().all(|address| address.ip().is_loopback()) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(found)
    }
}

type Response = ureq::http::Response<ureq::Body>;

/// Turn a refused request into a reason without repeating the server's text.
pub(super) fn accepted(
    response: Result<Response, ureq::Error>,
    tools: bool,
) -> Result<Response, AssistantError> {
    let mut response = response.map_err(|_| AssistantError::ModelUnavailable)?;
    let status = response.status().as_u16();
    match status {
        200..=299 => Ok(response),
        401 | 403 => Err(AssistantError::ModelUnauthorized),
        404 => Err(AssistantError::ModelNotFound),
        400 | 422 if tools => {
            let mut body = Vec::new();
            let _ = response
                .body_mut()
                .as_reader()
                .take(MAX_ERROR_BYTES)
                .read_to_end(&mut body);
            let body = String::from_utf8_lossy(&body).to_ascii_lowercase();
            Err(if body.contains("tool") || body.contains("function") {
                AssistantError::ToolsUnsupported
            } else {
                AssistantError::ModelUnavailable
            })
        }
        _ => Err(AssistantError::ModelUnavailable),
    }
}

pub(super) fn read_all(response: &mut Response, max: usize) -> Result<Vec<u8>, AssistantError> {
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| AssistantError::InvalidModelResponse)?;
    if bytes.len() > max {
        return Err(AssistantError::Limit("model response bytes"));
    }
    Ok(bytes)
}

fn read_list(response: Result<Response, ureq::Error>) -> Result<Vec<u8>, AssistantError> {
    read_all(&mut accepted(response, false)?, MAX_LIST_BYTES)
}

impl ModelProtocol {
    fn parse_details(self, name: &str, payload: &Value) -> Result<ModelInfo, AssistantError> {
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
                let mut info = self.list_info(name, payload);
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

    fn parse_discovery(self, body: &[u8]) -> Result<Vec<ModelInfo>, AssistantError> {
        let payload: Value =
            serde_json::from_slice(body).map_err(|_| AssistantError::InvalidModelResponse)?;
        let list_key = match self {
            Self::OpenAi => "data",
            Self::Ollama => "models",
        };
        let entries = payload[list_key]
            .as_array()
            .ok_or(AssistantError::InvalidModelResponse)?;
        let mut seen = std::collections::HashSet::new();
        Ok(entries
            .iter()
            .filter_map(|entry| {
                let name = match self {
                    Self::OpenAi => entry["id"].as_str(),
                    Self::Ollama => entry["name"].as_str().or_else(|| entry["model"].as_str()),
                }
                .filter(|name| valid_name(name))?;
                (entry["type"].as_str() != Some("embeddings") && seen.insert(name))
                    .then(|| self.list_info(name, entry))
            })
            .take(MAX_MODELS)
            .collect())
    }

    fn list_info(self, name: &str, entry: &Value) -> ModelInfo {
        let (size, quantization) = match self {
            Self::OpenAi => (&entry["size_bytes"], &entry["quantization"]),
            Self::Ollama => (&entry["size"], &entry["details"]["quantization_level"]),
        };
        let context_tokens = match self {
            Self::OpenAi => positive_integer(&entry["max_context_length"])
                .or_else(|| positive_integer(&entry["context_length"])),
            Self::Ollama => positive_integer(&entry["context_length"]),
        };
        let word = match self {
            Self::OpenAi => "tool_use",
            Self::Ollama => "tools",
        };
        let tools = match entry["capabilities"].as_array().map(Vec::as_slice) {
            None | Some([]) => ToolSupport::Unknown,
            Some(list) if list.iter().any(|item| item == word) => ToolSupport::Yes,
            // LM Studio's list may simply not know. Ollama's is complete.
            Some(_) if self == Self::OpenAi => ToolSupport::Unknown,
            Some(_) => ToolSupport::No,
        };
        ModelInfo {
            name: name.to_owned(),
            size_bytes: positive_integer(size),
            quantization: quantization
                .as_str()
                .filter(|label| valid_quantization(label))
                .map(str::to_owned),
            context_tokens,
            tools,
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ollama_discovery_reads_only_metadata_present_in_the_list() {
        let models = ModelProtocol::Ollama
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
        let models = ModelProtocol::OpenAi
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
            ModelProtocol::OpenAi.parse_discovery(br#"{"data":"synthetic private data"}"#),
            Err(AssistantError::InvalidModelResponse)
        ));
    }
}
