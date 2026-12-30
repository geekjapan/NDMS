// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's VersionDiff.cs and ProjectHistory.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value};

use super::{
    HistoryIndex, MANIFEST, MAX_COMPRESSED, MAX_OBJECT, Version, decode_object, io,
    manifest_binaries, object_path, parse_manifest, project_format, valid_hash,
};

const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
const MAX_MANIFEST_READS: usize = 512;

const EDIT: &[&str] = &["midiClips", "audioClips", "sessionSlots", "automation"];
const SOUND: &[&str] = &[
    "instrument",
    "midiEffects",
    "devices",
    "modulators",
    "cvLinks",
    "frozenState",
];
const MIX: &[&str] = &["volume", "pan", "mute", "solo", "sends"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionSidecar {
    Sections,
    MidiMap,
    ControllerOverrides,
    ModularLayout,
    Freeze,
}

/// What a version changed against its parent, by track name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VersionChanges {
    pub first: bool,
    pub track_count: usize,
    pub tracks_added: Vec<String>,
    pub tracks_removed: Vec<String>,
    /// The name before and after.
    pub tracks_renamed: Vec<(String, String)>,
    pub tempo_from: Option<f64>,
    pub tempo_to: Option<f64>,
    pub meter_from: Option<(u32, u32)>,
    pub meter_to: Option<(u32, u32)>,
    pub edited: Vec<String>,
    pub sound: Vec<String>,
    pub mix: Vec<String>,
    pub new_audio: usize,
    pub other: Vec<VersionSidecar>,
}

impl Version {
    pub fn changed_sidecars(&self, parent: &Self) -> impl Iterator<Item = VersionSidecar> {
        [
            ("sections.json", VersionSidecar::Sections),
            ("midimap.json", VersionSidecar::MidiMap),
            (
                "controlleroverrides.json",
                VersionSidecar::ControllerOverrides,
            ),
            ("modular-layout.json", VersionSidecar::ModularLayout),
            ("freeze-links.json", VersionSidecar::Freeze),
        ]
        .into_iter()
        .filter_map(|(key, kind)| (parent.files.get(key) != self.files.get(key)).then_some(kind))
    }
}

impl HistoryIndex {
    /// Compare hash-verified manifests pinned by this history snapshot, in the requested order.
    /// Unreadable, unsupported or over-budget versions have no summary.
    pub fn summarize_versions<'a>(
        &'a self,
        bundle: &Path,
        ids: impl IntoIterator<Item = &'a str>,
        max_format: u32,
    ) -> HashMap<&'a str, VersionChanges> {
        let Ok(root) = io::real_dir(bundle) else {
            return HashMap::new();
        };
        let versions: HashMap<_, _> = self.versions.iter().map(|v| (v.id.as_str(), v)).collect();
        let mut reader = ManifestReader {
            root: &root,
            reads: MAX_MANIFEST_READS,
            compressed: MAX_COMPRESSED,
            expanded: 2 * MAX_OBJECT,
        };
        ids.into_iter()
            .filter_map(|id| {
                let version = versions.get(id)?;
                let after = reader.read(version, max_format)?;
                let changes = if let Some(parent) = &version.parent {
                    let parent = versions.get(parent.as_str())?;
                    if parent.id == version.id {
                        return None;
                    }
                    let before = if parent.files.get(MANIFEST) == version.files.get(MANIFEST) {
                        if parent.project_format != version.project_format
                            || parent.binaries.len() != version.binaries.len()
                            || parent.binaries.iter().collect::<HashSet<_>>()
                                != version.binaries.iter().collect()
                        {
                            return None;
                        }
                        None
                    } else {
                        Some(reader.read(parent, max_format)?)
                    };
                    compare(parent, version, before.as_ref().unwrap_or(&after), &after)?
                } else {
                    VersionChanges {
                        first: true,
                        track_count: tracks(&after)?.len(),
                        ..Default::default()
                    }
                };
                Some((id, changes))
            })
            .collect()
    }
}

struct ManifestReader<'a> {
    root: &'a Path,
    reads: usize,
    compressed: u64,
    expanded: u64,
}

