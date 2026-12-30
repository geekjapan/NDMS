// SPDX-License-Identifier: AGPL-3.0-only

use super::{silent, *};

#[cfg(target_os = "macos")]
use super::core_audio as native;
#[cfg(target_os = "linux")]
use super::cpal_audio as native;
pub(crate) use native::enumerate;

// HAL buffer and latency properties use hardware frames. The render graph and
// latency display use frames at the negotiated AudioUnit client rate.
#[cfg(any(target_os = "macos", test))]
pub(super) fn client_frames(frames: Option<u32>, hardware: u32, client: u32) -> Option<u32> {
    let hardware = u64::from(hardware);
    let scaled = u64::from(frames?) * u64::from(client) + hardware / 2;
    u32::try_from(scaled.checked_div(hardware)?).ok()
}

#[test]
fn f2056_coreaudio_client_clock_preserves_buffer_and_latency_durations() {
    assert_eq!(client_frames(Some(128), 48_000, 96_000), Some(256));
    assert_eq!(client_frames(Some(160), 48_000, 44_100), Some(147));
    assert_eq!(client_frames(Some(128), 44_100, 48_000), Some(139));
    assert_eq!(client_frames(None, 48_000, 44_100), None);
    assert_eq!(client_frames(Some(128), 0, 48_000), None);
    assert_eq!(client_frames(Some(u32::MAX), 1, 96_000), None);
}

pub(crate) enum Device {
    Native(Box<native::Device>),
    #[cfg(target_os = "linux")]
    Automatic(Box<native::Device>),
    Silent,
}

pub(crate) enum Stream {
    Native(native::Stream),
    Silent(silent::Clock),
}

