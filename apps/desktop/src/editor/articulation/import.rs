// SPDX-License-Identifier: AGPL-3.0-only
// Import semantics derived from Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::Path;

use ndms_session::articulation::{FORMAT, MAX_ACTIONS, MAX_ARTICULATIONS, validate_map};
use roxmltree::{Document, Node, ParsingOptions};
use serde_json::{Value, json};

use super::{new_map, short_name};

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

pub(super) struct Preview {
    pub name: String,
    pub map: Value,
    pub messages: Vec<String>,
}

pub(super) fn read(path: &Path) -> Result<Preview, String> {
    let read = || {
        let regular =
            |metadata: fs::Metadata| metadata.is_file() && metadata.len() <= MAX_FILE_BYTES;
        if !regular(fs::metadata(path).map_err(|error| error.to_string())?) {
            return Err("Choose a regular map file no larger than 16 MiB.".into());
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        }
        let file = options.open(path).map_err(|error| error.to_string())?;
        if !regular(file.metadata().map_err(|error| error.to_string())?) {
            return Err("Choose a regular map file no larger than 16 MiB.".into());
        }
        let mut input = Vec::new();
        file.take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut input)
            .map_err(|error| error.to_string())?;
        parse(&input, path)
    };
    read().map_err(|error: String| format!("Could not import map: {error}"))
}

fn parse(bytes: &[u8], path: &Path) -> Result<Preview, String> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("Map exceeds 16 MiB.".into());
    }
    let text = decode(bytes)?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Articulation map");
    let fallback = path
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("Articulation map");
    let mut messages = Vec::new();
    let map = if text.starts_with('{') {
        let mut map: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if map["format"] != FORMAT {
            return Err("Unrecognized articulation map format.".into());
        }
        if map["version"].is_null() {
            map["version"] = json!(1);
        }
        if map["name"].is_null()
            || map["name"]
                .as_str()
                .is_some_and(|name| name.trim().is_empty())
        {
            map["name"] = json!(fallback);
        }
        if map["id"].is_null() || map["id"].as_str().is_some_and(str::is_empty) {
            map["id"] = new_map(fallback)["id"].clone();
        }
        map
    } else if text.starts_with('<') {
        let doc = Document::parse_with_options(
            text,
            ParsingOptions {
                allow_dtd: false,
                nodes_limit: 250_000,
                ..Default::default()
            },
        )
        .map_err(|error| error.to_string())?;
        let root = doc.root_element();
        let mut map = match root.tag_name().name() {
            "Music.KeySwitchList" => keyswitch(root, fallback, &mut messages)?,
            "InstrumentMap" => expression(root, fallback, &mut messages)?,
            _ => return Err(unsupported(path)),
        };
        map["metadata"]["source.file"] = json!(name);
        // Keep details and unsupported constructs available for future importers.
        map["metadata"]["source.xml"] = json!(text);
        map
    } else {
        return Err(unsupported(path));
    };
    validate_map(&map).map_err(|error| error.to_string())?;
    encode(&map)?;
    Ok(Preview {
        name: name.into(),
        map,
        messages,
    })
}

pub(super) fn encode(map: &Value) -> Result<Vec<u8>, String> {
    let bytes = serde_json::to_vec_pretty(map).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err("The resulting Nota map exceeds 16 MiB.".into());
    }
    Ok(bytes)
}

fn warn(messages: &mut Vec<String>, warning: impl FnOnce() -> String) {
    const LIMIT: usize = 512;
    if messages.len() < LIMIT {
        messages.push(warning());
    } else if messages.len() == LIMIT {
        messages.push(
            "Additional import warnings were omitted. Source details are retained in the map."
                .into(),
        );
    }
}

fn unsupported(path: &Path) -> String {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("soundvariation"))
    {
        "Studio One Sound Variations are unsupported. Choose a Studio One Key Switch list.".into()
    } else {
        "Unrecognized articulation map format.".into()
    }
}

fn decode(bytes: &[u8]) -> Result<std::borrow::Cow<'_, str>, String> {
    let (bytes, little_endian) = match bytes {
        [0xff, 0xfe, rest @ ..] => (rest, true),
        [0xfe, 0xff, rest @ ..] => (rest, false),
        _ => {
            return std::str::from_utf8(bytes)
                .map(Into::into)
                .map_err(|error| error.to_string());
        }
    };
    let words = bytes.chunks_exact(2);
    if !words.remainder().is_empty() {
        return Err("Invalid UTF-16 map file.".into());
    }
    let words: Vec<_> = words
        .map(|word| {
            if little_endian {
                u16::from_le_bytes([word[0], word[1]])
            } else {
                u16::from_be_bytes([word[0], word[1]])
            }
        })
        .collect();
    String::from_utf16(&words)
        .map(Into::into)
        .map_err(|error| error.to_string())
}