impl ManifestReader<'_> {
    fn read(&mut self, version: &Version, max_format: u32) -> Option<Value> {
        let hash = version.files.get(MANIFEST)?;
        if !(1..=max_format).contains(&version.project_format)
            || !valid_hash(hash)
            || self.expanded == 0
        {
            return None;
        }
        self.reads = self.reads.checked_sub(1)?;
        let relative = object_path(hash);
        let path = self.root.join(&relative);
        let file = io::required_file(self.root, &relative).ok()?;
        let compressed = file.metadata().ok()?.len();
        if compressed > MAX_MANIFEST_BYTES {
            return None;
        }
        self.compressed = self.compressed.checked_sub(compressed)?;
        let limit = self.expanded.min(MAX_MANIFEST_BYTES);
        // A failed decode may already have expanded up to its limit.
        self.expanded -= limit;
        let bytes = decode_object(file.take(compressed), &path, hash, limit).ok()?;
        self.expanded += limit - bytes.len() as u64;
        let value = parse_manifest(&bytes).ok()?;
        let binaries = manifest_binaries(&value).ok()?;
        (project_format(&value).ok()? == version.project_format
            && version.binaries.len() == binaries.len()
            && version.binaries.iter().all(|path| binaries.contains(path)))
        .then_some(value)
    }
}

struct Track<'a> {
    kind: i64,
    name: &'a str,
    fields: &'a Map<String, Value>,
}

impl Track<'_> {
    /// Nota calls a track without a name by its kind and position.
    fn title(&self, position: usize) -> String {
        if !self.name.is_empty() {
            return self.name.to_owned();
        }
        let kind = match self.kind {
            0 => "Audio",
            2 => "Return",
            3 => "Group",
            _ => "MIDI",
        };
        format!("{kind} {}", position + 1)
    }
}

fn tracks(manifest: &Value) -> Option<Vec<Track<'_>>> {
    let Some(tracks) = optional(manifest.get("tracks")) else {
        return Some(Vec::new());
    };
    tracks
        .as_array()?
        .iter()
        .map(|track| {
            let fields = track.as_object()?;
            let kind = optional(fields.get("type")).map_or(Some(0), Value::as_i64)?;
            let name = optional(fields.get("name")).map_or(Some(""), Value::as_str)?;
            Some(Track { kind, name, fields })
        })
        .collect()
}

fn optional(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn optional_object<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let value = &value[key];
    (value.is_object() || value.is_null()).then_some(value)
}

fn normal(value: &Value) -> &Value {
    if value == &Value::Bool(false) || value.as_array().is_some_and(Vec::is_empty) {
        return &Value::Null;
    }
    value
}

fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            let (float, integer) = if a.is_f64() { (a, b) } else { (b, a) };
            let integer = integer
                .as_i64()
                .map(i128::from)
                .or_else(|| integer.as_u64().map(i128::from));
            float
                .as_f64()
                .is_some_and(|float| float.fract() == 0.0 && integer == Some(float as i128))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| equal(a, b)))
        }
        _ => a == b,
    }
}

fn differs(old: &Track<'_>, new: &Track<'_>, keys: &[&str]) -> bool {
    keys.iter().any(|key| {
        let a = old.fields.get(*key).unwrap_or(&Value::Null);
        let b = new.fields.get(*key).unwrap_or(&Value::Null);
        !equal(normal(a), normal(b))
    })
}

fn meter(transport: &Value) -> Option<(u32, u32)> {
    let read = |key| {
        optional(transport.get(key)).map_or(Some(4), |value| {
            u32::try_from(value.as_u64()?).ok().filter(|n| *n > 0)
        })
    };
    Some((read("timeSigNumerator")?, read("timeSigDenominator")?))
}