impl Device {
    pub(crate) fn prepare(settings: &OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        #[cfg(target_os = "macos")]
        return Self::prepare_buffer(settings, crate::hardware_buffer::Intent::Match);
        #[cfg(target_os = "linux")]
        {
            let (device, config) = native::Device::prepare(settings)?;
            Ok((Self::Native(Box::new(device)), config))
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn prepare_buffer(
        settings: &OutputSettings,
        buffer: crate::hardware_buffer::Intent,
    ) -> Result<(Self, OutputConfig), IoError> {
        let (device, config) = native::Device::prepare(settings, buffer)?;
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
                let started = device.start(config, endpoint, counters, monitor);
                #[cfg(target_os = "linux")]
                let started = started.map_err(|(error, _)| error);
                started.map(|(stream, config)| (Stream::Native(stream), config))
            }
            #[cfg(target_os = "linux")]
            Self::Automatic(device) => {
                let rate = config.sample_rate;
                match device.start(config, endpoint, counters, monitor) {
                    Ok((stream, config)) => Ok((Stream::Native(stream), config)),
                    Err((error, Some(render))) if error.is_output_failure() => {
                        let (endpoint, monitor) = *render;
                        let mut silent = Output::negotiate_silent().config;
                        silent.sample_rate = rate;
                        Self::Silent.start(silent, endpoint, counters, monitor)
                    }
                    Err((error, _)) => Err(error),
                }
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
pub(super) fn playback(
    settings: &OutputSettings,
    negotiate: impl FnMut(&OutputSettings) -> Result<OutputNegotiation, IoError>,
) -> Result<OutputNegotiation, IoError> {
    allow_silent(try_fallbacks(settings, negotiate))
}

#[cfg(target_os = "linux")]
fn allow_silent(result: Result<OutputNegotiation, IoError>) -> Result<OutputNegotiation, IoError> {
    match result {
        Ok(OutputNegotiation {
            device: Device::Native(device),
            config,
        }) => Ok(OutputNegotiation {
            device: Device::Automatic(device),
            config,
        }),
        Err(error) if error.is_output_failure() => Ok(Output::negotiate_silent()),
        other => other,
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn f0038_automatic_playback_can_run_without_a_usable_pcm_configuration() {
    let automatic = OutputSettings::default();
    let negotiation = playback(&automatic, |_| Err(IoError::NoDefaultOutput)).unwrap();
    assert!(negotiation.config().is_silent());

    let explicit = OutputSettings {
        device_id: Some("alsa:hw:CARD=Missing,DEV=0".into()),
        ..OutputSettings::default()
    };
    // MiniaudioDriver.cpp:114-133 ends every request in the silent device.
    assert!(
        playback(&explicit, |_| Err(IoError::NoDefaultOutput))
            .unwrap()
            .config()
            .is_silent()
    );
    let unsupported = playback(&automatic, |_| Err(IoError::UnsupportedOutputConfig)).unwrap();
    assert!(unsupported.config().is_silent());
    assert!(
        playback(&explicit, |_| Err(IoError::UnsupportedOutputConfig))
            .unwrap()
            .config()
            .is_silent()
    );
    assert!(matches!(
        Output::negotiate_playback(&OutputSettings {
            buffer_frames: Some(0),
            ..OutputSettings::default()
        }),
        Err(IoError::ZeroSetting { .. })
    ));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn f0038_default_format_retry_preserves_routes_and_never_hides_invalid_settings() {
    let settings = OutputSettings {
        sample_rate: Some(96_000),
        buffer_frames: Some(64),
        pair: ChannelPair { left: 2, right: 2 },
        cue_pair: Some(ChannelPair::default()),
        ..Default::default()
    };
    let mut attempts = Vec::new();
    let output = playback(&settings, |request| {
        attempts.push(request.clone());
        Err(backend_error(
            "get default configuration",
            "mock PCM unavailable",
        ))
    })
    .unwrap();
    assert!(output.config().is_silent());
    assert_eq!(
        attempts,
        [
            settings.clone(),
            OutputSettings {
                sample_rate: None,
                buffer_frames: None,
                ..settings.clone()
            }
        ]
    );
    assert!(matches!(
        playback(&settings, |_| Err(IoError::OverlappingCue)),
        Err(IoError::OverlappingCue)
    ));
}

// A missing device resolves to the default (MiniaudioDriver.cpp:78 and :96), which still gets the
// chosen rate and period. The next attempt drops both (:114-118), and the last one is silent.
#[cfg(all(test, target_os = "linux"))]
#[test]
fn f0038_saved_device_falls_back_to_the_default_before_silence() {
    let saved = OutputSettings {
        device_id: Some("alsa:hw:CARD=Missing,DEV=0".into()),
        sample_rate: Some(96_000),
        buffer_frames: Some(64),
        pair: ChannelPair { left: 4, right: 5 },
        cue_pair: Some(ChannelPair { left: 6, right: 7 }),
    };
    let missing = || IoError::AudioDeviceUnavailable("alsa:hw:CARD=Missing,DEV=0".into());
    let default = OutputSettings {
        sample_rate: Some(96_000),
        buffer_frames: Some(64),
        ..Default::default()
    };
    let attempts = |errors: Vec<IoError>| {
        let mut errors = errors.into_iter();
        let mut attempts = Vec::new();
        let output = playback(&saved, |request| {
            attempts.push(request.clone());
            errors
                .next()
                .map_or_else(|| Ok(Output::negotiate_silent()), Err)
        });
        (attempts, output.map(|_| ()))
    };
    let plain = OutputSettings::default();
    let (tried, output) = attempts(vec![missing()]);
    assert_eq!(tried, [saved.clone(), default.clone()]);
    output.unwrap();
    let (tried, output) = attempts(vec![missing(), IoError::UnsupportedOutputConfig]);
    assert_eq!(tried, [saved.clone(), default.clone(), plain.clone()]);
    output.unwrap();
    // A device that is busy or refuses the format is replaced by the default in its own format.
    let (tried, output) = attempts(vec![backend_error("open output", "device busy")]);
    assert_eq!(tried, [saved.clone(), plain.clone()]);
    output.unwrap();
    // A device without the chosen rate stays in use at its own rate.
    let own_rate = OutputSettings {
        sample_rate: None,
        ..saved.clone()
    };
    let unsupported = || IoError::UnsupportedOutputConfig;
    let (tried, output) = attempts(vec![unsupported()]);
    assert_eq!(tried, [saved.clone(), own_rate.clone()]);
    output.unwrap();
    let (tried, output) = attempts(vec![unsupported(), unsupported()]);
    assert_eq!(tried, [saved.clone(), own_rate, plain.clone()]);
    output.unwrap();
    let (tried, output) = attempts(vec![IoError::OverlappingCue]);
    assert_eq!(tried, std::slice::from_ref(&saved));
    assert!(matches!(output, Err(IoError::OverlappingCue)));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn f0038_failed_formats_only_return_the_graph_before_callback_handoff() {
    use crate::cpal_startup::try_layouts;
    let error = || backend_error("open output", "no virtual PCM");
    let mut attempts = vec![];
    let failed: Result<(), _> = try_layouts(&[4, 2], 17, |width, _, graph| {
        attempts.push(width);
        Err((error(), Some(graph)))
    });
    assert_eq!(attempts, [4, 2]);
    assert_eq!(failed.unwrap_err().1, Some(17));
    let failed: Result<(), _> = try_layouts(&[4, 2], 17, |width, _, _| {
        assert_eq!(width, 4);
        Err((error(), None))
    });
    assert!(failed.unwrap_err().1.is_none());
}
