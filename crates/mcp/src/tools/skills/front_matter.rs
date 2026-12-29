// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{DeviceTarget, HashMap, PluginTarget, Targets};

#[derive(Default)]
pub(super) struct Header<'a> {
    pub fields: HashMap<&'a str, &'a str>,
    pub tags: Vec<&'a str>,
    pub targets: Targets<'a>,
}

pub(super) fn parse(text: &str) -> Option<(Header<'_>, &str)> {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut header = Header::default();
    let mut block = None;
    let mut offset = first.len();
    for line in lines {
        offset += line.len();
        if line.trim_end() == "---" {
            return Some((header, text[offset..].trim_start_matches(['\n', '\r'])));
        }
        let line = strip_comment(line).trim_end();
        if line.is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            let line = line.trim_start();
            match block? {
                "tags" => {
                    let tag = if line == "-" {
                        ""
                    } else {
                        line.strip_prefix("- ")?
                    };
                    header.tags.push(unquote(tag.trim()));
                }
                "targets" => target(&mut header.targets, line)?,
                "name" | "version" | "description" | "license" | "author" | "kind" => return None,
                _ => {}
            }
            continue;
        }
        let (key, value) = pair(line)?;
        if header.fields.insert(key, unquote(value)).is_some() {
            return None;
        }
        block = value.is_empty().then_some(key);
        match key {
            "tags" if !unquote(value).is_empty() => {
                let list = value.strip_prefix('[')?.strip_suffix(']')?.trim();
                if !list.is_empty() {
                    header.tags = flow(list).map(unquote).collect();
                }
            }
            "targets" if !unquote(value).is_empty() => {
                let map = value.strip_prefix('{')?.strip_suffix('}')?.trim();
                if !map.is_empty() {
                    for field in flow(map) {
                        target(&mut header.targets, field)?;
                    }
                }
            }
            "requires" if !unquote(value).is_empty() => {
                map(value)?;
            }
            "description" | "author" if value.starts_with(['[', '{']) => return None,
            _ => {}
        }
    }
    None
}

fn target<'a>(targets: &mut Targets<'a>, field: &'a str) -> Option<()> {
    let (key, value) = pair(field)?;
    match key {
        "genre" if targets.genre.is_none() => targets.genre = Some(unquote(value)),
        "device" if targets.device.is_none() => targets.device = Some(device(value)?),
        "plugin" if targets.plugin.is_none() => targets.plugin = Some(plugin(value)?),
        _ => return None,
    }
    Some(())
}

fn map(value: &str) -> Option<HashMap<&str, &str>> {
    let values = value.strip_prefix('{')?.strip_suffix('}')?.trim();
    let mut fields = HashMap::new();
    if values.is_empty() {
        return Some(fields);
    }
    for field in flow(values) {
        let (key, value) = pair(field)?;
        if fields.insert(key, unquote(value)).is_some() {
            return None;
        }
    }
    Some(fields)
}

fn device(value: &str) -> Option<DeviceTarget<'_>> {
    let fields = map(value)?;
    Some(DeviceTarget {
        family: fields.get("family").copied().unwrap_or("audio"),
        kind: fields.get("kind")?.parse().ok()?,
        version: fields.get("version")?.parse().ok()?,
    })
}

fn plugin(value: &str) -> Option<PluginTarget<'_>> {
    let fields = map(value)?;
    let format = *fields.get("format")?;
    let name = *fields.get("name")?;
    let vendor_url = fields.get("vendorUrl").copied();
    if format.is_empty() || name.is_empty() {
        return None;
    }
    if let Some(url) = vendor_url
        && !url
            .parse::<hyper::Uri>()
            .is_ok_and(|uri| uri.scheme_str() == Some("https") && uri.host().is_some())
    {
        return None;
    }
    Some(PluginTarget {
        format,
        name,
        uid: fields.get("uid").copied(),
        versions: fields.get("versions").copied(),
        vendor_url,
    })
}

fn pair(text: &str) -> Option<(&str, &str)> {
    let (key, value) = text.split_once(':')?;
    let key = key.trim();
    let mut bytes = key.bytes();
    if !bytes.next()?.is_ascii_alphabetic()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return None;
    }
    Some((key, value.trim()))
}

fn unquote(value: &str) -> &str {
    for quote in ['\'', '"'] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|s| s.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut after_space = true;
    for (index, ch) in line.char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            None if matches!(ch, '\'' | '"') => quote = Some(ch),
            None if ch == '#' && after_space => return &line[..index],
            _ => {}
        }
        after_space = ch.is_whitespace();
    }
    line
}

fn flow(value: &str) -> impl Iterator<Item = &str> {
    let mut quote = None;
    let mut depth = 0;
    value
        .split(move |ch| {
            match quote {
                Some(q) if ch == q => quote = None,
                None if matches!(ch, '\'' | '"') => quote = Some(ch),
                None if matches!(ch, '[' | '{') => depth += 1,
                None if matches!(ch, ']' | '}') => depth -= 1,
                None if ch == ',' && depth == 0 => return true,
                _ => {}
            }
            false
        })
        .map(str::trim)
}
