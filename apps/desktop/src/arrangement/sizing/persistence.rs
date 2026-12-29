// SPDX-License-Identifier: AGPL-3.0-only
// Legacy track-view fields follow Nota ArrangementView.Sizing.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::*;

const SIDECAR: &str = "ndms-arrangement-layout.json";
const LEGACY: &str = "track-view.json";
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedLayout {
    version: u32,
    header_width: f32,
    track_heights: Vec<SavedHeight>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    master_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tempo_lane_range: Option<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    automation_shown: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    collapsed_groups: Option<Vec<usize>>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct SavedHeight {
    index: usize,
    title: String,
    kind: String,
    height: f32,
}

impl Arrangement {
    pub(crate) fn load_layout(&mut self, root: &Path, song: &Song) {
        self.sizing = Sizing::default();
        self.sizing.follow(song);
        self.folded_groups.clear();
        self.tempo_lane.range = None;
        self.restore_lanes(song, None);
        match read(root, SIDECAR) {
            Ok(Some(bytes)) => {
                if let Ok(layout) = parse(&bytes) {
                    self.sizing.header = layout.header_width.round().clamp(MIN_HEADER, MAX_HEADER);
                    if let Some(height) = layout.master_height {
                        self.sizing.master = height.clamp(MIN_ROW, MAX_ROW);
                    }
                    let legacy = std::cell::LazyCell::new(|| legacy_layout(root));
                    self.tempo_lane.range = layout
                        .tempo_lane_range
                        .filter(valid_tempo_range)
                        .or_else(|| legacy.as_ref().and_then(legacy_tempo_range));
                    for row in layout.track_heights {
                        if let Some(track) = song.tracks.get(row.index)
                            && row.kind == track.kind
                            && row.title == track.title
                        {
                            self.sizing
                                .heights
                                .insert(track.id, row.height.clamp(MIN_ROW, MAX_ROW));
                        }
                    }
                    let shown = layout
                        .automation_shown
                        .or_else(|| legacy.as_ref().and_then(legacy_shown));
                    self.restore_lanes(song, shown.as_deref());
                    if let Some(groups) = layout.collapsed_groups {
                        self.restore_groups(song, groups);
                    } else if let Some(legacy) = legacy.as_ref() {
                        self.restore_groups(song, legacy_groups(legacy));
                    }
                    self.sizing.managed = true;
                }
            }
            Ok(None) => {
                if let Some(legacy) = legacy_layout(root) {
                    self.restore_groups(song, legacy_groups(&legacy));
                    self.sizing.managed = !self.folded_groups.is_empty();
                    self.tempo_lane.range = legacy_tempo_range(&legacy);
                    self.restore_lanes(song, legacy_shown(&legacy).as_deref());
                    if let Some(width) = legacy["headerWidth"].as_f64() {
                        self.sizing.header =
                            width.round().clamp(MIN_HEADER.into(), MAX_HEADER.into()) as f32;
                    }
                    if let Some(height) = legacy["masterHeight"].as_f64() {
                        self.sizing.master = height.clamp(MIN_ROW.into(), MAX_ROW.into()) as f32;
                    }
                    for row in crate::song::array(&legacy["trackHeights"]) {
                        if let (Some(index), Some(height)) =
                            (row["index"].as_u64(), row["height"].as_f64())
                            && let Ok(index) = usize::try_from(index)
                            && let Some(track) = song.tracks.get(index)
                        {
                            self.sizing.heights.insert(
                                track.id,
                                height.clamp(MIN_ROW.into(), MAX_ROW.into()) as f32,
                            );
                        }
                    }
                }
            }
            Err(_) => {}
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn layout_changed(&self) -> bool {
        self.sizing.changed
    }

    fn restore_groups(&mut self, song: &Song, indices: impl IntoIterator<Item = usize>) {
        self.folded_groups
            .extend(indices.into_iter().filter_map(|index| {
                let track = song.tracks.get(index)?;
                (track.kind == "Group").then_some(track.id)
            }));
    }

    pub(crate) fn save_layout(&mut self, root: &Path, song: &Song) -> io::Result<()> {
        if !self.sizing.changed && !self.sizing.managed {
            return Ok(());
        }
        let layout = SavedLayout {
            version: 1,
            header_width: self.sizing.header,
            master_height: (self.sizing.master != FOOTER_ROW).then_some(self.sizing.master),
            tempo_lane_range: self.tempo_lane.range,
            automation_shown: self.saved_lanes(song),
            collapsed_groups: Some(
                song.tracks
                    .iter()
                    .enumerate()
                    .filter_map(|(index, track)| {
                        (track.kind == "Group" && self.folded_groups.contains(&track.id))
                            .then_some(index)
                    })
                    .collect(),
            ),
            track_heights: song
                .tracks
                .iter()
                .enumerate()
                .filter_map(|(index, track)| {
                    Some(SavedHeight {
                        index,
                        title: track.title.clone(),
                        kind: track.kind.into(),
                        height: *self.sizing.heights.get(&track.id)?,
                    })
                })
                .collect(),
        };
        let previous = read(root, SIDECAR)?;
        if let Some(bytes) = &previous
            && parse(bytes)? == layout
        {
            self.sizing.changed = false;
            self.sizing.managed = true;
            return Ok(());
        }
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        serde_json::to_writer(&mut temporary, &layout)?;
        temporary.write_all(b"\n")?;
        if temporary.as_file().metadata()?.len() > MAX_BYTES {
            return Err(invalid_layout());
        }
        ndms_storage::sync_staged_entry(temporary.as_file())?;
        if previous != read(root, SIDECAR)? {
            return Err(io::Error::other("Arrangement layout changed on disk."));
        }
        if previous.is_some() {
            temporary.persist(root.join(SIDECAR))?;
        } else {
            temporary.persist_noclobber(root.join(SIDECAR))?;
        }
        self.sizing.changed = false;
        self.sizing.managed = true;
        Ok(())
    }
}

fn valid_tempo_range([low, high]: &[f64; 2]) -> bool {
    *low >= 20. && *high <= 300. && *high - *low >= 1.
}

fn legacy_tempo_range(layout: &Value) -> Option<[f64; 2]> {
    Some([
        layout["tempoLaneMin"].as_f64()?,
        layout["tempoLaneMax"].as_f64()?,
    ])
    .filter(valid_tempo_range)
}

fn legacy_layout(root: &Path) -> Option<Value> {
    let bytes = read(root, LEGACY).ok()??;
    let legacy: Value = serde_json::from_slice(&bytes).ok()?;
    (legacy.is_object()
        && legacy
            .get("version")
            .is_none_or(|value| value.as_u64() == Some(1)))
    .then_some(legacy)
}

fn legacy_groups(legacy: &Value) -> impl Iterator<Item = usize> + '_ {
    crate::song::array(&legacy["collapsedGroups"])
        .iter()
        .filter_map(|value| usize::try_from(value.as_u64()?).ok())
}

fn legacy_shown(legacy: &Value) -> Option<Vec<i64>> {
    legacy["automationShown"]
        .as_array()?
        .iter()
        .map(Value::as_i64)
        .collect()
}

fn read(root: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    if root.as_os_str().is_empty() {
        return Ok(None);
    }
    if root.canonicalize()? != root {
        return Err(invalid_layout());
    }
    let path = root.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() => {}
        Ok(_) => return Err(invalid_layout()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            &path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = File::open(&path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid_layout());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid_layout());
    }
    Ok(Some(bytes))
}

fn parse(bytes: &[u8]) -> io::Result<SavedLayout> {
    let layout: SavedLayout = serde_json::from_slice(bytes)?;
    if layout.version != 1 {
        return Err(invalid_layout());
    }
    Ok(layout)
}

fn invalid_layout() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Arrangement layout sidecar.",
    )
}
