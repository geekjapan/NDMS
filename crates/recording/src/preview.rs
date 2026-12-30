// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::MidiEventKind;
use std::{collections::VecDeque, ops::Range, sync::Arc};

use crate::spool::{AudioFrame, Event};
use crate::wave::{Wave, WaveChannel};

const PEAKS: usize = 48;
const NOTES: usize = 128;
// Loop playback needs the preceding passes, including notes outside the current viewport.
const LOOP_NOTES: usize = 4096;
// Budget the key press, release and two expression/controller events per visible note.
// This cap only limits audition. The writer retains every accepted event for Stop.
const LOOP_EVENTS: usize = LOOP_NOTES * 4;

#[derive(Clone)]
pub struct PreviewNote {
    id: u64,
    pub channel: u8,
    pub velocity: f32,
    pub pitch: u8,
    pub start: u64,
    pub end: Option<u64>,
    pickup_start: u64,
    pickup_end: u64,
}

impl PreviewNote {
    pub fn start_sample(&self) -> i128 {
        i128::from(self.start) - i128::from(self.pickup_start)
    }

    pub fn end_sample(&self) -> Option<i128> {
        Some(i128::from(self.end?) - i128::from(self.pickup_end))
    }
}

/// Bounded view of accepted input for one live take. Times use the capture clock.
#[derive(Clone)]
pub struct TakePreview {
    track: usize,
    start: u64,
    end: u64,
    content: Content,
    note_limit: usize,
    pub(crate) replay: Option<Arc<VecDeque<Event>>>,
}

#[derive(Clone)]
enum Content {
    Audio {
        peaks: [f32; PEAKS],
        stride: u64,
        stereo: bool,
    },
    Wave {
        wave: Wave,
        stereo: bool,
    },
    Midi(Vec<PreviewNote>),
}

impl TakePreview {
    pub(crate) fn new(track: usize, start: u64, channels: Option<u16>) -> Self {
        Self {
            track,
            start,
            end: start,
            note_limit: NOTES,
            replay: None,
            content: if let Some(channels) = channels {
                Content::Audio {
                    peaks: [0.0; PEAKS],
                    stride: 1,
                    stereo: channels == 2,
                }
            } else {
                Content::Midi(Vec::new())
            },
        }
    }

    pub(crate) fn loop_midi(track: usize, start: u64) -> Self {
        Self {
            note_limit: LOOP_NOTES,
            replay: Some(Arc::default()),
            ..Self::new(track, start, None)
        }
    }

    /// An Arrangement take with the shape of each channel.
    pub(crate) fn wave(track: usize, start: u64, channels: u16) -> Self {
        Self {
            content: Content::Wave {
                wave: Wave::default(),
                stereo: channels == 2,
            },
            ..Self::new(track, start, None)
        }
    }

    /// Move an empty linear preview to the frame where its take starts.
    pub(crate) fn place(&mut self, start: u64) {
        if self.replay.is_none() {
            self.start = start;
            self.end = start;
        }
    }

    pub fn track(&self) -> usize {
        self.track
    }

    pub fn is_audio(&self) -> bool {
        matches!(self.content, Content::Audio { .. } | Content::Wave { .. })
    }

    /// A coarse shape that a remote controller shows for a Session slot.
    pub(crate) fn is_summary(&self) -> bool {
        matches!(self.content, Content::Audio { .. })
    }

    /// The capture frame after the last accepted sample of an Arrangement audio take.
    pub fn wave_end(&self) -> Option<u64> {
        (matches!(self.content, Content::Wave { .. }) && self.end > self.start).then_some(self.end)
    }

    pub fn is_stereo(&self) -> bool {
        match self.content {
            Content::Audio { stereo, .. } | Content::Wave { stereo, .. } => stereo,
            Content::Midi(_) => false,
        }
    }

    /// The lowest and the highest sample of an Arrangement audio take between two capture
    /// frames of one loop pass, or nothing where the pass has no sample.
    pub fn levels(
        &self,
        channel: WaveChannel,
        frames: Range<u64>,
        pass: Range<u64>,
    ) -> Option<[f32; 2]> {
        match &self.content {
            Content::Wave { wave, .. } => wave.levels(channel, frames, pass),
            Content::Audio { .. } | Content::Midi(_) => None,
        }
    }

