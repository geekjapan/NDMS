// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota OllamaClient and OpenAiCompatibleClient, Copyright (c) 2026 Nota DAW Team and
// contributors. See AUTHORS.

use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc;

use serde_json::{Value, json};

use super::{
    ChatModel, Conversation, Event, MAX_REPLY_BYTES, Message, ModelProtocol, ModelReply,
    parse_call, whole_message,
};
use crate::AssistantError;

const MAX_LINE_BYTES: u64 = 256 * 1024;
const MAX_STREAM_BYTES: u64 = 8 * 1024 * 1024;

/// What a reply has said so far. Tool calls arrive in pieces that share an index.
#[derive(Default)]
struct Heard {
    text: String,
    calls: Vec<(u64, Value)>,
    ended: bool,
    cut: bool,
}

impl ChatModel {
    /// Read a streamed reply and pass its text on as it arrives. Tool calls count only when the
    /// request `offered` tools.
    pub(super) fn read_stream(
        &self,
        agent: &ureq::Agent,
        body: &Value,
        offered: bool,
        send: &mpsc::Sender<Event>,
    ) -> Result<ModelReply, AssistantError> {
        let protocol = self.server.protocol();
        let mut response = self.post(agent, body)?;
        let mut reader = BufReader::new(response.body_mut().as_reader().take(MAX_STREAM_BYTES));
        let mut heard = Heard::default();
        let mut line = Vec::new();
        let mut first = true;
        while !heard.ended && !heard.cut {
            line.clear();
            let read = (&mut reader)
                .take(MAX_LINE_BYTES)
                .read_until(b'\n', &mut line)
                .map_err(|_| AssistantError::ModelUnavailable)?;
            if read == 0 {
                break;
            }
            if read as u64 == MAX_LINE_BYTES {
                return Err(AssistantError::Limit("model response line"));
            }
            let text = std::str::from_utf8(&line)
                .map_err(|_| AssistantError::InvalidModelResponse)?
                .trim();
            if text.is_empty() {
                continue;
            }
            // A server that ignores "stream" answers with one JSON document.
            if std::mem::take(&mut first)
                && text.starts_with('{')
                && (protocol == ModelProtocol::OpenAi
                    || serde_json::from_str::<Value>(text).is_err())
            {
                reader
                    .read_to_end(&mut line)
                    .map_err(|_| AssistantError::ModelUnavailable)?;
                heard.whole(whole_message(protocol, &line)?)?;
                let _ = send.send(Event::Text(heard.text.clone()));
                break;
            }
            let before = heard.text.len();
            match protocol {
                ModelProtocol::Ollama => heard.ollama(text)?,
                ModelProtocol::OpenAi => match text.strip_prefix("data:").map(str::trim) {
                    Some("[DONE]") => heard.ended = true,
                    Some(data) => heard.openai(data)?,
                    // Comments keep the connection open. Event names add nothing here.
                    None => (),
                },
            }
            let _ = send.send(if heard.text.len() > before {
                Event::Text(heard.text[before..].to_owned())
            } else {
                Event::Working
            });
        }
        heard.finish(offered)
    }
}

fn parse(text: &str) -> Result<Value, AssistantError> {
    let value: Value =
        serde_json::from_str(text).map_err(|_| AssistantError::InvalidModelResponse)?;
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Err(AssistantError::InvalidModelResponse);
    }
    Ok(value)
}

impl Heard {
    fn say(&mut self, text: &str) {
        let room = MAX_REPLY_BYTES - self.text.len().min(MAX_REPLY_BYTES);
        if text.len() > room {
            const CUT: &str = "… (cut)";
            let end = (self.text.len() + text.len()).min(MAX_REPLY_BYTES - CUT.len());
            self.text.push_str(text);
            self.text.truncate(self.text.floor_char_boundary(end));
            self.text.push_str(CUT);
            self.cut = true;
        } else {
            self.text.push_str(text);
        }
    }

    fn ollama(&mut self, line: &str) -> Result<(), AssistantError> {
        let value = parse(line)?;
        let message = &value["message"];
        self.say(message["content"].as_str().unwrap_or_default());
        for call in message["tool_calls"].as_array().into_iter().flatten() {
            self.calls.push((self.calls.len() as u64, call.clone()));
        }
        self.ended = value["done"] == true;
        Ok(())
    }

    fn openai(&mut self, data: &str) -> Result<(), AssistantError> {
        let value = parse(data)?;
        // The last chunk may carry only usage numbers.
        let Some(choice) = value["choices"].get(0) else {
            return Ok(());
        };
        let delta = &choice["delta"];
        self.say(delta["content"].as_str().unwrap_or_default());
        for piece in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = piece["index"].as_u64().unwrap_or_default();
            let position = match self.calls.iter().position(|(at, _)| *at == index) {
                Some(position) => position,
                None => {
                    self.calls.push((
                        index,
                        json!({"id":null,"function":{"name":"","arguments":""}}),
                    ));
                    self.calls.len() - 1
                }
            };
            let call = &mut self.calls[position].1;
            if let Some(id) = piece["id"].as_str().filter(|id| !id.is_empty()) {
                call["id"] = json!(id);
            }
            for field in ["name", "arguments"] {
                match &piece["function"][field] {
                    Value::String(more) => {
                        let Value::String(text) = &mut call["function"][field] else {
                            return Err(AssistantError::InvalidModelResponse);
                        };
                        if text.len() + more.len() > MAX_REPLY_BYTES {
                            return Err(AssistantError::Limit("model tool arguments"));
                        }
                        text.push_str(more);
                    }
                    Value::Null => (),
                    whole => call["function"][field] = whole.clone(),
                }
            }
        }
        self.ended = choice["finish_reason"].is_string();
        Ok(())
    }

    fn whole(&mut self, message: Message) -> Result<(), AssistantError> {
        if message.function_call.is_some() {
            return Err(AssistantError::InvalidModelResponse);
        }
        self.say(message.content.as_deref().unwrap_or_default());
        self.calls = (0..).zip(message.tool_calls.unwrap_or_default()).collect();
        self.ended = true;
        Ok(())
    }

    fn finish(mut self, offered: bool) -> Result<ModelReply, AssistantError> {
        if !self.ended && !self.cut {
            return Err(AssistantError::ModelUnavailable);
        }
        if offered && !self.calls.is_empty() {
            self.calls.sort_by_key(|(index, _)| *index);
            // One call past the limit is enough to know that the model wanted more.
            self.calls.truncate(Conversation::MAX_STEPS + 1);
            return Ok(ModelReply::Tools {
                text: self.text,
                calls: self
                    .calls
                    .iter()
                    .map(|(_, call)| parse_call(call))
                    .collect::<Result<_, _>>()?,
            });
        }
        if self.text.trim().is_empty() {
            return Err(AssistantError::EmptyReply);
        }
        Ok(ModelReply::Text(self.text))
    }
}
