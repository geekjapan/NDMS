// SPDX-License-Identifier: AGPL-3.0-only
// Controller classification adapted from Nota ea4778c2. Copyright (c) 2026 Nota DAW Team and contributors.

use crate::midi_monitor::mapping::{Control, Kind, Signal};

use super::Encoder;
use super::arturia::is_minilab_wheel;
use super::high_resolution::{Address, Nrpn, nrpn_packet};

const GESTURE_IDLE_MS: i64 = 600;
const MAX_GESTURE_EVENTS: usize = 1024;

pub(super) struct Capture<T> {
    since: u64,
    last: Option<u64>,
    signals: Vec<Signal>,
    interrupted: bool,
    pub requested: Option<T>,
}

impl<T> Capture<T> {
    pub fn new(since: u64) -> Self {
        Self {
            since,
            last: None,
            signals: Vec::new(),
            interrupted: false,
            requested: None,
        }
    }

    pub fn record(&mut self, signal: Signal, timestamp: u64) {
        if self.interrupted
            || timestamp < self.since
            || self.last.is_some_and(|last| timestamp < last)
            || !signal.learnable()
        {
            return;
        }
        if self.last.is_some_and(|last| {
            ndms_io::midi_host_delta_frames(last, timestamp, 1000)
                .is_ok_and(|elapsed| elapsed >= GESTURE_IDLE_MS)
        }) {
            if self.requested.is_some() {
                self.interrupt();
                return;
            }
            self.signals.clear();
        }
        if self.signals.len() == MAX_GESTURE_EVENTS {
            self.interrupt();
            return;
        }
        self.last = Some(timestamp);
        self.signals.push(signal);
    }

    #[cfg(test)]
    pub fn timestamp(&self) -> u64 {
        self.last.unwrap_or(self.since)
    }

    pub fn active(&self) -> bool {
        !self.interrupted
    }

    pub fn interrupt(&mut self) {
        self.interrupted = true;
        self.requested = None;
    }

    pub fn looks_like_encoder(&self, address: Address, encoder: Encoder) -> bool {
        let Address::Plain(control) = address else {
            return true;
        };
        if control.kind == Kind::Note {
            return false;
        }
        if encoder != Encoder::Absolute {
            return true;
        }
        let mut distinct = [false; 128];
        for signal in &self.signals {
            distinct[usize::from(signal.feedback_value())] = true;
        }
        distinct.iter().filter(|&&seen| seen).count() >= 3
    }

    pub fn settled(&self, now: u64) -> bool {
        self.last.is_some_and(|last| {
            ndms_io::midi_host_delta_frames(last, now, 1000)
                .is_ok_and(|elapsed| elapsed >= GESTURE_IDLE_MS)
        })
    }

