// SPDX-License-Identifier: AGPL-3.0-only

//! Lets a recording test move the transport itself and wait for background work to finish,
//! so that its result does not depend on how fast the machine runs.

use std::sync::mpsc;

use eframe::egui::Context;

use super::{Capture, Phase, RecordingState, capture};
use crate::Desktop;

/// More transport than any of these tests needs. Reaching it means that the state never came.
const MAX_BLOCKS: usize = 1_000;
pub(crate) const BLOCK: u64 = 512;
const CHANNELS: usize = 2;

pub(crate) struct SteppedClock {
    output: ndms_io::StepClock,
    position: u64,
    // Frames of input. Unlike the transport, live input doesn't go back when a loop wraps.
    input: u64,
    heard: Vec<f32>,
}

impl SteppedClock {
    pub(crate) fn connect(app: &mut Desktop) -> Self {
        let session = &app.workspace.as_ref().expect("open project").session;
        let mut clock = Self {
            output: app.playback.connect_stepped_test_clock(session),
            position: 0,
            input: 0,
            heard: Vec::new(),
        };
        clock.step(app);
        clock
    }

    /// Render blocks while the UI thread is busy, before it can look at the transport again.
    pub(crate) fn render(&mut self, blocks: usize) {
        for _ in 0..blocks {
            self.block();
        }
    }

    fn block(&mut self) {
        self.output.step();
        self.heard
            .extend(self.output.output().iter().step_by(CHANNELS));
    }

    /// The left channel of every block since the clock was connected.
    pub(crate) fn heard(&self) -> &[f32] {
        &self.heard
    }

    /// Render one block. Keyboard and gamepad input reaches the same frame.
    pub(crate) fn step(&mut self, app: &mut Desktop) {
        self.block();
        let position = app.playback.test_clock_position();
        self.input += position.checked_sub(self.position).unwrap_or(BLOCK);
        self.position = position;
        capture::set_input_frame(Some(self.input));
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
            self.step(app);
        }
        panic!(
            "{expected} did not happen in {MAX_BLOCKS} blocks: {:?}, {:?}",
            app.recording.message, app.playback.error
        );
    }
}

impl Drop for SteppedClock {
    fn drop(&mut self) {
        capture::set_input_frame(None);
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
    /// Tick the recording and seal a take that ends in this tick before the next one can land it.
    /// Returns true in that tick.
    pub(crate) fn recording_tick_until_take_ends(&mut self, ctx: &Context) -> bool {
        let mut ended = None;
        self.recording_tick_with(ctx, Capture::start, |finalize, _| {
            let (send, receive) = mpsc::channel();
            ended = Some((finalize, send));
            receive
        });
        ended.is_some_and(|(finalize, send)| send.send(finalize.finish()).is_ok())
    }
}

impl RecordingState {
    /// Block until the writers have placed a started take and sealed every stopped one.
    pub(super) fn wait_for_writers(&mut self) {
        if let Phase::Capturing(capture) = &self.phase {
            capture.wait_for_placement();
        }
        if let Phase::Finishing(receiver, _) = &mut self.phase {
            wait_for_result(receiver);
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
