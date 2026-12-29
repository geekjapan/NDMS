// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
use crate::{IoError, OutputSettings};
use std::cmp::Reverse;

pub(super) const MAX_OUTPUT_CHANNELS: u16 = 64;

pub(super) fn cpal_layouts<T: Copy>(
    default: Option<T>,
    supported: impl Iterator<Item = T>,
    rank: impl Fn(&T) -> (u16, bool, bool),
) -> Vec<T> {
    let mut layouts: Vec<_> = default.into_iter().chain(supported).collect();
    layouts.sort_by_key(|config| {
        let (channels, other_format, not_f32) = rank(config);
        (Reverse(channels), other_format, not_f32)
    });
    layouts.dedup_by_key(|config| rank(config).0);
    layouts
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn wasapi_layouts(settings: &OutputSettings, limit: u16) -> impl Iterator<Item = u16> {
    (1..=limit.min(MAX_OUTPUT_CHANNELS))
        .rev()
        .filter(|&width| settings.stream_pairs(width).is_ok())
}

#[cfg(any(test, all(windows, target_pointer_width = "64")))]
pub(super) fn initialize_wasapi_layout<T>(
    mut attempt: impl FnMut(u16) -> Result<(u16, Result<T, IoError>), IoError>,
) -> Result<T, IoError> {
    let mut limit = MAX_OUTPUT_CHANNELS;
    let mut previous_failure = None;
    loop {
        match attempt(limit) {
            Ok((_, Ok(value))) => return Ok(value),
            Ok((selected, Err(error))) => {
                previous_failure = Some(error);
                limit = selected.saturating_sub(1);
            }
            Err(IoError::UnsupportedOutputConfig) => {
                return Err(previous_failure.unwrap_or(IoError::UnsupportedOutputConfig));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChannelPair;

    #[test]
    fn cpal_orders_compatible_widths_from_widest_to_stereo() {
        let default = (2, false, false);
        let layouts = [(4, false, false), (8, true, true), (8, true, false)];
        assert_eq!(
            cpal_layouts(Some(default), layouts.into_iter(), |layout| *layout),
            [(8, true, false), (4, false, false), default]
        );
        assert_eq!(
            cpal_layouts(Some(default), std::iter::empty(), |layout| *layout),
            [default]
        );
        assert!(
            cpal_layouts(None, std::iter::empty(), |layout: &(u16, bool, bool)| {
                *layout
            })
            .is_empty()
        );
    }

    #[test]
    fn cpal_opens_four_channels_when_eight_fails_and_stereo_is_the_default() {
        use crate::{
            OutputProblem,
            cpal_startup::{Startup, try_layouts},
        };

        let mut tried = Vec::new();
        let layouts = cpal_layouts(Some(2), [2, 4, 8].into_iter(), |width| {
            (*width, false, false)
        });
        let selected = try_layouts(&layouts, 23, |width, counters, render| {
            tried.push(width);
            let (mut startup, mut callback) = Startup::new(counters);
            if width == 8 {
                startup.counters.invalidate(OutputProblem::Backend);
            }
            startup.attach(render)?;
            assert!(startup.problem().is_none());
            assert_eq!(callback.pop().unwrap(), 23);
            Ok(width)
        })
        .unwrap();

        assert_eq!(selected, 4);
        assert_eq!(tried, [8, 4]);
    }

    #[test]
    fn exclusive_initialize_retries_a_smaller_layout_that_still_carries_cue() {
        let settings = OutputSettings {
            cue_pair: Some(ChannelPair { left: 4, right: 5 }),
            ..Default::default()
        };
        let mut tried = Vec::new();
        let width = initialize_wasapi_layout(|limit| {
            let width = wasapi_layouts(&settings, limit)
                .find(|width| [2, 6, 8].contains(width))
                .ok_or(IoError::UnsupportedOutputConfig)?;
            tried.push(width);
            let initialized = if width == 8 {
                Err(crate::backend_error(
                    "initialize output",
                    "synthetic failure",
                ))
            } else {
                Ok(width)
            };
            Ok((width, initialized))
        })
        .unwrap();
        assert_eq!(width, 6);
        assert_eq!(tried, [8, 6]);
    }

    #[test]
    fn exclusive_layouts_find_the_largest_supported_width_and_keep_explicit_routes() {
        let mut settings = OutputSettings::default();
        let available = [2, 7, 24, 65];
        let find = |settings: &OutputSettings, limit| {
            wasapi_layouts(settings, limit).find(|width| available.contains(width))
        };
        assert_eq!(find(&settings, u16::MAX), Some(24));
        assert_eq!(find(&settings, 8), Some(7));
        assert_eq!(find(&settings, 2), Some(2));
        assert_eq!(find(&settings, 1), None);
        assert_eq!(wasapi_layouts(&settings, 1).next(), Some(1));

        settings.pair = ChannelPair { left: 8, right: 6 };
        settings.cue_pair = Some(ChannelPair {
            left: 17,
            right: 22,
        });
        assert_eq!(find(&settings, u16::MAX), Some(24));
        assert_eq!(find(&settings, 8), None);
        settings.cue_pair = Some(ChannelPair { left: 17, right: 8 });
        assert_eq!(find(&settings, u16::MAX), None);
    }
}
