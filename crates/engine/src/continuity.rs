// SPDX-License-Identifier: AGPL-3.0-only

//! What a new graph keeps from the one it replaces.

use std::ops::Deref;

/// Where each track of a graph went in the graph that replaces it.
///
/// The position is the old track index. The value is the index of the same track in the next
/// graph, or `None` once the track is gone. Build it on the control thread; reading it neither
/// allocates nor locks, so the audio callback can use it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackMap(Box<[Option<usize>]>);

impl TrackMap {
    /// Match the tracks of two graphs by a stable identity, given in track order.
    /// An identity that appears twice in `next` keeps its first position.
    pub fn between<Id: PartialEq>(old: &[Id], next: &[Id]) -> Self {
        Self(
            old.iter()
                .enumerate()
                .map(|(index, id)| {
                    // Most edits leave the order alone.
                    if next.get(index) == Some(id) && !next[..index].contains(id) {
                        Some(index)
                    } else {
                        next.iter().position(|other| other == id)
                    }
                })
                .collect(),
        )
    }

    /// Every track keeps its index.
    pub fn unchanged(tracks: usize) -> Self {
        Self((0..tracks).map(Some).collect())
    }

    /// The new index of an old track.
    pub fn next(&self, old: usize) -> Option<usize> {
        self.0.get(old).copied().flatten()
    }
}

impl Deref for TrackMap {
    type Target = [Option<usize>];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<TrackMap> for Box<[Option<usize>]> {
    fn from(map: TrackMap) -> Self {
        map.0
    }
}

#[cfg(test)]
mod tests {
    use super::TrackMap;

    #[test]
    fn tracks_are_matched_by_identity_through_add_remove_and_reorder() {
        let map = |old: &[u64], next: &[u64]| TrackMap::between(old, next).to_vec();
        assert_eq!(map(&[1, 2, 3], &[1, 2, 3]), [Some(0), Some(1), Some(2)]);
        assert_eq!(map(&[1, 2, 3], &[1, 9, 2, 3]), [Some(0), Some(2), Some(3)]);
        assert_eq!(map(&[1, 2, 3], &[1, 3]), [Some(0), None, Some(1)]);
        assert_eq!(map(&[1, 2, 3], &[3, 1, 2]), [Some(1), Some(2), Some(0)]);
        assert_eq!(map(&[1, 2], &[]), [None, None]);
        assert_eq!(TrackMap::between(&[4, 5], &[4, 5]), TrackMap::unchanged(2));
        assert_eq!(TrackMap::unchanged(2).next(2), None);
    }

    #[test]
    fn a_map_converts_to_the_plain_slice_a_take_carries() {
        let plain: Box<[Option<usize>]> = TrackMap::between(&['a', 'b'], &['b']).into();
        assert_eq!(*plain, [None, Some(0)]);
    }
}
