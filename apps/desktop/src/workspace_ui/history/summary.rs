// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's VersionSummary.cs and HistoryView.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! Words for what a version changed, the most telling first.

use std::borrow::Cow;

use chrono::{DateTime, Datelike, Local};
use ndms_history::{VersionChanges, VersionSidecar};

use crate::settings::Translation;

/// The changes as short phrases. Empty when nothing that a user would name changed.
pub(super) fn parts(changes: &VersionChanges, language: &Translation) -> Vec<String> {
    let japanese = language.uses_japanese();
    let label = |label: &'static str| language.text(label);
    let list = |label: &'static str, names: &[String]| {
        (!names.is_empty()).then(|| format!("{} {}", language.text(label), joined(names)))
    };
    if changes.first {
        return vec![match changes.track_count {
            0 => label("First save").into(),
            count if japanese => format!("{} · {count} トラック", label("First save")),
            1 => format!("{} · 1 track", label("First save")),
            count => format!("{} · {count} tracks", label("First save")),
        }];
    }
    let mut parts: Vec<String> = [
        list("Added", &changes.tracks_added),
        list("Removed", &changes.tracks_removed),
    ]
    .into_iter()
    .flatten()
    .collect();
    let renamed = changes.tracks_renamed.iter().take(2);
    parts.extend(renamed.map(|(from, to)| format!("{from} → {to}")));
    if let (Some(from), Some(to)) = (changes.tempo_from, changes.tempo_to) {
        parts.push(format!("{} {from:.2} → {to:.2}", label("Tempo")));
    }
    if let (Some(from), Some(to)) = (changes.meter_from, changes.meter_to) {
        parts.push(format!("{}/{} → {}/{}", from.0, from.1, to.0, to.1));
    }
    match changes.new_audio {
        0 => {}
        1 => parts.push(label("New audio").into()),
        count => parts.push(format!("{} ({count})", label("New audio"))),
    }
    parts.extend(list("Edited", &changes.edited));
    parts.extend(list("Devices on", &changes.sound));
    match changes.mix.len() {
        0 => {}
        1 | 2 => parts.extend(list("Mix of", &changes.mix)),
        count if japanese => parts.push(format!("{count} トラックのミックス")),
        count => parts.push(format!("Mix of {count} tracks")),
    }
    parts.extend(changes.other.iter().map(|kind| match kind {
        VersionSidecar::Sections => label("Sections").into(),
        VersionSidecar::MidiMap if japanese => "MIDI マップ".into(),
        VersionSidecar::MidiMap => label("MIDI map").into(),
        VersionSidecar::ControllerOverrides if japanese => "コントローラーの割当".into(),
        VersionSidecar::ControllerOverrides => label("Controller assignments").into(),
        VersionSidecar::ModularLayout => label("Modular layout").into(),
        VersionSidecar::Freeze => label("Freeze").into(),
    }));
    parts
}

// "Bass", "Bass, Pad", "Bass, Pad +3".
fn joined(names: &[String]) -> Cow<'_, str> {
    match names {
        [name] => name.into(),
        [first, second] => format!("{first}, {second}").into(),
        [first, second, rest @ ..] => format!("{first}, {second} +{}", rest.len()).into(),
        [] => "".into(),
    }
}

fn local(time: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|time| time.with_timezone(&Local))
}

/// "14:32" today, "1 Oct" this year, "1 Oct 2025" before.
pub(super) fn short_time(saved: &str, now: DateTime<Local>) -> String {
    let Some(time) = local(saved) else {
        return saved.to_owned();
    };
    let format = if time.date_naive() == now.date_naive() {
        "%H:%M"
    } else if time.year() == now.year() {
        "%-d %b"
    } else {
        "%-d %b %Y"
    };
    time.format(format).to_string()
}

/// "1 Oct, 14:32" this year, "1 Oct 2025, 14:32" before.
pub(super) fn long_time(saved: &str, now: DateTime<Local>) -> String {
    let Some(time) = local(saved) else {
        return saved.to_owned();
    };
    let format = if time.year() == now.year() {
        "%-d %b, %H:%M"
    } else {
        "%-d %b %Y, %H:%M"
    };
    time.format(format).to_string()
}
