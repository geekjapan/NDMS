// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW ModelResponder, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{
    AssistantError, Cancellation, LocalModel, LocalModelProtocol, ModelReply, ToolDescriptor,
};
use serde_json::{Value, json};

const MAX_MESSAGES_BYTES: usize = 64 * 1024;
const RESULT_CHARS: usize = 6_000;

/// One opt-in request and its reviewed results. Never restored from saved chats.
#[derive(Clone)]
pub struct LocalConversation {
    model: LocalModel,
    messages: Vec<Value>,
    steps: usize,
}

impl LocalModel {
    pub fn conversation(&self, prompt: &str) -> Result<LocalConversation, AssistantError> {
        Self::validate_prompt(prompt)?;
        Ok(LocalConversation {
            model: self.clone(),
            messages: vec![json!({"role":"user","content":prompt})],
            steps: 0,
        })
    }
}

impl LocalConversation {
    pub const MAX_STEPS: usize = 25;

    pub fn steps(&self) -> usize {
        self.steps
    }

    /// The exact messages for the next consent preview, including the latest tool result.
    pub fn messages(&self) -> &[Value] {
        &self.messages
    }

    pub fn push_result(
        &mut self,
        id: Option<String>,
        name: &str,
        arguments: &Value,
        result: &Value,
    ) -> Result<(), AssistantError> {
        if self.steps >= Self::MAX_STEPS {
            return Err(AssistantError::Limit("tool calls"));
        }
        let mut content = result.to_string();
        if let Some((offset, _)) = content.char_indices().nth(RESULT_CHARS) {
            content.truncate(offset);
            content.push_str("… (cut)");
        }
        let mut output = json!({"role":"tool","content":content});
        let call = match self.model.protocol {
            LocalModelProtocol::OpenAi => {
                let id = id.unwrap_or_else(|| format!("call_{}", self.steps + 1));
                output["tool_call_id"] = json!(id);
                json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments.to_string()}})
            }
            LocalModelProtocol::Ollama => {
                output["tool_name"] = json!(name);
                json!({"function":{"name":name,"arguments":arguments}})
            }
        };
        let proposal = json!({"role":"assistant","content":"","tool_calls":[call]});
        let pair = [proposal, output];
        // Charge one comma per message and keep the initial prompt plus whole pairs.
        let bytes = |message: &Value| message.to_string().len() + 1;
        let mut size = 1 + bytes(&self.messages[0]) + pair.iter().map(bytes).sum::<usize>();
        if size > MAX_MESSAGES_BYTES {
            return Err(AssistantError::Limit("local conversation bytes"));
        }
        let mut drop_count = self.messages.len() - 1;
        for older in self.messages[1..].rchunks_exact(2) {
            size += older.iter().map(bytes).sum::<usize>();
            if size > MAX_MESSAGES_BYTES {
                break;
            }
            drop_count -= 2;
        }
        self.messages.drain(1..1 + drop_count);
        self.messages.extend(pair);
        self.steps += 1;
        Ok(())
    }

    /// Sends only on explicit request. The next call, if any, still requires review.
    pub fn reply(
        &self,
        tools: &[ToolDescriptor],
        cancel: &Cancellation,
    ) -> Result<ModelReply, AssistantError> {
        self.model.reply_to(&self.messages, tools, cancel)
    }
}
