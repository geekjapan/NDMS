// SPDX-License-Identifier: AGPL-3.0-only
// Sidecar format follows Nota MainWindow.LiveFreeze.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{ProjectDocument, ProjectError, paths::SearchRoot};

pub const FREEZE_LINKS_SIDECAR: &str = "freeze-links.json";
pub const LEGACY_FREEZE_REVISION: &str = "liveFreezeRevision";
const MAX_BYTES: u64 = 1024 * 1024;
const SOURCE: &str = "liveFreezeSource";
const BOUNCE: &str = "liveFreezeBounce";
const EDITING: &str = "liveFreezeEditing";
const SAVED_EDIT: &str = "liveFreezeSavedEdit";
const DISCARDED_EDITS: &str = "liveFreezeDiscardedEdits";
const MIX: [&str; 4] = ["mute", "solo", "muteBeforeSolo", "cue"];
const SOURCE_MIX: [&str; 6] = ["mute", "solo", "muteBeforeSolo", "cue", "armed", "monitor"];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SavedEdit {
    link: LegacyLink,
    token: u64,
    source: Map<String, Value>,
    bounce: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct LegacyLink {
    source: usize,
    frozen: usize,
    revision: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum FreezeSidecar {
    #[default]
    Absent,
    Opaque(Option<[u8; 32]>),
    Managed {
        digest: [u8; 32],
        links: Value,
    },
}

impl FreezeSidecar {
    pub(crate) fn open(bundle: &SearchRoot, root: &mut Map<String, Value>) -> Self {
        let path = bundle.path().join(FREEZE_LINKS_SIDECAR);
        let bytes = match read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::Absent,
            Err(_) => return Self::Opaque(None),
        };
        let digest = Sha256::digest(&bytes).into();
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let Ok(mut links) = serde_json::from_slice::<Vec<LegacyLink>>(bytes) else {
            return Self::Opaque(Some(digest));
        };
        links.sort_unstable_by_key(|link| link.source);
        let Some(tracks) = root.get_mut("tracks").and_then(Value::as_array_mut) else {
            return Self::Opaque(Some(digest));
        };
        if !import(bundle, tracks, &links) {
            return Self::Opaque(Some(digest));
        }
        let discarded = restore_saved_edits(tracks, &links);
        if !discarded.is_empty() {
            // Keep conflicting data even if its source track is later flattened.
            let key = std::iter::once(DISCARDED_EDITS.to_owned())
                .chain((2..).map(|suffix| format!("{DISCARDED_EDITS}{suffix}")))
                .find(|key| !root.contains_key(key))
                .expect("available discarded edit archive key");
            root.insert(key, Value::Array(discarded));
        }
        Self::Managed {
            digest,
            links: json!(links),
        }
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let file = crate::paths::open_sidecar(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (metadata.dev(), metadata.ino()) != (opened.dev(), opened.ino()) {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

fn import(bundle: &SearchRoot, tracks: &mut [Value], links: &[LegacyLink]) -> bool {
    let Some(existing) = legacy_rows(tracks) else {
        return false;
    };
    if !existing.is_empty() {
        return existing == links;
    }
    let mut names = HashMap::new();
    for track in tracks.iter() {
        if let Some(name) = track["name"].as_str() {
            *names.entry(name).or_insert(0) += 1;
        }
    }
    let mut endpoints = HashSet::new();
    for &link in links {
        if !endpoints.insert(link.source) || !endpoints.insert(link.frozen) {
            return false;
        }
        let (Some(source), Some(bounce)) = (tracks.get(link.source), tracks.get(link.frozen))
        else {
            return false;
        };
        if link.revision < 0
            || !legacy_source(source)
            || !legacy_bounce(bounce)
            || !bounce_sample_exists(bundle, bounce)
        {
            return false;
        }
        // The sidecar identifies positions only. Corroborate the pair without assuming adjacency.
        let source_name = source["name"].as_str().filter(|name| !name.is_empty());
        let bounce_name = bounce["name"].as_str().filter(|name| !name.is_empty());
        let bounce_stem = bounce_name.and_then(|name| name.strip_suffix(" (frozen)"));
        let unique_name_pair = source_name
            .zip(bounce_name)
            .is_some_and(|(source, bounce)| {
                bounce_stem == Some(source)
                    && names.get(source) == Some(&1)
                    && names.get(bounce) == Some(&1)
            });
        if !unique_name_pair {
            return false;
        }
    }
    let used: HashSet<_> = tracks
        .iter()
        .flat_map(|row| [row[SOURCE].as_u64(), row[BOUNCE].as_u64()])
        .flatten()
        .collect();
    for (link, token) in links
        .iter()
        .zip((0..).filter(|token| !used.contains(token)))
    {
        tracks[link.source][SOURCE] = json!(token);
        tracks[link.source][LEGACY_FREEZE_REVISION] = json!(link.revision);
        tracks[link.frozen][BOUNCE] = json!(token);
    }
    true
}

fn no_existing_freeze(track: &Value) -> bool {
    [
        SOURCE,
        BOUNCE,
        EDITING,
        LEGACY_FREEZE_REVISION,
        SAVED_EDIT,
        "frozenState",
    ]
    .into_iter()
    .all(|key| track[key].is_null())
}

fn legacy_source(track: &Value) -> bool {
    no_existing_freeze(track)
        && matches!(track["type"].as_u64(), Some(0 | 1))
        && track["instrument"]["kind"] != 19
        && track["instrument"]["builtinKind"] != 19
        && track["mute"] == true
        && ["solo", "cue", "armed", "monitor"]
            .into_iter()
            .all(|key| track[key] != true)
}

fn legacy_bounce(track: &Value) -> bool {
    no_existing_freeze(track)
        && track["type"].as_u64() == Some(0)
        && track["audioClips"]
            .as_array()
            .is_some_and(|clips| !clips.is_empty())
}

fn bounce_sample_exists(bundle: &SearchRoot, bounce: &Value) -> bool {
    let Some(clips) = bounce["audioClips"].as_array() else {
        return false;
    };
    let Some(sample) = clips.first().and_then(|clip| clip["sample"].as_str()) else {
        return false;
    };
    let mut ranges = Vec::new();
    let mut audible = false;
    for clip in clips {
        if clip["sample"].as_str() != Some(sample)
            || !clip["startBeat"].as_f64().is_some_and(|start| start >= 0.0)
        {
            return false;
        }
        audible |= clip["active"] == true;
        if clips.len() > 1 {
            let offset = clip["sourceOffsetFrames"].as_f64().unwrap_or_default();
            let length = clip["lengthFrames"].as_i64().unwrap_or_default();
            if offset < 0.0 || length <= 0 {
                return false;
            }
            ranges.push((offset, offset + length as f64));
        }
    }
    ranges.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
    if !audible || ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return false;
    }
    crate::paths::reference_path(sample).is_ok_and(|sample| {
        sample.starts_with("samples")
            && sample.extension().is_some_and(|suffix| suffix == "wav")
            && bundle.resolve(&sample).is_ok()
    })
}

fn mix(row: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|key| row.get(key).map(|value| ((*key).to_owned(), value.clone())))
        .collect()
}

fn valid_mix(mix: &Map<String, Value>, fields: &[&str]) -> bool {
    mix.iter().all(|(key, value)| {
        fields.contains(&key.as_str()) && (value.is_boolean() || value.is_null())
    })
}

fn set_mix(row: &mut Value, fields: &[&str], saved: Map<String, Value>) {
    let row = row.as_object_mut().expect("live freeze track is an object");
    for key in fields {
        row.remove(*key);
    }
    row.extend(saved);
}

fn sleep_mix() -> Map<String, Value> {
    Map::from_iter([
        ("mute".into(), Value::Bool(true)),
        ("solo".into(), Value::Bool(false)),
        ("cue".into(), Value::Bool(false)),
        ("armed".into(), Value::Bool(false)),
        ("monitor".into(), Value::Bool(false)),
    ])
}

fn bounce_mix(source: &Map<String, Value>) -> Map<String, Value> {
    source
        .iter()
        .filter(|(key, _)| MIX.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn restore_saved_edits(tracks: &mut [Value], links: &[LegacyLink]) -> Vec<Value> {
    let mut discarded = Vec::new();
    for &link in links {
        let source = &tracks[link.source];
        let Some(snapshot) = source
            .get(SAVED_EDIT)
            .and_then(|payload| SavedEdit::deserialize(payload).ok())
        else {
            continue;
        };
        if !valid_mix(&snapshot.source, &SOURCE_MIX) || !valid_mix(&snapshot.bounce, &MIX) {
            continue;
        }
        let can_restore = snapshot.link == link
            && source[SOURCE].as_u64() == Some(snapshot.token)
            && source.get(EDITING).is_none()
            && mix(source, &SOURCE_MIX) == sleep_mix()
            && mix(&tracks[link.frozen], &MIX) == bounce_mix(&snapshot.source);
        let payload = tracks[link.source]
            .as_object_mut()
            .expect("validated source")
            .remove(SAVED_EDIT)
            .expect("recognized saved edit");
        if !can_restore {
            discarded.push(payload);
            continue;
        }
        set_mix(&mut tracks[link.source], &SOURCE_MIX, snapshot.source);
        set_mix(&mut tracks[link.frozen], &MIX, snapshot.bounce);
        tracks[link.source][EDITING] = Value::Bool(true);
    }
    discarded
}

fn legacy_rows(tracks: &[Value]) -> Option<Vec<LegacyLink>> {
    if tracks
        .iter()
        .all(|row| row[LEGACY_FREEZE_REVISION].is_null())
    {
        return Some(Vec::new());
    }
    let roles = |field: &str| {
        let mut positions = HashMap::new();
        for (index, row) in tracks.iter().enumerate() {
            if let Some(token) = row[field].as_u64() {
                positions
                    .entry(token)
                    .and_modify(|position| *position = None)
                    .or_insert(Some(index));
            }
        }
        positions
    };
    let sources = roles(SOURCE);
    let bounces = roles(BOUNCE);
    let mut links = Vec::new();
    for (source, row) in tracks.iter().enumerate() {
        if row[LEGACY_FREEZE_REVISION].is_null() {
            continue;
        }
        let revision = i32::try_from(row[LEGACY_FREEZE_REVISION].as_i64()?).ok()?;
        let token = row[SOURCE].as_u64()?;
        let frozen = bounces.get(&token).copied().flatten()?;
        if revision < 0
            || sources.get(&token) != Some(&Some(source))
            || frozen == source
            || !matches!(row["type"].as_u64(), Some(0 | 1))
            || tracks[frozen]["type"].as_u64() != Some(0)
            || !row[BOUNCE].is_null()
            || !tracks[frozen][SOURCE].is_null()
        {
            return None;
        }
        links.push(LegacyLink {
            source,
            frozen,
            revision,
        });
    }
    Some(links)
}

impl ProjectDocument {
    /// Returns whether the sidecar's positions are managed and an optional replacement.
    /// An empty replacement removes the positional sidecar.
    pub fn freeze_links_save_plan(
        &self,
        source: Option<&Self>,
    ) -> Result<(bool, Option<Value>), ProjectError> {
        if let Some(source) = source
            && (self.freeze_links != source.freeze_links
                || (matches!(self.freeze_links, FreezeSidecar::Managed { .. })
                    && self.source_digest != source.source_digest))
        {
            return Err(ProjectError::InvalidManifest(
                "source freeze-links.json or its track layout changed".into(),
            ));
        }
        if matches!(self.freeze_links, FreezeSidecar::Opaque(_)) {
            return Ok((false, None));
        }
        let rows = self.manifest()["tracks"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let links = legacy_rows(rows).ok_or_else(|| {
            ProjectError::InvalidManifest("legacy live freeze identity changed".into())
        })?;
        let links = json!(links);
        let current = match &self.freeze_links {
            FreezeSidecar::Managed { links, .. } => Some(links),
            _ => None,
        };
        let update = match current {
            Some(current) => &links != current,
            None => links.as_array().is_some_and(|links| !links.is_empty()),
        };
        Ok((true, update.then_some(links)))
    }

    /// Project the compatible frozen mix while retaining the exact NDMS editing mix.
    pub fn project_legacy_freeze_edit_mix(&self, manifest: &mut Value) -> Result<(), ProjectError> {
        if matches!(self.freeze_links, FreezeSidecar::Opaque(_)) {
            return Ok(());
        }
        let Some(tracks) = manifest["tracks"].as_array_mut() else {
            return Ok(());
        };
        let invalid = || {
            ProjectError::InvalidManifest("cannot preserve legacy live freeze editing mix".into())
        };
        for link in legacy_rows(tracks).ok_or_else(invalid)? {
            let source = &tracks[link.source];
            if source[EDITING] != true {
                continue;
            }
            let snapshot = SavedEdit {
                link,
                token: source[SOURCE].as_u64().ok_or_else(invalid)?,
                source: mix(source, &SOURCE_MIX),
                bounce: mix(&tracks[link.frozen], &MIX),
            };
            if source.get(SAVED_EDIT).is_some()
                || !valid_mix(&snapshot.source, &SOURCE_MIX)
                || !valid_mix(&snapshot.bounce, &MIX)
            {
                return Err(invalid());
            }
            set_mix(&mut tracks[link.frozen], &MIX, bounce_mix(&snapshot.source));
            set_mix(&mut tracks[link.source], &SOURCE_MIX, sleep_mix());
            let source = tracks[link.source]
                .as_object_mut()
                .expect("validated source");
            source.remove(EDITING);
            source.insert(SAVED_EDIT.into(), json!(snapshot));
        }
        Ok(())
    }

    /// Check the staged result before the destination bundle can be published.
    pub fn freeze_links_match_saved(&self, saved: &Self, update: Option<&Value>) -> bool {
        let sidecar_matches = match update {
            None => self.freeze_links == saved.freeze_links,
            Some(links) if links.as_array().is_some_and(Vec::is_empty) => {
                saved.freeze_links == FreezeSidecar::Absent
            }
            Some(expected) => {
                matches!(&saved.freeze_links, FreezeSidecar::Managed { links, .. } if links == expected)
            }
        };
        if !sidecar_matches || matches!(self.freeze_links, FreezeSidecar::Opaque(_)) {
            return sidecar_matches;
        }
        let before = self.manifest()["tracks"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        let after = saved.manifest()["tracks"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        legacy_rows(before).is_some_and(|links| {
            links.into_iter().all(|link| {
                before[link.source][EDITING] == after[link.source][EDITING]
                    && mix(&before[link.source], &SOURCE_MIX)
                        == mix(&after[link.source], &SOURCE_MIX)
                    && mix(&before[link.frozen], &MIX) == mix(&after[link.frozen], &MIX)
            })
        })
    }
}
