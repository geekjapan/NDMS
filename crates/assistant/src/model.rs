// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{AssistantError, Cancellation, ToolDescriptor};

mod address;
mod conversation;
mod network;
mod server;
mod stream;
pub use address::ModelAddress;
pub use conversation::{Compaction, Conversation, summary_message};
pub use network::{Network, Proxy};
pub use server::{ApiKey, ModelServer};

const MAX_PROMPT_BYTES: usize = 4096;
const MAX_REPLY_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Debug, PartialEq)]
pub enum ModelReply {
    Text(String),
    /// The calls the model asked for, in its order, and the words it wrote beside them.
    Tools {
        text: String,
        calls: Vec<ToolCall>,
    },
}

/// One function call as the model wrote it. Whoever runs it checks that the tool was offered.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: Option<String>,
    pub name: String,
    /// `None` when the model did not write a JSON object.
    pub arguments: Option<Value>,
}

impl ToolDescriptor {
    /// The same function definition is shown before consent and sent to the server.
    pub fn function(&self) -> Value {
        json!({"type":"function","function":{"name":self.name,"description":self.description,"parameters":self.schema}})
    }
}

/// How long to wait for a server that has gone quiet.
#[derive(Clone, Copy, Debug)]
pub struct Patience {
    /// The first output. A cold server may first load the model from disk.
    pub first: Duration,
    /// The time between two pieces of a reply.
    pub silence: Duration,
    /// The whole summary of a long chat. Without it the request goes on.
    pub summary: Duration,
}

impl Patience {
    pub const COLD: Self = Self {
        first: Duration::from_secs(600),
        silence: Duration::from_secs(120),
        summary: Duration::from_secs(60),
    };
    pub const WARM: Self = Self {
        first: Duration::from_secs(120),
        ..Self::COLD
    };
}

/// One model on a server the user chose. It sends only the supplied messages and the explicitly
/// offered function definitions.
#[derive(Clone)]
pub struct ChatModel {
    server: ModelServer,
    name: String,
    active: Arc<AtomicBool>,
    patience: Patience,
}

/// The protocol of an already running server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModelProtocol {
    #[default]
    OpenAi,
    Ollama,
}

/// Whether a model can call tools, as far as its server says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolSupport {
    #[default]
    Unknown,
    Yes,
    No,
}

/// One model and the details its server gave.
#[derive(Clone, Debug, Default)]
pub struct ModelInfo {
    pub name: String,
    pub size_bytes: Option<u64>,
    pub quantization: Option<String>,
    pub context_tokens: Option<u64>,
    pub tools: ToolSupport,
}

enum Event {
    Text(String),
    /// Output that is not part of the reply, such as reasoning.
    Working,
    Done(Result<ModelReply, AssistantError>),
}

impl ChatModel {
    fn new(server: ModelServer, name: &str) -> Result<Self, AssistantError> {
        if !valid_name(name) {
            return Err(AssistantError::InvalidModel);
        }
        Ok(Self {
            server,
            name: name.to_owned(),
            active: Arc::default(),
            patience: Patience::COLD,
        })
    }

    pub fn server(&self) -> &ModelServer {
        &self.server
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Set after the first reply, when the model is known to be loaded.
    pub fn set_patience(&mut self, patience: Patience) {
        self.patience = patience;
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
            return Err(AssistantError::Limit("model prompt bytes"));
        }
        Ok(())
    }

    /// Ask for one short text. Run this off the UI thread. Cancellation closes the connection.
    pub fn reply(&self, prompt: &str, cancel: &Cancellation) -> Result<String, AssistantError> {
        cancel.check()?;
        Self::validate_prompt(prompt)?;
        let mut body = json!({
            "model": self.name,
            "messages": [{"role": "user", "content": prompt}],
            "stream": false,
        });
        match self.server.protocol() {
            ModelProtocol::Ollama => body["options"] = json!({"num_predict": 1024}),
            ModelProtocol::OpenAi => {
                body["max_tokens"] = json!(48);
                body["temperature"] = json!(0);
            }
        }
        match self.exchange(body, None, cancel, &mut |_| (), ChatModel::read_text)? {
            ModelReply::Text(text) => Ok(text),
            ModelReply::Tools { .. } => Err(AssistantError::InvalidModelResponse),
        }
    }

