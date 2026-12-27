// SPDX-License-Identifier: AGPL-3.0-only

use super::{cpal_audio, silent, *};

pub(crate) use cpal_audio::enumerate;

pub(crate) enum Device {
    Native(Box<cpal_audio::Device>),
    Silent,
}

pub(crate) enum Stream {
    Native(cpal_audio::Stream),
    Silent(silent::Clock),
}

impl Device {
    pub(crate) fn prepare(settings: &OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        let (device, config) = cpal_audio::Device::prepare(settings)?;
        Ok((Self::Native(Box::new(device)), config))
    }

    pub(crate) fn start(
        self,
        config: OutputConfig,
        endpoint: AudioEndpoint,
        counters: Arc<Counters>,
        monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        match self {
            Self::Native(device) => {
                let (stream, config) = device.start(config, endpoint, counters, monitor)?;
                Ok((Stream::Native(stream), config))
            }
            Self::Silent => {
                let clock = silent::Clock::start(config.clone(), endpoint, counters, monitor)?;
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

#[cfg(test)]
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
