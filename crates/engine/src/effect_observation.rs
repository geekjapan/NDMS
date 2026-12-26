// SPDX-License-Identifier: AGPL-3.0-only

use crate::Renderer;
pub use ndms_effects::{ActionSender, EffectObserver};
pub use ndms_mixer::EffectId;

pub struct EffectReadback {
    pub id: EffectId,
    pub observer: Option<EffectObserver>,
    pub actions: Option<ActionSender>,
}

impl Renderer {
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
            voice.compressor.bind_device_telemetry(policy);
        }
    }

    pub fn effect_observer(&self, id: EffectId) -> Option<&EffectObserver> {
        self.effects.observer(id)
    }

    pub fn effect_action_sender(&self, id: EffectId) -> Option<&ActionSender> {
        self.effects.action_sender(id)
    }
}
