// SPDX-License-Identifier: AGPL-3.0-only
// Windows ASIO transport for the Nota port. See AUTHORS.

mod driver;

use super::*;
pub(crate) use crate::cpal_audio::enumerate;
use crate::{input::asio as capture, wasapi};
use driver::Driver;
pub use driver::{DriverConfig, DriverInfo};

pub fn drivers() -> Result<Vec<DriverInfo>, IoError> {
    driver::enumerate().map_err(|detail| backend_error("enumerate ASIO drivers", detail))
}

pub(crate) enum Device {
    System(cpal_audio::Device),
    WasapiExclusive(wasapi::Device),
    Silent,
    Asio(Box<Driver>),
}

pub(crate) enum Stream {
    System(cpal_audio::Stream),
    WasapiExclusive(wasapi::Stream),
    Silent(silent::Clock),
    Asio(Box<Active>),
}

pub struct Active {
    // Drop the capture lease before releasing the process-wide driver route.
    input: Option<capture::Lease>,
    driver: Driver,
}

impl Active {
    pub fn config(&self) -> &DriverConfig {
        self.driver.config()
    }

    pub fn input(&self) -> Option<&InputConfig> {
        self.input.as_ref().map(capture::Lease::config)
    }

    pub fn control_panel(&self) -> Result<(), IoError> {
        self.driver
            .control_panel()
            .map_err(|e| backend_error("open ASIO control panel", e))
    }

    pub fn panel_open(&self) -> bool {
        self.driver.panel_open()
    }

    pub(crate) fn xrun_count(&self) -> u64 {
        self.driver.xrun_count()
    }

    pub fn driver_sample_rate_changed(&self) -> bool {
        self.driver.sample_rate_changed()
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let _ = self.driver.stop();
    }
}

impl Stream {
    pub(crate) fn problem(&self) -> Option<OutputProblem> {
        match self {
            Self::System(system) => system.problem(),
            Self::WasapiExclusive(stream) => stream.problem(),
            Self::Silent(clock) => clock.problem(),
            Self::Asio(active) => active.driver.problem(),
        }
    }
}

impl OutputNegotiation {
    /// Use a saved Cue pair only when the prepared ASIO device can carry it.
    pub fn restore_asio_cue(&mut self, cue: ChannelPair) -> bool {
        let Device::Asio(driver) = &self.device else {
            return false;
        };
        if !cue.supported_by(&driver.config().supported_outputs)
            || (OutputSettings {
                pair: self.config.pair,
                cue_pair: Some(cue),
                ..Default::default()
            })
            .validate_channels(self.config.channels)
            .is_err()
        {
            return false;
        }
        self.config.cue_pair = Some(cue);
        true
    }
}

impl Output {
    /// Only call after an explicit driver selection. Preparing an ASIO device initializes its COM server.
    pub fn negotiate_asio(
        driver_id: &str,
        input_pair: u16,
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        settings.validate()?;
        let id = if driver_id.is_empty() {
            drivers()?
                .into_iter()
                .next()
                .ok_or_else(|| backend_error("start ASIO", "no ASIO drivers installed"))?
                .id
        } else {
            driver_id.to_owned()
        };
        let driver = Driver::open(&id, settings.sample_rate, input_pair, settings.pair.left)
            .map_err(|detail| backend_error("start ASIO", detail))?;
        let info = driver.config();
        let channels = u16::try_from(info.output_channels.len())
            .map_err(|_| backend_error("start ASIO", "invalid output channel count"))?;
        if channels == 0 {
            return Err(backend_error("start ASIO", "invalid output channel count"));
        }
        let left = if settings.pair.left < channels {
            settings.pair.left
        } else {
            0
        };
        let right = if left + 1 < channels { left + 1 } else { left };
        let pair = ChannelPair { left, right };
        if let Some(cue) = settings.cue_pair {
            cue.validate(channels)?;
            if [left, right]
                .iter()
                .any(|c| *c == cue.left || *c == cue.right)
            {
                return Err(IoError::OverlappingCue);
            }
            if !info.supported_outputs[usize::from(cue.left)]
                || !info.supported_outputs[usize::from(cue.right)]
            {
                return Err(backend_error(
                    "route ASIO cue",
                    "unsupported output sample format",
                ));
            }
        }
        let config = OutputConfig {
            device_id: format!("asio:{id}"),
            device_name: info.driver_name.clone(),
            sample_rate: info.sample_rate,
            channels,
            pair,
            cue_pair: settings.cue_pair,
            buffer_frames: Some(info.buffer_frames),
            latency_frames: Some(info.output_latency),
            sample_format: "ASIO".into(),
        };
        Ok(OutputNegotiation {
            device: Device::Asio(Box::new(driver)),
            config,
        })
    }

