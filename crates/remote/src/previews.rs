// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Clip preview frames follow RemoteHub.Clips.cs at Nota ea4778c2.

use std::{collections::BTreeMap, sync::Arc};

use ndms_session::{Stamp, TrackId};
use serde_json::{Value, json};

#[derive(PartialEq)]
pub enum ClipContent {
    Notes(Vec<(u8, u8, u8)>),
    Peaks(Vec<u8>),
}

#[derive(Clone, PartialEq)]
pub struct ClipPreview {
    name: String,
    color: [u8; 3],
    length: f64,
    recording: bool,
    content: Arc<ClipContent>,
}

impl ClipPreview {
    pub fn new(
        name: &str,
        color: [u8; 3],
        length: f64,
        recording: bool,
        mut content: ClipContent,
    ) -> Self {
        match &mut content {
            ClipContent::Notes(notes) => notes.truncate(128),
            ClipContent::Peaks(peaks) => peaks.truncate(48),
        }
        Self {
            name: name.chars().take(80).collect(),
            color,
            length: if length.is_finite() {
                length.max(0.0)
            } else {
                0.0
            },
            recording,
            content: Arc::new(content),
        }
    }

    fn wire(&self, id: TrackId, index: usize) -> Value {
        let [r, g, b] = self.color;
        let mut value = json!({"id":id,"i":index,"nm":self.name,"col":format!("#{r:02X}{g:02X}{b:02X}"),"len":self.length});
        match self.content.as_ref() {
            ClipContent::Notes(notes) => {
                value["k"] = json!("n");
                value["n"] = json!(notes);
            }
            ClipContent::Peaks(peaks) => {
                value["k"] = json!("p");
                value["p"] = json!(peaks);
            }
        }
        if self.recording {
            value["rec"] = json!(true);
        }
        value
    }
}

pub(crate) type Grid = Arc<BTreeMap<(TrackId, usize), ClipPreview>>;

#[derive(Clone)]
pub(crate) struct Previews {
    pub(crate) stamp: Stamp,
    pub(crate) grid: Grid,
}

impl PartialEq for Previews {
    fn eq(&self, other: &Self) -> bool {
        self.stamp.generation == other.stamp.generation && Arc::ptr_eq(&self.grid, &other.grid)
    }
}

pub(crate) fn changes<'a>(
    next: &'a Previews,
    previous: Option<&'a Previews>,
) -> impl Iterator<Item = Value> + 'a {
    let previous = previous.filter(|was| was.stamp.generation == next.stamp.generation);
    let reset = previous.is_none();
    let mut changed = Vec::new();
    for (&key, preview) in next.grid.iter() {
        if previous.and_then(|was| was.grid.get(&key)) != Some(preview) {
            changed.push((key, Some(preview)));
        }
    }
    if let Some(previous) = previous {
        for &key in previous.grid.keys() {
            if !next.grid.contains_key(&key) {
                changed.push((key, None));
            }
        }
    }

    // Escaped names and 128 note triples per slot still fit the 64 KiB frame limit.
    const BATCH: usize = 32;
    let batches = changed.len().div_ceil(BATCH).max(usize::from(reset));
    (0..batches).map(move |batch| {
        let start = batch * BATCH;
        let slots: Vec<_> = changed[start..(start + BATCH).min(changed.len())]
            .iter()
            .map(|&((id, index), preview)| {
                preview.map_or_else(
                    || json!({"id":id,"i":index,"k":"x"}),
                    |clip| clip.wire(id, index),
                )
            })
            .collect();
        json!({"t":"clips","all":reset && batch == 0,"s":slots})
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(
        generation: u64,
        clips: impl IntoIterator<Item = ((TrackId, usize), ClipPreview)>,
    ) -> Previews {
        Previews {
            stamp: Stamp {
                generation,
                revision: 0,
            },
            grid: Arc::new(clips.into_iter().collect()),
        }
    }

    fn preview(name: &str) -> ClipPreview {
        ClipPreview::new(
            name,
            [0x88, 0xAB, 0xE1],
            2.0,
            false,
            ClipContent::Notes(vec![(0, 32, 60)]),
        )
    }

    #[test]
    fn previews_are_full_at_join_and_then_send_changed_and_deleted_slots() {
        let id = serde_json::from_value(json!(7)).unwrap();
        let old = project(
            2,
            [((id, 0), preview("first")), ((id, 1), preview("deleted"))],
        );
        let full = changes(&old, None).collect::<Vec<_>>();
        assert_eq!(
            full[0],
            json!({"t":"clips","all":true,"s":[
                {"id":7,"i":0,"nm":"first","col":"#88ABE1","len":2.0,"k":"n","n":[[0,32,60]]},
                {"id":7,"i":1,"nm":"deleted","col":"#88ABE1","len":2.0,"k":"n","n":[[0,32,60]]}
            ]})
        );
        let next = project(2, [((id, 0), preview("renamed"))]);
        let delta = changes(&next, Some(&old)).collect::<Vec<_>>();
        assert_eq!(delta[0]["all"], false);
        assert_eq!(delta[0]["s"][0]["nm"], "renamed");
        assert_eq!(delta[0]["s"][1], json!({"id":7,"i":1,"k":"x"}));
        assert_eq!(changes(&next, Some(&next)).count(), 0);
        let reopened = project(3, []);
        assert_eq!(
            changes(&reopened, Some(&next)).next().unwrap(),
            json!({"t":"clips","all":true,"s":[]})
        );
    }

    #[test]
    fn densely_filled_previews_stay_below_the_frame_limit() {
        let id = serde_json::from_value(json!(7)).unwrap();
        let worst_name = "\u{1}".repeat(100);
        let cache = project(
            2,
            (0..128).map(|scene| {
                let clip = ClipPreview::new(
                    &worst_name,
                    [255, 255, 255],
                    89_999.99,
                    false,
                    ClipContent::Notes(vec![(63, 1, 127); 130]),
                );
                ((id, scene), clip)
            }),
        );
        let packets = changes(&cache, None).collect::<Vec<_>>();
        assert_eq!(packets.len(), 4);
        assert_eq!(packets[0]["all"], true);
        assert!(packets.iter().skip(1).all(|batch| batch["all"] == false));
        assert!(
            packets
                .iter()
                .all(|batch| batch.to_string().len() <= 64 * 1024)
        );
        assert_eq!(packets[3]["s"][31]["i"], 127);
        assert_eq!(
            packets[3]["s"][31]["nm"].as_str().unwrap().chars().count(),
            80
        );
        assert_eq!(packets[3]["s"][31]["n"].as_array().unwrap().len(), 128);
    }
}
