// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use serde::{Deserialize, Serialize};

const OUTPUT_KEY: &str = "audio_output_device";
pub(super) const SAMPLE_RATES: [Option<u32>; 5] =
    [None, Some(44_100), Some(48_000), Some(88_200), Some(96_000)];

/// The user's connection request survives a temporary shared or silent fallback.
/// Live stream handles, routing approvals and project data are never restored here.
#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Preference {
    pub(super) device_id: Option<String>,
    pub(super) sample_rate: Option<u32>,
    pub(super) buffer_frames: Option<u32>,
    pub(super) exclusive: bool,
    pub(super) asio: Option<Driver>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Driver {
    pub(super) id: String,
    pub(super) input_pair: u16,
    pub(super) output_pair: u16,
}

impl Preference {
    pub(super) fn native(route: &OutputRoute) -> Self {
        Self {
            device_id: route.settings.device_id.clone(),
            sample_rate: route.settings.sample_rate,
            buffer_frames: route.settings.buffer_frames,
            exclusive: route.mode.is_exclusive(),
            asio: None,
        }
    }

    fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let mut saved: Self = storage
            .and_then(|storage| eframe::get_value(storage, OUTPUT_KEY))
            .unwrap_or_default();
        if !SAMPLE_RATES.contains(&saved.sample_rate) {
            saved.sample_rate = None;
        }
        if !status_audio::BUFFER_SIZES.contains(&saved.buffer_frames) {
            saved.buffer_frames = None;
        }
        if let Some(driver) = &mut saved.asio {
            driver.input_pair = driver.input_pair.min(1023);
            driver.output_pair = driver.output_pair.min(1023);
        }
        saved
    }

    fn native_route(&self) -> OutputRoute {
        let settings = OutputSettings {
            device_id: self.device_id.clone(),
            sample_rate: self.sample_rate,
            buffer_frames: self.buffer_frames,
            ..Default::default()
        };
        #[cfg(any(test, all(windows, target_pointer_width = "64")))]
        if self.exclusive {
            return OutputRoute {
                settings,
                mode: OutputMode::WasapiExclusive,
            };
        }
        settings.into()
    }
}

impl Playback {
    pub(crate) fn load_audio_settings(
        &mut self,
        storage: Option<&dyn eframe::Storage>,
        devices: &mut Devices,
    ) {
        self.load_output_pairs(storage);
        self.preferred = Preference::load(storage);
        devices.drafts[0] = self.preferred.native_route();
        self.route = devices.drafts[0].clone();
        #[cfg(any(test, all(windows, target_pointer_width = "64")))]
        if let Some(driver) = &self.preferred.asio {
            let id = format!("asio:{}", driver.id);
            let first = self
                .output_pairs
                .get(&id)
                .map_or(driver.output_pair, |pairs| pairs.main.left.min(1023));
            self.route = OutputSettings {
                device_id: Some(id),
                sample_rate: self.preferred.sample_rate,
                pair: ChannelPair {
                    left: first,
                    right: first + 1,
                },
                ..Default::default()
            }
            .into();
            #[cfg(all(windows, target_pointer_width = "64"))]
            devices.asio.restore(driver, first);
        }
    }

    pub(crate) fn save_audio_settings(&self, storage: &mut dyn eframe::Storage) {
        self.save_output_pairs(storage);
        eframe::set_value(storage, OUTPUT_KEY, &self.preferred);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Memory(BTreeMap<String, String>);
    impl eframe::Storage for Memory {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.to_owned(), value);
        }
        fn flush(&mut self) {}
    }

    #[test]
    fn f2056_device_request_survives_fallback_but_does_not_grant_reconnect() {
        let mut store = Memory::default();
        let request = OutputRoute {
            settings: OutputSettings {
                device_id: Some("wasapi:synthetic".into()),
                sample_rate: Some(88_200),
                buffer_frames: Some(256),
                ..Default::default()
            },
            mode: OutputMode::WasapiExclusive,
        };
        let mut original = Playback {
            preferred: Preference::native(&request),
            route: request
                .wasapi_fallback(&ndms_io::IoError::UnsupportedOutputConfig)
                .unwrap(),
            ..Default::default()
        };
        original.save_audio_settings(&mut store);
        let mut devices = Devices::default();
        let mut reopened = Playback::default();
        reopened.load_audio_settings(Some(&store), &mut devices);
        assert!(devices.drafts[0] == request);
        assert!(reopened.route == request);
        assert!(reopened.output.is_none() && reopened.mapped_output.is_none());
        let session = ProjectSession::new(ProjectDocument::new());
        let tempo = session.playback_tempo().unwrap();
        assert!(
            reopened
                .play(&Context::default(), &session, &tempo, 0.0)
                .unwrap_err()
                .contains("exclusive")
        );

        original.preferred.asio = Some(Driver {
            id: "mock".into(),
            input_pair: 4,
            output_pair: 2,
        });
        original.route = OutputRoute::default();
        original.output_pairs.insert(
            "asio:mock".into(),
            OutputPairs {
                main: ChannelPair { left: 6, right: 7 },
                cue: Some(ChannelPair::default()),
            },
        );
        original.save_audio_settings(&mut store);
        reopened.load_audio_settings(Some(&store), &mut devices);
        assert_eq!(reopened.preferred, original.preferred);
        assert_eq!(
            reopened.route.settings.device_id.as_deref(),
            Some("asio:mock")
        );
        assert_eq!(
            reopened.route.settings.pair,
            ChannelPair { left: 6, right: 7 }
        );
        assert_eq!(reopened.route.settings.sample_rate, Some(88_200));
        assert!(
            reopened
                .play(&Context::default(), &session, &tempo, 0.0)
                .unwrap_err()
                .contains("ASIO")
        );
        assert!(reopened.output.is_none() && reopened.mapped_output.is_none());
    }

    #[test]
    fn f2056_legacy_and_invalid_settings_do_not_apply_unknown_formats() {
        let mut store = Memory::default();
        assert_eq!(Preference::load(Some(&store)), Preference::default());
        eframe::set_value(
            &mut store,
            OUTPUT_KEY,
            &Preference {
                sample_rate: Some(1),
                buffer_frames: Some(0),
                ..Default::default()
            },
        );
        assert_eq!(Preference::load(Some(&store)), Preference::default());
    }
}
