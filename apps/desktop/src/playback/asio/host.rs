// SPDX-License-Identifier: AGPL-3.0-only

//! The calls that read the driver registry or open hardware. Tests script them.

use super::*;

pub(super) fn drivers() -> Result<Vec<AsioDriver>, IoError> {
    ndms_io::asio::drivers()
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

/// Open the system default output with its own saved pairs.
pub(super) fn default_output(
    playback: &Playback,
    route: &mut OutputRoute,
) -> (Option<String>, Result<OutputNegotiation, IoError>) {
    let device = playback.restore_output_pairs(route);
    (device, Output::negotiate(&route.settings))
}
