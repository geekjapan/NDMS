// SPDX-License-Identifier: AGPL-3.0-only

//! What opening an output does with the hardware clock and buffer size that the user chose.

use crate::{IoError, verify_setting};

/// The rate to set on the device before it starts (CoreAudioDriver_mac.mm:131-138). The output
/// unit converts when the device keeps its own rate, as Bluetooth devices always do.
pub(super) fn rate_to_set(
    requested: Option<u32>,
    nominal: u32,
    bluetooth: impl FnOnce() -> bool,
    available: impl FnOnce() -> Vec<[f64; 2]>,
) -> Option<u32> {
    // CoreAudioDevice_mac.h:49
    let offers = |rate| {
        available()
            .iter()
            .any(|[min, max]| (min - 0.5..=max + 0.5).contains(&f64::from(rate)))
    };
    requested.filter(|&rate| rate != nominal && !bluetooth() && offers(rate))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    /// Inspect only. The device must already use the size.
    Match,
    /// The user picked the size now, so a device that refuses it is an error.
    Change,
    /// Playback with a saved size. Ask the device on every open, then use the size it keeps.
    Prefer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HardwareBuffer {
    Keep,
    Match(u32),
    Change { previous: u32, requested: u32 },
    Prefer(u32),
}

impl HardwareBuffer {
    /// `check` reports why the device cannot take the size. Only an explicit change asks.
    pub(super) fn prepare(
        intent: Intent,
        requested: Option<u32>,
        current: Option<u32>,
        check: impl FnOnce(u32) -> Result<(), IoError>,
    ) -> Result<Self, IoError> {
        let Some(frames) = requested else {
            return Ok(Self::Keep);
        };
        match intent {
            Intent::Prefer => Ok(Self::Prefer(frames)),
            Intent::Change if current != requested => {
                let previous = current.ok_or(IoError::UnknownSetting("buffer frames"))?;
                check(frames)?;
                Ok(Self::Change {
                    previous,
                    requested: frames,
                })
            }
            _ => {
                verify_setting("buffer frames", requested, current)?;
                Ok(Self::Match(frames))
            }
        }
    }

    /// The largest buffer the device may use after the start.
    pub(super) fn prepared_frames(self, current: Option<u32>) -> Option<u32> {
        match self {
            Self::Keep => current,
            Self::Match(frames)
            | Self::Change {
                requested: frames, ..
            } => Some(frames),
            Self::Prefer(frames) => Some(current.map_or(frames, |current| current.max(frames))),
        }
    }

    /// Another application can change the device between the inspection and the start.
    pub(super) fn verify_unchanged(self, current: Option<u32>) -> Result<(), IoError> {
        let expected = match self {
            Self::Keep | Self::Prefer(_) => None,
            Self::Match(frames)
            | Self::Change {
                previous: frames, ..
            } => Some(frames),
        };
        verify_setting("buffer frames", expected, current)
    }

    /// This application changed the device clock after the inspection.
    pub(super) fn device_changed(&mut self, current: Option<u32>) {
        if let (Self::Change { previous, .. }, Some(current)) = (self, current) {
            *previous = current;
        }
    }

    /// Set the size, then start the stream. `start` receives the size it must verify.
    /// A failed start puts the previous size back.
    pub(super) fn start<T>(
        self,
        read: impl Fn() -> Option<u32>,
        mut set: impl FnMut(u32) -> Result<(), IoError>,
        start: impl FnOnce(Option<u32>) -> Result<T, IoError>,
    ) -> Result<T, IoError> {
        match self {
            Self::Keep => start(None),
            Self::Match(frames) => start(Some(frames)),
            Self::Prefer(frames) => {
                let previous = read();
                if previous != Some(frames) {
                    // CoreAudioDriver_mac.mm:139 ignores a refusal and reads the size back.
                    let _ = set(frames);
                }
                start(None).inspect_err(|_| {
                    if let Some(previous) = previous.filter(|_| read() != previous) {
                        let _ = set(previous);
                    }
                })
            }
            Self::Change {
                previous,
                requested,
            } => {
                verify_setting("buffer frames", Some(previous), read())?;
                let error = match set(requested).and_then(|()| start(Some(requested))) {
                    Ok(result) => return Ok(result),
                    Err(error) => error,
                };
                match set(previous) {
                    Ok(()) => Err(error),
                    Err(rollback) => Err(crate::backend_error(
                        "change buffer size",
                        format!("{error}; restoring {previous} frames failed: {rollback}"),
                    )),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A device that rounds to a multiple of 64 and refuses fewer than 64 frames.
    struct Device(Cell<u32>);

    impl Device {
        fn set(&self, frames: u32) -> Result<(), IoError> {
            if frames < 64 {
                return Err(crate::backend_error("set buffer size", "refused"));
            }
            self.0.set(frames.next_multiple_of(64));
            verify_setting("buffer frames", Some(frames), Some(self.0.get()))
        }

        /// Open with `requested` and return the size the stream reports.
        fn open(&self, intent: Intent, requested: u32) -> Result<u32, IoError> {
            let current = Some(self.0.get());
            let plan = HardwareBuffer::prepare(intent, Some(requested), current, |_| Ok(()))?;
            plan.verify_unchanged(Some(self.0.get()))?;
            let prepared = plan.prepared_frames(current).unwrap();
            let actual = plan.start(
                || Some(self.0.get()),
                |frames| self.set(frames),
                |exact| {
                    verify_setting("buffer frames", exact, Some(self.0.get()))?;
                    Ok(self.0.get())
                },
            )?;
            assert!(actual <= prepared.next_multiple_of(64));
            Ok(actual)
        }
    }

    #[test]
    fn f0033_opening_sets_the_chosen_rate_on_a_device_that_offers_it() {
        let card = || vec![[44_100.0; 2], [48_000.0; 2], [88_200.0, 96_000.0]];
        let set = |requested, bluetooth| rate_to_set(requested, 48_000, || bluetooth, card);
        assert_eq!(set(Some(96_000), false), Some(96_000));
        assert_eq!(set(Some(44_100), false), Some(44_100));
        assert_eq!(set(Some(96_000), true), None);
        assert_eq!(set(Some(48_000), false), None);
        assert_eq!(set(Some(192_000), false), None);
        assert_eq!(set(None, false), None);
    }

    // CoreAudioDriver_mac.mm:139-144 sets the size on every open without checking the result,
    // and :221-229 reports the size that the device then uses.
    #[test]
    fn f0033_playback_applies_the_saved_buffer_on_every_open_and_accepts_the_devices_size() {
        // A new launch finds the size another application or the system chose.
        let device = Device(Cell::new(512));
        assert_eq!(device.open(Intent::Prefer, 128).unwrap(), 128);
        device.0.set(1024);
        assert_eq!(device.open(Intent::Prefer, 128).unwrap(), 128);
        // The device rounds the size or keeps its own.
        assert_eq!(device.open(Intent::Prefer, 100).unwrap(), 128);
        assert_eq!(device.open(Intent::Prefer, 32).unwrap(), 128);
    }

    #[test]
    fn f0033_failed_playback_start_restores_the_buffer_of_other_applications() {
        let device = Device(Cell::new(512));
        let current = Some(device.0.get());
        let plan = HardwareBuffer::prepare(Intent::Prefer, Some(128), current, |_| Ok(())).unwrap();
        assert_eq!(plan.prepared_frames(current), Some(512));
        let result: Result<(), _> = plan.start(
            || Some(device.0.get()),
            |frames| device.set(frames),
            |_| {
                assert_eq!(device.0.get(), 128);
                Err(IoError::UnsupportedOutputConfig)
            },
        );
        assert!(matches!(result, Err(IoError::UnsupportedOutputConfig)));
        assert_eq!(device.0.get(), 512);
    }

    #[test]
    fn explicit_buffer_change_checks_original_value_and_restores_on_start_failure() {
        let device = Device(Cell::new(256));
        let change =
            HardwareBuffer::prepare(Intent::Change, Some(64), Some(256), |_| Ok(())).unwrap();
        let start = |result: fn() -> Result<(), IoError>| {
            change.start(
                || Some(device.0.get()),
                |frames| device.set(frames),
                |exact| {
                    assert_eq!((exact, device.0.get()), (Some(64), 64));
                    result()
                },
            )
        };
        device.0.set(128);
        assert!(matches!(
            start(|| Ok(())),
            Err(IoError::SettingMismatch { .. })
        ));
        assert_eq!(device.0.get(), 128);

        device.0.set(256);
        assert!(matches!(
            start(|| Err(IoError::UnsupportedOutputConfig)),
            Err(IoError::UnsupportedOutputConfig)
        ));
        assert_eq!(device.0.get(), 256);
        start(|| Ok(())).unwrap();
        assert_eq!(device.0.get(), 64);

        // A clock change by this application is no conflict.
        let mut change =
            HardwareBuffer::prepare(Intent::Change, Some(128), Some(64), |_| Ok(())).unwrap();
        device.0.set(256);
        change.device_changed(Some(256));
        change
            .start(
                || Some(device.0.get()),
                |frames| device.set(frames),
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(device.0.get(), 128);

        // The user hears about a size that the device refuses.
        assert!(device.open(Intent::Change, 100).is_err());
        assert!(device.open(Intent::Change, 32).is_err());
        assert!(matches!(
            device.open(Intent::Match, 512),
            Err(IoError::SettingMismatch { .. })
        ));
    }
}
