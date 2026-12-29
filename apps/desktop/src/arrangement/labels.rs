// SPDX-License-Identifier: AGPL-3.0-only
// Clip labels follow Nota ClipRuns and ArrangementView.LaneControl at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, Debug)]
pub(crate) enum ClipNames {
    Every,
    #[default]
    RunStart,
    Named,
}

impl ClipNames {
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Every => Self::RunStart,
            Self::RunStart => Self::Named,
            Self::Named => Self::Every,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Every => "Clip names: Every clip",
            Self::RunStart => "Clip names: First in each run",
            Self::Named => "Clip names: Named clips only",
        }
    }
}

#[derive(Default)]
pub(super) struct Labels {
    stamp: Option<Stamp>,
    heads: Vec<Vec<bool>>,
}

impl Labels {
    pub(super) fn refresh(&mut self, stamp: Stamp, song: &Song) {
        if self.stamp == Some(stamp) {
            return;
        }
        self.stamp = Some(stamp);
        self.heads = song
            .tracks
            .iter()
            .map(|track| {
                let mut order: Vec<_> = track.clips.iter().enumerate().collect();
                order.sort_by(|a, b| a.1.start.total_cmp(&b.1.start));
                let mut end = f64::NEG_INFINITY;
                let mut heads = vec![false; order.len()];
                for (index, clip) in order {
                    heads[index] = clip.start > end + 1e-6;
                    end = end.max(clip.end);
                }
                heads
            })
            .collect();
    }

    pub(super) fn visible(
        &self,
        mode: ClipNames,
        track: &Track,
        index: usize,
        clip: &Value,
    ) -> bool {
        mode == ClipNames::Every
            || clip["name"].as_str().is_some_and(|name| !name.is_empty())
            || mode == ClipNames::RunStart
                && self
                    .heads
                    .get(track.number - 1)
                    .and_then(|row| row.get(index))
                    .copied()
                    .unwrap_or(true)
    }
}

#[test]
fn f1946_names_keep_authored_labels_across_unsorted_touching_and_overlapping_clips() {
    use serde_json::json;
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "midiClips":[
                {"startBeat":4, "lengthBeats":2},
                {"startBeat":0,"lengthBeats":4},
                {"startBeat":1,"lengthBeats":1, "name":"Explicit"},
                {"startBeat":8,"lengthBeats":1}
            ]}]
        }))
        .unwrap();
    let workspace = crate::Workspace::new(document, &egui::Context::default(), false);
    let mut labels = Labels::default();
    labels.refresh(workspace.session.stamp(), &workspace.song);
    let track = &workspace.song.tracks[0];
    let visible = |mode| {
        track
            .clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                labels
                    .visible(
                        mode,
                        track,
                        index,
                        clip_document(&workspace.session, track, index),
                    )
                    .then_some(clip.start as i32)
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(visible(ClipNames::Named), [1].into());
    assert_eq!(visible(ClipNames::RunStart), [0, 1, 8].into());
    assert_eq!(visible(ClipNames::Every), [0, 1, 4, 8].into());
}
