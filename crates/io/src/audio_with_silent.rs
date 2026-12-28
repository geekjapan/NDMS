// SPDX-License-Identifier: AGPL-3.0-only

use super::{silent, *};

#[cfg(target_os = "macos")]
use super::core_audio as native;
#[cfg(target_os = "linux")]
use super::cpal_audio as native;
pub(crate) use native::enumerate;

pub(crate) enum Device {
    Native(Box<native::Device>),
    Silent,
}

pub(crate) enum Stream {
    Native(native::Stream),
    Silent(silent::Clock),
}

impl Device {
    pub(crate) fn prepare(settings: &OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        let (device, config) = native::Device::prepare(settings)?;
        Ok((Self::Native(Box::new(device)), config))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn validate_prepared(&self, config: &OutputConfig) -> Result<(), IoError> {
        match self {
            Self::Native(device) => device.validate_prepared(config),
            Self::Silent => Ok(()),
        }
    }

    pub(crate) fn start(
        self,
        config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: &mut Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        match self {
            Self::Native(device) => {
                #[cfg(target_os = "macos")]
                let counters = Arc::clone(counters);
                let (stream, config) = device.start(config, endpoint, counters, monitor)?;
                Ok((Stream::Native(stream), config))
            }
            Self::Silent => {
                let clock =
                    silent::Clock::start(config.clone(), endpoint, Arc::clone(counters), monitor)?;
                Ok((Stream::Silent(clock), config))
            }
        }
    }
}

impl Stream {
    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        match self {
            Self::Native(stream) => stream.problem(),
            Self::Silent(clock) => clock.problem(),
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn fallback(
    settings: &OutputSettings,
    negotiated: Result<OutputNegotiation, IoError>,
) -> Result<OutputNegotiation, IoError> {
    match negotiated {
        Err(IoError::NoDefaultOutput) if settings.device_id.is_none() => {
            Ok(Output::negotiate_silent())
        }
        other => other,
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_a_missing_automatic_output_gets_a_silent_clock() {
    let automatic = OutputSettings::default();
    let negotiation = fallback(&automatic, Err(IoError::NoDefaultOutput)).unwrap();
    assert!(negotiation.config().is_silent());

    let explicit = OutputSettings {
        device_id: Some("alsa:hw:CARD=Missing,DEV=0".into()),
        ..OutputSettings::default()
    };
    assert!(matches!(
        fallback(&explicit, Err(IoError::NoDefaultOutput)),
        Err(IoError::NoDefaultOutput)
    ));
    assert!(matches!(
        fallback(&automatic, Err(IoError::UnsupportedOutputConfig)),
        Err(IoError::UnsupportedOutputConfig)
    ));
    assert!(matches!(
        Output::negotiate_playback(&OutputSettings {
            buffer_frames: Some(0),
            ..OutputSettings::default()
        }),
        Err(IoError::ZeroSetting { .. })
    ));
}
