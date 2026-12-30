// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// MPE processing follows Nota ea4778c2.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChannelMessage {
    pub status: u8,
    pub channel: u8,
    pub first: u8,
    pub second: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Performance {
    On {
        pitch: u8,
        velocity: u8,
    },
    Off {
        pitch: u8,
        velocity: u8,
    },
    Expression {
        pitch: u8,
        dimension: u8,
        value: f32,
    },
    Controller {
        controller: u8,
        value: f32,
    },
}

#[derive(Clone, Copy)]
struct Channel {
    held: u128,
    range: u8,
    rpn: [u8; 2],
    expression: [f32; 3],
}

#[derive(Clone)]
pub struct Mpe {
    channels: [Channel; 16],
    enabled: bool,
    zones: [u8; 2],
}

impl Mpe {
    pub fn new(enabled: bool, range: u8) -> Self {
        Self {
            enabled,
            zones: [15, 0],
            channels: [Channel {
                held: 0,
                range: range.clamp(1, 96),
                rpn: [127, 127],
                expression: [0.0, 0.0, 0.5],
            }; 16],
        }
    }

    fn zone(&self, channel: u8) -> Option<usize> {
        if !self.enabled {
            None
        } else if channel > 0 && channel <= self.zones[0] {
            Some(0)
        } else if channel < 15 && channel >= 15 - self.zones[1] {
            Some(1)
        } else {
            None
        }
    }

    pub fn holds_note(&self, channel: u8, pitch: u8) -> bool {
        self.channels[usize::from(channel)].held & (1u128 << pitch) != 0
    }

    pub fn clear_notes(&mut self, channel: u8) -> u128 {
        std::mem::take(&mut self.channels[usize::from(channel)].held)
    }

    pub fn clear_all_notes(&mut self) {
        for channel in &mut self.channels {
            channel.held = 0;
        }
    }

    pub fn message(&mut self, message: ChannelMessage, mut emit: impl FnMut(Performance)) {
        use Performance::*;
        let ChannelMessage {
            status,
            channel,
            first,
            second,
        } = message;
        if channel >= 16 || first >= 128 || second >= 128 {
            return;
        }
        let zone = self.zone(channel);
        let index = usize::from(channel);
        let state = &mut self.channels[index];
        let norm = |value| f32::from(value) / 127.0;
        let expression = match status {
            0x90 if second > 0 => {
                state.held |= 1u128 << first;
                emit(On {
                    pitch: first,
                    velocity: second,
                });
                if zone.is_some() {
                    for (dimension, value) in state.expression.into_iter().enumerate() {
                        let value = if dimension == 0 {
                            value * f32::from(state.range)
                        } else {
                            value
                        };
                        emit(Expression {
                            pitch: first,
                            dimension: dimension as u8,
                            value,
                        });
                    }
                }
                return;
            }
            0x80 | 0x90 => {
                state.held &= !(1u128 << first);
                emit(Off {
                    pitch: first,
                    velocity: second,
                });
                return;
            }
            0xa0 => {
                emit(Expression {
                    pitch: first,
                    dimension: 1,
                    value: norm(second),
                });
                return;
            }
            0xe0 => {
                let raw = i32::from(second) * 128 + i32::from(first);
                (0, 128, ((raw - 8192) as f32 / 8191.0).clamp(-1.0, 1.0))
            }
            0xd0 => (1, 129, norm(first)),
            0xb0 if first == 74 => (2, 74, norm(second)),
            0xb0 => {
                match first {
                    101 => state.rpn[0] = second,
                    100 => state.rpn[1] = second,
                    6 if state.rpn == [0, 0] => {
                        let range = second.clamp(1, 96);
                        if let Some(zone) = zone {
                            for ch in 0..16 {
                                if self.zone(ch) == Some(zone) {
                                    self.channels[usize::from(ch)].range = range;
                                }
                            }
                        } else {
                            state.range = range;
                        }
                    }
                    6 if state.rpn == [0, 6] && self.enabled && matches!(channel, 0 | 15) => {
                        let changed = usize::from(channel == 15);
                        let members = second.min(15);
                        self.zones[changed] = members;
                        self.zones[1 - changed] =
                            self.zones[1 - changed].min(14u8.saturating_sub(members));
                    }
                    64 => emit(Controller {
                        controller: first,
                        value: norm(second),
                    }),
                    6 | 38 | 96..=101 | 120.. => {}
                    _ if zone.is_none() => emit(Controller {
                        controller: first,
                        value: norm(second),
                    }),
                    _ => {}
                }
                return;
            }
            _ => return,
        };
        let (dimension, controller, value) = expression;
        state.expression[dimension] = value;
        if zone.is_some() {
            let value = if dimension == 0 {
                value * f32::from(state.range)
            } else {
                value
            };
            let mut held = state.held;
            while held != 0 {
                let pitch = held.trailing_zeros() as u8;
                held &= held - 1;
                emit(Expression {
                    pitch,
                    dimension: dimension as u8,
                    value,
                });
            }
        } else {
            emit(Controller { controller, value });
        }
    }
}

