// SPDX-License-Identifier: AGPL-3.0-only
// MiniLab main-port feedback adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::time::{Duration, Instant};

use ndms_session::{AutomationTarget, DeviceId, ProjectSession, TrackId};

use super::hosted;
use super::mapping::{Parameter, cue_level, current, device, track_name};
use super::profiles::Target;
use super::surface::DeviceKnob;

const CONNECT: [u8; 12] = [
    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x40, 0x6a, 0x21, 0xf7,
];
const DISCONNECT: [u8; 12] = [
    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x40, 0x6a, 0x20, 0xf7,
];
const ACTIVE: [[u8; 3]; 4] = [[127, 48, 0], [127, 127, 127], [0, 127, 0], [127, 0, 0]];

#[derive(Clone)]
pub(super) enum Movement {
    Mixer(Target),
    Device(device::Target),
    Hosted {
        address: hosted::Address,
        name: String,
        before: Option<f64>,
        requested: Option<f64>,
    },
    Knob(Target, String),
    CueLevel,
}

pub(super) struct Readback<'a> {
    pub session: &'a ProjectSession,
    pub track: Option<TrackId>,
    pub device: Option<&'a str>,
    pub device_id: Option<DeviceId>,
    pub knobs: &'a [DeviceKnob],
    pub hosted: Option<&'a hosted::Surfaces<'a>>,
    pub latches: &'a [(AutomationTarget, f64)],
    pub playing: bool,
    pub recording: bool,
    pub looping: bool,
}

