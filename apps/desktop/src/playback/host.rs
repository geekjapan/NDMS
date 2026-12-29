// SPDX-License-Identifier: AGPL-3.0-only

//! The calls that read the driver registry or reach hardware. Tests script them.

use super::*;
use ndms_io::{IoError, OutputStatus};

#[cfg(all(windows, target_pointer_width = "64"))]
pub(super) use windows::*;

/// Automated runs of the desktop set this to leave the audio devices of the machine alone.
const NO_AUDIO: &str = "NDMS_NO_AUDIO_AT_LAUNCH";

pub(super) fn opens_at_launch() -> bool {
    std::env::var_os(NO_AUDIO).is_none_or(|value| value != "1")
}

pub(super) fn status(output: &Output) -> OutputStatus {
    output.status()
}

pub(super) fn devices() -> Result<Vec<AudioDeviceInfo>, IoError> {
    ndms_io::enumerate_audio()
}

pub(super) fn shared(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
    Output::negotiate_saved(settings)
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod windows {
    use super::*;
    use ndms_io::AsioDriver;

    pub(in crate::playback) fn drivers() -> Result<Vec<AsioDriver>, IoError> {
        ndms_io::asio::drivers()
    }

    /// An ASIO output's status and whether its driver changed the sample rate.
    pub(in crate::playback) fn driver_state(
        output: &Output,
        status: OutputStatus,
    ) -> Option<(OutputStatus, bool)> {
        output.asio()?;
        Some((status, output.driver_sample_rate_changed()))
    }

    /// Whether the device has asked for audio since it started.
    pub(in crate::playback) fn has_run(output: &Output) -> bool {
        output.status().callback_count > 0
    }

    /// Load the driver and narrow the requested pairs to the ones it offers.
    pub(in crate::playback) fn open(
        driver: &str,
        input_pair: u16,
        settings: &mut OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        let cue = settings.cue_pair.take();
        let mut negotiation = Output::negotiate_asio(driver, input_pair, settings)?;
        settings.cue_pair = cue
            .filter(|cue| negotiation.restore_asio_cue(*cue))
            .and(negotiation.config().cue_pair);
        settings.pair = negotiation.config().pair;
        Ok(negotiation)
    }

    pub(in crate::playback) fn exclusive(
        settings: &OutputSettings,
    ) -> Result<OutputNegotiation, IoError> {
        Output::negotiate_wasapi_exclusive(settings)
    }

    pub(in crate::playback) fn set_exclusive_pairs(
        negotiation: &mut OutputNegotiation,
        pairs: OutputPairs,
    ) -> Result<(), IoError> {
        negotiation.set_wasapi_output_pairs(pairs.main, pairs.cue)
    }

    /// Open the system default output with its own saved pairs.
    pub(in crate::playback) fn default_output(
        playback: &Playback,
        route: &mut OutputRoute,
    ) -> (Option<String>, Result<OutputNegotiation, IoError>) {
        let device = playback.restore_output_pairs(route);
        (device, Output::negotiate(&route.settings))
    }
}
