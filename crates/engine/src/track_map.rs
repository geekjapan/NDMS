// SPDX-License-Identifier: AGPL-3.0-only

/// Where the tracks of one graph sit in the graph that replaces it.
///
/// Build it on the control thread from the project's track IDs, which survive moves, Undo and
/// Redo. The audio thread only looks tracks up, without allocating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackMap {
    next: Box<[Option<usize>]>,
    previous: Box<[Option<usize>]>,
}

impl TrackMap {
    /// Both lists hold one unique ID per track, in graph order.
    pub fn new<Id: PartialEq>(previous: &[Id], next: &[Id]) -> Self {
        let find = |ids: &[Id], id: &Id| ids.iter().position(|other| other == id);
        Self {
            next: previous.iter().map(|id| find(next, id)).collect(),
            previous: next.iter().map(|id| find(previous, id)).collect(),
        }
    }

    /// The index in the next graph, or `None` for a deleted track.
    pub fn next(&self, previous: usize) -> Option<usize> {
        self.next.get(previous).copied().flatten()
    }

    /// The index in the previous graph, or `None` for an added track.
    pub fn previous(&self, next: usize) -> Option<usize> {
        self.previous.get(next).copied().flatten()
    }

    /// This map followed by `later`, which starts from its next graph.
    pub fn then(&self, later: &Self) -> Self {
        let through = |tracks: &[Option<usize>], onward: &Self, look: fn(&Self, usize) -> _| {
            (tracks.iter())
                .map(|track| track.and_then(|track| look(onward, track)))
                .collect()
        };
        Self {
            next: through(&self.next, later, Self::next),
            previous: through(&later.previous, self, Self::previous),
        }
    }

    pub(crate) fn previous_len(&self) -> usize {
        self.next.len()
    }

    pub(crate) fn next_len(&self) -> usize {
        self.previous.len()
    }

    /// Whether both graphs have the same tracks in the same order.
    pub fn is_identity(&self) -> bool {
        self.next.len() == self.previous.len()
            && (self.next.iter().enumerate()).all(|(index, &next)| next == Some(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_follows_added_deleted_and_moved_tracks_in_both_directions() {
        let map = TrackMap::new(&["drums", "bass", "keys"], &["keys", "new", "drums"]);
        assert_eq!(
            [0, 1, 2, 3].map(|track| map.next(track)),
            [Some(2), None, Some(0), None]
        );
        assert_eq!(
            [0, 1, 2, 3].map(|track| map.previous(track)),
            [Some(2), None, Some(0), None]
        );
        assert!(!map.is_identity());
    }

    #[test]
    fn two_maps_in_a_row_equal_the_map_between_their_ends() {
        let lists: [&[&str]; 3] = [&["a", "b", "c"], &["c", "new", "a"], &["a", "other", "c"]];
        let steps = [0, 1].map(|step| TrackMap::new(lists[step], lists[step + 1]));
        assert_eq!(steps[0].then(&steps[1]), TrackMap::new(lists[0], lists[2]));
    }

    #[test]
    fn only_the_same_tracks_in_the_same_order_are_the_identity() {
        assert!(TrackMap::new::<u8>(&[], &[]).is_identity());
        assert!(TrackMap::new(&[1, 2], &[1, 2]).is_identity());
        for next in [&[2, 1][..], &[1], &[1, 2, 3], &[1, 3]] {
            assert!(!TrackMap::new(&[1, 2], next).is_identity(), "{next:?}");
        }
    }
}
