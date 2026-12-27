// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::MidiEventKind;

use crate::spool::{AudioFrame, Event};

const PEAKS: usize = 48;
const NOTES: usize = 128;

#[derive(Clone)]
pub struct PreviewNote {
    id: u64,
    channel: u8,
    pub pitch: u8,
    pub start: u64,
    pub end: Option<u64>,
}

/// Bounded view of accepted input for one live take. Times use the capture clock.
#[derive(Clone)]
pub struct TakePreview {
    track: usize,
    start: u64,
    end: u64,
    content: Content,
}

#[derive(Clone)]
enum Content {
    Audio {
        peaks: [f32; PEAKS],
        stride: u64,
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
            content: if let Some(channels) = channels {
                Content::Audio {
                    peaks: [0.0; PEAKS],
                    stride: 1,
                    stereo: channels == 2,
                }
            } else {
                Content::Midi(Vec::with_capacity(NOTES))
            },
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
            Content::Audio { .. } => &[],
        }
    }

    pub(crate) fn audio(&mut self, packet: &AudioFrame) -> bool {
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

    pub(crate) fn midi(&mut self, message: Event) -> bool {
        let Content::Midi(notes) = &mut self.content else {
            return false;
        };
        let Event::Midi { frame, event, .. } = message else {
            return false;
        };
        if event.track != self.track || frame < self.start {
            return false;
        }
        let channel = event.channel;
        let mut finish = |key: Option<(u8, u64)>| {
            let mut changed = false;
            for note in notes.iter_mut().filter(|note| {
                note.end.is_none()
                    && note.channel == channel
                    && key.is_none_or(|key| key == (note.pitch, note.id))
            }) {
                note.end = Some(frame.max(note.start));
                changed = true;
            }
            changed
        };
        match event.kind {
            MidiEventKind::NoteOn {
                note_id,
                pitch,
                velocity: 0.0,
            }
            | MidiEventKind::NoteOff { note_id, pitch, .. } => finish(Some((pitch, note_id))),
            MidiEventKind::NoteOn { note_id, pitch, .. } => {
                let ended = finish(Some((pitch, note_id)));
                if notes.len() >= NOTES {
                    return ended;
                }
                notes.push(PreviewNote {
                    id: note_id,
                    channel,
                    pitch,
                    start: frame,
                    end: None,
                });
                true
            }
            MidiEventKind::AllNotesOff
            | MidiEventKind::ControlChange {
                controller: 120 | 123,
                ..
            } => finish(None),
            _ => false,
        }
    }
}
