// SPDX-License-Identifier: AGPL-3.0-only

use ndms_io::{InputClock, InputStatus, IoError};
use ndms_recording::InputTime;

/// A device input beside the clock of its take. The device may run at another rate, so its
/// status is read here in the take's frames.
pub(super) struct Input {
    stream: ndms_io::Input,
    time: InputTime,
}

impl Input {
    pub(super) fn new(stream: ndms_io::Input, time: InputTime) -> Self {
        Self { stream, time }
    }

    pub(super) fn status(&self) -> InputStatus {
        on_clock(self.stream.status(), self.time)
    }

    pub(super) fn stop(self) -> Result<InputStatus, IoError> {
        Ok(on_clock(self.stream.stop()?, self.time))
    }
}

/// Losses stay in the frames that the device counts.
fn on_clock(status: InputStatus, time: InputTime) -> InputStatus {
    InputStatus {
        next_frame: time.clock_frame(status.next_frame),
        clock: status.clock.map(|clock| InputClock {
            frame: time.clock_frame(clock.frame),
            ..clock
        }),
        ..status
    }
}
