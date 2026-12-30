// SPDX-License-Identifier: AGPL-3.0-only

use ndms_racks::RackControl;

use crate::{NodeId, RackAddress, Renderer};
pub use ndms_effects::{ActionSender, EffectObserver};
pub use ndms_mixer::EffectId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectTarget {
    Insert(EffectId),
    Rack {
        host: EffectId,
        child: ndms_racks::HostedEffectAddress,
    },
    /// A rack's own control, or a parameter of a chain's instrument or MIDI device.
    RackControl {
        node: NodeId,
        rack: RackAddress,
        control: RackControl,
    },
    /// A parameter of a track's own instrument.
    Instrument {
        track: usize,
    },
    /// A parameter of a MIDI device in the track's own chain.
    Midi {
        track: usize,
        slot: usize,
    },
    /// An insert on one voice of a track's Rhythm instrument.
    RhythmVoice {
        track: usize,
        voice: usize,
        slot: usize,
    },
}

impl EffectTarget {
    /// The strip that holds the control.
    pub(crate) fn node(&self) -> NodeId {
        match *self {
            Self::Insert(id) | Self::Rack { host: id, .. } => id.node,
            Self::RackControl { node, .. } => node,
            Self::Instrument { track }
            | Self::Midi { track, .. }
            | Self::RhythmVoice { track, .. } => NodeId::Track(track),
        }
    }
}

pub type EffectTouch = (EffectTarget, u32, f32);

pub struct EffectReadback {
    pub id: EffectId,
    pub observer: Option<EffectObserver>,
    pub actions: Option<ActionSender>,
}

impl Renderer {
    /// Return the prepared built-in insert controls that can be touched during playback.
    pub fn effect_parameter_previews(
        &self,
    ) -> impl Iterator<Item = (EffectTarget, u32, std::ops::RangeInclusive<f32>)> + '_ {
        self.effects
            .parameter_previews()
            .iter()
            .map(|entry| (entry.effect, entry.parameter, entry.range.clone()))
    }

    /// Replace a touch by index in the prepared preview controls. None restores playback.
    pub fn set_effect_parameter_preview(&mut self, index: usize, value: Option<f32>) {
        self.fence_ahead();
        self.effects
            .set_parameter_preview(&mut self.tracks, index, value);
    }

    pub fn clear_effect_parameter_previews(&mut self) {
        self.fence_ahead();
        self.effects.clear_parameter_previews(&mut self.tracks);
    }

    pub fn observe_effects(&mut self) -> Vec<EffectReadback> {
        let mut observers = Vec::new();
        self.effects
            .visit_effect_readbacks(|readback| observers.push(readback));
        observers
    }

    pub fn enable_effect_observation(&mut self) {
        self.effects.visit_effect_readbacks(|_| {});
    }

    pub fn enable_device_telemetry(&mut self, policy: &ndms_effects::DeviceTelemetryPolicy) {
        self.effects.visit_effect_readbacks(|readback| {
            if let Some(observer) = readback.observer {
                observer.bind_device_telemetry(policy);
            }
        });
        if let Some(instruments) = self.instrument_readback() {
            instruments.bind_device_telemetry(policy);
        }
        for rack in self.observe_racks() {
            rack.readback.bind_device_telemetry(policy);
        }
        for voice in self.enable_rhythm_observers() {
            voice.observer.bind_device_telemetry(policy);
        }
    }

    pub fn effect_observer(&self, id: EffectId) -> Option<&EffectObserver> {
        self.effects.observer(id)
    }

    pub fn effect_action_sender(&self, id: EffectId) -> Option<&ActionSender> {
        self.effects.action_sender(id)
    }
}