fn keyswitch(
    root: Node<'_, '_>,
    fallback: &str,
    messages: &mut Vec<String>,
) -> Result<Value, String> {
    let mut map = new_map(
        root.attribute("name")
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(fallback),
    );
    map["metadata"]["source.format"] = json!("keyswitch");
    messages.push("Key Switch lists omit colours, groups, MIDI channels and trigger modes. Imported triggers are latching.".into());
    let mut used = HashSet::new();
    let mut next = 1u16;
    let entries = root
        .children()
        .filter(|node| node.has_tag_name("Attributes"));
    let mut articulations = Vec::new();
    for row in entries {
        let name = row.attribute("name").unwrap_or("");
        let activation = row.attribute("activation").unwrap_or("");
        if matches!(name.trim(), "" | "---") && activation.trim().is_empty() {
            continue;
        }
        if articulations.len() >= MAX_ARTICULATIONS {
            return Err("The map has too many articulations.".into());
        }
        let source_id = row.attribute("id").unwrap_or_default();
        let id = match source_id
            .parse::<u16>()
            .ok()
            .filter(|&id| id != 0 && used.insert(id))
        {
            Some(id) => id,
            None => {
                while !used.insert(next) {
                    next = next
                        .checked_add(1)
                        .ok_or("The map has too many articulation IDs.")?;
                }
                next
            }
        };
        let fallback = format!("#{id}");
        let name = if name.trim().is_empty() {
            &fallback
        } else {
            name
        };
        let mut actions = Vec::new();
        for token in activation
            .split('|')
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let token_lower = token.to_ascii_lowercase();
            let note = token_lower.strip_prefix("note").and_then(|note| {
                let (pitch, velocity) = note.split_once('.').unwrap_or((note, "127"));
                Some((midi(pitch)?, midi(velocity)?))
            });
            if let Some((pitch, velocity)) = note {
                if actions.len() >= MAX_ACTIONS {
                    return Err("An articulation has too many MIDI actions.".into());
                }
                actions.push(action("keyswitch", 0, pitch, velocity));
            } else {
                warn(messages, || {
                    format!(
                        "{name}: unsupported activation {:?}.",
                        token.chars().take(120).collect::<String>()
                    )
                });
            }
        }
        if actions.is_empty() {
            warn(messages, || format!("{name}: no usable MIDI actions."));
        }
        articulations.push(
            json!({"id":id,"name":name,"shortName":short_name(name),"actions":actions,
            "metadata":{"source.id":source_id,"source.pitch":row.attribute("pitch").unwrap_or(""),
                        "source.activation":activation}}),
        );
    }
    set_entries(map, articulations)
}

