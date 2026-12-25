// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MIDI stream rules follow Nota ea4778c2.

pub(super) const MAX_SYSEX: usize = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ChannelMessage {
    pub status: u8,
    pub channel: u8,
    pub first: u8,
    pub second: u8,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Message {
    Channel(ChannelMessage),
    SysEx(Vec<u8>),
}

#[derive(Default)]
pub(super) struct Parser {
    status: u8,
    first: Option<u8>,
    sysex: Option<Vec<u8>>,
    overflow: bool,
}

impl Parser {
    pub fn push(&mut self, byte: u8) -> Option<Message> {
        if byte >= 0xf8 {
            return None;
        }
        if let Some(sysex) = &mut self.sysex {
            if byte == 0xf7 {
                let mut message = self.sysex.take().expect("active SysEx");
                if self.overflow {
                    return None;
                }
                message.push(byte);
                return Some(Message::SysEx(message));
            }
            if byte < 0x80 {
                if sysex.len() < MAX_SYSEX - 1 {
                    sysex.push(byte);
                } else {
                    self.overflow = true;
                }
                return None;
            }
            self.sysex = None;
        }
        match byte {
            0xf0 => {
                self.status = 0;
                self.first = None;
                self.overflow = false;
                self.sysex = Some(vec![byte]);
                None
            }
            0x80..=0xf7 => {
                self.status = if byte < 0xf0 { byte } else { 0 };
                self.first = None;
                None
            }
            _ => {
                let status = self.status & 0xf0;
                let (first, second) = match status {
                    0xc0 => return None,
                    0xd0 => (byte, 0),
                    0x80..=0xe0 => match self.first.take() {
                        Some(first) => (first, byte),
                        None => {
                            self.first = Some(byte);
                            return None;
                        }
                    },
                    _ => return None,
                };
                Some(Message::Channel(ChannelMessage {
                    status,
                    channel: self.status & 0x0f,
                    first,
                    second,
                }))
            }
        }
    }
}

/// Complete wire messages are required for output. Running status is allowed on input.
pub(super) fn output_messages<'a>(
    mut data: &'a [u8],
    mut emit: impl FnMut(&'a [u8]),
) -> Option<()> {
    if data.is_empty() {
        return None;
    }
    while let Some(&status) = data.first() {
        let length = match status {
            0x80..=0xbf | 0xe0..=0xef | 0xf2 => 3,
            0xc0..=0xdf | 0xf1 | 0xf3 => 2,
            0xf0 => data.iter().position(|&byte| byte == 0xf7)? + 1,
            0xf6 | 0xf8..=0xff => 1,
            _ => return None,
        };
        let (message, next) = data.split_at_checked(length)?;
        let end = if status == 0xf0 { length - 1 } else { length };
        if message[1..end].iter().any(|&byte| byte >= 0x80) {
            return None;
        }
        emit(message);
        data = next;
    }
    Some(())
}