    pub fn peaks(&self) -> &[f32] {
        let Content::Audio { peaks, stride, .. } = &self.content else {
            return &[];
        };
        &peaks[..(self.end - self.start).div_ceil(*stride) as usize]
    }

    pub fn notes(&self) -> &[PreviewNote] {
        match &self.content {
            Content::Midi(notes) => notes,
            Content::Audio { .. } | Content::Wave { .. } => &[],
        }
    }

    pub(crate) fn audio(&mut self, packet: &AudioFrame) -> bool {
        if let Content::Wave { wave, stereo } = &mut self.content {
            if packet.frame < self.start {
                return false;
            }
            wave.push(packet.frame, packet.samples, *stereo);
            self.end = packet.frame.saturating_add(1);
            return true;
        }
        let Content::Audio {
            peaks,
            stride,
            stereo,
        } = &mut self.content
        else {
            return false;
        };
        if packet.frame < self.start {
            return false;
        }
        let offset = packet.frame - self.start;
        while offset / *stride >= PEAKS as u64 {
            for i in 0..PEAKS / 2 {
                peaks[i] = peaks[i * 2].max(peaks[i * 2 + 1]);
            }
            peaks[PEAKS / 2..].fill(0.0);
            *stride *= 2;
        }
        let peak = &mut peaks[(offset / *stride) as usize];
        *peak = peak.max(packet.samples[0].abs());
        if *stereo {
            *peak = peak.max(packet.samples[1].abs());
        }
        self.end = packet.frame.saturating_add(1);
        true
    }

    pub(crate) fn latest_midi(&self, now: u64) -> Option<u64> {
        let events = self.replay.as_ref()?;
        if events.is_empty() {
            None
        } else if self.end <= now {
            Some(self.end)
        } else {
            // The writer can lead the transport snapshot by a callback.
            events.iter().map(|e| e.frame()).filter(|&f| f <= now).max()
        }
    }

    pub(crate) fn midi(&mut self, message: &Event) -> bool {
        let Content::Midi(notes) = &mut self.content else {
            return false;
        };
        let &Event::Midi {
            frame,
            event,
            pickup_frames,
        } = message
        else {
            return false;
        };
        if event.track != self.track || frame < self.start {
            return false;
        }
        // Only the journal writer mutates the history. UI snapshots can keep reading
        // an earlier batch while the playback worker folds its controller curves.
        if let Some(replay) = &mut self.replay {
            let events = Arc::make_mut(replay);
            if events.len() == LOOP_EVENTS {
                events.pop_front();
            }
            events.push_back(message.clone());
            self.end = self.end.max(frame);
        }
        let pickup = pickup_frames.unwrap_or(0);
        let sample = i128::from(frame) - i128::from(pickup);
        let channel = event.channel;
        let mut finish = |key: Option<(u8, u64)>| {
            let mut changed = false;
            for note in notes.iter_mut().filter(|note| {
                note.end.is_none()
                    && note.channel == channel
                    && key.is_none_or(|key| key == (note.pitch, note.id))
            }) {
                if sample >= note.start_sample() {
                    note.end = Some(frame);
                    note.pickup_end = pickup;
                } else {
                    note.end = Some(note.start);
                    note.pickup_end = note.pickup_start;
                }
                changed = true;
            }
            changed
        };
        let changed = match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => finish(Some((pitch, note_id))),
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity,
            } => {
                let ended = finish(Some((pitch, note_id)));
                if notes.len() >= self.note_limit {
                    let Some(oldest) = notes.iter().position(|note| note.end.is_some()) else {
                        return ended || self.replay.is_some();
                    };
                    notes.remove(oldest);
                }
                notes.push(PreviewNote {
                    id: note_id,
                    channel,
                    velocity,
                    pitch,
                    start: frame,
                    end: None,
                    pickup_start: pickup,
                    pickup_end: 0,
                });
                true
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::Controller {
                controller: 120 | 123,
                ..
            }
            | MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            } => finish(None),
            _ => false,
        };
        changed || self.replay.is_some()
    }
}
