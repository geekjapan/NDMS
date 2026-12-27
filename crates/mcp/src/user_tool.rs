// SPDX-License-Identifier: AGPL-3.0-only
// Dynamic tool discovery follows Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::{Arc, Mutex};

use ndms_session::Stamp;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{TransportView, protocol};

#[derive(Clone, Debug, PartialEq)]
pub struct UserTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}

impl UserTool {
    pub const MAX_PUBLISHED: usize = 16;

    pub fn validate(&self) -> bool {
        self.name.strip_prefix("user_").is_some_and(|tail| {
            !tail.is_empty()
                && self.name.len() <= 96
                && tail
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        }) && !self.description.trim().is_empty()
            && self.description.len() <= 1024
            && self.closed_schema()
            && self.input_schema.to_string().len() <= 8192
    }

    fn closed_schema(&self) -> bool {
        let Some(schema) = self.input_schema.as_object() else {
            return false;
        };
        let Some(properties) = self.input_schema["properties"].as_object() else {
            return false;
        };
        const OBJECT_FIELDS: &[&str] = &["type", "properties", "additionalProperties"];
        const PARAM_FIELDS: &[&str] = &[
            "type",
            "minimum",
            "maximum",
            "default",
            "enum",
            "description",
        ];
        self.input_schema["type"] == "object"
            && self.input_schema["additionalProperties"] == false
            && schema
                .keys()
                .all(|key| OBJECT_FIELDS.contains(&key.as_str()))
            && properties.len() <= 16
            && properties.values().all(|field| {
                field.as_object().is_some_and(|field| {
                    field.keys().all(|key| PARAM_FIELDS.contains(&key.as_str()))
                }) && matches!(
                    field["type"].as_str(),
                    Some("number" | "integer" | "boolean" | "string")
                ) && field["default"].as_object().is_none()
                    && field["default"].as_array().is_none()
                    && field.get("minimum").is_none_or(Value::is_number)
                    && field.get("maximum").is_none_or(Value::is_number)
                    && field.get("description").is_none_or(Value::is_string)
                    && field.get("enum").is_none_or(|choices| {
                        choices
                            .as_array()
                            .is_some_and(|choices| choices.iter().all(Value::is_string))
                    })
            })
    }

    pub(crate) fn definition(&self) -> Value {
        json!({
            "name":self.name, "title":self.name, "description":self.description, "inputSchema":self.input_schema,
            "annotations":{"readOnlyHint":self.read_only,"destructiveHint":false}
        })
    }
}

#[derive(Default)]
pub(crate) struct Publications {
    version: u64,
    tools: Vec<(UserTool, u64)>,
}

impl Publications {
    pub fn replace(&mut self, tools: Vec<UserTool>, retained: &[String]) -> io::Result<()> {
        let mut names = BTreeSet::new();
        if tools.len() > UserTool::MAX_PUBLISHED
            || !tools
                .iter()
                .all(|tool| tool.validate() && names.insert(&tool.name))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid or duplicate approved user tool",
            ));
        }
        let mut retained_versions = BTreeMap::new();
        for name in retained {
            let version = self
                .tools
                .iter()
                .find(|(tool, _)| tool.name == *name && tools.contains(tool))
                .map(|(_, version)| *version);
            if version
                .is_none_or(|version| retained_versions.insert(name.as_str(), version).is_some())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid or duplicate retained user tool",
                ));
            }
        }
        let version = self
            .version
            .checked_add(1)
            .ok_or_else(|| io::Error::other("User tool revision limit"))?;
        self.tools = tools
            .into_iter()
            .map(|tool| {
                let version = retained_versions
                    .get(tool.name.as_str())
                    .copied()
                    .unwrap_or(version);
                (tool, version)
            })
            .collect();
        self.version = version;
        Ok(())
    }

    pub fn definitions(&self) -> impl Iterator<Item = Value> {
        self.tools.iter().map(|(tool, _)| tool.definition())
    }

    pub fn accepts(&self, name: &str, arguments: &Value) -> bool {
        self.tools
            .iter()
            .find(|(tool, _)| tool.name == name)
            .is_some_and(|(tool, _)| {
                arguments.as_object().is_some_and(|args| {
                    args.keys()
                        .all(|key| tool.input_schema["properties"].get(key).is_some())
                })
            })
    }

    pub fn resolve(&self, name: &str) -> Option<u64> {
        self.tools
            .iter()
            .find(|(tool, _)| tool.name == name)
            .map(|(_, version)| *version)
    }
}

pub(crate) type SharedPublications = Arc<Mutex<Publications>>;

pub struct UserToolInvocation {
    pub(crate) rpc_id: Value,
    pub(crate) name: String,
    pub(crate) arguments: Value,
    pub(crate) stamp: Stamp,
    pub(crate) transport: TransportView,
    pub(crate) loop_record_replace: bool,
    pub(crate) version: u64,
    pub(crate) publications: SharedPublications,
    pub(crate) owner_stamp: Arc<Mutex<Option<Stamp>>>,
    pub(crate) reply: oneshot::Sender<Value>,
}

impl UserToolInvocation {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn arguments(&self) -> &Value {
        &self.arguments
    }

    pub fn transport(&self) -> (TransportView, bool) {
        (self.transport, self.loop_record_replace)
    }

    pub fn expected_stamp(&self) -> Stamp {
        self.stamp
    }

    /// Recheck before committing staged work. A withdrawn tool or disconnected request is cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.reply.is_closed()
            || !self.is_published()
            || *self.owner_stamp.lock().expect("MCP stamp lock") != Some(self.stamp)
    }

    pub(crate) fn is_published(&self) -> bool {
        self.publications
            .lock()
            .expect("MCP publications lock")
            .resolve(&self.name)
            == Some(self.version)
    }

    pub fn finish(self, result: Result<Value, String>, stamp: Stamp) {
        let result = if self.is_published() {
            result
        } else {
            Err("User tool publication changed".into())
        };
        let _ = self
            .reply
            .send(protocol::tool_response(self.rpc_id, result, Some(stamp)));
    }
}
