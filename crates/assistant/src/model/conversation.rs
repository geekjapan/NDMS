// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelResponder and ContextBudget, Copyright (c) 2026 Nota DAW Team and
// contributors. See AUTHORS.

use super::{
    AssistantError, Cancellation, ChatModel, ModelProtocol, ModelReply, Patience, ToolCall,
    ToolDescriptor,
};
use serde_json::{Value, json};

const MAX_MESSAGES_BYTES: usize = 64 * 1024;
const RESULT_CHARS: usize = 6_000;
const DEFAULT_CONTEXT: u64 = 8_192;
const MAX_CONTEXT: u64 = 16_384;
const REPLY_RESERVE: u64 = 1_024;
const LEFT_OUT: &str = "(result left out to fit the context)";

/// One opt-in request and its reviewed results. Never restored from saved chats.
#[derive(Clone)]
pub struct Conversation {
    model: ChatModel,
    messages: Vec<Value>,
    /// The position of the request. Instructions and earlier messages come before it.
    request: usize,
    context: u64,
    steps: usize,
}

/// About one token per 3.5 ASCII characters. Other scripts use up to one token per character.
fn tokens(text: &str) -> u64 {
    let ascii = text.bytes().filter(u8::is_ascii).count() as u64;
    let other = text.chars().filter(|c| !c.is_ascii()).count() as u64;
    (ascii * 2).div_ceil(7) + other
}

fn message_tokens(message: &Value) -> u64 {
    let calls = message
        .get("tool_calls")
        .map_or(0, |calls| tokens(&calls.to_string()));
    4 + tokens(message["content"].as_str().unwrap_or_default()) + calls
}

impl ChatModel {
    /// Start a chat from the instructions, the earlier messages and a new request. `context` is
    /// the model's own limit when its server gave one.
    pub fn conversation(
        &self,
        instructions: &str,
        earlier: Vec<Value>,
        request: &str,
        context: Option<u64>,
    ) -> Result<Conversation, AssistantError> {
        Self::validate_prompt(request)?;
        let mut messages = vec![json!({"role":"system","content":instructions})];
        messages.extend(earlier);
        messages.push(json!({"role":"user","content":request}));
        Ok(Conversation {
            model: self.clone(),
            request: messages.len() - 1,
            messages,
            context: context.map_or(DEFAULT_CONTEXT, |tokens| tokens.min(MAX_CONTEXT)),
            steps: 0,
        })
    }
}

impl Conversation {
    pub const MAX_STEPS: usize = 25;

    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The exact messages for the next consent preview, including the latest tool result.
    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    /// The model answered once, so it is loaded.
    pub fn answered(&mut self) {
        self.model.set_patience(Patience::WARM);
    }

    /// Make room for the reply before the preview: leave out the oldest earlier messages, then
    /// the text of the oldest results. The instructions, the request and the latest result stay.
    pub fn fit(&mut self, tools: &[ToolDescriptor]) {
        let offered: u64 = tools
            .iter()
            .map(|tool| 8 + tokens(&tool.function().to_string()))
            .sum();
        let budget = self.context.saturating_sub(REPLY_RESERVE + offered);
        let mut used: u64 = self.messages.iter().map(message_tokens).sum();
        while used > budget && self.request > 1 {
            used -= message_tokens(&self.messages.remove(1));
            self.request -= 1;
        }
        let last = self.messages.len() - 1;
        for message in &mut self.messages[self.request + 1..last.max(self.request + 1)] {
            if used <= budget {
                break;
            }
            if message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.len() >= 200)
            {
                used -= message_tokens(message);
                message["content"] = json!(LEFT_OUT);
                used += message_tokens(message);
            }
        }
    }

    /// Add the calls of one reply with their results, and the words beside them, as one exchange.
    pub fn push_results(
        &mut self,
        text: &str,
        results: &[(ToolCall, Value)],
    ) -> Result<(), AssistantError> {
        if self.steps + results.len() > Self::MAX_STEPS {
            return Err(AssistantError::Limit("tool calls"));
        }
        let mut calls = Vec::new();
        let mut outputs = Vec::new();
        for (index, (call, result)) in results.iter().enumerate() {
            let name = &call.name;
            let arguments = call.arguments.clone().unwrap_or_else(|| json!({}));
            let mut content = result.to_string();
            if let Some((offset, _)) = content.char_indices().nth(RESULT_CHARS) {
                content.truncate(offset);
                content.push_str("… (cut)");
            }
            let mut output = json!({"role":"tool","content":content});
            calls.push(match self.model.server.protocol() {
                ModelProtocol::OpenAi => {
                    let id = match &call.id {
                        Some(id) => id.clone(),
                        None => format!("call_{}", self.steps + index + 1),
                    };
                    output["tool_call_id"] = json!(id);
                    json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}})
                }
                ModelProtocol::Ollama => {
                    output["tool_name"] = json!(name);
                    json!({"function":{"name":name,"arguments":arguments}})
                }
            });
            outputs.push(output);
        }
        let mut exchange = vec![json!({"role":"assistant","content":text,"tool_calls":calls})];
        exchange.append(&mut outputs);
        self.make_room(&mut exchange)?;
        self.messages.extend(exchange);
        self.steps += results.len();
        Ok(())
    }

    /// Keep the request within its byte limit. The oldest exchanges go first, each as a whole,
    /// then the text of the oldest results in the new one.
    fn make_room(&mut self, exchange: &mut [Value]) -> Result<(), AssistantError> {
        // Charge one comma per message.
        let bytes = |message: &Value| message.to_string().len() + 1;
        let head = self.request + 1;
        let mut size = 1 + self.messages[..head].iter().map(bytes).sum::<usize>();
        size += exchange.iter().map(bytes).sum::<usize>();
        let latest = exchange.len() - 1;
        for output in &mut exchange[1..latest.max(1)] {
            if size <= MAX_MESSAGES_BYTES {
                break;
            }
            size -= bytes(output);
            output["content"] = json!(LEFT_OUT);
            size += bytes(output);
        }
        if size > MAX_MESSAGES_BYTES {
            return Err(AssistantError::Limit("conversation bytes"));
        }
        let mut keep = self.messages.len();
        for index in (head..self.messages.len()).rev() {
            size += bytes(&self.messages[index]);
            if size > MAX_MESSAGES_BYTES {
                break;
            }
            if self.messages[index]["role"] == "assistant" {
                keep = index;
            }
        }
        self.messages.drain(head..keep);
        Ok(())
    }

    /// Send only on explicit request, and pass the reply's text on as it arrives. Run this off
    /// the UI thread. Tool calls are proposals: this never executes them.
    pub fn reply(
        &self,
        tools: &[ToolDescriptor],
        cancel: &Cancellation,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ModelReply, AssistantError> {
        let mut body = json!({
            "model": self.model.name,
            "messages": self.messages,
            "stream": true,
        });
        match self.model.server.protocol() {
            // Ollama cuts the start of a long prompt silently unless the request sets its size.
            ModelProtocol::Ollama => {
                body["options"] = json!({"num_ctx": self.context, "temperature": 0.2});
            }
            ModelProtocol::OpenAi => body["temperature"] = json!(0.2),
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.iter().map(ToolDescriptor::function).collect());
        }
        let offered = !tools.is_empty();
        self.model
            .exchange(body, cancel, on_text, move |model, agent, body, send| {
                model.read_stream(agent, body, offered, send)
            })
    }
}