    /// Run one request on a worker and watch it for cancellation, silence and the deadline.
    fn exchange(
        &self,
        body: Value,
        deadline: Option<Instant>,
        cancel: &Cancellation,
        on_text: &mut dyn FnMut(&str),
        read: impl FnOnce(
            &Self,
            &ureq::Agent,
            &Value,
            &mpsc::Sender<Event>,
        ) -> Result<ModelReply, AssistantError>
        + Send
        + 'static,
    ) -> Result<ModelReply, AssistantError> {
        cancel.check()?;
        if self.active.swap(true, Ordering::AcqRel) {
            return Err(AssistantError::ModelUnavailable);
        }
        let late = || deadline.is_some_and(|deadline| Instant::now() >= deadline);
        let ticket = ActiveCall(self.active.clone());
        let model = self.clone();
        let agent = self.server.agent(None);
        let connection = Connection(agent.clone());
        let cancelled = cancel.clone();
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("ndms-assistant-model".into())
            .spawn(move || {
                let result = cancelled
                    .check()
                    .and_then(|()| read(&model, &agent, &body, &send));
                drop(ticket);
                let _ = send.send(Event::Done(result));
            })
            .map_err(|_| AssistantError::ModelUnavailable)?;
        let mut heard = Instant::now();
        let mut limit = self.patience.first;
        loop {
            cancel.check()?;
            if late() {
                return Err(AssistantError::ModelTimeout);
            }
            match receive.recv_timeout(Duration::from_millis(25)) {
                Ok(Event::Done(result)) => {
                    cancel.check()?;
                    drop(connection);
                    return result;
                }
                Ok(event) => {
                    heard = Instant::now();
                    limit = self.patience.silence;
                    if let Event::Text(text) = event {
                        on_text(&text);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) if heard.elapsed() >= limit => {
                    return Err(AssistantError::ModelTimeout);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(AssistantError::ModelUnavailable);
                }
            }
        }
    }

    fn post(
        &self,
        agent: &ureq::Agent,
        body: &Value,
    ) -> Result<ureq::http::Response<ureq::Body>, AssistantError> {
        let path = match self.server.protocol() {
            ModelProtocol::Ollama => "/api/chat",
            ModelProtocol::OpenAi => "/v1/chat/completions",
        };
        let request = agent.post(self.server.address().url(path));
        server::accepted(
            self.server.authorize(request).send_json(body),
            body.get("tools").is_some(),
        )
    }

    fn read_text(
        &self,
        agent: &ureq::Agent,
        body: &Value,
        _: &mpsc::Sender<Event>,
    ) -> Result<ModelReply, AssistantError> {
        let bytes = server::read_all(&mut self.post(agent, body)?, MAX_RESPONSE_BYTES)?;
        let message = whole_message(self.server.protocol(), &bytes)?;
        if self.server.protocol() == ModelProtocol::OpenAi
            && (message.function_call.is_some()
                || message.tool_calls.is_some_and(|calls| !calls.is_empty()))
        {
            return Err(AssistantError::InvalidModelResponse);
        }
        let content = message
            .content
            .ok_or(AssistantError::InvalidModelResponse)?;
        if content.len() > MAX_REPLY_BYTES {
            return Err(AssistantError::Limit("model reply bytes"));
        }
        if content.trim().is_empty() {
            return Err(AssistantError::EmptyReply);
        }
        Ok(ModelReply::Text(content))
    }
}

/// Read a reply that came as one JSON document.
fn whole_message(protocol: ModelProtocol, bytes: &[u8]) -> Result<Message, AssistantError> {
    match protocol {
        ModelProtocol::Ollama => serde_json::from_slice::<Reply>(bytes)
            .ok()
            .map(|reply| reply.message),
        ModelProtocol::OpenAi => serde_json::from_slice::<OpenAiReply>(bytes)
            .ok()
            .and_then(|reply| reply.choices.into_iter().next())
            .map(|choice| choice.message),
    }
    .ok_or(AssistantError::InvalidModelResponse)
}

fn parse_call(call: &Value) -> Result<ToolCall, AssistantError> {
    if call.get("type").is_some_and(|kind| kind != "function") {
        return Err(AssistantError::InvalidModelResponse);
    }
    let function = &call["function"];
    let name = function["name"]
        .as_str()
        .filter(|name| valid_name(name))
        .ok_or(AssistantError::InvalidModelResponse)?;
    let arguments = match &function["arguments"] {
        // A tool without parameters may come with no arguments at all.
        Value::Null => json!({}),
        Value::String(text) if text.trim().is_empty() => json!({}),
        Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
        value => value.clone(),
    };
    if arguments.to_string().len() > MAX_REPLY_BYTES {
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
    Ok(ToolCall {
        id,
        name: name.to_owned(),
        arguments: Some(arguments).filter(Value::is_object),
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 128 && name.bytes().all(|byte| byte.is_ascii_graphic())
}

struct ActiveCall(Arc<AtomicBool>);

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Closes the request's connection when the caller stops waiting, however it stops.
struct Connection(ureq::Agent);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.clone().shutdown();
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
    tool_calls: Option<Vec<Value>>,
    function_call: Option<Value>,
}
