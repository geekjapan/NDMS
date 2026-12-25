// SPDX-License-Identifier: AGPL-3.0-only
// Display metadata and value formatting follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::collections::HashMap;
use std::sync::LazyLock;

type Label = (&'static str, i32);

static LABELS: LazyLock<HashMap<i32, HashMap<&'static str, Label>>> = LazyLock::new(|| {
    let mut instruments = HashMap::<i32, HashMap<&str, Label>>::new();
    for line in include_str!("builtin_params.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
    {
        let mut fields = line.split('\t');
        let kind = fields.next().unwrap().parse().unwrap();
        let id = fields.next().unwrap();
        let name = fields.next().unwrap();
        let steps = fields.next().unwrap().parse().unwrap();
        instruments
            .entry(kind)
            .or_default()
            .insert(id, (name, steps));
    }
    instruments
});

static MATRIX: LazyLock<[Vec<&'static str>; 2]> = LazyLock::new(|| {
    let mut labels = [vec![""; 64], vec![""; 256]];
    for line in include_str!("twin_matrix.tsv")
        .lines()
        .filter(|line| !line.starts_with('#'))
    {
        let (field, row) = line.split_once('\t').unwrap();
        let (index, name) = row.split_once('\t').unwrap();
        labels[usize::from(field == "dst")][index.parse::<usize>().unwrap()] = name;
    }
    labels
});

fn route(id: &str) -> Option<(usize, usize)> {
    let (slot, end) = id.strip_prefix('m')?.split_once('.')?;
    let index = slot.parse::<usize>().ok()?;
    (1..=64).contains(&index).then_some(())?;
    let dimension = match end {
        "src" => 0,
        "dst" => 1,
        _ => return None,
    };
    Some((index, dimension))
}

fn part(id: &str) -> Option<(&'static str, &str)> {
    id.strip_prefix("lo.")
        .map(|id| ("Lower", id))
        .or_else(|| id.strip_prefix("up.").map(|id| ("Upper", id)))
}

fn label(kind: i32, id: &str) -> Option<Label> {
    let instrument = LABELS.get(&kind)?;
    if kind == 18
        && let Some((_, id)) = part(id)
    {
        let key = if let Some(tail) = id.strip_prefix("a.").or_else(|| id.strip_prefix("b.")) {
            format!("side.{tail}")
        } else {
            format!("part.{id}")
        };
        return instrument.get(key.as_str()).copied();
    }
    instrument.get(id).copied()
}

pub(super) fn name(kind: i32, id: &str) -> Option<String> {
    if kind == 18
        && let Some((part, local)) = part(id)
    {
        if let Some((index, dimension)) = route(local) {
            let word = if dimension == 0 {
                "Source"
            } else {
                "Destination"
            };
            return Some(format!("{part} · Routing {word}{index}"));
        }
        let (label, _) = label(kind, id)?;
        return Some(if local.starts_with("a.") {
            format!("{part} A · {label}")
        } else if local.starts_with("b.") {
            format!("{part} B · {label}")
        } else {
            format!("{part} · {label}")
        });
    }
    label(kind, id).map(|(name, _)| name.to_owned())
}

pub(super) fn steps(kind: i32, id: &str) -> i32 {
    label(kind, id).map_or(0, |(_, steps)| steps)
}

pub(super) fn step_text(kind: i32, id: &str, step: i32) -> Option<String> {
    if !(0..steps(kind, id)).contains(&step) {
        return None;
    }
    match (kind, id) {
        (12, "bank") => Some(char::from(b'A' + step as u8).to_string()),
        (12, "bank_switch") => Some(if step == 0 { "Step" } else { "Pattern" }.to_owned()),
        (18, _) => Some((step + 1).to_string()),
        _ => None,
    }
}

pub(super) fn text(kind: i32, id: &str, normalized: f32) -> Option<String> {
    let value = normalized.clamp(0.0, 1.0);
    if kind == 18 {
        if let Some((_, local)) = part(id)
            && let Some((_, dimension)) = route(local)
        {
            let labels = &MATRIX[dimension];
            return Some(labels[(value * (labels.len() - 1) as f32).round() as usize].to_owned());
        }
        return Some(match steps(kind, id) {
            0 => format!("{:.0}%", value * 100.0),
            count => ((value * (count - 1) as f32).round() as i32 + 1).to_string(),
        });
    }
    let count = steps(kind, id);
    step_text(kind, id, (value * (count - 1) as f32).round() as i32)
}

pub(super) fn twin_index(index: usize) -> usize {
    if index < 21 {
        return index;
    }
    let part = (index - 21) / 472;
    let local = (index - 21) % 472;
    let offset = if local < 144 {
        local
    } else {
        144 + (local - 144) / 164 * 173 + (local - 144) % 164
    };
    21 + part * 490 + offset
}

pub(super) fn twin_value(bytes: &[u8], index: usize) -> Option<f32> {
    let bytes = bytes.strip_prefix(b"TWN1")?;
    let (count, params) = bytes.split_first_chunk::<4>()?;
    let count = u32::from_le_bytes(*count) as usize;
    if count > 1001 {
        return None;
    }
    let input_index = if count == 965 {
        (0..count).find(|&old| twin_index(old) == index)?
    } else {
        index
    };
    if input_index >= count {
        return None;
    }
    let value = f32::from_le_bytes(
        params
            .get(input_index * 4..(input_index + 1) * 4)?
            .try_into()
            .ok()?,
    );
    value.is_finite().then(|| value.clamp(0.0, 1.0))
}