fn expression(
    root: Node<'_, '_>,
    fallback: &str,
    messages: &mut Vec<String>,
) -> Result<Value, String> {
    let name = field(root, "string", "name")
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(fallback);
    let mut map = new_map(name);
    map["metadata"]["source.format"] = json!("expressionmap");
    messages.push(
        "Cubase stores palette indices and omits trigger modes. Imported triggers are latching."
            .into(),
    );
    let mut groups = BTreeSet::new();
    let mut articulations = Vec::new();
    for (slot_number, slot) in objects(root, "slots", "PSoundSlot").enumerate() {
        let slot_name = member(slot, "name")
            .and_then(|row| field(row, "string", "s"))
            .unwrap_or("");
        let visual = objects(slot, "sv", "USlotVisuals").next();
        let desc = visual.and_then(|row| field(row, "string", "description"));
        let action_row = slot.children().find(|row| {
            row.has_tag_name("obj") && row.attribute("class") == Some("PSlotMidiAction")
        });
        let fallback = format!("#{}", slot_number + 1);
        let name = if slot_name.trim().is_empty() {
            desc.filter(|text| !text.trim().is_empty())
                .unwrap_or(&fallback)
        } else {
            slot_name
        };
        let events = action_row
            .into_iter()
            .flat_map(|row| objects(row, "midiMessages", "POutputEvent"));
        if matches!(slot_name.trim(), "" | "---") && events.clone().next().is_none() {
            continue;
        }
        if articulations.len() >= MAX_ARTICULATIONS {
            return Err("The map has too many articulations.".into());
        }
        let mut actions = Vec::new();
        for event in events {
            let status = int(event, "status");
            let data1 = int(event, "data1");
            let data2 = int(event, "data2").unwrap_or(0);
            if let Some(action) = status
                .zip(data1)
                .and_then(|(status, data1)| cubase_action(status, data1, data2))
            {
                if actions.len() >= MAX_ACTIONS {
                    return Err("An articulation has too many MIDI actions.".into());
                }
                actions.push(action);
            } else {
                warn(messages, || {
                    format!("{name}: unsupported MIDI message {status:?}/{data1:?}/{data2}.")
                });
            }
        }
        if actions.is_empty() {
            warn(messages, || format!("{name}: no usable MIDI actions."));
        }
        let channel = action_row
            .and_then(|row| int(row, "channel"))
            .filter(|&channel| channel != -1);
        if let Some(channel) = channel {
            warn(messages, || {
                format!("{name}: slot channel {channel} was preserved without applying it.")
            });
        }
        let group = visual
            .and_then(|row| int(row, "group"))
            .filter(|&group| group > 0);
        if let Some(group) = group {
            groups.insert(group);
        }
        let short = visual
            .and_then(|row| field(row, "string", "text"))
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| short_name(name));
        articulations.push(json!({"id":articulations.len()+1,"name":name,"shortName":short,
            "sourceColorIndex":int(slot, "color"),"groupId":group,"actions":actions,
            "metadata":{"source.id":slot.attribute("ID"),"source.channel":channel.map(|n| n.to_string()),
                        "description":desc,"source.articulationtype":visual.and_then(|row| int(row, "articulationtype")).map(|n| n.to_string())}}));
    }
    if !groups.is_empty() {
        messages.push("Cubase group numbers were preserved. The file has no group names.".into());
    }
    map["groups"] = Value::Array(
        groups
            .into_iter()
            .map(|id| json!({"id":id,"name":""}))
            .collect(),
    );
    set_entries(map, articulations)
}

fn set_entries(mut map: Value, entries: Vec<Value>) -> Result<Value, String> {
    if entries.is_empty() {
        return Err("The map contains no articulations.".into());
    }
    map["articulations"] = Value::Array(entries);
    Ok(map)
}

fn member<'a, 'input>(parent: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    parent
        .children()
        .find(|child| child.has_tag_name("member") && child.attribute("name") == Some(name))
}

fn field<'a>(parent: Node<'a, '_>, tag: &str, name: &str) -> Option<&'a str> {
    parent
        .children()
        .find(|child| child.has_tag_name(tag) && child.attribute("name") == Some(name))?
        .attribute("value")
}

fn int(parent: Node<'_, '_>, name: &str) -> Option<i32> {
    field(parent, "int", name)?.trim().parse().ok()
}

fn objects<'a, 'input, 'class>(
    parent: Node<'a, 'input>,
    name: &str,
    class: &'class str,
) -> impl Iterator<Item = Node<'a, 'input>> + Clone + use<'a, 'input, 'class> {
    member(parent, name)
        .and_then(|row| row.children().find(|row| row.has_tag_name("list")))
        .into_iter()
        .flat_map(|row| row.children())
        .filter(move |row| row.has_tag_name("obj") && row.attribute("class") == Some(class))
}

fn midi(text: &str) -> Option<u8> {
    text.parse().ok().filter(|&value| value <= 127)
}

fn cubase_action(status: i32, data1: i32, data2: i32) -> Option<Value> {
    if !(128..=255).contains(&status) || !(0..=127).contains(&data1) {
        return None;
    }
    let channel = if status & 15 == 0 {
        0
    } else {
        (status & 15) as u8 + 1
    };
    let kind = match (status & 0xf0, data1) {
        (0x90, _) => "keyswitch",
        (0xb0, 0) => "bankSelectMsb",
        (0xb0, 32) => "bankSelectLsb",
        (0xb0, _) => "controlChange",
        (0xc0, _) => return Some(action("programChange", channel, data1 as u8, 0)),
        _ => return None,
    };
    (0..=127)
        .contains(&data2)
        .then(|| action(kind, channel, data1 as u8, data2 as u8))
}

pub(super) fn action(kind: &str, channel: u8, data1: u8, data2: u8) -> Value {
    json!({"kind":kind,"channel":(channel != 0).then_some(channel),"data1":data1,"data2":data2})
}
