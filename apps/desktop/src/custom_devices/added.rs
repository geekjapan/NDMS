// SPDX-License-Identifier: AGPL-3.0-only

//! Devices that the user adds in the app and that need no other review.
//!
//! One is the Custom instrument with the bundled [`starter`](super::starter) program. The
//! others are devices that the user saved from an approved device since the app started.
//! Nota allows both texts for good (CustomDeviceCard.cs:52, CustomDeviceService.cs:256).
//! NDMS asks again after a restart.

use ndms_custom::ProgramDigest;
use ndms_session::{DeviceId, TrackId};

use super::{
    Approvals, Device, DeviceKind, GrantKey, ProjectSession, Review, Target, bundle, resolve,
};

/// The exact content that an added device must have.
#[derive(Clone)]
pub(crate) struct Known {
    pub(super) source: ProgramDigest,
    pub(super) program: ProgramDigest,
    /// The filled sample slots and the digests of their WAVs.
    pub(super) samples: Vec<(u8, String)>,
}

pub(crate) enum Place {
    New {
        track: TrackId,
        stage: DeviceKind,
        index: usize,
    },
    Existing(DeviceId),
}

impl Known {
    fn describes(&self, review: &Review) -> bool {
        let samples = (0..).zip(review.samples).filter(|(_, wav)| *wav != [0; 32]);
        ProgramDigest::of(review.source.as_bytes()) == self.source
            && review
                .validation
                .as_ref()
                .is_ok_and(|program| program.digest == self.program)
            && samples
                .map(|(slot, wav)| (slot, ProgramDigest::from_bytes(wav).to_string()))
                .eq(self.samples.iter().cloned())
    }
}

/// The device at its current place, if the project still has it.
fn locate(session: &ProjectSession, id: DeviceId) -> Option<Target> {
    let tracks = (0..).map_while(|index| session.track_id(index));
    for track in tracks.chain([TrackId::MASTER]) {
        for stage in [DeviceKind::Audio, DeviceKind::Midi, DeviceKind::Instrument] {
            let mut devices = (0..).map_while(|slot| session.device_id(track, stage, slot));
            if let Some(slot) = devices.position(|device| device == id) {
                return Some(if track == TrackId::MASTER {
                    Target::Master(slot)
                } else {
                    Target::Track(Device { track, id, stage })
                });
            }
        }
    }
    None
}

impl Approvals {
    /// The next revision of the project holds devices with known content.
    /// An edit that fails must withdraw this with [`Self::forget_expected`].
    pub(crate) fn expect_added(
        &mut self,
        session: &ProjectSession,
        added: impl IntoIterator<Item = (Place, Known)>,
    ) {
        self.expected = Some((session.stamp(), added.into_iter().collect()));
    }

    pub(crate) fn forget_expected(&mut self) {
        self.expected = None;
    }

    /// The program that the current approval of `target` covers.
    pub(crate) fn approved_program(
        &self,
        session: &ProjectSession,
        target: Target,
    ) -> Option<ProgramDigest> {
        let grant = self.active.get(&target.key())?;
        (grant.source_stamp == session.stamp() && grant.review.matches(session))
            .then(|| ProgramDigest::from_bytes(grant.key.program))
    }

    /// A revoked device waits for a review again, also after an undo.
    pub(super) fn forget_added(&mut self, session: &ProjectSession, target: Target) {
        let id = match target {
            Target::Track(device) => Some(device.id),
            Target::Master(slot) => session.device_id(TrackId::MASTER, DeviceKind::Audio, slot),
            Target::Rack { .. } => None,
        };
        if let Some(id) = id {
            self.added.remove(&(session.stamp().generation, id));
        }
    }

    /// Approve the devices that the user added here, also after an undo and a redo.
    pub(super) fn approve_added(&mut self, session: &ProjectSession) {
        let now = session.stamp();
        if let Some((before, added)) = self.expected.take()
            && before.generation == now.generation
            && before.revision + 1 == now.revision
        {
            for (place, known) in added {
                let id = match place {
                    Place::New {
                        track,
                        stage,
                        index,
                    } => session.device_id(track, stage, index),
                    Place::Existing(id) => Some(id),
                };
                if let Some(id) = id {
                    self.added.insert((now.generation, id), known);
                }
            }
        }
        let waiting: Vec<_> = self
            .added
            .iter()
            .filter(|((generation, id), _)| {
                *generation == now.generation && !self.active.contains_key(&GrantKey::Track(*id))
            })
            .filter_map(|((_, id), known)| Some((locate(session, *id)?, known.clone())))
            .filter(|(target, _)| !self.active.contains_key(&target.key()))
            .collect();
        for (target, known) in waiting {
            let Some((_, row)) = resolve(session, target) else {
                continue;
            };
            // Read the text first. An edited device does not need a compilation here.
            if bundle::read(session.document(), row).is_ok_and(|saved| {
                ProgramDigest::of(bundle::unpack(saved.source).0.as_bytes()) == known.source
            }) && let Ok(review) = Review::read(session, target)
                && known.describes(&review)
                && let Ok(key) = review.key()
            {
                let _ = self.activate(session, review, key, &[]);
            }
        }
    }
}