pub fn self_test() -> i32 {
    let mut decoder = Mpe::new(true, 48);
    let collect = |decoder: &mut Mpe, messages: &[(u8, u8, u8, u8)]| {
        let mut events = Vec::new();
        for &(status, channel, first, second) in messages {
            decoder.message(
                ChannelMessage {
                    status,
                    channel,
                    first,
                    second,
                },
                |event| events.push(event),
            );
        }
        events
    };
    let events = collect(
        &mut decoder,
        &[
            (0xe0, 1, 0, 80),
            (0xd0, 1, 64, 0),
            (0xb0, 1, 74, 100),
            (0x90, 1, 60, 100),
        ],
    );
    let has_expression = |events: &[Performance], pitch, dimension, value: f32| {
        events.iter().any(|event| matches!(*event, Performance::Expression { pitch: p, dimension: d, value: v } if p == pitch && d == dimension && (v - value).abs() < 0.02))
    };
    if events.first()
        != Some(&Performance::On {
            pitch: 60,
            velocity: 100,
        })
        || !has_expression(&events, 60, 0, 12.0)
        || !has_expression(&events, 60, 1, 64.0 / 127.0)
        || !has_expression(&events, 60, 2, 100.0 / 127.0)
    {
        return 1;
    }
    let events = collect(&mut decoder, &[(0xe0, 1, 0, 32)]);
    if events.len() != 1 || !has_expression(&events, 60, 0, -24.0) {
        return 2;
    }
    collect(&mut decoder, &[(0x90, 2, 64, 100)]);
    let events = collect(&mut decoder, &[(0xe0, 1, 0, 64)]);
    if events
        .iter()
        .any(|event| matches!(event, Performance::Expression { pitch: 64, .. }))
    {
        return 3;
    }
    let events = collect(&mut decoder, &[(0xe0, 0, 127, 127), (0xd0, 0, 127, 0)]);
    if events
        != [
            Performance::Controller {
                controller: 128,
                value: 1.0,
            },
            Performance::Controller {
                controller: 129,
                value: 1.0,
            },
        ]
    {
        return 4;
    }
    let events = collect(
        &mut decoder,
        &[
            (0xb0, 3, 101, 0),
            (0xb0, 3, 100, 0),
            (0xb0, 3, 6, 24),
            (0xe0, 1, 0, 96),
        ],
    );
    if !has_expression(&events, 60, 0, 12.0)
        || decoder.channels[15].range != 24
        || decoder.channels[0].range != 48
    {
        return 5;
    }
    collect(&mut decoder, &[(0x80, 1, 60, 0)]);
    if !collect(&mut decoder, &[(0xe0, 1, 0, 72)]).is_empty() {
        return 6;
    }
    let events = collect(
        &mut decoder,
        &[
            (0xb0, 0, 101, 0),
            (0xb0, 0, 100, 6),
            (0xb0, 0, 6, 3),
            (0x90, 5, 70, 100),
            (0xe0, 5, 127, 127),
        ],
    );
    if decoder.zones != [3, 0]
        || events.last()
            != Some(&Performance::Controller {
                controller: 128,
                value: 1.0,
            })
    {
        return 7;
    }
    let mut disabled = Mpe::new(false, 48);
    let events = collect(
        &mut disabled,
        &[(0x90, 1, 60, 100), (0xe0, 1, 127, 127), (0xa0, 1, 60, 127)],
    );
    if events.len() != 3 || !has_expression(&events, 60, 1, 1.0) {
        return 8;
    }
    let events = collect(
        &mut disabled,
        &[
            (0xb0, 1, 1, 127),
            (0xb0, 1, 11, 64),
            (0xb0, 1, 64, 40),
            (0xb0, 1, 123, 0),
            (0xb0, 1, 38, 5),
        ],
    );
    if events.len() != 3 {
        return 9;
    }
    if !collect(&mut decoder, &[(0xb0, 1, 1, 100)]).is_empty() {
        return 10;
    }
    0
}
