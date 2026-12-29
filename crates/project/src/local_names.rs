// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt::Write;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FIELD: &str = "ndmsLocalNames";
const MAX_NAMES: usize = 4096;

/// Keeps a digest, so that a deleted name does not stay readable in the song.
fn digest(name: &str) -> String {
    let mut text = String::with_capacity(32);
    for byte in &Sha256::digest(name.as_bytes())[..16] {
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

/// Mark a name that came from a file on this device. The song keeps it for its own window;
/// whatever leaves through MCP or a script asks [`is_local_name`] first. Returns false when the
/// name cannot be marked, in which case the song must not store it.
pub fn mark_local_name(manifest: &mut Value, name: &str) -> bool {
    if is_local_name(manifest, name) {
        return true;
    }
    if !manifest[FIELD].is_array() {
        manifest[FIELD] = json!([]);
    }
    let names = manifest[FIELD].as_array_mut().expect("just made a list");
    if names.len() >= MAX_NAMES {
        return false;
    }
    names.push(json!(digest(name)));
    true
}

/// Whether a file on this device gave the song this name.
pub fn is_local_name(manifest: &Value, name: &str) -> bool {
    manifest[FIELD].as_array().is_some_and(|names| {
        !names.is_empty() && {
            let digest = digest(name);
            names.iter().any(|known| *known == digest)
        }
    })
}
