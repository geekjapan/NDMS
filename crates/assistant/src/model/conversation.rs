// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ModelResponder and ContextBudget, Copyright (c) 2026 Nota DAW Team and
// contributors. See AUTHORS.

use std::time::{Duration, Instant};

use super::{
    AssistantError, Cancellation, ChatModel, ModelProtocol, ModelReply, Patience, ToolCall,
    ToolDescriptor,
};
use serde_json::{Value, json};

const MAX_MESSAGES_BYTES: usize = 64 * 1024;
const RESULT_CHARS: usize = 6_000;
/// The same for a model that has the whole context.
const RESULT_CHARS_LARGE: usize = 10_000;
const DEFAULT_CONTEXT: u64 = 8_192;
const MAX_CONTEXT: u64 = 16_384;
const REPLY_RESERVE: u64 = 1_024;
const LEFT_OUT: &str = "(result left out to fit the context)";
/// How long a stopped request may take to let go of its connection.
const RELEASE_LIMIT: Duration = Duration::from_secs(10);
/// A summary of 200 words needs about this much. With less room it would only be thrown away.
const SUMMARY_TOKENS: u64 = 400;
const SUMMARY_REQUEST: &str = "Summarise this conversation so far for yourself, to continue it later. Keep the user's goals, \
     decisions, what was done in the project and the exact names of tracks, devices, clips and settings. \
     Plain text, at most 200 words.";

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

fn tool_tokens(tools: &[ToolDescriptor]) -> u64 {
    tools
        .iter()
        .map(|tool| 8 + tokens(&tool.function().to_string()))
        .sum()
}

fn context_for(limit: Option<u64>) -> u64 {
    limit.map_or(DEFAULT_CONTEXT, |tokens| tokens.min(MAX_CONTEXT))
}

/// How much of one result, or of the request's skills, a context has room for.
fn result_chars(context: u64) -> usize {
    if context >= MAX_CONTEXT {
        RESULT_CHARS_LARGE
    } else {
        RESULT_CHARS
    }
}

impl ChatModel {
    /// The room for skills in characters: half of what the instructions, the request and the
    /// tools leave. The rest is for the chat and the work itself.
    pub fn skill_chars(
        instructions: &str,
        request: &str,
        tools: &[ToolDescriptor],
        context: Option<u64>,
    ) -> usize {
        let context = context_for(context);
        let used = REPLY_RESERVE + tokens(instructions) + tokens(request) + tool_tokens(tools);
        let room = context.saturating_sub(used) / 2;
        (room as usize * 7 / 2).min(result_chars(context))
    }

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
            context: context_for(context),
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

    /// Replace the instructions, for a model that turned out to take no tools.
    pub fn set_instructions(&mut self, instructions: &str) {
        self.messages[0]["content"] = json!(instructions);
    }

    /// The model answered once, so it is loaded.
    pub fn answered(&mut self) {
        self.model.set_patience(Patience::WARM);
    }

    /// The tokens for all messages, beside the tools and the reply.
    fn budget(&self, tools: &[ToolDescriptor]) -> u64 {
        self.context
            .saturating_sub(REPLY_RESERVE + tool_tokens(tools))
    }

    /// When the earlier messages do not fit: a summary of the oldest, and the newest as they are.
    /// `None` when all of them fit, or when a summary would not fit either.
    pub fn compaction(&self, tools: &[ToolDescriptor]) -> Option<Compaction> {
        let earlier = &self.messages[1..self.request];
        let fixed =
            message_tokens(&self.messages[0]) + message_tokens(&self.messages[self.request]);
        let budget = self.budget(tools).saturating_sub(fixed);
        if earlier.iter().map(message_tokens).sum::<u64>() <= budget || budget < SUMMARY_TOKENS {
            return None;
        }
        let mut cut = earlier.len();
        let mut used = 0;
        for (index, message) in earlier.iter().enumerate().rev() {
            used += message_tokens(message);
            if used > budget / 2 {
                break;
            }
            cut = index;
        }
        // Keep requests whole, and summarise at least one.
        let starts = (0..earlier.len()).filter(|&index| earlier[index]["role"] == "user");
        let cut = starts
            .skip(1)
            .find(|&index| index >= cut)
            .unwrap_or(earlier.len());

        // What goes into the summary must itself fit: its newest part does.
        let mut room = self
            .context
            .saturating_sub(REPLY_RESERVE + tokens(SUMMARY_REQUEST) + 64);
        let from = (0..cut)
            .rev()
            .take_while(
                |&index| match room.checked_sub(message_tokens(&earlier[index])) {
                    Some(left) => {
                        room = left;
                        true
                    }
                    None => false,
                },
            )
            .last()?;
        let mut messages = earlier[from..cut].to_vec();
        messages.push(json!({"role":"user","content":SUMMARY_REQUEST}));
        Some(Compaction {
            request: Conversation {
                model: self.model.clone(),
                request: messages.len() - 1,
                messages,
                context: self.context,
                steps: 0,
            },
            whole: self.clone(),
            cut,
        })
    }

    /// Make room for the reply before the preview: leave out the oldest earlier messages, then
    /// the text of the oldest results. The instructions, the request and the latest result stay.
    pub fn fit(&mut self, tools: &[ToolDescriptor]) {
        let budget = self.budget(tools);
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
            if let Some((offset, _)) = content.char_indices().nth(result_chars(self.context)) {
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
        self.ask(tools, None, cancel, on_text)
    }

    fn ask(
        &self,
        tools: &[ToolDescriptor],
        deadline: Option<Instant>,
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
        self.model.exchange(
            body,
            deadline,
            cancel,
            on_text,
            move |model, agent, body, send| model.read_stream(agent, body, offered, send),
        )
    }
}

/// A chat too long to send whole. The same model first summarises the oldest messages.
#[derive(Clone)]
pub struct Compaction {
    request: Conversation,
    whole: Conversation,
    cut: usize,
}

impl Compaction {
    /// The exact messages of the request for the summary.
    pub fn messages(&self) -> &[Value] {
        &self.request.messages
    }

    /// How many of the earlier messages the summary stands for.
    pub fn covers(&self) -> usize {
        self.cut
    }

    /// The earlier messages that go along as they are.
    pub fn kept(&self) -> &[Value] {
        &self.whole.messages[1 + self.cut..self.whole.request]
    }

    /// Ask for the summary. Any failure but the user's own stop means going on without it.
    pub fn summarise(&self, cancel: &Cancellation) -> Result<Option<String>, AssistantError> {
        let model = &self.request.model;
        let deadline = Instant::now() + model.patience.summary;
        let reply = self.request.ask(&[], Some(deadline), cancel, &mut |_| ());
        // The real request needs the connection next.
        let released = Instant::now() + RELEASE_LIMIT;
        while model.is_busy() && Instant::now() < released {
            cancel.check()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        cancel.check()?;
        Ok(match reply {
            Ok(ModelReply::Text(text)) => {
                let text: String = text
                    .chars()
                    .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
                    .collect();
                Some(text.trim().to_owned()).filter(|text| !text.is_empty())
            }
            _ => None,
        })
    }

    /// The chat with the summary in place of the messages it covers.
    pub fn with_summary(self, summary: &str, tools: &[ToolDescriptor]) -> Conversation {
        let mut chat = self.whole;
        chat.messages
            .splice(1..1 + self.cut, [summary_message(summary)]);
        chat.request = chat.request - self.cut + 1;
        chat.fit(tools);
        chat
    }
}

/// A summary as every later request passes it on.
pub fn summary_message(summary: &str) -> Value {
    json!({"role":"system","content":format!("Summary of the earlier conversation:\n{summary}")})
}
