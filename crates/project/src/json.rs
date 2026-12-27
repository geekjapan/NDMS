// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::Path;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ProjectError;

pub(crate) fn read(path: &Path) -> Result<(Value, [u8; 32]), ProjectError> {
    let bytes = fs::read(path).map_err(|source| ProjectError::io(path, source))?;
    let value = parse(&bytes).map_err(|source| ProjectError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    Ok((value, Sha256::digest(&bytes).into()))
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Value, serde_json::Error> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    // JSON's value representation cannot retain two members with the same name.
    serde_json::from_slice::<UniqueFields>(bytes)?;
    serde_json::from_slice(bytes)
}

struct UniqueFields;

impl<'de> Deserialize<'de> for UniqueFields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> Visitor<'de> for UniqueFields {
    type Value = Self;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON with unique object keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self, M::Error> {
        let mut names = HashSet::new();
        while let Some(Key { name, literal }) = map.next_key()? {
            if literal
                && matches!(
                    name.as_str(),
                    "$serde_json::private::Number" | "$serde_json::private::RawValue"
                )
            {
                return Err(M::Error::custom(
                    "JSON field conflicts with a reserved parser key",
                ));
            }
            if !names.insert(name) {
                return Err(M::Error::custom("duplicate JSON field"));
            }
            map.next_value::<Self>()?;
        }
        Ok(self)
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut sequence: S) -> Result<Self, S::Error> {
        while sequence.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_bool<E: Error>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E: Error>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E: Error>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E: Error>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E: Error>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E: Error>(self) -> Result<Self, E> {
        Ok(self)
    }
}

struct Key {
    name: String,
    literal: bool,
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct("JSON object key", KeyVisitor)
    }
}

struct KeyVisitor;

impl<'de> Visitor<'de> for KeyVisitor {
    type Value = Key;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON field name")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<Key, D::Error> {
        String::deserialize(deserializer).map(|name| Key {
            name,
            literal: true,
        })
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<Key, E> {
        // serde_json exposes arbitrary-precision numbers as synthetic map entries.
        Ok(Key {
            name: name.to_owned(),
            literal: false,
        })
    }
}
