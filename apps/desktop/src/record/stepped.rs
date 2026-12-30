// SPDX-License-Identifier: AGPL-3.0-only

//! Lets a recording test move the transport itself and wait for background work to finish,
//! so that its result does not depend on how fast the machine runs.

use std::sync::mpsc;

use super::{Phase, RecordingState, capture};
use crate::Desktop;

/// More transport than any of these tests needs. Reaching it means that the state never came.
const MAX_BLOCKS: usize = 1_000;
/// The frames of one block.
pub(crate) const BLOCK: u64 = 512;
const CHANNELS: usize = 2;

pub(crate) struct SteppedClock {
    output: ndms_io::StepClock,
    channels: usize,
    heard: Vec<f32>,
}

/// The time of keyboard and gamepad input that is played now.
pub(crate) fn host_time() -> u64 {
    capture::host_time()
}

impl SteppedClock {
    pub(crate) fn connect(app: &mut Desktop) -> Self {
        Self::connect_at(app, 48_000)
    }

    pub(crate) fn connect_at(app: &mut Desktop, rate: u32) -> Self {
        let session = &app.workspace.as_ref().expect("open project").session;
        let output = app.playback.connect_stepped_test_clock_at(session, rate);
        Self::start(output, CHANNELS)
    }

    /// Play into a synthetic device with this many outputs.
    pub(crate) fn connect_device(app: &mut Desktop, id: &str, channels: u16) -> Self {
        let session = &app.workspace.as_ref().expect("open project").session;
        let output = app
            .playback
            .connect_stepped_test_device(session, id, channels);
        Self::start(output, usize::from(channels).max(1))
    }

    fn start(output: ndms_io::StepClock, channels: usize) -> Self {
        let mut clock = Self {
            output,
            channels,
            heard: Vec::new(),
        };
        clock.step();
        clock
    }

    /// The interleaved samples that the last step sent to the device.
    pub(crate) fn heard(&self) -> &[f32] {
        self.output.block()
    }

    /// Render blocks while the UI thread is busy, before it can look at the transport again.
    pub(crate) fn render(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.step();
        }
    }

    /// The left channel of every block since the clock was connected.
    pub(crate) fn heard_left(&self) -> &[f32] {
        &self.heard
    }

    /// Render one block. Keyboard and gamepad input reaches the same time.
    pub(crate) fn step(&mut self) {
        self.output.step();
        self.heard
            .extend(self.output.block().iter().step_by(self.channels));
        capture::set_host_time(Some(self.output.host_time()));
    }

    /// Step until `done` holds. Journals and graphs finish between blocks, however long they take.
    pub(crate) fn run_until(
        &mut self,
        app: &mut Desktop,
        expected: &str,
        mut done: impl FnMut(&mut Desktop) -> bool,
    ) {
        for _ in 0..MAX_BLOCKS {
            app.recording.wait_for_writers();
            app.playback.wait_for_prepared_graph();
            if done(app) {
                return;
            }
            self.step();
        }
        panic!(
            "{expected} did not happen in {MAX_BLOCKS} blocks: {:?}, {:?}",
            app.recording.message, app.playback.error
        );
    }
}

impl Drop for SteppedClock {
    fn drop(&mut self) {
        capture::set_host_time(None);
    }
}

/// Block until the worker answers, and leave its answer in place. A worker that ends without
/// one stays disconnected.
pub(crate) fn wait_for_result<T>(receiver: &mut mpsc::Receiver<T>) {
    if let Ok(result) = receiver.recv() {
        let (sender, ready) = mpsc::channel();
        let _ = sender.send(result);
        *receiver = ready;
    }
}

impl Desktop {
    /// Tick until the stopped take is sealed, or a save has ended. A stopped take ends by itself, and its writer
    /// always answers, so this does not need a time limit.
    pub(crate) fn finish_take(&mut self, ctx: &eframe::egui::Context) {
        while self.recording.capturing() {
            if let Phase::Capturing(capture) = &self.recording.phase {
                assert!(capture.stopping(), "{:?}", self.recording.message);
                capture.flush_writer();
            }
            self.recording.wait_for_writers();
            self.recording_tick(ctx);
        }
    }

    /// Tick the recording and seal a take that ends in this tick before the next one can land it.
    /// Returns true in that tick.
    #[cfg(any(
        target_os = "macos",
        all(target_os = "linux", target_pointer_width = "64")
    ))]
    pub(crate) fn recording_tick_until_take_ends(&mut self, ctx: &eframe::egui::Context) -> bool {
        let mut ended = None;
        self.recording_tick_with(ctx, super::Capture::start, |finalize, _| {
            let (send, receive) = mpsc::channel();
            ended = Some((finalize, send));
            receive
        });
        ended.is_some_and(|(finalize, send)| send.send(finalize.finish()).is_ok())
    }
}

impl RecordingState {
    /// Block until the writers have placed a started take, sealed every stopped one and saved.
    pub(super) fn wait_for_writers(&mut self) {
        if let Phase::Capturing(capture) = &self.phase {
            capture.wait_for_placement();
        }
        match &mut self.phase {
            Phase::Finishing(receiver, _) => wait_for_result(receiver),
            Phase::Saving(receiver, _) => wait_for_result(receiver),
            _ => {}
        }
        for receiver in self
            .joined_slots
            .iter_mut()
            .filter_map(|slot| slot.finishing())
        {
            wait_for_result(receiver);
        }
    }
}
