// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_plugins::{ApprovedBinary, ParameterTouches, PluginInfo};
use ndms_session::{DeviceId, ProjectSession, TrackId};

use super::{HostedOwner, Playback};
use crate::midi_monitor::hosted;

/// The settings that the project keeps for a hosted device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SavedState {
    Insert(Option<String>),
    Rack { rack: DeviceId, bytes: Arc<[u8]> },
}

/// An approved plug-in that the current graph plays from its saved state.
pub(crate) struct PlayingDevice {
    pub device: hosted::Device,
    pub state: SavedState,
    pub binary: Option<ApprovedBinary>,
    pub info: Arc<PluginInfo>,
    pub touches: ParameterTouches,
}

impl Playback {
    pub(crate) fn playing_devices(
        &self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = PlayingDevice> {
        self.hosted_workers.iter().filter_map(|worker| {
            let binding = &worker.binding;
            let insert = || SavedState::Insert(binding.state.clone());
            let (track, device, state) = match binding.owner {
                HostedOwner::Track { track, device } => (track, device, insert()),
                HostedOwner::Master(device) => (TrackId::MASTER, device, insert()),
                HostedOwner::Rack {
                    track,
                    rack,
                    device,
                } => {
                    let bytes = binding.rack.as_ref()?.state.clone();
                    (track, device, SavedState::Rack { rack, bytes })
                }
            };
            self.plays_saved_state(session, binding)
                .then(|| PlayingDevice {
                    device: hosted::Device {
                        generation: session.stamp().generation,
                        track,
                        id: device,
                        plugin: binding.id,
                    },
                    state,
                    binary: binding.binary.clone(),
                    info: worker.info.clone(),
                    touches: worker.touches.clone(),
                })
        })
    }

    #[cfg(test)]
    pub(crate) fn test_hosted_underruns(&self) -> u64 {
        self.snapshot.unwrap().hosted_underruns
    }

    /// The playing worker already has these settings, so the next graph must not reload it.
    pub(crate) fn adopt_saved_state(
        &mut self,
        device: hosted::Device,
        previous: &SavedState,
        saved: &SavedState,
    ) {
        let owner = match *saved {
            SavedState::Rack { rack, .. } => HostedOwner::Rack {
                track: device.track,
                rack,
                device: device.id,
            },
            SavedState::Insert(_) if device.track == TrackId::MASTER => {
                HostedOwner::Master(device.id)
            }
            SavedState::Insert(_) => HostedOwner::Track {
                track: device.track,
                device: device.id,
            },
        };
        let attaching = self
            .hosted_install
            .iter_mut()
            .flat_map(|(_, bindings)| &mut bindings.workers);
        for worker in self.hosted_workers.iter_mut().chain(attaching) {
            let binding = &mut worker.binding;
            if binding.owner != owner || binding.id != device.plugin {
                continue;
            }
            match (previous, saved, &mut binding.rack) {
                (SavedState::Insert(previous), SavedState::Insert(saved), _)
                    if binding.state == *previous =>
                {
                    binding.state.clone_from(saved);
                }
                (
                    SavedState::Rack { bytes, .. },
                    SavedState::Rack { bytes: saved, .. },
                    Some(leaf),
                ) if leaf.state == *bytes => leaf.state = saved.clone(),
                _ => {}
            }
        }
    }
}
