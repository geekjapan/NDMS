// SPDX-License-Identifier: AGPL-3.0-only

//! The calls that read the driver registry or reach hardware. Tests script them.

use super::*;
use ndms_io::{AsioDriver, IoError, OutputStatus};

pub(super) fn drivers() -> Result<Vec<AsioDriver>, IoError> {
    ndms_io::asio::drivers()
}

/// An ASIO output's status and whether its driver changed the sample rate.
pub(super) fn driver_state(output: &Output, status: OutputStatus) -> Option<(OutputStatus, bool)> {
    output.asio()?;
    Some((status, output.driver_sample_rate_changed()))
}

/// Whether the device has asked for audio since it started.
pub(super) fn has_run(output: &Output) -> bool {
    output.status().callback_count > 0
}

/// Load the driver and narrow the requested pairs to the ones it offers.
pub(super) fn open(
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

pub(super) fn devices() -> Result<Vec<AudioDeviceInfo>, IoError> {
    ndms_io::enumerate_audio()
}

pub(super) fn exclusive(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
    Output::negotiate_wasapi_exclusive(settings)
}

pub(super) fn set_exclusive_pairs(
    negotiation: &mut OutputNegotiation,
    pairs: OutputPairs,
) -> Result<(), IoError> {
    negotiation.set_wasapi_output_pairs(pairs.main, pairs.cue)
}

pub(super) fn shared(settings: &OutputSettings) -> Result<OutputNegotiation, IoError> {
    Output::negotiate(settings)
}

/// Open the system default output with its own saved pairs.
pub(super) fn default_output(
    playback: &Playback,
    route: &mut OutputRoute,
) -> (Option<String>, Result<OutputNegotiation, IoError>) {
    let device = playback.restore_output_pairs(route);
    (device, Output::negotiate(&route.settings))
}