    pub fn is_wasapi_exclusive(&self) -> bool {
        matches!(self.stream, Some(Stream::WasapiExclusive(_)))
    }

    pub fn asio(&self) -> Option<&Active> {
        match self.stream.as_ref()? {
            Stream::Asio(active) => Some(active),
            Stream::System(_) | Stream::WasapiExclusive(_) | Stream::Silent(_) => None,
        }
    }
}

impl Device {
    pub(crate) fn prepare(settings: &OutputSettings) -> Result<(Self, OutputConfig), IoError> {
        let (device, config) = cpal_audio::Device::prepare(settings)?;
        Ok((Self::System(device), config))
    }

    pub(crate) fn start(
        self,
        config: OutputConfig,
        mut endpoint: AudioEndpoint,
        counters: &mut Arc<Counters>,
        mut monitor: MonitorEndpoint,
    ) -> Result<(Stream, OutputConfig), IoError> {
        let mut driver = match self {
            Self::System(device) => {
                let (stream, config) = device.start(config, endpoint, counters, monitor)?;
                return Ok((Stream::System(stream), config));
            }
            Self::WasapiExclusive(device) => {
                let (stream, config) =
                    device.start(config, endpoint, Arc::clone(counters), monitor)?;
                return Ok((Stream::WasapiExclusive(stream), config));
            }
            Self::Silent => {
                let clock =
                    silent::Clock::start(config.clone(), endpoint, Arc::clone(counters), monitor)?;
                return Ok((Stream::Silent(clock), config));
            }
            Self::Asio(driver) => *driver,
        };
        let counters = Arc::clone(counters);
        let info = driver.config();
        let (input, mut writer) = if info.active_inputs.iter().any(|&v| v) {
            let (lease, writer) = capture::register(
                InputConfig {
                    device_id: config.device_id.clone(),
                    device_name: config.device_name.clone(),
                    sample_rate: config.sample_rate,
                    channels: info.input_channels.len() as u16,
                    buffer_frames: config.buffer_frames,
                    latency_frames: Some(info.input_latency),
                },
                &info.active_inputs,
                driver.input_problem(),
            )?;
            (Some(lease), Some(writer))
        } else {
            (None, None)
        };
        let mut render = config.clone();
        let main = usize::from(config.pair.left);
        let mono = config.pair.left == config.pair.right;
        let channels = usize::from(config.channels);
        let mut scratch = Vec::new();
        if mono {
            render.pair = ChannelPair::default();
            render.channels = if render.cue_pair.is_some() { 4 } else { 2 };
            render.cue_pair = render.cue_pair.map(|_| ChannelPair { left: 2, right: 3 });
            scratch.resize(
                info.buffer_frames as usize * usize::from(render.channels),
                0.0,
            );
        }
        let cue = config.cue_pair;
        let mut cursor = 0i64;
        driver
            .start(Box::new(move |position, samples, output| {
                if let Some(writer) = writer.as_mut() {
                    let start = position.unwrap_or(cursor);
                    writer.process(Some(start), samples);
                    cursor = start.saturating_add((output.len() / channels) as i64);
                }
                if mono {
                    write_output(
                        &mut endpoint,
                        &mut scratch,
                        &render,
                        &counters,
                        &mut monitor,
                        std::convert::identity,
                    );
                    output.fill(0.0);
                    for (dst, src) in output
                        .chunks_exact_mut(channels)
                        .zip(scratch.chunks_exact(usize::from(render.channels)))
                    {
                        dst[main] = 0.5 * (src[0] + src[1]);
                        if let Some(cue) = cue {
                            dst[usize::from(cue.left)] = src[2];
                            dst[usize::from(cue.right)] = src[3];
                        }
                    }
                } else {
                    write_output(
                        &mut endpoint,
                        output,
                        &render,
                        &counters,
                        &mut monitor,
                        std::convert::identity,
                    );
                }
            }))
            .map_err(|detail| backend_error("start ASIO callbacks", detail))?;
        Ok((Stream::Asio(Box::new(Active { driver, input })), config))
    }
}
