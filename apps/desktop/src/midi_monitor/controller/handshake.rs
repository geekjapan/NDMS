// SPDX-License-Identifier: AGPL-3.0-only
// Identification and setup order follow Nota's ControllerService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

//! What an opened output says to its device before and after the lights and rings.

use std::time::{Duration, Instant};

use ndms_io::MidiIdentity;

use super::super::profiles::{Profile, Setup};
use super::{Controller, Feedback, FeedbackOutput, append_reply};

/// How long a device may take to say what it is before its port name decides.
const REPLY_TIME: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Handshake {
    waiting_until: Option<Instant>,
    /// The profile whose setup the device is in.
    entered: Option<(String, Setup)>,
}

impl Handshake {
    /// Takes the device out of the old profile's setup and into the new one's. The answer is
    /// whether anything was sent.
    pub fn sync<E>(
        &mut self,
        wanted: Option<&Profile>,
        mut send: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<bool, E> {
        let wanted = wanted.filter(|profile| !profile.setup.is_empty());
        let same = match (&self.entered, wanted) {
            (None, None) => true,
            (Some((id, setup)), Some(profile)) => *id == profile.id && *setup == profile.setup,
            _ => false,
        };
        if same {
            return Ok(false);
        }
        if let Some((_, setup)) = self.entered.take() {
            for message in &setup.release {
                send(message)?;
            }
        }
        if let Some(profile) = wanted {
            let (_, setup) = self
                .entered
                .insert((profile.id.clone(), profile.setup.clone()));
            for message in &setup.init {
                send(message)?;
            }
        }
        Ok(true)
    }
}

impl Controller {
    /// Opens the approved output and asks the device behind it what it is.
    pub(super) fn start_feedback(&mut self, output: FeedbackOutput, now: Instant) {
        let mut feedback = Feedback::new(output);
        if feedback
            .output
            .send_protocol(&MidiIdentity::REQUEST)
            .is_ok()
        {
            feedback.handshake.waiting_until = Some(now + REPLY_TIME);
        }
        self.feedback = Some(feedback);
        self.error = None;
    }

    pub(super) fn identify(&mut self, reply: MidiIdentity) {
        if let Some(feedback) = &mut self.feedback
            && feedback.handshake.waiting_until.take().is_some()
        {
            self.identity_changed = self.profile.identity.as_ref() != Some(&reply);
            self.profile.identity = Some(reply);
        }
    }

    /// A new identity can call for another profile, so the owner of the catalog matches again.
    pub(in crate::midi_monitor) fn take_identity_change(&mut self) -> bool {
        std::mem::take(&mut self.identity_changed)
    }

    pub(super) fn sync_setup(&mut self, now: Instant) {
        let wanted =
            self.profile.active.as_deref().filter(|_| {
                (self.input.is_some() || self.test.is_some()) && !self.listening_paused
            });
        if let Some(test) = &mut self.test {
            let reply = &mut test.reply;
            let Ok(sent) = test.handshake.sync(wanted, |bytes| {
                append_reply(reply, bytes);
                Ok::<(), std::convert::Infallible>(())
            });
            if sent {
                test.sent = Default::default();
            }
        }
        let Some(feedback) = &mut self.feedback else {
            return;
        };
        if feedback
            .handshake
            .waiting_until
            .is_some_and(|until| now < until)
        {
            return;
        }
        feedback.handshake.waiting_until = None;
        let output = &mut feedback.output;
        match feedback
            .handshake
            .sync(wanted, |bytes| output.send_protocol(bytes))
        {
            // The device may have cleared its lights, so all of them are sent again.
            Ok(true) => {
                self.recent_feedback = std::mem::take(&mut feedback.sent);
                feedback.surface.invalidate();
            }
            Ok(false) => {}
            Err(error) => {
                self.stop_feedback();
                self.error = Some(format!("MIDI feedback stopped: {error}"));
            }
        }
    }
}
