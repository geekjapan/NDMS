// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt;

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::value::RawValue;

/// Keeps JSON declaration order and duplicate properties. Lookup uses the last entry.
pub(super) struct Object(Vec<(String, Box<RawValue>)>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object;

            fn expecting(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
                output.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Object, M::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Object(entries))
            }
        }
        input.deserialize_map(ObjectVisitor)
    }
}

impl Object {
    pub fn get(&self, key: &str) -> Option<&RawValue> {
        self.iter()
            .rev()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&str, &RawValue)> {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_ref()))
    }
}

/// Replace comments and legal trailing commas with spaces, preserving error positions.
pub(super) fn normalize(source: &str) -> Result<Vec<u8>, &'static str> {
    let mut normalized = source.as_bytes().to_vec();
    let mut index = 0;
    let mut depth = 0usize;
    let mut string = false;
    let mut last = None;
    let mut trailing = None;
    while index < normalized.len() {
        let current = normalized[index];
        if string {
            match current {
                b'\\' => index += 1,
                b'"' => {
                    string = false;
                    last = Some(b'"');
                }
                _ => {}
            }
        } else if current == b'/' && matches!(normalized.get(index + 1), Some(b'/' | b'*')) {
            let from = index;
            let line = normalized[index + 1] == b'/';
            index += 2;
            if line {
                while index < normalized.len() && !matches!(normalized[index], b'\n' | b'\r') {
                    index += 1;
                }
            } else {
                while index + 1 < normalized.len() && &normalized[index..index + 2] != b"*/" {
                    index += 1;
                }
                if index + 1 >= normalized.len() {
                    return Err("unterminated block comment");
                }
                index += 2;
            }
            for byte in &mut normalized[from..index] {
                if !matches!(*byte, b'\n' | b'\r') {
                    *byte = b' ';
                }
            }
            continue;
        } else if !matches!(current, b' ' | b'\t' | b'\r' | b'\n') {
            match current {
                b'"' => string = true,
                b'{' | b'[' => {
                    depth += 1;
                    if depth > 64 {
                        return Err("maximum JSON depth of 64 exceeded");
                    }
                }
                b'}' | b']' => {
                    depth = depth.saturating_sub(1);
                    if let Some(comma) = trailing {
                        normalized[comma] = b' ';
                    }
                }
                _ => {}
            }
            trailing = (current == b','
                && last.is_some_and(|byte| {
                    matches!(byte, b'"' | b']' | b'}' | b'0'..=b'9' | b'e' | b'l')
                }))
            .then_some(index);
            last = Some(current);
        }
        index += 1;
    }
    Ok(normalized)
}
