// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Wire names follow the Nota Svelte client at ea4778c2.

use ndms_session::TrackId;
use serde::{Deserialize, Deserializer, de::Error};

pub(crate) const VERSION: u64 = 1;

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub(crate) enum Packet {
    Pair {
        code: String,
        #[serde(default)]
        name: String,
        /// From an earlier pairing of the same device.
        #[serde(default)]
        token: String,
        #[serde(default = "version")]
        v: u64,
        #[serde(flatten)]
        client: ClientSettings,
    },
    Hello {
        token: String,
        #[serde(default = "version")]
        v: u64,
        #[serde(flatten)]
        client: ClientSettings,
    },
    Ping {
        #[serde(deserialize_with = "number")]
        c: f64,
        #[serde(default, deserialize_with = "known_time")]
        rtt: Option<u32>,
        #[serde(default)]
        h: Option<Vec<u8>>,
    },
    #[serde(other)]
    Command,
}

#[derive(Clone, Default, Deserialize)]
pub(crate) struct ClientSettings {
    #[serde(default)]
    pub(crate) track: Option<TrackId>,
    #[serde(default)]
    pub(crate) follow: bool,
    #[serde(default)]
    pub(crate) screen: String,
    #[serde(default, rename = "pg")]
    pub(crate) macro_pages: u8,
    #[serde(default = "follow_controller", rename = "fc")]
    pub(crate) follow_controller: bool,
    /// Where the track stood in the catalog, for its neighbour once it is deleted.
    #[serde(skip)]
    pub(crate) place: usize,
}

fn follow_controller() -> bool {
    true
}

fn version() -> u64 {
    VERSION
}

#[derive(Clone, Deserialize)]
pub(crate) struct Request {
    #[serde(default)]
    pub(crate) g: Option<u64>,
    #[serde(flatten)]
    pub(crate) action: Action,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub(crate) enum Action {
    Track {
        id: TrackId,
    },
    Art {
        id: TrackId,
        i: u16,
        s: String,
    },
    Follow {
        on: bool,
    },
    Mfollow {
        on: bool,
    },
    Sub {
        s: String,
        #[serde(default)]
        i: Option<i32>,
        #[serde(default)]
        id: Option<TrackId>,
    },
    Name {
        s: String,
    },
    On {
        p: u8,
        #[serde(default = "velocity", deserialize_with = "number")]
        v: f64,
    },
    Off {
        p: u8,
    },
    X {
        p: u8,
        d: u8,
        #[serde(deserialize_with = "number")]
        v: f64,
    },
    Cc {
        id: TrackId,
        channel: u8,
        cc: u8,
        value: u8,
    },
    Panic,
    Bye,
    Play,
    Stop,
    Rec {
        on: bool,
    },
    Loop {
        on: bool,
    },
    LoopRange {
        #[serde(deserialize_with = "number")]
        v: f64,
        #[serde(deserialize_with = "number")]
        v2: f64,
        on: bool,
    },
    Met {
        on: bool,
    },
    Bpm {
        #[serde(deserialize_with = "number")]
        v: f64,
    },
    Seek {
        #[serde(deserialize_with = "number")]
        v: f64,
    },
    Undo,
    Vol {
        id: TrackId,
        #[serde(deserialize_with = "number")]
        v: f64,
        #[serde(default = "finish")]
        ph: u8,
    },
    Pan {
        id: TrackId,
        #[serde(deserialize_with = "number")]
        v: f64,
        #[serde(default = "finish")]
        ph: u8,
    },
    Mvol {
        #[serde(deserialize_with = "number")]
        v: f64,
        #[serde(default = "finish")]
        ph: u8,
    },
    Mute {
        id: TrackId,
        on: bool,
    },
    Solo {
        id: TrackId,
        on: bool,
    },
    Arm {
        id: TrackId,
        on: bool,
    },
    Launch {
        id: TrackId,
        i: usize,
    },
    Scene {
        i: usize,
    },
    StopSlot {
        id: TrackId,
    },
    StopAll,
    Cancel {
        id: TrackId,
        i: usize,
    },
    CancelScene {
        i: usize,
    },
    Xy {
        #[serde(deserialize_with = "number")]
        v: f64,
        #[serde(deserialize_with = "number")]
        v2: f64,
        ph: u8,
        #[serde(default)]
        s: String,
        #[serde(default)]
        i: u8,
    },
    Mac {
        i: u8,
        #[serde(deserialize_with = "number")]
        v: f64,
        ph: u8,
        #[serde(default)]
        id: Option<TrackId>,
        #[serde(default)]
        di: Option<usize>,
        #[serde(default)]
        pg: Option<usize>,
    },
    Nav {
        s: String,
        i: i32,
        id: Option<TrackId>,
        di: Option<usize>,
        pg: Option<usize>,
        rev: Option<u64>,
    },
}

impl Action {
    pub(crate) fn note_input(&self) -> bool {
        matches!(
            self,
            Self::On { .. }
                | Self::Off { .. }
                | Self::X { .. }
                | Self::Panic
                | Self::Track { .. }
                | Self::Follow { .. }
        )
    }

    /// What a phone may do during a take. It may end the take, but not edit or move the song.
    pub(crate) fn performance(&self, phone: Option<&crate::PhoneControls>) -> bool {
        self.note_input()
            || matches!(
                self,
                Self::Sub { .. } | Self::Cc { .. } | Self::Stop | Self::Rec { on: false }
            )
            || (phone.is_some_and(|p| p.writing)
                && matches!(self, Self::Xy { .. } | Self::Mac { .. }))
    }

    pub(crate) fn needs_current_layout(&self) -> bool {
        matches!(
            self,
            Self::Scene { .. }
                | Self::Launch { .. }
                | Self::Cancel { .. }
                | Self::CancelScene { .. }
                | Self::StopAll
                | Self::StopSlot { .. }
                | Self::Mac { .. }
                | Self::Xy { .. }
                | Self::Nav { .. }
        )
    }

    pub(crate) fn needs_control(&self) -> bool {
        !matches!(
            self,
            Self::Track { .. }
                | Self::Follow { .. }
                | Self::Mfollow { .. }
                | Self::Sub { .. }
                | Self::Name { .. }
                | Self::On { .. }
                | Self::Off { .. }
                | Self::X { .. }
                | Self::Panic
                | Self::Bye
        )
    }
}

fn velocity() -> f64 {
    0.8
}
fn finish() -> u8 {
    2
}

/// A round trip in milliseconds. The phone sends -1 until it has measured one.
fn known_time<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
    let time = number(deserializer)?;
    Ok((time >= 0.0).then_some(time.round() as u32))
}

fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    // The workspace's arbitrary_precision mode buffers decimals as Number during tag dispatch.
    serde_json::Number::deserialize(deserializer)?
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| D::Error::custom("expected a finite number"))
}