impl Readback<'_> {
    fn focus(&self) -> Lines {
        let name = self.device.unwrap_or("NDMS");
        let top = self
            .track
            .and_then(|track| track_name(self.session, track))
            .unwrap_or("MiniLab 3");
        let track_index = self.track.and_then(|track| self.session.track_index(track));
        if let Some(index) = track_index.filter(|_| top == name) {
            Lines::new(&format!("Track {}", index + 1), name)
        } else {
            Lines::new(top, name)
        }
    }

    fn latched(&self, address: AutomationTarget) -> Option<f64> {
        self.latches
            .iter()
            .find_map(|(target, value)| (*target == address).then_some(*value))
    }

    fn waiting_for_readback(&self, movement: &Movement) -> bool {
        if let Movement::Hosted {
            address,
            name,
            before: Some(before),
            requested: Some(requested),
        } = movement
        {
            let actual = self.hosted.and_then(|surface| {
                surface.normalized(*address, surface.mapped_parameter(*address, name)?)
            });
            (*requested - *before).abs() > 1e-6
                && actual.is_none_or(|value| (value - *before).abs() <= 1e-6)
        } else {
            false
        }
    }

    fn detail(&self, movement: Movement) -> Option<Lines> {
        let (top, parameter, normalized) = match movement {
            Movement::Mixer(Target::Track(track, parameter)) => {
                let value = match parameter {
                    Parameter::Gain => self
                        .latched(AutomationTarget::Volume { track })
                        .map(|value| value / 1.5),
                    Parameter::Pan => self
                        .latched(AutomationTarget::Pan { track })
                        .map(|value| (value + 1.0) / 2.0),
                    _ => return None,
                };
                let label = if parameter == Parameter::Gain {
                    "Volume"
                } else {
                    "Pan"
                };
                (
                    track_name(self.session, track)?.to_owned(),
                    label,
                    value.or_else(|| current(self.session, track, parameter))?,
                )
            }
            Movement::Mixer(Target::Send(track, bus)) => (
                track_name(self.session, track)?.to_owned(),
                super::profiles::Mode::Send(bus).label(),
                super::surface::send_level(self.session, track, bus)? / 2.0,
            ),
            Movement::Mixer(Target::Master) => {
                let value = self
                    .latched(AutomationTarget::MasterVolume)
                    .unwrap_or_else(|| {
                        self.session.document().manifest()["transport"]["masterVolume"]
                            .as_f64()
                            .unwrap_or(1.0)
                    });
                ("Master".into(), "Volume", value / 1.5)
            }
            Movement::Mixer(_) => return None,
            Movement::Device(target) => {
                let parameter = target.parameter(self.session)?;
                let value = self
                    .latched(AutomationTarget::Device {
                        device: parameter.id,
                        param: parameter.index,
                    })
                    .map(|value| (value - parameter.min) / (parameter.max - parameter.min))
                    .unwrap_or_else(|| parameter.normalized());
                (parameter.name, "", value)
            }
            Movement::Hosted { address, name, .. } => {
                let surface = self.hosted?;
                let parameter = surface.mapped_parameter(address, &name)?;
                (
                    parameter.name.clone(),
                    "",
                    surface.normalized(address, parameter)?,
                )
            }
            Movement::Knob(key, name) => {
                let knob = self
                    .knobs
                    .iter()
                    .find(|knob| knob.key() == Some(key) && knob.name() == name)?;
                let latched = key.automation().and_then(|address| self.latched(address));
                (name, "", knob.normalized_at(latched)?)
            }
            Movement::CueLevel => ("Cue mix".into(), "Volume", cue_level(self.session)),
        };
        if !normalized.is_finite() {
            return None;
        }
        let percent = (normalized.clamp(0.0, 1.0) * 100.0).round_ties_even() as u8;
        let bottom = if parameter.is_empty() {
            format!("{percent}%")
        } else {
            format!("{parameter} {percent}%")
        };
        Some(Lines::new(&top, &bottom))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Line {
    text: [u8; 16],
    len: usize,
}

impl Line {
    fn new(value: &str) -> Self {
        let mut line = Self {
            text: [b' '; 16],
            len: 0,
        };
        for (index, character) in value.chars().take(16).enumerate() {
            line.text[index] = match character {
                ' '..='~' => character as u8,
                _ if character.is_ascii() => b' ',
                _ => b'?',
            };
            line.len = index + 1;
        }
        line
    }

    fn as_slice(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Lines(Line, Line);

impl Lines {
    fn new(top: &str, bottom: &str) -> Self {
        Self(Line::new(top), Line::new(bottom))
    }

    fn message(self) -> ([u8; 45], usize) {
        let mut bytes = [0xf7; 45];
        let top = self.0.as_slice();
        let bottom = self.1.as_slice();
        bytes[..10].copy_from_slice(&[0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 4, 2, 0x60, 1]);
        let split = 10 + top.len();
        bytes[10..split].copy_from_slice(top);
        bytes[split..split + 2].copy_from_slice(&[0, 2]);
        let end = split + 2 + bottom.len();
        bytes[split + 2..end].copy_from_slice(bottom);
        (bytes, end + 1)
    }
}

fn color(index: usize, rgb: [u8; 3]) -> [u8; 14] {
    let [red, green, blue] = rgb;
    [
        0xf0,
        0,
        0x20,
        0x6b,
        0x7f,
        0x42,
        2,
        2,
        0x16,
        7 + index as u8,
        red,
        green,
        blue,
        0xf7,
    ]
}

#[derive(Default)]
pub(super) struct Feedback {
    focus: Option<(Option<TrackId>, Option<DeviceId>, Lines)>,
    detail: Option<(Lines, Instant)>,
    pending: Option<(Movement, Instant)>,
    displayed: Option<Lines>,
    display_active: bool,
    next_display: Option<Instant>,
    lights: [Option<bool>; 4],
    owned_lights: bool,
    refresh_lights: Option<Instant>,
    retry_lights: Option<Instant>,
}

impl Feedback {
    pub(super) fn invalidate_focus(&mut self) {
        self.focus = None;
        self.detail = None;
        self.pending = None;
    }

    pub(super) fn update(
        &mut self,
        state: Readback<'_>,
        movement: Option<Movement>,
        now: Instant,
        mut send: impl FnMut(&[u8]) -> bool,
    ) {
        let focus = state.focus();
        let identity = (state.track, state.device_id, focus);
        if self.focus != Some(identity) {
            self.focus = Some(identity);
            self.detail = None;
            self.pending = None;
        }
        if let Some(movement) = movement {
            self.pending = Some((movement, now + Duration::from_secs(1)));
        }
        if let Some((movement, deadline)) = self.pending.take() {
            if now < deadline && state.waiting_for_readback(&movement) {
                self.pending = Some((movement, deadline));
            } else if let Some(detail) = state.detail(movement) {
                self.detail = Some((detail, now + Duration::from_millis(1500)));
            }
        }
        self.update_display(now, focus, &mut send);
        self.update_lights(
            now,
            [
                state.looping,
                !state.playing,
                state.playing,
                state.recording,
            ],
            &mut send,
        );
    }

    fn update_display(&mut self, now: Instant, focus: Lines, send: &mut impl FnMut(&[u8]) -> bool) {
        if self.next_display.is_some_and(|deadline| now < deadline) {
            return;
        }
        if !self.display_active {
            self.display_active = send(&CONNECT);
            self.next_display =
                Some(now + Duration::from_millis(if self.display_active { 100 } else { 1_000 }));
            return;
        }
        let lines = self
            .detail
            .filter(|(_, until)| now < *until)
            .map_or(focus, |(lines, _)| lines);
        if self.displayed == Some(lines) {
            return;
        }
        let (bytes, count) = lines.message();
        if send(&bytes[..count]) {
            self.displayed = Some(lines);
        }
        self.next_display = Some(now + Duration::from_millis(50));
    }

    fn update_lights(
        &mut self,
        now: Instant,
        desired: [bool; 4],
        send: &mut impl FnMut(&[u8]) -> bool,
    ) {
        if self.retry_lights.is_some_and(|deadline| now < deadline) {
            return;
        }
        // MiniLab restores its own temporary pad colors after pad or bank activity.
        if self.refresh_lights.is_none_or(|deadline| now >= deadline) {
            self.lights.fill(None);
            self.refresh_lights = Some(now + Duration::from_secs(1));
        }
        self.retry_lights = None;
        for (index, on) in desired.into_iter().enumerate() {
            if self.lights[index] == Some(on) {
                continue;
            }
            if send(&color(index, if on { ACTIVE[index] } else { [3; 3] })) {
                self.lights[index] = Some(on);
                self.owned_lights = true;
            } else {
                self.retry_lights = Some(now + Duration::from_millis(50));
            }
        }
    }

    pub(super) fn release(&mut self, mut send: impl FnMut(&[u8])) {
        if self.owned_lights {
            for index in 0..4 {
                send(&color(index, [25; 3]));
            }
        }
        if self.display_active {
            send(&DISCONNECT);
        }
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> ProjectSession {
        ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion":39,"tracks":[{"type":0,"name":"Lead","volume":0.75}],
                }))
                .unwrap(),
        )
    }

    fn display_messages(messages: &[Vec<u8>]) -> Vec<&[u8]> {
        messages
            .iter()
            .filter(|message| message.get(8) == Some(&0x60))
            .map(Vec::as_slice)
            .collect()
    }

    #[test]
    fn f1055_minilab_main_sends_exact_packets_and_restores_focus_after_value_overlay() {
        let start = Instant::now();
        let session = session();
        let track = session.track_id(0).unwrap();
        let mut feedback = Feedback::default();
        let mut messages = Vec::new();
        let mut update = |time, movement, playing, recording, looping, device| {
            feedback.update(
                Readback {
                    session: &session,
                    track: Some(track),
                    device,
                    device_id: None,
                    knobs: &[],
                    hosted: None,
                    latches: &[],
                    playing,
                    recording,
                    looping,
                },
                movement,
                start + Duration::from_millis(time),
                |bytes| {
                    messages.push(bytes.to_vec());
                    true
                },
            );
            std::mem::take(&mut messages)
        };
        let initial = update(0, None, false, false, false, Some("Filter"));
        assert_eq!(
            initial[0],
            [
                0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x40, 0x6a, 0x21, 0xf7
            ]
        );
        assert_eq!(
            &initial[1..],
            &[
                vec![
                    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x16, 7, 3, 3, 3, 0xf7
                ],
                vec![
                    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x16, 8, 127, 127, 127, 0xf7
                ],
                vec![
                    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x16, 9, 3, 3, 3, 0xf7
                ],
                vec![
                    0xf0, 0, 0x20, 0x6b, 0x7f, 0x42, 2, 2, 0x16, 10, 3, 3, 3, 0xf7
                ],
            ]
        );
        assert!(update(99, None, false, false, false, Some("Filter")).is_empty());
        let focus = update(100, None, false, false, false, Some("Filter"));
        assert_eq!(
            focus,
            vec![b"\xF0\x00\x20\x6B\x7F\x42\x04\x02\x60\x01Lead\x00\x02Filter\xF7".to_vec()]
        );
        let changed = update(
            200,
            Some(Movement::Mixer(Target::Track(track, Parameter::Gain))),
            true,
            true,
            true,
            Some("Filter"),
        );
        assert_eq!(
            display_messages(&changed),
            [b"\xF0\x00\x20\x6B\x7F\x42\x04\x02\x60\x01Lead\x00\x02Volume 50%\xF7".as_slice()]
        );
        assert_eq!(changed[1][9..13], [7, 127, 48, 0]);
        assert_eq!(changed[2][9..13], [8, 3, 3, 3]);
        assert_eq!(changed[3][9..13], [9, 0, 127, 0]);
        assert_eq!(changed[4][9..13], [10, 127, 0, 0]);
        assert!(update(201, None, true, true, true, Some("Filter")).is_empty());
        assert!(display_messages(&update(1699, None, true, true, true, Some("Filter"))).is_empty());
        assert_eq!(update(1700, None, true, true, true, Some("Filter")), focus);

        let mut release = Vec::new();
        feedback.release(|bytes| release.push(bytes.to_vec()));
        assert_eq!(release.len(), 5);
        assert!(
            release[..4]
                .iter()
                .all(|message| message[10..13] == [25; 3])
        );
        assert_eq!(release[4], DISCONNECT);
        feedback.release(|_| panic!("already released"));
    }

    #[test]
    fn f1055_minilab_hosted_detail_uses_confirmed_quantized_readback() {
        use ndms_plugins::{
            ParameterInfo, ParameterTiming, PluginDescriptor, PluginId, PluginInfo,
        };
        use std::collections::HashMap;

        let plugin = PluginId::Vst3([2; 16]);
        let session = ProjectSession::new(
            ndms_project::ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion":39,
                    "tracks":[{
                        "type":0,"name":"Lead",
                        "devices":[{"builtinKind":-1,"pluginId":plugin,"params":[]}],
                    }],
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let id = session
            .device_id(track, ndms_session::DeviceKind::Audio, 0)
            .unwrap();
        let device = hosted::Device {
            track,
            id,
            plugin,
            generation: session.stamp().generation,
        };
        let address = hosted::Address {
            device,
            parameter: 7,
        };
        let info = PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                id: plugin,
                name: "Synthetic FX".into(),
                vendor: None,
                category: None,
                version: 1,
                instrument: false,
            },
            sample_rate: 48_000.0,
            latency_frames: 0,
            parameter_timing: ParameterTiming::BlockStart,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![ParameterInfo {
                id: 7,
                name: "Tone".into(),
                min: 0.0,
                max: 1.0,
                default: 0.42,
            }],
        };
        let mut feedback = Feedback::default();
        let start = Instant::now();
        let mut update = |at, value, movement| {
            let readings =
                HashMap::from([(7, Some(hosted::ParameterReading { value, text: None }))]);
            let hosted = hosted::Surfaces::new([hosted::Surface {
                device,
                info: &info,
                readings: &readings,
            }]);
            let mut messages = Vec::new();
            feedback.update(
                Readback {
                    session: &session,
                    track: Some(track),
                    device: Some("Synthetic FX"),
                    device_id: Some(id),
                    knobs: &[],
                    hosted: hosted.as_ref(),
                    latches: &[],
                    playing: false,
                    recording: false,
                    looping: false,
                },
                movement,
                start + Duration::from_millis(at),
                |bytes| {
                    messages.push(bytes.to_vec());
                    true
                },
            );
            messages
        };
        update(0, 0.42, None);
        let focus = update(100, 0.42, None);
        let stale = update(
            200,
            0.42,
            Some(Movement::Hosted {
                address,
                name: "Tone".into(),
                before: Some(0.42),
                requested: Some(0.75),
            }),
        );
        assert!(display_messages(&stale).is_empty());
        let ready = update(350, 0.617, None);
        assert_eq!(
            display_messages(&ready),
            [b"\xF0\x00\x20\x6B\x7F\x42\x04\x02\x60\x01Tone\x00\x02\x36\x32%\xF7".as_slice()]
        );
        let after = update(1850, 0.617, None);
        assert_eq!(display_messages(&after), display_messages(&focus));
    }

    #[test]
    fn f1055_minilab_retries_unacknowledged_writes_and_bounds_sysex_text() {
        let start = Instant::now();
        let session = session();
        let mut feedback = Feedback::default();
        let readback = || Readback {
            session: &session,
            track: session.track_id(0),
            device: Some("X\u{0}éabcdefghijklmnop"),
            device_id: None,
            knobs: &[],
            hosted: None,
            latches: &[],
            playing: false,
            recording: false,
            looping: false,
        };
        feedback.update(readback(), None, start, |message| {
            message != CONNECT && message[9] != 9
        });
        let mut attempted = Vec::new();
        feedback.update(readback(), None, start + Duration::from_millis(49), |_| {
            panic!("retry throttled")
        });
        feedback.update(
            readback(),
            None,
            start + Duration::from_millis(50),
            |message| {
                attempted.push(message.to_vec());
                true
            },
        );
        assert_eq!(attempted.len(), 1);
        assert_eq!(attempted[0][9], 9);
        attempted.clear();
        feedback.update(
            readback(),
            None,
            start + Duration::from_secs(1),
            |message| {
                attempted.push(message.to_vec());
                true
            },
        );
        assert_eq!(attempted[0], CONNECT);
        assert_eq!(attempted.len(), 5);
        feedback.update(
            readback(),
            None,
            start + Duration::from_millis(1100),
            |message| {
                attempted.push(message.to_vec());
                true
            },
        );
        assert_eq!(
            display_messages(&attempted),
            [
                b"\xF0\x00\x20\x6B\x7F\x42\x04\x02\x60\x01Lead\x00\x02X ?abcdefghijklm\xF7"
                    .as_slice()
            ]
        );
        let (bytes, count) = Lines::new("abcdefghijklmnopq", "qrstuvwxyz0123456789").message();
        assert_eq!(count, 45);
        assert_eq!(bytes[44], 0xf7);
    }
}
