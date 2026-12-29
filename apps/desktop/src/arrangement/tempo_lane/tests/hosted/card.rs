// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::midi_monitor::hosted::{Device, ParameterReading, Surface};
use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor, PluginInfo};
use std::collections::HashMap;

pub(super) struct Fixture {
    device: Device,
    info: PluginInfo,
    readings: HashMap<u32, Option<ParameterReading>>,
}

impl Fixture {
    fn new(session: &ProjectSession, kind: DeviceKind) -> Self {
        let track = session.track_id(0).unwrap();
        let instrument = kind == DeviceKind::Instrument;
        Self {
            device: Device {
                generation: session.stamp().generation,
                track,
                id: session.device_id(track, kind, 0).unwrap(),
                plugin: PLUGIN,
            },
            info: PluginInfo {
                descriptor: PluginDescriptor {
                    instrument,
                    id: PLUGIN,
                    name: "Fixture".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                sample_rate: 48000.,
                latency_frames: 0,
                parameter_timing: ParameterTiming::BlockStart,
                supports_offline_info: false,
                instrument,
                parameters: [(0, "Tone"), (1, "Tone A"), (2, "Tone B"), (2, "Tone C")]
                    .into_iter()
                    .map(|(id, name)| ParameterInfo {
                        id,
                        name: name.into(),
                        min: 0.,
                        max: 10.,
                        default: 5.,
                    })
                    .collect(),
            },
            readings: [(0, 7.), (1, f32::NAN), (2, 5.)]
                .map(|(id, value)| (id, Some(ParameterReading { value, text: None })))
                .into(),
        }
    }

    pub(super) fn surface(&self) -> Surface<'_> {
        Surface {
            device: self.device,
            info: &self.info,
            readings: &self.readings,
        }
    }
}

#[test]
fn approved_card_can_show_only_its_readable_unique_parameters_until_closed() {
    for (kind, title) in [
        (DeviceKind::Instrument, "Instrument · Fixture"),
        (DeviceKind::Audio, "Audio FX 1 · Fixture"),
    ] {
        let mut panel = Panel::new();
        panel.effects.clear();
        panel.card = Some(Fixture::new(panel.ui.session(), kind));
        let filtered = panel.filter_device("Channel", title, "tON");
        assert!(visible(&filtered, "Tone · 0"));
        for excluded in ["Tone A · 1", "Tone B · 2", "Tone C · 2"] {
            assert!(!visible(&filtered, excluded));
        }
        panel.select("Tone · 0");
        let at = panel.find("Channel automation · Tone");
        panel.double_click(at);
        panel.card = None;
        panel.find("Channel automation · Unavailable");
        panel.double_click(at);
        assert!(!panel.ui.session().can_undo());
        panel.select("Channel automation destination");
        assert!(!visible(&panel.frame(vec![]), title));
        panel.select("Pan");
        panel.find("Channel automation · Pan");
    }
}

#[test]
fn card_rejects_stale_session_and_mismatched_binary_identity() {
    for stale in [true, false] {
        let mut panel = Panel::new();
        let mut card = Fixture::new(panel.ui.session(), DeviceKind::Instrument);
        if stale {
            card.device.generation += 1;
        } else {
            card.info.descriptor.id = PluginId::Vst2(17);
        }
        panel.card = Some(card);
        panel.select("Channel automation destination");
        assert!(!visible(&panel.frame(vec![]), "Instrument · Fixture"));
    }
}