    pub fn candidate(&self, port: &str) -> Candidate {
        if self.interrupted {
            Candidate::Interrupted
        } else {
            classify(&self.signals, port)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Candidate {
    Empty,
    Single(Address, Option<Encoder>),
    Multiple,
    Interrupted,
}

pub(super) fn classify(signals: &[Signal], port: &str) -> Candidate {
    let Some(first) = signals.first() else {
        return Candidate::Empty;
    };
    let Control {
        kind,
        channel,
        number,
    } = first.control;
    if signals
        .iter()
        .any(|signal| (signal.control.kind, signal.control.channel) != (kind, channel))
    {
        return Candidate::Multiple;
    }
    if kind == Kind::Note {
        return if signals.iter().all(|signal| signal.control == first.control) {
            Candidate::Single(first.control.into(), Some(Encoder::Absolute))
        } else {
            Candidate::Multiple
        };
    }

    let mut counts = [0; 120];
    for signal in signals {
        counts[usize::from(signal.control.number)] += 1;
    }
    let unique = counts.iter().filter(|&&count| count != 0).count();
    if unique > 1
        && counts[98..=101].iter().any(|&count| count != 0)
        && counts
            .iter()
            .enumerate()
            .all(|(i, &count)| count == 0 || nrpn_packet(i as u8))
    {
        return classify_nrpn(signals, channel);
    }

    if unique == 2 && number < 64 {
        let coarse = number % 32;
        if counts[usize::from(coarse)] != 0 && counts[usize::from(coarse + 32)] != 0 {
            return Candidate::Single(
                Address::Cc14 {
                    channel,
                    number: coarse,
                },
                Some(Encoder::Absolute),
            );
        }
    }
    if unique != 1 {
        return Candidate::Multiple;
    }
    let values: Vec<_> = signals
        .iter()
        .map(|signal| signal.feedback_value())
        .collect();
    Candidate::Single(
        first.control.into(),
        encoder(&values, port, channel, number),
    )
}

fn classify_nrpn(signals: &[Signal], channel: u8) -> Candidate {
    let mut state = Nrpn::default();
    let mut awaiting_data = false;
    let mut parameter = None;
    for signal in signals {
        let number = signal.control.number;
        let value = signal.feedback_value();
        if state.select(number, value) {
            awaiting_data = matches!(number, 98 | 99);
        } else if matches!(number, 6 | 96 | 97)
            && let Some(selected) = state.parameter()
        {
            if parameter.is_some_and(|previous| previous != selected) {
                return Candidate::Multiple;
            }
            parameter = Some(selected);
            awaiting_data = false;
        }
    }
    if awaiting_data {
        return Candidate::Empty;
    }
    parameter.map_or(Candidate::Empty, |parameter| {
        Candidate::Single(
            Address::Nrpn { channel, parameter },
            Some(Encoder::Absolute),
        )
    })
}

fn encoder(values: &[u8], port: &str, channel: u8, number: u8) -> Option<Encoder> {
    if is_minilab_wheel(port, channel, number) && values.iter().all(|v| matches!(v, 65 | 62)) {
        return Some(Encoder::OffsetDirection);
    }
    let mut distinct = [false; 128];
    for &value in values {
        distinct[usize::from(value)] = true;
    }
    let distinct = distinct.into_iter().filter(|seen| *seen).count();
    if !(1..=8).contains(&distinct)
        || values
            .iter()
            .any(|v| !matches!(v, 1..=15 | 49..=79 | 113..=127))
    {
        return Some(Encoder::Absolute);
    }
    if distinct >= 6 {
        let ups = values.windows(2).filter(|pair| pair[0] < pair[1]).count();
        let downs = values.windows(2).filter(|pair| pair[0] > pair[1]).count();
        if ups.max(downs) >= values.len() / 2 {
            return Some(Encoder::Absolute);
        }
    }

    let band = |v| match v {
        1..=15 => 0,
        49..=63 => 1,
        64..=79 => 2,
        _ => 3,
    };
    let split = values
        .iter()
        .position(|&value| band(value) != band(values[0]))?;
    let (right, left) = values.split_at(split);
    if right.iter().all(|v| matches!(v, 1..=15)) {
        if left.iter().all(|v| matches!(v, 113..=127)) {
            return Some(Encoder::Twos);
        }
        if left.iter().all(|v| matches!(v, 65..=79)) {
            return Some(Encoder::SignBit);
        }
    }
    if right.iter().all(|v| matches!(v, 65..=79)) && left.iter().all(|v| matches!(v, 49..=63)) {
        return Some(Encoder::Offset);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1055_profile_learning_suggests_only_consistent_relative_encoders() {
        for (port, channel, number, values, expected) in [
            (
                "Synthetic",
                0,
                16,
                &[1, 2, 127, 126][..],
                Some(Encoder::Twos),
            ),
            ("Synthetic", 0, 16, &[1, 2, 65, 66], Some(Encoder::SignBit)),
            ("Synthetic", 0, 16, &[65, 66, 63, 62], Some(Encoder::Offset)),
            ("Synthetic", 0, 16, &[1, 1, 1], None),
            ("Synthetic", 0, 16, &[127, 127, 1, 1], None),
            ("Synthetic", 0, 16, &[1, 1, 127, 65], None),
            (
                "Synthetic",
                0,
                16,
                &[1, 2, 3, 4, 5, 6],
                Some(Encoder::Absolute),
            ),
            (
                "Synthetic",
                0,
                16,
                &[0, 15, 63, 127],
                Some(Encoder::Absolute),
            ),
            (
                "MiniLab 3 MIDI",
                0,
                28,
                &[65, 62],
                Some(Encoder::OffsetDirection),
            ),
            ("MiniLab 3 MIDI", 1, 28, &[65, 62], Some(Encoder::Offset)),
        ] {
            let control = Control {
                kind: Kind::Cc,
                channel,
                number,
            };
            let signals = values
                .iter()
                .map(|&value| Signal {
                    control,
                    value: f64::from(value) / 127.0,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                classify(&signals, port),
                Candidate::Single(control.into(), expected)
            );
        }
    }
}