fn compare(
    parent: &Version,
    version: &Version,
    before: &Value,
    after: &Value,
) -> Option<VersionChanges> {
    let old = tracks(before)?;
    let new = tracks(after)?;
    let mut changes = VersionChanges {
        track_count: new.len(),
        ..Default::default()
    };
    let mut by_key: HashMap<_, BTreeSet<_>> = HashMap::new();
    for (idx, track) in old.iter().enumerate() {
        by_key
            .entry((track.kind, track.name))
            .or_default()
            .insert(idx);
    }
    let mut used = vec![false; old.len()];
    let mut added = Vec::new();
    let mut pairs = Vec::new();
    for (idx, track) in new.iter().enumerate() {
        let nearest = by_key.get_mut(&(track.kind, track.name)).and_then(|free| {
            let i = free
                .range(..=idx)
                .next_back()
                .into_iter()
                .chain(free.range(idx..).next())
                .min_by_key(|&&i| i.abs_diff(idx))
                .copied()?;
            free.remove(&i);
            Some(i)
        });
        if let Some(i) = nearest {
            used[i] = true;
            pairs.push((i, idx));
        } else {
            added.push(idx);
        }
    }
    for i in added {
        if old
            .get(i)
            .is_some_and(|track| !used[i] && track.kind == new[i].kind)
        {
            changes
                .tracks_renamed
                .push((old[i].title(i), new[i].title(i)));
            used[i] = true;
            pairs.push((i, i));
        } else {
            changes.tracks_added.push(new[i].title(i));
        }
    }
    changes.tracks_removed = old
        .iter()
        .enumerate()
        .filter(|&(i, _)| !used[i])
        .map(|(i, track)| track.title(i))
        .collect();
    for (o, n) in pairs {
        for (names, keys) in [
            (&mut changes.edited, EDIT),
            (&mut changes.sound, SOUND),
            (&mut changes.mix, MIX),
        ] {
            if differs(&old[o], &new[n], keys) {
                names.push(new[n].title(n));
            }
        }
    }
    let mut note =
        |names: fn(&mut VersionChanges) -> &mut Vec<String>, differs: bool, name: &str| {
            if differs {
                names(&mut changes).push(name.into());
            }
        };
    let (t0, t1) = (
        optional_object(before, "transport")?,
        optional_object(after, "transport")?,
    );
    let (m0, m1) = (
        optional_object(before, "master")?,
        optional_object(after, "master")?,
    );
    note(
        |changes| &mut changes.sound,
        !equal(&m0["devices"], &m1["devices"]),
        "Master",
    );
    note(
        |changes| &mut changes.mix,
        !equal(normal(&t0["masterVolume"]), normal(&t1["masterVolume"])),
        "Master",
    );
    note(
        |changes| &mut changes.edited,
        !equal(
            &before["masterVolumeAutomation"],
            &after["masterVolumeAutomation"],
        ),
        "Master",
    );
    fn law(mixer: &Value) -> Option<&str> {
        optional(mixer.get("panLaw")).map_or(Some("balance"), Value::as_str)
    }
    note(
        |changes| &mut changes.sound,
        law(optional_object(before, "mixer")?)? != law(optional_object(after, "mixer")?)?,
        "Pan law",
    );
    let bpm = |t: &Value| {
        optional(t.get("bpm")).map_or(Some(None), |value| {
            value.as_f64().filter(|n| n.is_finite()).map(Some)
        })
    };
    if let (Some(from), Some(to)) = (bpm(t0)?, bpm(t1)?)
        && (from - to).abs() > 1e-6
    {
        changes.tempo_from = Some(from);
        changes.tempo_to = Some(to);
    }
    let from = if t0.is_null() { None } else { Some(meter(t0)?) };
    let to = if t1.is_null() { None } else { Some(meter(t1)?) };
    if from != to {
        changes.meter_from = from;
        changes.meter_to = to;
    }
    let known: HashSet<_> = parent.binaries.iter().collect();
    changes.new_audio = version
        .binaries
        .iter()
        .filter(|path| path.starts_with("samples/") && !known.contains(path))
        .count();
    fn sections(value: &Value) -> Option<&Value> {
        match &value["sections"] {
            Value::Null => Some(&Value::Null),
            Value::Array(rows) if rows.is_empty() => Some(&Value::Null),
            Value::Array(_) => value.get("sections"),
            _ => None,
        }
    }
    let sections_changed = !equal(sections(before)?, sections(after)?);
    changes.other = version.changed_sidecars(parent).collect();
    if sections_changed && !changes.other.contains(&VersionSidecar::Sections) {
        changes.other.insert(0, VersionSidecar::Sections);
    }
    Some(changes)
}
