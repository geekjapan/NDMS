// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use ndms_plugins::{ApprovedBinary, ParameterTouches, PluginInfo};
use ndms_session::{ProjectSession, TrackId};

use super::{HostedOwner, Playback};
use crate::midi_monitor::hosted;

/// An approved plug-in that the current graph plays from its saved state.
pub(crate) struct PlayingDevice {
    pub device: hosted::Device,
    pub state: Option<String>,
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
            let (track, device) = match worker.binding.owner {
                HostedOwner::Track { track, device } => (track, device),
                HostedOwner::Master(device) => (TrackId::MASTER, device),
                HostedOwner::Rack { .. } => return None,
            };
            self.plays_saved_state(session, &worker.binding)
                .then(|| PlayingDevice {
                    device: hosted::Device {
                        generation: session.stamp().generation,
                        track,
                        id: device,
                        plugin: worker.binding.id,
                    },
                    state: worker.binding.state.clone(),
                    binary: worker.binding.binary.clone(),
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
        previous: Option<&str>,
        saved: Option<&str>,
    ) {
        let owner = if device.track == TrackId::MASTER {
            HostedOwner::Master(device.id)
        } else {
            HostedOwner::Track {
                track: device.track,
                device: device.id,
            }
        };
        let attaching = self
            .hosted_install
            .iter_mut()
            .flat_map(|(_, bindings)| &mut bindings.workers);
        for worker in self.hosted_workers.iter_mut().chain(attaching) {
            let binding = &mut worker.binding;
            if binding.owner == owner
                && binding.id == device.plugin
                && binding.state.as_deref() == previous
            {
                binding.state = saved.map(str::to_owned);
            }
        }
    }
}
